//! 兄弟のスレッドの直接の会話、画像の添付、ACP のモデルと努力度の指定、利用枠の収集の試験。
//! プロバイダは偽の stdio CLI で、本物のプロバイダも、外部のサービスも呼ばない。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use acz_cli::HEADER_THREAD_ID;
use acz_core_domain::handoff::AttachmentKind;
use acz_core_domain::{
    NewProject, NewThread, NewThreadEvent, Thread, ThreadEvent, ThreadRole, event_kind,
};
use acz_provider_acp::{AcpAdapter, AcpLaunchConfig};
use acz_provider_claude::{ClaudeAdapter, ClaudeConfig};
use acz_provider_codex::{CodexAdapter, CodexConfig};
use acz_provider_traits::encode_base64;
use acz_server::agent_api::issue_token_for;
use acz_server::attachments::{HEADER_FILENAME, MAX_BYTES};
use acz_server::handoff::{PacketMode, build_packet, gather};
use acz_server::{
    AppState, ProviderRegistry, RemoteConfig, ServerEvent, local_router, remote_router,
    spawn_driver, spawn_quota_scheduler,
};
use acz_storage::Store;
use axum::Router;
use axum::body::Body;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio::sync::broadcast::Receiver;
use tower::ServiceExt;

const PROVIDERS: [&str; 3] = ["claude", "codex", "agy"];
const HOST: &str = "127.0.0.1:4420";
const REMOTE_HOST: &str = "machine.example.test:8443";
const LOGIN: &str = "owner@example.com";
/// 偽の CLI が返す、利用枠が戻る時刻（ミリ秒）。
const RESETS_AT_MS: i64 = 1_800_000_000_000;

fn png() -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
    bytes.extend_from_slice(&[0, 1, 2, 3, 250, 251, 252, 253, 254, 255]);
    bytes
}

fn registry(names: &[&str]) -> ProviderRegistry {
    let mut registry = ProviderRegistry::default();
    for name in names {
        match *name {
            "claude" => registry.register(
                "claude",
                Arc::new(ClaudeAdapter::new(ClaudeConfig {
                    program: acz_fake_provider::binary("fake-claude"),
                    model: None,
                    effort: None,
                })),
                None,
                None,
            ),
            "codex" => registry.register(
                "codex",
                Arc::new(CodexAdapter::new(CodexConfig {
                    program: Some(acz_fake_provider::binary("fake-codex")),
                    model: None,
                    effort: None,
                })),
                None,
                None,
            ),
            _ => registry.register(
                "agy",
                Arc::new(AcpAdapter::new(AcpLaunchConfig {
                    provider_id: "agy".into(),
                    program: acz_fake_provider::binary("fake-acp"),
                    args: Vec::new(),
                    usage_args: Some(vec!["usage".into(), "--json".into()]),
                })),
                None,
                None,
            ),
        }
    }
    registry
}

struct Reply {
    status: StatusCode,
    headers: HeaderMap,
    bytes: Vec<u8>,
}

impl Reply {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.bytes).unwrap_or(Value::Null)
    }
}

async fn send(router: Router, request: Request<Body>) -> Reply {
    let response = router.oneshot(request).await.unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response
        .into_body()
        .collect()
        .await
        .unwrap()
        .to_bytes()
        .to_vec();
    Reply {
        status,
        headers,
        bytes,
    }
}

struct Fx {
    dir: tempfile::TempDir,
    state: AppState,
    events: Receiver<ServerEvent>,
}

impl Fx {
    fn new(providers: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let state = AppState::new(Store::open_in_memory().unwrap())
            .with_providers(registry(providers))
            .with_attachments_dir(dir.path().join("data").join("attachments"));
        state.local_url.set(format!("http://{HOST}")).unwrap();
        let events = state.subscribe();
        spawn_driver(state.clone());
        Self { dir, state, events }
    }

    fn project(&self, name: &str) -> String {
        self.state
            .store()
            .create_project(NewProject {
                name: name.into(),
                root_path: self.dir.path().join(name).to_string_lossy().into_owned(),
                config_json: json!({}),
            })
            .unwrap()
            .project_id
    }

    /// スレッドを作る。作業フォルダは、スレッドごとに別にする。
    fn thread(
        &self,
        project_id: &str,
        role: ThreadRole,
        parent: Option<&Thread>,
        title: &str,
    ) -> Thread {
        let cwd = self.dir.path().join(format!("cwd-{title}"));
        std::fs::create_dir_all(&cwd).unwrap();
        self.state
            .store()
            .create_thread(NewThread {
                project_id: project_id.into(),
                parent_thread_id: parent.map(|p| p.thread_id.clone()),
                role,
                title: title.into(),
                cwd: cwd.to_string_lossy().into_owned(),
            })
            .unwrap()
    }

    fn select(&self, thread: &Thread, provider: &str, model: Option<&str>, effort: Option<&str>) {
        self.state
            .store()
            .append_event(NewThreadEvent {
                thread_id: thread.thread_id.clone(),
                run_id: None,
                kind: event_kind::PROVIDER_SELECTED.into(),
                payload_json: json!({ "provider": provider, "model": model, "effort": effort }),
            })
            .unwrap();
    }

    /// プロバイダを選んだ、フリーのスレッドを 1 つ作る。
    fn solo(&self, provider: &str) -> Thread {
        let project = self.project(&format!("p-{provider}"));
        let thread = self.thread(&project, ThreadRole::Free, None, provider);
        self.select(&thread, provider, None, None);
        thread
    }

    fn local(&self) -> Router {
        local_router(self.state.clone(), None)
    }

    fn remote(&self) -> Router {
        remote_router(
            self.state.clone(),
            RemoteConfig {
                port: 0,
                origin: format!("https://{REMOTE_HOST}"),
                allowed_logins: vec![LOGIN.into()],
            },
            None,
        )
    }

    async fn get(&self, uri: &str) -> Reply {
        let request = Request::builder()
            .uri(uri)
            .header("host", HOST)
            .body(Body::empty())
            .unwrap();
        send(self.local(), request).await
    }

    async fn post(&self, uri: &str, body: Value) -> Reply {
        let request = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header("host", HOST)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        send(self.local(), request).await
    }

