//! ローカル口と Tailscale 口の入口の検査、画面向け API、エージェント向け API の試験。

use acz_cli::HEADER_THREAD_ID;
use acz_core_domain::{
    ApprovalKind, NewApprovalItem, NewProject, NewThread, NewThreadEvent, Thread, ThreadRole,
    event_kind, now_ms,
};
use acz_server::agent_api::issue_token_for;
use acz_server::{AppState, RemoteConfig, ServerConfig, local_router, remote_router, start};
use acz_storage::Store;
use axum::Router;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use futures_util::StreamExt;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;

const LOCAL_HOST: &str = "127.0.0.1:4420";
const ORIGIN: &str = "https://machine.example.test:8443";
const REMOTE_HOST: &str = "machine.example.test:8443";
const LOGIN: &str = "owner@example.com";

fn remote_config() -> RemoteConfig {
    RemoteConfig {
        port: 0,
        origin: ORIGIN.into(),
        allowed_logins: vec![LOGIN.into(), "second@example.com".into()],
    }
}

struct Fixture {
    state: AppState,
    coordinator: Thread,
    worker: Thread,
    other: Thread,
}

impl Fixture {
    fn new() -> Self {
        Self::with_store(Store::open_in_memory().unwrap())
    }
    fn with_store(mut store: Store) -> Self {
        let project = store
            .create_project(NewProject {
                name: "sample".into(),
                root_path: "repo".into(),
                config_json: json!({}),
            })
            .unwrap();
        let mut thread = |role, parent: Option<&Thread>, title: &str| {
            store
                .create_thread(NewThread {
                    project_id: project.project_id.clone(),
                    parent_thread_id: parent.map(|p| p.thread_id.clone()),
                    role,
                    title: title.into(),
                    cwd: "repo".into(),
                })
                .unwrap()
        };
        let coordinator = thread(ThreadRole::Coordinator, None, "統括");
        let worker = thread(ThreadRole::Worker, Some(&coordinator), "作業");
        let other = thread(ThreadRole::Free, None, "無関係");
        Self {
            state: AppState::new(store),
            coordinator,
            worker,
            other,
        }
    }

    fn local(&self) -> Router {
        local_router(self.state.clone(), None)
    }

    fn remote(&self) -> Router {
        remote_router(self.state.clone(), remote_config(), None)
    }

    fn open_question(&self) -> String {
        self.state
            .store()
            .create_approval(NewApprovalItem {
                thread_id: self.worker.thread_id.clone(),
                run_id: None,
                kind: ApprovalKind::Question,
                payload_json: json!({ "title": "どちらにしますか" }),
            })
            .unwrap()
            .item_id
    }

    fn token(&self, thread: &Thread) -> String {
        issue_token_for(&self.state, thread, 60_000)
    }
}

struct Reply {
    status: StatusCode,
    cors: bool,
    body: Value,
}

async fn send(router: Router, request: Request<Body>) -> Reply {
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let cors = response
        .headers()
        .keys()
        .any(|name| name.as_str().starts_with("access-control-"));
    let bytes = response.into_body().collect().await.unwrap().to_bytes();
    let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    Reply { status, cors, body }
}

fn request(
    method: Method,
    uri: &str,
    headers: &[(&str, &str)],
    body: Option<Value>,
) -> Request<Body> {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    match body {
        Some(json) => builder
            .header("content-type", "application/json")
            .body(Body::from(json.to_string()))
            .unwrap(),
        None => builder.body(Body::empty()).unwrap(),
    }
}

fn get(uri: &str, headers: &[(&str, &str)]) -> Request<Body> {
    request(Method::GET, uri, headers, None)
}

#[track_caller]
fn assert_rejected(reply: &Reply, code: &str) {
    assert_eq!(reply.status, StatusCode::FORBIDDEN, "{:?}", reply.body);
    assert_eq!(reply.body["error"], code);
    assert!(!reply.cors);
}

// ---- ローカル口 ----