    /// エージェント向けの制御 API を、スレッドのトークンで呼ぶ。
    async fn agent(&self, thread: &Thread, method: Method, command: &str, body: Value) -> Reply {
        let token = issue_token_for(&self.state, thread, 60_000);
        let request = Request::builder()
            .method(method)
            .uri(format!("/agent/v1/{command}"))
            .header("host", HOST)
            .header("authorization", format!("Bearer {token}"))
            .header(HEADER_THREAD_ID, &thread.thread_id)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        send(self.local(), request).await
    }

    async fn upload(&self, thread: &Thread, mime: &str, bytes: Vec<u8>) -> Reply {
        self.upload_named(
            thread,
            if mime == "image/jpeg" {
                "a.jpeg"
            } else {
                "%E5%9B%B3.png"
            },
            mime,
            bytes,
        )
        .await
    }
    async fn upload_named(&self, thread: &Thread, name: &str, mime: &str, bytes: Vec<u8>) -> Reply {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/threads/{}/attachments", thread.thread_id))
            .header("host", HOST)
            .header("content-type", mime)
            .header(HEADER_FILENAME, name)
            .body(Body::from(bytes))
            .unwrap();
        send(self.local(), request).await
    }

    fn history(&self, thread: &Thread) -> Vec<ThreadEvent> {
        self.state
            .store()
            .read_events(&thread.thread_id, 1, i64::MAX, 500)
            .unwrap()
    }

    fn cwd(&self, thread: &Thread) -> PathBuf {
        PathBuf::from(&thread.cwd)
    }

    fn fake_file(&self, thread: &Thread, name: &str) -> Option<String> {
        std::fs::read_to_string(self.cwd(thread).join(name)).ok()
    }

    async fn wait_until(&self, what: &str, condition: impl Fn(&Self) -> bool) {
        for _ in 0..800 {
            if condition(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("時間内に成り立たなかった: {what}");
    }

    /// プロバイダの返事が記録され、処理中のターンも処理待ちも無くなるまで待つ。
    async fn settle(&self, thread: &Thread) {
        self.wait_until("ターンの終わり", |fx| {
            fx.state.runtimes.snapshot(&thread.thread_id).is_quiescent()
                && fx
                    .history(thread)
                    .iter()
                    .any(|e| e.kind == event_kind::ASSISTANT_MESSAGE)
        })
        .await;
    }

    fn view(&self, thread: &Thread) -> Value {
        acz_server::threads::thread_view(&self.state, thread)
    }

    fn drain(&mut self) -> Vec<ServerEvent> {
        let mut events = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            events.push(event);
        }
        events
    }

    /// `/api/quota` の、あるプロバイダの分。
    async fn quota_of(&self, provider: &str) -> Value {
        let body = self.get("/api/quota").await.json();
        body["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["provider"] == provider)
            .cloned()
            .unwrap_or(Value::Null)
    }
}

fn window<'a>(snapshot: &'a Value, label: &str) -> &'a Value {
    snapshot["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find(|window| window["label"] == label)
        .unwrap_or_else(|| panic!("{label} の枠が無い: {snapshot}"))
}

// ---- 兄弟のスレッドの直接の会話 ----

#[tokio::test]
async fn siblings_and_workspace_threads_can_talk_directly_and_others_cannot() {
    let mut fx = Fx::new(&["claude"]);
    let alpha = fx.project("alpha");
    let beta = fx.project("beta");
    let plain = fx.project("plain");

    let coordinator = fx.thread(&alpha, ThreadRole::Coordinator, None, "統括");
    let first = fx.thread(&alpha, ThreadRole::Worker, Some(&coordinator), "作業1");
    let second = fx.thread(&alpha, ThreadRole::Worker, Some(&coordinator), "作業2");
    let free = fx.thread(&alpha, ThreadRole::Free, None, "フリー");
    let other_coordinator = fx.thread(&beta, ThreadRole::Coordinator, None, "別の統括");
    let stranger = fx.thread(
        &beta,
        ThreadRole::Worker,
        Some(&other_coordinator),
        "無関係",
    );
    // 親が同じでも作業フォルダが違う兄弟と、親の無い作業スレッド。
    let cousin = fx.thread(
        &plain,
        ThreadRole::Worker,
        Some(&coordinator),
        "別フォルダの兄弟",
    );
    let loner = fx.thread(&plain, ThreadRole::Worker, None, "ひとり");
    fx.select(&second, "claude", None, None);

    // ワーカーの一覧には兄弟ワーカーだけが出る。
    let peers = fx.agent(&first, Method::GET, "peers", json!({})).await;
    assert_eq!(peers.status, StatusCode::OK, "{}", peers.json());
    let listed = peers.json()["peers"].as_array().unwrap().clone();
    let relation = |thread: &Thread| {
        listed
            .iter()
            .find(|peer| peer["thread_id"] == thread.thread_id.as_str())
            .map(|peer| peer["relation"].as_str().unwrap().to_string())
    };
    assert_eq!(relation(&second).as_deref(), Some("sibling"));
    assert_eq!(relation(&cousin).as_deref(), Some("sibling"));
    assert_eq!(relation(&coordinator), None);
    for absent in [&first, &free, &stranger, &other_coordinator, &loner] {
        assert_eq!(relation(absent), None, "{}", absent.title);
    }
    let entry = listed
        .iter()
        .find(|peer| peer["thread_id"] == second.thread_id.as_str())
        .unwrap();
    assert_eq!(entry["title"], "作業2");
    assert_eq!(entry["role"], "worker");
    assert_eq!(entry["provider"], "claude");

    // 兄弟へ送ると、相手の記録に話者の印つきで残り、処理待ちに積まれて、画面へ知らされる。
    fx.drain();
    let body = json!({ "thread": second.thread_id, "message": "型の定義を共有します" });
    let sent = fx.agent(&first, Method::POST, "message", body).await;
    assert_eq!(sent.status, StatusCode::OK, "{}", sent.json());
    let seq = sent.json()["seq"].as_i64().unwrap();
    let received = fx
        .history(&second)
        .into_iter()
        .find(|event| event.seq == seq)
        .unwrap();
    assert_eq!(received.kind, event_kind::USER_MESSAGE);
    assert_eq!(received.payload_json["speaker"], "peer:作業1");
    assert_eq!(received.payload_json["text"], "型の定義を共有します");
    assert_eq!(
        received.payload_json["from_thread_id"],
        first.thread_id.as_str()
    );
    assert!(fx.drain().iter().any(|event| matches!(event,
        ServerEvent::ThreadEvent { thread_id, seq: s, kind }
            if *thread_id == second.thread_id && *s == seq && kind == event_kind::USER_MESSAGE)));

    // 相手のプロバイダには、誰からのものかと、返事の送り先を添えて渡る。
    fx.settle(&second).await;
    let prompts = fx.fake_file(&second, "acz-fake-prompts.jsonl").unwrap();
    assert!(prompts.contains("スレッド「作業1」"), "{prompts}");
    assert!(prompts.contains(&first.thread_id), "{prompts}");
    assert!(prompts.contains("型の定義を共有します"), "{prompts}");

    for (from, to) in [(&first, &coordinator), (&coordinator, &first)] {
        let body = json!({"thread":to.thread_id,"message":"割り込み"});
        assert_eq!(
            fx.agent(from, Method::POST, "message", body).await.status,
            StatusCode::FORBIDDEN
        );
    }
    let local = fx.thread(&alpha, ThreadRole::Coordinator, None, "同じ場所");
    // 作業フォルダも親も違う統括には送れない。
    let remote = fx.thread(
        &fx.project("alpha-other"),
        ThreadRole::Coordinator,
        None,
        "別の場所",
    );
    let peers = fx
        .agent(&coordinator, Method::GET, "peers", json!({}))
        .await
        .json();
    let listed = peers["peers"].as_array().unwrap();
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0]["thread_id"], local.thread_id.as_str());
    assert_eq!(listed[0]["relation"], "workspace");
    for (target, expected) in [(&local, StatusCode::OK), (&remote, StatusCode::FORBIDDEN)] {
        let body = json!({"thread":target.thread_id,"message":"連絡"});
        assert_eq!(
            fx.agent(&coordinator, Method::POST, "message", body)
                .await
                .status,
            expected
        );
    }

    // 無関係なプロジェクトのスレッド、フリーのスレッド、自分自身へは送れない。
    for target in [&stranger, &other_coordinator, &free, &loner, &first] {
        let body = json!({ "thread": target.thread_id, "message": "届かないはず" });
        let refused = fx.agent(&first, Method::POST, "message", body).await;
        assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", target.title);
        assert!(
            fx.history(target)
                .iter()
                .all(|event| event.payload_json["text"] != "届かないはず")
        );
    }
    let body = json!({ "thread": first.thread_id, "message": "届かないはず" });
    let from_stranger = fx.agent(&stranger, Method::POST, "message", body).await;
    assert_eq!(from_stranger.status, StatusCode::FORBIDDEN);

    // フリーのスレッドは、一覧も送信も使えない。
    let free_peers = fx.agent(&free, Method::GET, "peers", json!({})).await;
    assert_eq!(free_peers.status, StatusCode::FORBIDDEN);
    let body = json!({ "thread": first.thread_id, "message": "届かないはず" });
    let from_free = fx.agent(&free, Method::POST, "message", body).await;
    assert_eq!(from_free.status, StatusCode::FORBIDDEN);
    assert!(
        fx.history(&first)
            .iter()
            .all(|event| event.payload_json["text"] != "届かないはず")
    );

    // 無いスレッドと、合わないメソッド。
    let body = json!({ "thread": "no-such-thread", "message": "x" });
    let missing = fx.agent(&first, Method::POST, "message", body).await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    let wrong = fx.agent(&first, Method::POST, "peers", json!({})).await;
    assert_eq!(wrong.status, StatusCode::METHOD_NOT_ALLOWED);
    let wrong = fx.agent(&first, Method::GET, "message", json!({})).await;
    assert_eq!(wrong.status, StatusCode::METHOD_NOT_ALLOWED);
}

// ---- 画像の添付 ----

#[tokio::test]
async fn images_are_checked_stored_outside_the_db_and_served_on_both_ports() {
    let fx = Fx::new(&[]);
    let project = fx.project("p");
    let thread = fx.thread(&project, ThreadRole::Free, None, "t");
    let other = fx.thread(&project, ThreadRole::Free, None, "other");

    let uploaded = fx.upload(&thread, "image/png", png()).await;
    assert_eq!(uploaded.status, StatusCode::CREATED, "{}", uploaded.json());
    let meta = uploaded.json()["attachment"].clone();
    let id = meta["id"].as_str().unwrap().to_string();
    assert_eq!(meta["mime"], "image/png");
    assert_eq!(meta["filename"], "図.png");
    assert_eq!(meta["bytes"], png().len());

    // 中身はデータ領域のファイルに、記録には ID・種類・ファイル名・大きさだけが残る。
    let stored = fx
        .dir
        .path()
        .join("data")
        .join("attachments")
        .join(&thread.thread_id)
        .join(format!("{id}.png"));
    assert_eq!(std::fs::read(&stored).unwrap(), png());
    let record = fx
        .history(&thread)
        .into_iter()
        .find(|event| event.kind == event_kind::ATTACHMENT_UPLOADED)
        .unwrap();
    assert_eq!(record.payload_json, meta);
    let mut keys: Vec<&str> = meta
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    assert_eq!(keys, ["bytes", "filename", "id", "mime"]);

    // 画像でない種類、中身と合わない種類、画像でない中身、大きすぎるものは断る。
    let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0, 1, 2];
    for (mime, bytes, status) in [
        ("text/html", png(), StatusCode::UNSUPPORTED_MEDIA_TYPE),
        ("image/svg+xml", png(), StatusCode::UNSUPPORTED_MEDIA_TYPE),
        (
            "image/png",
            jpeg.clone(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        (
            "image/png",
            b"<html><script>alert(1)</script></html>".to_vec(),
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
        ),
        ("image/png", Vec::new(), StatusCode::BAD_REQUEST),
    ] {
        let refused = fx.upload(&thread, mime, bytes).await;
        assert_eq!(refused.status, status, "{mime}: {}", refused.json());
    }
    let mut huge = png();
    huge.resize(MAX_BYTES + 1, 0);
    let too_large = fx.upload(&thread, "image/png", huge).await;
    assert_eq!(too_large.status, StatusCode::PAYLOAD_TOO_LARGE);
    assert_eq!(too_large.json()["error"], "attachment_too_large");
    let mut limit = png();
    limit.resize(MAX_BYTES, 0);
    let at_limit = fx.upload(&thread, "image/png", limit).await;
    assert_eq!(at_limit.status, StatusCode::CREATED);
    let ok = fx.upload(&thread, "image/jpeg", jpeg).await;
    assert_eq!(ok.status, StatusCode::CREATED);
    assert_eq!(ok.json()["attachment"]["mime"], "image/jpeg");

    // ローカル口からの配信。種類は保存したときのものだけを名乗り、推測させない。
    let served = fx.get(&format!("/api/attachments/{id}")).await;
    assert_eq!(served.status, StatusCode::OK);
    assert_eq!(served.headers["content-type"], "image/png");
    assert_eq!(served.headers["x-content-type-options"], "nosniff");
    assert!(!served.headers.contains_key("content-disposition"));
    assert_eq!(served.bytes, png());

    // Tailscale 口からは、許可した利用者だけが読める。
    let remote_get = |headers: Vec<(&'static str, &'static str)>| {
        let mut request = Request::builder().uri(format!("/api/attachments/{id}"));
        for (name, value) in headers {
            request = request.header(name, value);
        }
        send(fx.remote(), request.body(Body::empty()).unwrap())
    };
    let allowed = remote_get(vec![("host", REMOTE_HOST), ("tailscale-user-login", LOGIN)]).await;
    assert_eq!(allowed.status, StatusCode::OK);
    assert_eq!(allowed.headers["content-type"], "image/png");
    assert_eq!(allowed.headers["x-content-type-options"], "nosniff");
    assert_eq!(allowed.bytes, png());
    let anonymous = remote_get(vec![("host", REMOTE_HOST)]).await;
    assert_eq!(anonymous.status, StatusCode::FORBIDDEN);
    assert_eq!(
        anonymous.headers["content-security-policy"],
        "default-src 'none'; sandbox"
    );
    let stranger = remote_get(vec![
        ("host", REMOTE_HOST),
        ("tailscale-user-login", "stranger@example.com"),
    ])
    .await;
    assert_eq!(stranger.status, StatusCode::FORBIDDEN);

    // 無い添付と、形の正しくない ID。
    let missing = fx
        .get("/api/attachments/00000000000000000000000000000000")
        .await;
    assert_eq!(missing.status, StatusCode::NOT_FOUND);
    let malformed = fx.get("/api/attachments/..%2Fsecret").await;
    assert_eq!(malformed.status, StatusCode::NOT_FOUND);

    // メッセージに添えられるのは、そのスレッドの画像を 8 枚まで。
    let mut ids = vec![id.clone()];
    for _ in 0..8 {
        let more = fx.upload(&thread, "image/png", png()).await;
        ids.push(
            more.json()["attachment"]["id"]
                .as_str()
                .unwrap()
                .to_string(),
        );
    }
    let messages = format!("/api/threads/{}/messages", thread.thread_id);
    let nine = fx
        .post(&messages, json!({ "text": "9 枚", "attachments": ids }))
        .await;
    assert_eq!(nine.status, StatusCode::BAD_REQUEST);
    let eight = fx
        .post(
            &messages,
            json!({ "text": "8 枚", "attachments": ids[..8] }),
        )
        .await;
    assert_eq!(eight.status, StatusCode::CREATED, "{}", eight.json());
    let attached = eight.json()["event"]["payload_json"]["attachments"].clone();
    assert_eq!(attached.as_array().unwrap().len(), 8);
    assert_eq!(attached[0], meta);
    // 画像だけのメッセージも送れる。
    let only_image = fx.post(&messages, json!({ "attachments": [id] })).await;
    assert_eq!(only_image.status, StatusCode::CREATED);
    let nothing = fx.post(&messages, json!({ "text": " " })).await;
    assert_eq!(nothing.status, StatusCode::BAD_REQUEST);
    // ほかのスレッドの画像は添えられない。
    let foreign = fx
        .post(
            &format!("/api/threads/{}/messages", other.thread_id),
            json!({ "text": "借用", "attachments": [id] }),
        )
        .await;
    assert_eq!(foreign.status, StatusCode::NOT_FOUND);
    let twice = fx
        .post(
            &messages,
            json!({ "text": "重複", "attachments": [id, id] }),
        )
        .await;
    assert_eq!(twice.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn every_provider_receives_the_image_in_its_own_format() {
    for provider in PROVIDERS {
        let fx = Fx::new(&[provider]);
        let thread = fx.solo(provider);
        let uploaded = fx.upload(&thread, "image/png", png()).await;
        let id = uploaded.json()["attachment"]["id"]
            .as_str()
            .unwrap()
            .to_string();
        let sent = fx
            .post(
                &format!("/api/threads/{}/messages", thread.thread_id),
                json!({ "text": "この図を見てください", "attachments": [id] }),
            )
            .await;
        assert_eq!(sent.status, StatusCode::CREATED, "[{provider}]");
        fx.settle(&thread).await;

        let input: Value =
            serde_json::from_str(&fx.fake_file(&thread, "acz-fake-input.json").unwrap()).unwrap();
        let blocks = input.as_array().unwrap();
        assert_eq!(blocks.len(), 2, "[{provider}] {input}");
        let text = blocks[usize::from(provider == "claude")]["text"]
            .as_str()
            .unwrap();
        assert!(text.starts_with("この図を見てください\n[添付ファイル: 図.png (image/png) パス: "));
        match provider {
            // 画像のブロック（base64）のあとに、文章のブロック。
            "claude" => {
                assert_eq!(blocks[0]["type"], "image");
                assert_eq!(blocks[0]["source"]["type"], "base64");
                assert_eq!(blocks[0]["source"]["media_type"], "image/png");
                assert_eq!(blocks[0]["source"]["data"], encode_base64(&png()));
            }
            // 文章の項目のあとに、ファイルの場所で渡す画像の項目。
            "codex" => {
                assert_eq!(blocks[0]["type"], "text");

                assert_eq!(blocks[1]["type"], "localImage");
                let path = PathBuf::from(blocks[1]["path"].as_str().unwrap());
                assert!(path.is_absolute(), "{path:?}");
                assert_eq!(std::fs::read(path).unwrap(), png());
            }
            // 文章のブロックのあとに、画像のブロック。
            _ => {
                assert_eq!(blocks[1]["type"], "image");
                assert_eq!(blocks[1]["mimeType"], "image/png");
                assert_eq!(blocks[1]["data"], encode_base64(&png()));
            }
        }

        // 引継ぎでは、画像があったことだけを数え、中身は入れない。
        let turns = gather(&fx.state, &thread, provider, "other").turns;
        let with_image = turns
            .iter()
            .find(|turn| turn.text == "この図を見てください")
            .unwrap();
        assert_eq!(with_image.attachments, vec![AttachmentKind::Image]);
        let with_images = build_packet(&fx.state, &thread, provider, "other", PacketMode::Full);
        let without = {
            let plain = fx.solo(&format!("{provider}-plain"));
            fx.state
                .store()
                .append_event(NewThreadEvent {
                    thread_id: plain.thread_id.clone(),
                    run_id: None,
                    kind: event_kind::USER_MESSAGE.into(),
                    payload_json: json!({ "speaker": "user", "text": "この図を見てください" }),
                })
                .unwrap();
            build_packet(&fx.state, &plain, provider, "other", PacketMode::Full)
        };
        assert!(!with_images.text.contains(&encode_base64(&png())));
        assert!(
            with_images.estimated_tokens >= without.estimated_tokens + 8_192,
            "[{provider}] 画像 1 枚ぶんを見積もりに足す: {} と {}",
            with_images.estimated_tokens,
            without.estimated_tokens
        );
    }
}

// ---- ACP のモデルと努力度、スレッドのいまの値 ----

#[tokio::test]
async fn acp_config_options_are_read_and_applied() {
    let mut fx = Fx::new(&["agy"]);
    let project = fx.project("p");
    let thread = fx.thread(&project, ThreadRole::Free, None, "agy");
    // 表示名での指定と、大文字小文字の違う指定も受け付ける。
    fx.select(&thread, "agy", Some("Model X"), Some("HIGH"));

    // 起動の前は、指定した値がいまの値になる。
    let before = fx.view(&thread);
    assert_eq!(before["provider"], "agy");
    assert_eq!(before["model"], "Model X");
    assert_eq!(before["effort"], "HIGH");

    fx.post(
        &format!("/api/threads/{}/messages", thread.thread_id),
        json!({ "text": "こんにちは" }),
    )
    .await;
    fx.settle(&thread).await;

    // 選択肢の ID と値で、モデルと努力度が適用される。
    let applied: Vec<Value> = fx
        .fake_file(&thread, "acz-fake-config.jsonl")
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let session = "acp-session-1";
    assert_eq!(
        applied,
        vec![
            json!({ "sessionId": session, "configId": "model", "value": "model-x" }),
            json!({ "sessionId": session, "configId": "effort", "value": "high" }),
        ]
    );

    // エージェントが知らせた、いまの値が、スレッドの表示と一覧と知らせに入る。
    let view = fx.view(&thread);
    assert_eq!(view["model"], "model-x");
    assert_eq!(view["effort"], "high");
    let listed = fx.get("/api/threads").await.json();
    let entry = &listed["threads"][0];
    assert_eq!(entry["provider"], "agy");
    assert_eq!(entry["model"], "model-x");
    assert_eq!(entry["effort"], "high");
    assert!(entry["usage"]["thread"].is_object());
    assert!(fx.drain().iter().any(|event| matches!(event,
        ServerEvent::ThreadStatus { thread_id, provider, model, effort, .. }
            if *thread_id == thread.thread_id
                && provider.as_deref() == Some("agy")
                && model.as_deref() == Some("model-x")
                && effort.as_deref() == Some("high"))));
    let run = fx
        .state
        .store()
        .latest_agent_run(&thread.thread_id)
        .unwrap()
        .unwrap();
    assert_eq!(run.model, "model-x");
    assert!(
        fx.history(&thread)
            .iter()
            .all(|event| event.payload_json["level"] != "warning")
    );
}

#[tokio::test]
async fn unsupported_acp_options_warn_without_failing() {
    let fx = Fx::new(&["agy"]);
    let project = fx.project("p");
    let thread = fx.thread(&project, ThreadRole::Free, None, "agy");
    fx.select(&thread, "agy", Some("no-such-model"), Some("ludicrous"));
    fx.post(
        &format!("/api/threads/{}/messages", thread.thread_id),
        json!({ "text": "こんにちは" }),
    )
    .await;
    fx.settle(&thread).await;

    // ターンは最後まで進み、適用できなかったことが警告として記録に残る。
    let history = fx.history(&thread);
    let warnings: Vec<&str> = history
        .iter()
        .filter(|event| event.payload_json["level"] == "warning")
        .filter_map(|event| event.payload_json["text"].as_str())
        .collect();
    assert_eq!(warnings.len(), 2, "{warnings:?}");
    assert!(warnings[0].contains("no-such-model"));
    assert!(warnings[1].contains("ludicrous"));
    assert!(
        history
            .iter()
            .any(|event| event.kind == event_kind::ASSISTANT_MESSAGE)
    );
    assert_eq!(fx.fake_file(&thread, "acz-fake-config.jsonl"), None);
    // いまの値は、エージェントが知らせた既定のまま。
    let view = fx.view(&thread);
    assert_eq!(view["model"], "fake-acp");
    assert_eq!(view["effort"], "medium");
}

#[tokio::test]
async fn usage_totals_keep_unreported_fields_null() {
    let fx = Fx::new(&["claude"]);
    let thread = fx.solo("claude");
    let before = fx.view(&thread);
    assert!(before["usage"]["thread"]["input_tokens"].is_null());

    for _ in 0..2 {
        fx.post(
            &format!("/api/threads/{}/messages", thread.thread_id),
            json!({ "text": "scenario:usage" }),
        )
        .await;
        fx.wait_until("処理待ちが無くなる", |fx| {
            fx.state.runtimes.snapshot(&thread.thread_id).is_quiescent()
        })
        .await;
    }
    let view = fx.view(&thread);
    assert_eq!(view["model"], "fake-claude");
    let totals = &view["usage"]["thread"];
    assert_eq!(totals["input_tokens"], 200);
    assert_eq!(totals["output_tokens"], 40);
    assert_eq!(totals["cache_read_tokens"], 10);
    // 一度も報告されなかった欄は、0 ではなく null。
    assert!(totals["cache_write_tokens"].is_null());
    assert!(totals["cost_usd"].is_null());
}

// ---- 利用枠 ----

#[tokio::test]
async fn quota_is_read_without_a_session_and_unknown_values_stay_null() {
    let mut fx = Fx::new(&PROVIDERS);

    // 読みに行く前は、どのプロバイダも分かっていない。
    let before = fx.get("/api/quota").await.json();
    let providers = before["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 3);
    assert!(providers.iter().all(|entry| entry["snapshot"].is_null()));

    let refreshed = fx.post("/api/quota/refresh", json!({})).await;
    assert_eq!(refreshed.status, StatusCode::OK);
    assert_eq!(refreshed.json()["refreshed"], true);

    // Codex は、利用枠を読む要求で 5 時間と週間の枠が分かる。
    let codex = fx.quota_of("codex").await["snapshot"].clone();
    assert_eq!(codex["source"], "account/rateLimits/read");
    assert!(codex["observed_at_ms"].as_i64().unwrap() > 0);
    let five_hour = window(&codex, "5h");
    assert_eq!(five_hour["window_mins"], 300);
    assert_eq!(five_hour["used_percent"], 42.0);
    assert_eq!(five_hour["resets_at_ms"], RESETS_AT_MS);
    assert_eq!(five_hour["status"], "ok");
    let weekly = window(&codex, "weekly");
    assert_eq!(weekly["window_mins"], 10_080);
    assert_eq!(weekly["used_percent"], 7.0);
    assert!(weekly["resets_at_ms"].is_null(), "分からない時刻は null");

    // Agy は、利用枠を出すコマンドの JSON から、モデルの組ごとの枠が分かる。
    let agy = fx.quota_of("agy").await["snapshot"].clone();
    assert_eq!(agy["source"], "usage --json");
    let weekly = window(&agy, "Group A / weekly");
    assert_eq!(weekly["window_mins"], 10_080);
    assert_eq!(weekly["used_percent"], 25.0);
    assert_eq!(weekly["resets_at_ms"], 1_800_000_000_000_i64);
    assert_eq!(window(&agy, "Group A / 5h")["used_percent"], 50.0);
    let unused = window(&agy, "Group B / weekly");
    assert_eq!(unused["used_percent"], 0.0);
    assert!(unused["resets_at_ms"].is_null());
    let unknown = window(&agy, "Group B / 5h");
    assert!(unknown["used_percent"].is_null(), "無い値は 0 にしない");
    assert!(unknown["resets_at_ms"].is_null());
    assert_eq!(unknown["status"], "unknown");

    // Claude は、読みに行く手段が無い。知らせが来るまで、分からないままにする。
    let claude = fx.quota_of("claude").await;
    assert!(claude["snapshot"].is_null());
    assert!(claude["error"].is_null());

    let updated: Vec<String> = fx
        .drain()
        .into_iter()
        .filter_map(|event| match event {
            ServerEvent::QuotaUpdated { provider } => Some(provider),
            _ => None,
        })
        .collect();
    assert!(updated.contains(&"codex".to_string()));
    assert!(updated.contains(&"agy".to_string()));
    assert!(!updated.contains(&"claude".to_string()));

    // 続けて頼まれても、間を空けずには読みに行かない。
    let again = fx.post("/api/quota/refresh", json!({})).await;
    assert_eq!(again.json()["refreshed"], false);
    assert!(!fx.quota_of("codex").await["snapshot"].is_null());
}

#[tokio::test]
async fn quota_events_from_sessions_are_merged() {
    let mut fx = Fx::new(&["claude", "codex"]);

    // Claude は、セッションの知らせで 5 時間の枠だけが分かる。週間の枠は分からないまま。
    let claude = fx.solo("claude");
    fx.post(
        &format!("/api/threads/{}/messages", claude.thread_id),
        json!({ "text": "scenario:quota" }),
    )
    .await;
    fx.settle(&claude).await;
    let snapshot = fx.quota_of("claude").await["snapshot"].clone();
    assert_eq!(snapshot["source"], "rate_limit_event");
    let five_hour = window(&snapshot, "5h");
    assert_eq!(five_hour["used_percent"], 80.0);
    assert_eq!(five_hour["resets_at_ms"], RESETS_AT_MS);
    assert_eq!(five_hour["status"], "warning");
    let weekly = window(&snapshot, "weekly");
    assert_eq!(weekly["window_mins"], 10_080);
    assert!(weekly["used_percent"].is_null());
    assert!(weekly["resets_at_ms"].is_null());
    assert_eq!(weekly["status"], "unknown");
    assert!(fx.drain().iter().any(
        |event| matches!(event, ServerEvent::QuotaUpdated { provider } if provider == "claude")
    ));

    // Codex は、変わった枠だけが通知で届く。届かなかった枠は、前の値を残す。
    let codex = fx.solo("codex");
    fx.post(
        &format!("/api/threads/{}/messages", codex.thread_id),
        json!({ "text": "scenario:quota" }),
    )
    .await;
    fx.settle(&codex).await;
    fx.wait_until("通知の反映", |fx| {
        fx.state
            .quota
            .snapshot("codex")
            .is_some_and(|snapshot| snapshot.source == "account/rateLimits/updated")
    })
    .await;
    let snapshot = fx.quota_of("codex").await["snapshot"].clone();
    assert_eq!(window(&snapshot, "5h")["used_percent"], 55.0);
    assert_eq!(window(&snapshot, "weekly")["used_percent"], 7.0);
    assert!(window(&snapshot, "weekly")["resets_at_ms"].is_null());
}

#[tokio::test]
async fn quota_polling_runs_only_while_a_screen_is_visible() {
    let mut fx = Fx::new(&["agy"]);
    spawn_quota_scheduler(fx.state.clone(), Duration::from_millis(120));
    let count = |fx: &mut Fx| {
        fx.drain()
            .iter()
            .filter(|event| matches!(event, ServerEvent::QuotaUpdated { .. }))
            .count()
    };

    // 画面を表示している接続が無い間は、読みに行かない。
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(count(&mut fx), 0);
    assert!(fx.state.quota.snapshot("agy").is_none());

    // 表示されたら、すぐに 1 回読み、そのあとは間隔ごとに読む。
    let mut visible = false;
    fx.state.viewers.set_visible(&mut visible, true);
    fx.state.quota.poke();
    fx.wait_until("表示直後の読み取り", |fx| {
        fx.state.quota.snapshot("agy").is_some()
    })
    .await;
    let first = fx.state.quota.snapshot("agy").unwrap().observed_at_ms;
    fx.wait_until("定期の読み取り", |fx| {
        fx.state.quota.snapshot("agy").unwrap().observed_at_ms > first
    })
    .await;
    assert!(count(&mut fx) >= 2);

    // 表示が無くなったら、止まる（動いていた 1 回が終わるのを待ってから数える）。
    fx.state.viewers.set_visible(&mut visible, false);
    fx.state.quota.poke();
    tokio::time::sleep(Duration::from_millis(400)).await;
    count(&mut fx);
    let stopped_at = fx.state.quota.snapshot("agy").unwrap().observed_at_ms;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(count(&mut fx), 0);
    assert_eq!(
        fx.state.quota.snapshot("agy").unwrap().observed_at_ms,
        stopped_at
    );

    // 表示していなくても、頼まれた分は読む。
    fx.state.quota.request_refresh();
    fx.wait_until("頼まれた読み取り", |fx| {
        fx.state.quota.snapshot("agy").unwrap().observed_at_ms > stopped_at
    })
    .await;
}

#[tokio::test]
async fn model_and_effort_can_be_changed_without_leaving_the_provider() {
    let fx = Fx::new(&["agy"]);
    let project = fx.project("p");
    let thread = fx.thread(&project, ThreadRole::Free, None, "agy");
    fx.select(&thread, "agy", Some("model-x"), Some("high"));
    let messages = format!("/api/threads/{}/messages", thread.thread_id);
    let switch = format!("/api/threads/{}/switch-provider", thread.thread_id);
    fx.post(&messages, json!({ "text": "こんにちは" })).await;
    fx.settle(&thread).await;
    let first_run = fx
        .state
        .store()
        .latest_agent_run(&thread.thread_id)
        .unwrap()
        .unwrap();

    // 同じプロバイダ・同じ指定への切替は、変えるものが無いので断る。
    let same = fx
        .post(
            &switch,
            json!({ "provider": "agy", "model": "model-x", "effort": "high" }),
        )
        .await;
    assert_eq!(same.status, StatusCode::CONFLICT);
    let nothing = fx.post(&switch, json!({ "provider": "agy" })).await;
    assert_eq!(nothing.status, StatusCode::CONFLICT);

    // 努力度だけを変える。指定しなかったモデルは、いまのものを引き継ぐ。引継ぎの文章は渡さない。
    let changed = fx
        .post(&switch, json!({ "provider": "agy", "effort": "low" }))
        .await;
    assert_eq!(changed.status, StatusCode::ACCEPTED, "{}", changed.json());
    assert_eq!(changed.json()["handoff"], false);
    let view = fx.view(&thread);
    assert_eq!(view["provider"], "agy");
    assert_eq!(view["effort"], "low");
    assert_eq!(view["model"], "model-x");
    let selected = fx
        .history(&thread)
        .into_iter()
        .rfind(|event| event.kind == event_kind::PROVIDER_SELECTED)
        .unwrap();
    assert_eq!(selected.payload_json["reason"], "reconfigure");
    assert_eq!(selected.payload_json["model"], "model-x");
    assert_eq!(selected.payload_json["effort"], "low");

    // 次の入力は、同じ会話の続きから、新しい指定で始まる。
    fx.post(&messages, json!({ "text": "続きです" })).await;
    fx.wait_until("2 回目の返事", |fx| {
        fx.state.runtimes.snapshot(&thread.thread_id).is_quiescent()
            && fx
                .history(&thread)
                .iter()
                .filter(|e| e.kind == event_kind::ASSISTANT_MESSAGE)
                .count()
                == 2
    })
    .await;
    let second_run = fx
        .state
        .store()
        .latest_agent_run(&thread.thread_id)
        .unwrap()
        .unwrap();
    assert_ne!(second_run.run_id, first_run.run_id);
    assert_eq!(second_run.native_session_id, first_run.native_session_id);
    assert!(
        fx.history(&thread)
            .iter()
            .all(|event| event.kind != event_kind::HANDOFF_INJECTED)
    );
    let applied: Vec<Value> = fx
        .fake_file(&thread, "acz-fake-config.jsonl")
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(applied.last().unwrap()["configId"], "effort");
    assert_eq!(applied.last().unwrap()["value"], "low");
    assert_eq!(fx.view(&thread)["effort"], "low");
}

#[tokio::test]
async fn attachment_ids_is_accepted_as_the_field_name() {
    let fx = Fx::new(&[]);
    let project = fx.project("p");
    let thread = fx.thread(&project, ThreadRole::Free, None, "t");
    let uploaded = fx.upload(&thread, "image/png", png()).await;
    let id = uploaded.json()["attachment"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let sent = fx
        .post(
            &format!("/api/threads/{}/messages", thread.thread_id),
            json!({ "text": "図です", "attachment_ids": [id] }),
        )
        .await;
    assert_eq!(sent.status, StatusCode::CREATED, "{}", sent.json());
    assert_eq!(
        sent.json()["event"]["payload_json"]["attachments"][0]["id"],
        id.as_str()
    );
}

#[tokio::test]
async fn download_headers_and_mixed_handoff() {
    let fx = Fx::new(&[]);
    let project = fx.project("p");
    let thread = fx.thread(&project, ThreadRole::Free, None, "t");
    let mut ids = Vec::new();
    for (name, data, mime) in [
        ("%E5%9B%B3%22%0D%0AX-Test.pdf", "%PDF-", "application/pdf"),
        ("a.wav", "RIFF1234WAVE", "audio/wav"),
        ("a.mp4", "1234ftyp", "video/mp4"),
        ("a.ts", "const x=1", "text/plain"),
    ] {
        let uploaded = fx
            .upload_named(&thread, name, "", data.as_bytes().to_vec())
            .await;
        assert_eq!(uploaded.status, StatusCode::CREATED);
        let meta = uploaded.json()["attachment"].clone();
        let id = meta["id"].as_str().unwrap();
        let served = fx.get(&format!("/api/attachments/{id}")).await;
        assert_eq!(served.headers["content-type"], mime);
        assert_eq!(served.headers["x-content-type-options"], "nosniff");
        assert_eq!(
            served.headers["content-security-policy"],
            "default-src 'none'; sandbox"
        );
        assert_eq!(
            served.headers.contains_key("content-disposition"),
            mime != "audio/wav"
        );
        if mime == "application/pdf" {
            assert!(!served.headers.contains_key("x-test"));
            assert_eq!(
                served.headers["content-disposition"],
                "attachment; filename=\"__X-Test.pdf\"; filename*=UTF-8''%E5%9B%B3%22X-Test.pdf"
            );
        }
        ids.push(id.to_owned());
    }
    let sent = fx
        .post(
            &format!("/api/threads/{}/messages", thread.thread_id),
            json!({"text":"確認","attachment_ids":ids}),
        )
        .await;
    assert_eq!(sent.status, StatusCode::CREATED);
    let turns = gather(&fx.state, &thread, "codex", "other").turns;
    assert_eq!(
        turns.last().unwrap().attachments,
        [
            AttachmentKind::Document,
            AttachmentKind::Audio,
            AttachmentKind::Video,
            AttachmentKind::Text
        ]
    );
}

#[tokio::test]
async fn mixed_inputs_obey_capabilities_and_text_budget() {
    for provider in PROVIDERS {
        let fx = Fx::new(&[provider]);
        let thread = fx.solo(provider);
        let mut ids = Vec::new();
        for (name, bytes) in [
            ("a.pdf", b"%PDF-".to_vec()),
            ("b.mp3", b"ID3".to_vec()),
            ("c.docx", b"PK\x03\x04".to_vec()),
            ("big.txt", vec![b'Z'; 65537]),
            ("d.md", vec![b'D'; 65536]),
            ("e.json", vec![b'E'; 65536]),
            ("f.rs", b"excluded".to_vec()),
            ("g.mp4", b"1234ftyp".to_vec()),
        ] {
            let uploaded = fx
                .upload_named(&thread, name, "application/octet-stream", bytes)
                .await;
            assert_eq!(uploaded.status, StatusCode::CREATED);
            ids.push(uploaded.json()["attachment"]["id"].clone());
        }
        let sent = fx
            .post(
                &format!("/api/threads/{}/messages", thread.thread_id),
                json!({"text":"確認","attachment_ids":ids}),
            )
            .await;
        assert_eq!(sent.status, StatusCode::CREATED);
        fx.settle(&thread).await;
        let raw = fx.fake_file(&thread, "acz-fake-input.json").unwrap();
        let input: Value = serde_json::from_str(&raw).unwrap();
        let blocks = input.as_array().unwrap();
        assert!(raw.contains(&"D".repeat(65536)) && raw.contains(&"E".repeat(65536)));
        assert!(!raw.contains("excluded") && !raw.contains("ZZZZZZ"));
        let text = blocks.iter().find(|b| b["type"] == "text").unwrap()["text"]
            .as_str()
            .unwrap();
        assert_eq!(text.matches("[添付ファイル: ").count(), 8);
        match provider {
            "claude" => {
                assert_eq!(blocks.len(), 4);
                assert_eq!(blocks[0]["type"], "document");
                assert_eq!(blocks[0]["source"]["media_type"], "application/pdf");
                assert_eq!(blocks[0]["source"]["data"], encode_base64(b"%PDF-"));
                assert_eq!(blocks[1]["title"], "d.md");
                assert_eq!(blocks[2]["source"]["type"], "text");
            }
            "codex" => assert_eq!(blocks.len(), 1),
            _ => {
                assert_eq!(blocks.len(), 9);
                assert_eq!(blocks[2]["type"], "audio");
                assert_eq!(blocks[2]["data"], encode_base64(b"ID3"));
                for i in [1, 3, 4, 7, 8] {
                    assert_eq!(blocks[i]["type"], "resource_link");
                }
                for i in [5, 6] {
                    assert_eq!(blocks[i]["type"], "resource");
                    assert_eq!(blocks[i]["resource"]["text"].as_str().unwrap().len(), 65536);
                }
            }
        }
    }
}

#[test]
fn unsupported_and_oversized_media_use_paths() {
    use acz_provider_acp::prompt_of;
    use acz_provider_claude::content_of;
    use acz_provider_traits::{TurnAttachment, TurnInput};
    let dir = tempfile::tempdir().unwrap();
    let file = |filename: &str, mime: &str| {
        let path = dir.path().join(filename);
        std::fs::write(&path, b"sample").unwrap();
        TurnAttachment {
            id: filename.into(),
            filename: filename.into(),
            mime: mime.into(),
            path: path.to_string_lossy().into_owned(),
        }
    };
    let input = TurnInput {
        text: String::new(),
        attachments: vec![
            file("a.mp3", "audio/mpeg"),
            file("b.pdf", "application/pdf"),
            file("c.txt", "text/plain"),
        ],
    };
    let linked = prompt_of(&input, false, false, false).unwrap();
    assert!(linked[0]["text"].as_str().unwrap().contains("sample"));
    assert!(linked[1..].iter().all(|b| b["type"] == "resource_link"));
    for file in &input.attachments[..2] {
        std::fs::File::create(&file.path)
            .unwrap()
            .set_len(20 * 1024 * 1024 + 1)
            .unwrap();
    }
    assert_eq!(
        prompt_of(&input, true, true, true).unwrap()[1]["type"],
        "resource_link"
    );
    let blocks = content_of(&input).unwrap();
    assert_eq!(blocks.as_array().unwrap().len(), 2);
    assert_eq!(blocks[0]["title"], "c.txt");
    assert!(
        blocks[1]["text"]
            .as_str()
            .unwrap()
            .contains("b.pdf (application/pdf)")
    );
}

#[tokio::test]
async fn legacy_image_events_use_the_stored_mime_even_with_a_different_suffix() {
    let fx = Fx::new(&[]);
    let project = fx.project("p");
    let thread = fx.thread(&project, ThreadRole::Free, None, "t");
    let id = "1234567890abcdef1234567890abcdef";
    let bytes = vec![0xff, 0xd8, 0xff, 0xe0];
    let dir = fx
        .dir
        .path()
        .join("data")
        .join("attachments")
        .join(&thread.thread_id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(format!("{id}.jpg")), &bytes).unwrap();
    let meta = json!({"id":id,"filename":"paste.png","mime":"image/jpeg","bytes":bytes.len()});
    for (kind, payload_json) in [
        (event_kind::ATTACHMENT_UPLOADED, meta.clone()),
        (event_kind::USER_MESSAGE, json!({"attachments":[meta]})),
    ] {
        fx.state
            .store()
            .append_event(NewThreadEvent {
                thread_id: thread.thread_id.clone(),
                run_id: None,
                kind: kind.into(),
                payload_json,
            })
            .unwrap();
    }
    let reply = fx.get(&format!("/api/attachments/{id}")).await;
    assert_eq!(reply.headers["content-type"], "image/jpeg");
    assert_eq!(reply.bytes, bytes);
    let files = acz_server::attachments::of_event(&fx.state, fx.history(&thread).last().unwrap());
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].mime, "image/jpeg");
    assert_eq!(std::fs::read(&files[0].path).unwrap(), bytes);
}