#[tokio::test]
async fn the_local_port_serves_the_read_endpoints() {
    let fx = Fixture::new();
    fx.open_question();
    let host = [("host", LOCAL_HOST)];

    let health = send(fx.local(), get("/api/health", &host)).await;
    assert_eq!(health.status, StatusCode::OK);
    assert_eq!(health.body["status"], "ok");
    assert_eq!(health.body["caller"]["via"], "local");
    assert!(!health.cors);

    let projects = send(fx.local(), get("/api/projects", &host)).await;
    assert_eq!(projects.body["projects"].as_array().unwrap().len(), 1);

    let threads = send(fx.local(), get("/api/threads", &host)).await;
    let threads = threads.body["threads"].as_array().unwrap().clone();
    assert_eq!(threads.len(), 3);

    let approvals = send(fx.local(), get("/api/approvals", &host)).await;
    assert_eq!(approvals.body["approvals"].as_array().unwrap().len(), 1);
    let answered = send(fx.local(), get("/api/approvals?state=answered", &host)).await;
    assert_eq!(answered.body["approvals"].as_array().unwrap().len(), 0);
    let bad = send(fx.local(), get("/api/approvals?state=nonsense", &host)).await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn the_local_port_rejects_any_tailscale_header() {
    let fx = Fixture::new();
    for header in [
        ("Tailscale-User-Login", LOGIN),
        ("Tailscale-User-Name", "Owner"),
        (
            "Tailscale-Headers-Info",
            "https://tailscale.com/s/serve-headers",
        ),
        ("tailscale-anything-else", "x"),
    ] {
        let reply = send(
            fx.local(),
            get("/api/health", &[("host", LOCAL_HOST), header]),
        )
        .await;
        assert_rejected(&reply, "tailscale_header_on_local_port");
    }
}

#[tokio::test]
async fn the_local_port_rejects_foreign_hosts_and_origins() {
    let fx = Fixture::new();
    let item = fx.open_question();
    let answer = |headers: &[(&str, &str)]| {
        request(
            Method::POST,
            &format!("/api/approvals/{item}/respond"),
            headers,
            Some(json!({ "version": 1, "resolution": { "choice": "A" } })),
        )
    };

    // 外のサイトが名前解決を差し替えて叩く場合、Host はそのサイトの名前になる。
    let rebinding = send(
        fx.local(),
        get("/api/health", &[("host", "attacker.example:4420")]),
    )
    .await;
    assert_rejected(&rebinding, "host_mismatch");
    let no_host = send(fx.local(), get("/api/health", &[])).await;
    assert_rejected(&no_host, "host_mismatch");

    let foreign_origin = send(
        fx.local(),
        answer(&[("host", LOCAL_HOST), ("origin", "https://attacker.example")]),
    )
    .await;
    assert_rejected(&foreign_origin, "origin_mismatch");

    let cross_site = send(
        fx.local(),
        answer(&[
            ("host", LOCAL_HOST),
            ("origin", "http://localhost:3000"),
            ("sec-fetch-site", "cross-site"),
        ]),
    )
    .await;
    assert_rejected(&cross_site, "fetch_metadata_mismatch");

    let preflight = send(
        fx.local(),
        request(
            Method::OPTIONS,
            "/api/health",
            &[("host", LOCAL_HOST)],
            None,
        ),
    )
    .await;
    assert_rejected(&preflight, "cors_disabled");

    // 拒否された回答は何も確定していない。
    let own_page = send(
        fx.local(),
        answer(&[
            ("host", LOCAL_HOST),
            ("origin", "http://127.0.0.1:4420"),
            ("sec-fetch-site", "same-origin"),
        ]),
    )
    .await;
    assert_eq!(own_page.status, StatusCode::OK, "{:?}", own_page.body);
    assert_eq!(own_page.body["approval"]["resolved_by"], "human:local");
}

#[tokio::test]
async fn answering_twice_reports_the_item_as_already_settled() {
    let fx = Fixture::new();
    let item = fx.open_question();
    let answer = |version: i64| {
        request(
            Method::POST,
            &format!("/api/approvals/{item}/respond"),
            &[("host", LOCAL_HOST)],
            Some(json!({ "version": version, "resolution": { "choice": "A" } })),
        )
    };

    let stale = send(fx.local(), answer(7)).await;
    assert_eq!(stale.status, StatusCode::CONFLICT);
    assert_eq!(stale.body["error"], "version_mismatch");
    assert_eq!(stale.body["current_version"], 1);

    assert_eq!(send(fx.local(), answer(1)).await.status, StatusCode::OK);

    let second = send(fx.local(), answer(1)).await;
    assert_eq!(second.status, StatusCode::CONFLICT);
    assert_eq!(second.body["error"], "already_resolved");
    assert_eq!(second.body["resolved_by"], "human:local");

    let missing = send(
        fx.local(),
        request(
            Method::POST,
            "/api/approvals/missing/respond",
            &[("host", LOCAL_HOST)],
            Some(json!({ "version": 1, "resolution": {} })),
        ),
    )
    .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
}

// ---- Tailscale 口 ----

#[tokio::test]
async fn the_remote_port_accepts_an_allowed_login() {
    let fx = Fixture::new();
    let reply = send(
        fx.remote(),
        get(
            "/api/health",
            &[("host", REMOTE_HOST), ("tailscale-user-login", LOGIN)],
        ),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    assert_eq!(reply.body["caller"]["via"], "tailscale");
    assert_eq!(reply.body["caller"]["login"], LOGIN);
    assert!(!reply.cors);

    let threads = send(
        fx.remote(),
        get(
            "/api/threads",
            &[
                ("host", REMOTE_HOST),
                ("tailscale-user-login", "second@example.com"),
                ("sec-fetch-site", "same-origin"),
            ],
        ),
    )
    .await;
    assert_eq!(threads.status, StatusCode::OK);
}

#[tokio::test]
async fn the_remote_port_rejects_missing_unknown_and_ambiguous_logins() {
    let fx = Fixture::new();
    let host = ("host", REMOTE_HOST);

    let missing = send(fx.remote(), get("/api/health", &[host])).await;
    assert_rejected(&missing, "login_missing");

    for login in [
        "stranger@example.com",
        "",
        "owner@example.com.attacker.example",
        "owner",
    ] {
        let reply = send(
            fx.remote(),
            get("/api/health", &[host, ("tailscale-user-login", login)]),
        )
        .await;
        assert_rejected(&reply, "login_not_allowed");
    }

    // 許可した名前を並べても、1 件に決まらなければ受けない。
    let list = send(
        fx.remote(),
        get(
            "/api/health",
            &[
                host,
                (
                    "tailscale-user-login",
                    "owner@example.com, second@example.com",
                ),
            ],
        ),
    )
    .await;
    assert_rejected(&list, "login_not_allowed");

    let twice = send(
        fx.remote(),
        get(
            "/api/health",
            &[
                host,
                ("tailscale-user-login", LOGIN),
                ("tailscale-user-login", "stranger@example.com"),
            ],
        ),
    )
    .await;
    assert_rejected(&twice, "login_ambiguous");
}

#[tokio::test]
async fn the_remote_port_rejects_a_forged_host() {
    let fx = Fixture::new();
    for host in [
        "attacker.example",
        "127.0.0.1:4421",
        "localhost",
        "machine.example.test",
        "machine.example.test:9999",
        "machine.example.test.attacker.example:8443",
    ] {
        let reply = send(
            fx.remote(),
            get(
                "/api/health",
                &[("host", host), ("tailscale-user-login", LOGIN)],
            ),
        )
        .await;
        assert_rejected(&reply, "host_mismatch");
    }
    let no_host = send(
        fx.remote(),
        get("/api/health", &[("tailscale-user-login", LOGIN)]),
    )
    .await;
    assert_rejected(&no_host, "host_mismatch");
}

#[tokio::test]
async fn remote_writes_need_a_matching_origin_and_fetch_metadata() {
    let fx = Fixture::new();
    let item = fx.open_question();
    let answer = |extra: &[(&str, &str)]| {
        let mut headers = vec![("host", REMOTE_HOST), ("tailscale-user-login", LOGIN)];
        headers.extend_from_slice(extra);
        request(
            Method::POST,
            &format!("/api/approvals/{item}/respond"),
            &headers,
            Some(json!({ "version": 1, "resolution": { "choice": "B" } })),
        )
    };

    let no_origin = send(fx.remote(), answer(&[("sec-fetch-site", "same-origin")])).await;
    assert_rejected(&no_origin, "origin_mismatch");

    for origin in [
        "https://attacker.example",
        "http://machine.example.test:8443",
        "https://machine.example.test",
        "https://machine.example.test:8443.attacker.example",
        "null",
    ] {
        let reply = send(
            fx.remote(),
            answer(&[("origin", origin), ("sec-fetch-site", "same-origin")]),
        )
        .await;
        assert_rejected(&reply, "origin_mismatch");
    }

    for site in ["cross-site", "same-site", "none"] {
        let reply = send(
            fx.remote(),
            answer(&[("origin", ORIGIN), ("sec-fetch-site", site)]),
        )
        .await;
        assert_rejected(&reply, "fetch_metadata_mismatch");
    }
    let no_metadata = send(fx.remote(), answer(&[("origin", ORIGIN)])).await;
    assert_rejected(&no_metadata, "fetch_metadata_mismatch");

    // ここまでの拒否では何も確定していない。正しい要求が最初の回答になる。
    let accepted = send(
        fx.remote(),
        answer(&[("origin", ORIGIN), ("sec-fetch-site", "same-origin")]),
    )
    .await;
    assert_eq!(accepted.status, StatusCode::OK, "{:?}", accepted.body);
    assert_eq!(
        accepted.body["approval"]["resolved_by"],
        format!("human:{LOGIN}")
    );
    assert!(!accepted.cors);
}

#[tokio::test]
async fn the_remote_port_has_no_cors_and_no_agent_api() {
    let fx = Fixture::new();
    let base = [("host", REMOTE_HOST), ("tailscale-user-login", LOGIN)];

    let preflight = send(
        fx.remote(),
        request(
            Method::OPTIONS,
            "/api/approvals/x/respond",
            &[
                base[0],
                base[1],
                ("origin", "https://attacker.example"),
                ("access-control-request-method", "POST"),
            ],
            None,
        ),
    )
    .await;
    assert_rejected(&preflight, "cors_disabled");

    let embedded = send(
        fx.remote(),
        get(
            "/api/threads",
            &[base[0], base[1], ("sec-fetch-site", "cross-site")],
        ),
    )
    .await;
    assert_rejected(&embedded, "fetch_metadata_mismatch");

    // 外部アプリや別ポートからリンクで UI 画面を開くトップレベル遷移だけは通す。
    // 同じ条件でも API への直接遷移や iframe 埋め込みは拒否する。
    let nav_ui = send(
        fx.remote(),
        get(
            "/",
            &[
                base[0],
                base[1],
                ("sec-fetch-site", "cross-site"),
                ("sec-fetch-mode", "navigate"),
                ("sec-fetch-dest", "document"),
            ],
        ),
    )
    .await;
    assert_ne!(nav_ui.status, StatusCode::FORBIDDEN);

    let nav_same_site_ui = send(
        fx.remote(),
        get(
            "/",
            &[
                base[0],
                base[1],
                ("sec-fetch-site", "same-site"),
                ("sec-fetch-mode", "navigate"),
                ("sec-fetch-dest", "document"),
            ],
        ),
    )
    .await;
    assert_ne!(nav_same_site_ui.status, StatusCode::FORBIDDEN);

    let nav_api = send(
        fx.remote(),
        get(
            "/api/health",
            &[
                base[0],
                base[1],
                ("sec-fetch-site", "cross-site"),
                ("sec-fetch-mode", "navigate"),
                ("sec-fetch-dest", "document"),
            ],
        ),
    )
    .await;
    assert_rejected(&nav_api, "fetch_metadata_mismatch");

    let iframe_ui = send(
        fx.remote(),
        get(
            "/",
            &[
                base[0],
                base[1],
                ("sec-fetch-site", "cross-site"),
                ("sec-fetch-mode", "navigate"),
                ("sec-fetch-dest", "iframe"),
            ],
        ),
    )
    .await;
    assert_rejected(&iframe_ui, "fetch_metadata_mismatch");

    // エージェント向けの制御 API は、正しいトークンがあってもこの口には無い。
    let token = fx.token(&fx.coordinator);
    for uri in ["/agent/v1/status", "/agent/v1/notify"] {
        let agent = send(
            fx.remote(),
            request(
                Method::POST,
                uri,
                &[
                    base[0],
                    base[1],
                    ("origin", ORIGIN),
                    ("sec-fetch-site", "same-origin"),
                    ("authorization", &format!("Bearer {token}")),
                    (HEADER_THREAD_ID, &fx.coordinator.thread_id),
                ],
                Some(json!({})),
            ),
        )
        .await;
        assert_eq!(agent.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn a_websocket_upgrade_on_the_remote_port_needs_the_right_origin() {
    let fx = Fixture::new();
    let upgrade = |origin: Option<&str>| {
        let mut headers = vec![
            ("host", REMOTE_HOST),
            ("tailscale-user-login", LOGIN),
            ("connection", "upgrade"),
            ("upgrade", "websocket"),
            ("sec-websocket-version", "13"),
            ("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ];
        if let Some(origin) = origin {
            headers.push(("origin", origin));
        }
        get("/ws", &headers)
    };
    assert_rejected(&send(fx.remote(), upgrade(None)).await, "origin_mismatch");
    assert_rejected(
        &send(fx.remote(), upgrade(Some("https://attacker.example"))).await,
        "origin_mismatch",
    );
}

// ---- エージェント向けの制御 API ----

fn agent(command: &str, thread: &Thread, token: &str, body: Value) -> Request<Body> {
    request(
        Method::POST,
        &format!("/agent/v1/{command}"),
        &[
            ("host", LOCAL_HOST),
            ("authorization", &format!("Bearer {token}")),
            (HEADER_THREAD_ID, &thread.thread_id),
        ],
        Some(body),
    )
}

#[tokio::test]
async fn the_agent_api_requires_a_valid_token_for_the_calling_thread() {
    let fx = Fixture::new();
    let read = json!({ "from_seq": 1, "to_seq": 10 });

    let no_token = send(
        fx.local(),
        request(
            Method::POST,
            "/agent/v1/read",
            &[
                ("host", LOCAL_HOST),
                (HEADER_THREAD_ID, &fx.worker.thread_id),
            ],
            Some(read.clone()),
        ),
    )
    .await;
    assert_eq!(no_token.status, StatusCode::UNAUTHORIZED);

    let unknown = send(
        fx.local(),
        agent("read", &fx.worker, "not-a-token", read.clone()),
    )
    .await;
    assert_eq!(unknown.status, StatusCode::UNAUTHORIZED);

    let expired = fx.state.tokens.issue(
        &fx.worker.thread_id,
        ThreadRole::Worker,
        now_ms() - 10_000,
        1_000,
    );
    let reply = send(
        fx.local(),
        agent("read", &fx.worker, &expired, read.clone()),
    )
    .await;
    assert_eq!(reply.status, StatusCode::UNAUTHORIZED);

    // ほかのスレッドのトークンで、別のスレッドを名乗ることはできない。
    let token = fx.token(&fx.worker);
    let impersonation = send(fx.local(), agent("read", &fx.other, &token, read.clone())).await;
    assert_eq!(impersonation.status, StatusCode::FORBIDDEN);

    let ok = send(fx.local(), agent("read", &fx.worker, &token, read)).await;
    assert_eq!(ok.status, StatusCode::OK, "{:?}", ok.body);

    let unknown_command = send(fx.local(), agent("explode", &fx.worker, &token, json!({}))).await;
    assert_eq!(unknown_command.status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn the_server_enforces_the_role_of_the_token() {
    let fx = Fixture::new();
    let worker = fx.token(&fx.worker);
    let coordinator = fx.token(&fx.coordinator);
    let spawn = json!({ "provider": "codex", "prompt": "やってください" });
    let target = json!({ "thread": fx.worker.thread_id });

    // 作業スレッドは、ほかのスレッドを起動・操作できない。
    for (command, body) in [
        ("notify", json!({"title":"a","body":"b"})),
        ("spawn", spawn.clone()),
        (
            "send",
            json!({ "thread": fx.other.thread_id, "message": "m" }),
        ),
        ("status", json!({})),
        ("wait", target.clone()),
        ("stop", target.clone()),
    ] {
        let reply = send(fx.local(), agent(command, &fx.worker, &worker, body)).await;
        assert_eq!(
            reply.status,
            StatusCode::FORBIDDEN,
            "{command}: {:?}",
            reply.body
        );
    }

    // 統括は権限の検査を通る。知らない項目のある要求は受けない。
    let reply = send(
        fx.local(),
        agent("spawn", &fx.coordinator, &coordinator, spawn),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
    let spawned = reply.body["child_thread_id"].clone();
    let unknown = json!({ "work": "w", "provider": "codex", "prompt": "x" });
    let reply = send(
        fx.local(),
        agent("spawn", &fx.coordinator, &coordinator, unknown),
    )
    .await;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);

    let status = send(
        fx.local(),
        agent("status", &fx.coordinator, &coordinator, json!({})),
    )
    .await;
    assert_eq!(status.status, StatusCode::OK);
    let children = status.body["threads"].as_array().unwrap();
    assert_eq!(children.len(), 2);
    for id in [&json!(fx.worker.thread_id), &spawned] {
        assert!(children.iter().any(|child| &child["thread_id"] == id));
    }

    // 統括でも、自分が起動していないスレッドは操作できない。
    for (command, body) in [
        ("status", json!({ "thread": fx.other.thread_id })),
        ("wait", json!({ "thread": fx.other.thread_id })),
        ("stop", json!({ "thread": fx.other.thread_id })),
        (
            "send",
            json!({ "thread": fx.other.thread_id, "message": "m" }),
        ),
    ] {
        let reply = send(
            fx.local(),
            agent(command, &fx.coordinator, &coordinator, body),
        )
        .await;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "{command}");
    }
    let stop_child = send(
        fx.local(),
        agent("stop", &fx.coordinator, &coordinator, target),
    )
    .await;
    assert_eq!(stop_child.status, StatusCode::OK);
    assert_eq!(stop_child.body["activity"], "stopped");
}

#[tokio::test]
async fn recovery_does_not_offer_a_rewound_reply() {
    let fx = Fixture::new();
    let parent = &fx.coordinator;
    let id = &fx.worker.thread_id;
    let append = |kind: &str, payload_json: Value| {
        fx.state
            .store()
            .append_event(NewThreadEvent {
                thread_id: id.clone(),
                run_id: None,
                kind: kind.into(),
                payload_json,
            })
            .unwrap()
            .seq
    };
    let seq = append(
        event_kind::ASSISTANT_MESSAGE,
        json!({"speaker":"assistant","text":"途中"}),
    );
    append(
        event_kind::ASSISTANT_MESSAGE,
        json!({"speaker":"assistant","text":"完了"}),
    );
    append(event_kind::CONVERSATION_REWOUND, json!({"to_seq":seq}));
    let token = fx.token(parent);
    let reply = send(
        fx.local(),
        agent("wait", parent, &token, json!({"thread":id})),
    )
    .await;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.body["latest_reply"], json!({"seq":seq,"text":"途中"}));
    assert_eq!(reply.body["recovery"]["next"], "inspect_reply");
}

#[tokio::test]
async fn a_new_coordinator_session_recovers_only_its_own_children() {
    use acz_server::handoff::{PacketMode, build_packet};
    let fx = Fixture::new();
    let parent = &fx.coordinator;
    let id = &fx.worker.thread_id;
    let prior = fx.token(parent);
    let stop = send(
        fx.local(),
        agent("stop", parent, &prior, json!({"thread":id})),
    )
    .await;
    assert_eq!(stop.status, StatusCode::OK);
    let current = fx.token(parent);
    for mode in [PacketMode::Full, PacketMode::Delta { since_seq: 0 }] {
        let packet = build_packet(&fx.state, parent, "claude", "codex", mode);
        assert!(packet.text.contains("acz status"));
        assert!(packet.text.contains(id));
        assert!(packet.text.contains(&format!("題 {}", fx.worker.title)));
        assert!(!packet.text.contains(&fx.other.thread_id));
    }
    assert!(
        acz_server::handoff::gather(&fx.state, &fx.other, "codex", "claude")
            .parallel
            .is_empty()
    );
    let status = send(fx.local(), agent("status", parent, &current, json!({}))).await;
    let recovery = &status.body["threads"][0]["recovery"];
    assert_eq!(recovery["next"], "resume_with_send");
    let sent = send(
        fx.local(),
        agent(
            "send",
            parent,
            &current,
            json!({"thread":id,"message":"続行"}),
        ),
    )
    .await;
    assert_eq!(sent.status, StatusCode::OK);
    assert_eq!(sent.body["queued"], 1);
    let status = send(fx.local(), agent("status", parent, &current, json!({}))).await;
    assert_eq!(status.body["threads"][0]["recovery"]["next"], "wait");
    fx.open_question();
    let status = send(fx.local(), agent("status", parent, &current, json!({}))).await;
    assert_eq!(status.body["threads"][0]["recovery"]["next"], "await_human");
}

#[tokio::test]
async fn ask_and_read_work_for_the_calling_thread() {
    let fx = Fixture::new();
    let token = fx.token(&fx.worker);
    fx.state
        .store()
        .append_event(NewThreadEvent {
            thread_id: fx.worker.thread_id.clone(),
            run_id: None,
            kind: event_kind::USER_MESSAGE.into(),
            payload_json: json!({ "text": "はじめに" }),
        })
        .unwrap();

    let bad = send(
        fx.local(),
        agent("ask", &fx.worker, &token, json!({ "title": "方針の確認" })),
    )
    .await;
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    let ask = json!({ "title": "方針の確認", "questions": [{ "question": "A か B か" }] });
    let reply = send(fx.local(), agent("ask", &fx.worker, &token, ask)).await;
    assert_eq!(reply.status, StatusCode::OK);
    let approvals = send(fx.local(), get("/api/approvals", &[("host", LOCAL_HOST)])).await;
    let open = approvals.body["approvals"].as_array().unwrap().clone();
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["item_id"], reply.body["item_id"]);
    assert_eq!(open[0]["kind"], "question");
    assert_eq!(open[0]["payload_json"]["title"], "方針の確認");

    let read = send(
        fx.local(),
        agent(
            "read",
            &fx.worker,
            &token,
            json!({ "from_seq": 1, "to_seq": 100 }),
        ),
    )
    .await;
    let kinds: Vec<&str> = read.body["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["user_message", "approval_opened"]);
}

// ---- 実際に待ち受けての疎通 ----

async fn next_json<S>(socket: &mut S) -> Value
where
    S: StreamExt<Item = Result<tungstenite::Message, tungstenite::Error>> + Unpin,
{
    let message = tokio::time::timeout(std::time::Duration::from_secs(5), socket.next())
        .await
        .expect("時間内に届く")
        .expect("接続が続いている")
        .unwrap();
    serde_json::from_str(message.to_text().unwrap()).unwrap()
}

#[tokio::test]
async fn without_a_remote_section_only_the_local_port_is_opened() {
    let fx = Fixture::new();
    let config = ServerConfig {
        local_port: 0,
        ..ServerConfig::default()
    };
    let running = start(&config, fx.state.clone()).await.unwrap();
    assert!(running.local_addr.ip().is_loopback());
    assert!(running.remote_addr.is_none());
    assert_eq!(running.tasks.len(), 1);
}

#[tokio::test]
async fn websocket_subscribers_receive_hello_and_events_on_both_ports() {
    let fx = Fixture::new();
    let item = fx.open_question();
    let config = ServerConfig {
        local_port: 0,
        remote: Some(remote_config()),
        ..ServerConfig::default()
    };
    let running = start(&config, fx.state.clone()).await.unwrap();
    let remote_addr = running
        .remote_addr
        .expect("remote があれば 2 つ目の口が開く");
    assert!(remote_addr.ip().is_loopback());
    assert_ne!(remote_addr.port(), running.local_addr.port());

    // ローカル口。
    let (mut local, _) =
        tokio_tungstenite::connect_async(format!("ws://{}/ws", running.local_addr))
            .await
            .unwrap();
    let hello = next_json(&mut local).await;
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["caller"]["via"], "local");

    // Tailscale 口。Tailscale Serve が付けるヘッダと、ブラウザが付ける Origin をまねる。
    let remote_request = |login: Option<&str>| {
        let mut request = format!("ws://{remote_addr}/ws")
            .into_client_request()
            .unwrap();
        let headers = request.headers_mut();
        headers.insert("host", REMOTE_HOST.parse().unwrap());
        headers.insert("origin", ORIGIN.parse().unwrap());
        if let Some(login) = login {
            headers.insert("tailscale-user-login", login.parse().unwrap());
        }
        request
    };
    let (mut remote, _) = tokio_tungstenite::connect_async(remote_request(Some(LOGIN)))
        .await
        .unwrap();
    let hello = next_json(&mut remote).await;
    assert_eq!(hello["caller"]["login"], LOGIN);

    for login in [None, Some("stranger@example.com")] {
        match tokio_tungstenite::connect_async(remote_request(login)).await {
            Err(tungstenite::Error::Http(response)) => {
                assert_eq!(response.status(), StatusCode::FORBIDDEN);
            }
            other => panic!("許可していない接続は 403 になるはず: {other:?}"),
        }
    }

    // ローカル口に Tailscale のヘッダ付きでつなぐと拒否される。
    let mut misrouted = format!("ws://{}/ws", running.local_addr)
        .into_client_request()
        .unwrap();
    misrouted
        .headers_mut()
        .insert("tailscale-user-login", LOGIN.parse().unwrap());
    assert!(matches!(
        tokio_tungstenite::connect_async(misrouted).await,
        Err(tungstenite::Error::Http(response)) if response.status() == StatusCode::FORBIDDEN
    ));

    // 回答が確定すると、どちらの口の購読者にも知らせが届く。
    let answer = request(
        Method::POST,
        &format!("/api/approvals/{item}/respond"),
        &[("host", LOCAL_HOST)],
        Some(json!({ "version": 1, "resolution": { "choice": "A" } })),
    );
    assert_eq!(send(fx.local(), answer).await.status, StatusCode::OK);
    for socket in [&mut local, &mut remote] {
        // 回答の記録など、ほかの知らせも流れる。確定の知らせが来るまで読む。
        let mut event = next_json(socket).await;
        while event["type"] != "approval.resolved" {
            event = next_json(socket).await;
        }
        assert_eq!(event["item_id"], item);
    }
}

#[tokio::test]
async fn notifications_on_both_ports_and_websocket_events() {
    let fx = Fixture::new();
    let mut events = fx.state.subscribe();
    let token = fx.token(&fx.coordinator);
    let notify = |body| send(fx.local(), agent("notify", &fx.coordinator, &token, body));
    for bad in [
        json!({"title":" ","body":"a"}),
        json!({"title":"あ".repeat(67),"body":"b"}),
        json!({"title":"a","body":"b".repeat(16385)}),
        json!({"title":"a","body":"b","level":"bad"}),
    ] {
        assert_eq!(notify(bad).await.status, StatusCode::BAD_REQUEST);
    }
    let created = notify(json!({"title":" a ","body":" b "})).await;
    assert_eq!(created.status, StatusCode::OK);
    let id = created.body["notification_id"].as_str().unwrap();
    let mut next = || serde_json::to_value(events.try_recv().unwrap()).unwrap();

    assert_eq!(
        next(),
        json!({"type":"notification.created","notification_id":id,"level":"info","thread_id":fx.coordinator.thread_id})
    );
    let remote = [
        ("host", REMOTE_HOST),
        ("tailscale-user-login", LOGIN),
        ("origin", ORIGIN),
        ("sec-fetch-site", "same-origin"),
    ];
    let local = [("host", LOCAL_HOST)];
    let list = send(
        fx.remote(),
        get("/api/notifications?unread_only=true&limit=0", &remote),
    )
    .await;
    assert_eq!(list.body["unread_count"], 1);
    let mut n = list.body["notifications"][0].clone();
    assert_eq!(
        n,
        json!({"notification_id":id,"thread_id":fx.coordinator.thread_id,"thread_title":fx.coordinator.title,"title":"a","body":"b","level":"info","created_at":created.body["created_at"],"read_at":null})
    );
    let read = send(
        fx.local(),
        request(
            Method::POST,
            &format!("/api/notifications/{id}/read"),
            &local,
            None,
        ),
    )
    .await;
    assert!(
        read.body["notification"]["read_at"].is_i64(),
        "{:?}",
        read.body
    );
    n["read_at"] = read.body["notification"]["read_at"].clone();
    assert_eq!(read.body, json!({"notification":n,"unread_count":0}));
    assert_eq!(
        next(),
        json!({"type":"notification.read","notification_id":id})
    );
    assert_eq!(
        send(
            fx.local(),
            request(
                Method::POST,
                "/api/notifications/missing/read",
                &local,
                Some(json!({}))
            )
        )
        .await
        .status,
        StatusCode::NOT_FOUND
    );
    notify(json!({"title":"c","body":"d","level":"warn"})).await;
    assert_eq!(next()["level"], "warn");
    let all = send(
        fx.remote(),
        request(
            Method::POST,
            "/api/notifications/read-all",
            &remote,
            Some(json!({})),
        ),
    )
    .await;
    assert_eq!(all.body, json!({"updated":1,"unread_count":0}));
    assert_eq!(
        next(),
        json!({"type":"notification.read","notification_id":null})
    );
}

#[tokio::test]
async fn questions_skip_free_or_archived_parents_and_non_workers() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fixture.db");
    let fx = Fixture::with_store(Store::open(&path).unwrap());
    let db = rusqlite::Connection::open(&path).unwrap();
    for (parent, role, status) in [
        (&fx.other, "worker", "active"),
        (&fx.coordinator, "coordinator", "active"),
        (&fx.coordinator, "worker", "archived"),
    ] {
        db.execute(
            "UPDATE threads SET status=? WHERE thread_id=?",
            [status, &parent.thread_id],
        )
        .unwrap();
        db.execute(
            "UPDATE threads SET role=?,parent_thread_id=? WHERE thread_id=?",
            [role, &parent.thread_id, &fx.worker.thread_id],
        )
        .unwrap();
        let child = fx.state.store().get_thread(&fx.worker.thread_id).unwrap();
        let reply = send(
            fx.local(),
            agent(
                "ask",
                &child,
                &fx.token(&child),
                json!({"title":"題","questions":[{"question":"?"}]}),
            ),
        )
        .await;
        assert_eq!(reply.status, StatusCode::OK, "{:?}", reply.body);
        assert!(
            fx.state
                .store()
                .read_events_after(&parent.thread_id, 0, 20)
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn lifecycle_on_both_ports() {
    for remote in [false, true] {
        let fx = Fixture::new();
        let mut events = fx.state.subscribe();
        let id = &fx.worker.thread_id;
        let base = format!("/api/threads/{id}");
        let project = format!("/api/projects/{}", fx.worker.project_id);
        let call = |method, path: &str, body| {
            let headers = if remote {
                vec![
                    ("host", REMOTE_HOST),
                    ("tailscale-user-login", LOGIN),
                    ("origin", ORIGIN),
                    ("sec-fetch-site", "same-origin"),
                ]
            } else {
                vec![("host", LOCAL_HOST)]
            };
            send(
                if remote { fx.remote() } else { fx.local() },
                request(method, path, &headers, body),
            )
        };
        let question = fx.open_question();
        let tool = fx
            .state
            .store()
            .create_approval(NewApprovalItem {
                thread_id: id.clone(),
                run_id: None,
                kind: ApprovalKind::ToolPermission,
                payload_json: json!({}),
            })
            .unwrap();
        for (op, status) in [
            ("archive", "archived"),
            ("archive", "archived"),
            ("unarchive", "idle"),
            ("unarchive", "idle"),
        ] {
            let r = call(Method::POST, &format!("{base}/{op}"), None).await;
            assert_eq!(r.status, StatusCode::OK, "{}", r.body);
            assert_eq!(r.body["thread"]["status"], status);
        }
        for item in [&question, &tool.item_id] {
            assert_eq!(
                fx.state.store().get_approval(item).unwrap().state,
                acz_core_domain::ApprovalState::Cancelled
            );
        }
        let deleted = call(Method::DELETE, &base, None).await;
        assert_eq!(deleted.status, StatusCode::OK);
        assert_eq!(deleted.body, json!({"deleted":true,"thread_id":id}));
        for (method, suffix, body) in [
            (Method::POST, "/archive", None),
            (Method::POST, "/unarchive", None),
            (Method::DELETE, "", None),
            (Method::GET, "/events", None),
            (Method::POST, "/messages", Some(json!({"text":"sample"}))),
            (Method::PATCH, "", Some(json!({"title":"sample"}))),
            (Method::POST, "/attachments", None),
        ] {
            let r = call(method, &format!("{base}{suffix}"), body).await;
            assert_eq!(r.status, StatusCode::NOT_FOUND, "{suffix} {}", r.body);
        }
        let r = call(Method::DELETE, &project, None).await;
        assert_eq!(r.status, StatusCode::OK);
        assert_eq!(
            r.body,
            json!({"deleted":true,"project_id":fx.worker.project_id,"archived_threads":2})
        );
        assert_eq!(
            call(Method::DELETE, &project, None).await.status,
            StatusCode::NOT_FOUND
        );
        let r = call(Method::GET, "/api/threads", None).await;
        let list = r.body["threads"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        assert!(
            list.iter()
                .all(|v| v["thread_id"] != *id && v["status"] == "archived")
        );
        let mut received = vec![];
        while let Ok(event) = events.try_recv() {
            received.push(serde_json::to_value(event).unwrap());
        }
        for item in [&question, &tool.item_id] {
            assert!(received.contains(&json!({"type":"approval.resolved","thread_id":id,"item_id":item,"state":"cancelled"})));
        }
        for archived in [true, false] {
            assert!(
                received.contains(
                    &json!({"type":"thread.archived","thread_id":id,"archived":archived})
                )
            );
        }
        assert!(received.contains(&json!({"type":"thread.deleted","thread_id":id})));
        assert!(received.contains(&json!({"type":"project.deleted","project_id":fx.worker.project_id,"archived_threads":2})));
    }
}

#[tokio::test]
async fn deleted_worker_is_absent_from_agent_commands() {
    let fx = Fixture::new();
    let sibling = fx
        .state
        .store()
        .create_thread(NewThread {
            project_id: fx.worker.project_id.clone(),
            parent_thread_id: fx.worker.parent_thread_id.clone(),
            role: fx.worker.role,
            title: "peer".into(),
            cwd: "repo".into(),
        })
        .unwrap();
    let peers = || {
        send(
            fx.local(),
            get(
                "/agent/v1/peers",
                &[
                    ("host", LOCAL_HOST),
                    ("authorization", &format!("Bearer {}", fx.token(&sibling))),
                    (HEADER_THREAD_ID, &sibling.thread_id),
                ],
            ),
        )
    };
    assert_eq!(peers().await.body["peers"].as_array().unwrap().len(), 1);
    let id = &fx.worker.thread_id;
    fx.state.store().delete_thread(id, "test").unwrap();
    assert_eq!(peers().await.body["peers"], json!([]));
    let parent = &fx.coordinator;
    let status = send(
        fx.local(),
        agent("status", parent, &fx.token(parent), json!({})),
    )
    .await;
    let children = status.body["threads"].as_array().unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0]["thread_id"], sibling.thread_id);
    for req in [
        agent("stop", parent, &fx.token(parent), json!({"thread":id})),
        agent(
            "read",
            &fx.worker,
            &fx.token(&fx.worker),
            json!({"from_seq":1,"to_seq":10}),
        ),
    ] {
        assert_eq!(send(fx.local(), req).await.status, StatusCode::NOT_FOUND);
    }
}

#[tokio::test]
async fn failed_archive_does_not_publish_or_commit_cancellations() {
    let fx = Fixture::new();
    let id = &fx.worker.thread_id;
    let item = fx
        .state
        .store()
        .create_approval(NewApprovalItem {
            thread_id: id.clone(),
            run_id: None,
            kind: ApprovalKind::ToolPermission,
            payload_json: json!({}),
        })
        .unwrap();
    let question = fx.open_question();
    let mut events = fx.state.subscribe();
    fx.state
        .store()
        .raw_connection()
        .execute_batch(
            "CREATE TEMP TRIGGER fail BEFORE UPDATE OF status ON threads
  BEGIN SELECT RAISE(ABORT,'test'); END;",
        )
        .unwrap();
    let reply = send(
        fx.local(),
        request(
            Method::POST,
            &format!("/api/threads/{id}/archive"),
            &[("host", LOCAL_HOST)],
            None,
        ),
    )
    .await;
    assert!(reply.status.is_server_error());
    for key in [item.item_id, question] {
        assert_eq!(
            fx.state.store().get_approval(&key).unwrap().state,
            acz_core_domain::ApprovalState::Open
        );
    }
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn remote_rate_limit_policy_uses_the_ui_contract() {
    let fx = Fixture::new();
    let response = send(
        fx.remote(),
        request(
            Method::PATCH,
            &format!("/api/threads/{}/rate-limit-policy", fx.worker.thread_id),
            &[
                ("host", REMOTE_HOST),
                ("tailscale-user-login", LOGIN),
                ("origin", ORIGIN),
                ("sec-fetch-site", "same-origin"),
            ],
            Some(json!({"rate_limit_action":"auto_resume"})),
        ),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body["thread"]["rate_limit_action"], "auto_resume");
}

#[tokio::test]
async fn child_status_preserves_the_resume_speaker_without_claiming_a_reply() {
    let fx = Fixture::new();
    let parent = &fx.coordinator;
    let id = &fx.worker.thread_id;
    {
        let mut db = fx.state.store();
        db.set_resume_policy(id, "auto_resume", None).unwrap();
        let generation = db.resume_policy(id).unwrap().generation;
        db.schedule_resume(id, generation, "agy", 42, false, None)
            .unwrap();
        let scheduled = db.due_resumes(42).unwrap().remove(0);
        db.consume_resume(&scheduled, 42, None).unwrap();
    }
    let response = send(
        fx.local(),
        agent("wait", parent, &fx.token(parent), json!({"thread":id})),
    )
    .await;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(response.body["latest_message"]["speaker"], "auto_resume");
    assert_eq!(response.body["latest_reply"], Value::Null);
}
