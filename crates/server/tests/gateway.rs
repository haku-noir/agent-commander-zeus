//! Approval Gateway（ツールの許可の自動判定、回答待ち、先勝ち）、スレッドの API、
//! 統括の `wait` の試験。

use std::sync::Arc;
use std::time::Duration;

use acz_cli::HEADER_THREAD_ID;
use acz_core_domain::{ApprovalState, NewProject, NewThread, Thread, ThreadRole, event_kind};
use acz_server::agent_api::issue_token_for;
use acz_server::{AppState, GateRequest, ThreadActivity, ToolOutcome, local_router};
use acz_storage::Store;
use acz_tool_rules::{FileOp, ToolRequest};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const HOST: &str = "127.0.0.1:4420";

struct Fixture {
    _dir: tempfile::TempDir,
    state: AppState,
    coordinator: Thread,
    worker: Thread,
    cwd: String,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let worktree = dir.path().join("worktree");
        let app_data = dir.path().join("app-data");
        std::fs::create_dir_all(worktree.join("src")).unwrap();
        std::fs::create_dir_all(&app_data).unwrap();
        std::fs::write(app_data.join("main.sqlite3"), "").unwrap();
        let cwd = worktree.to_string_lossy().into_owned();

        let mut store = Store::open_in_memory().unwrap();
        let project = store
            .create_project(NewProject {
                name: "sample".into(),
                root_path: cwd.clone(),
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
                    cwd: cwd.clone(),
                })
                .unwrap()
        };
        let coordinator = thread(ThreadRole::Coordinator, None, "統括");
        let worker = thread(ThreadRole::Worker, Some(&coordinator), "作業");
        let state = AppState::new(store).with_data_roots(vec![app_data]);
        Self {
            _dir: dir,
            state,
            coordinator,
            worker,
            cwd,
        }
    }

    async fn call(&self, method: Method, uri: &str, body: Option<Value>) -> (StatusCode, Value) {
        let mut builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("host", HOST);
        let body = match body {
            Some(json) => {
                builder = builder.header("content-type", "application/json");
                Body::from(json.to_string())
            }
            None => Body::empty(),
        };
        let response = local_router(self.state.clone(), None)
            .oneshot(builder.body(body).unwrap())
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    async fn agent(&self, thread: &Thread, command: &str, body: Value) -> (StatusCode, Value) {
        let token = issue_token_for(&self.state, thread, 60_000);
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/agent/v1/{command}"))
            .header("host", HOST)
            .header("authorization", format!("Bearer {token}"))
            .header(HEADER_THREAD_ID, &thread.thread_id)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = local_router(self.state.clone(), None)
            .oneshot(request)
            .await
            .unwrap();
        let status = response.status();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }

    /// 許可の要求を別のタスクで出し、項目が登録されるのを待って、その ID を返す。
    async fn request_in_background(
        &self,
        request: ToolRequest,
    ) -> (tokio::task::JoinHandle<ToolOutcome>, String) {
        let state = self.state.clone();
        let thread_id = self.worker.thread_id.clone();
        let before = self.open_items().len();
        let handle = tokio::spawn(async move {
            state
                .request_tool_permission(&thread_id, None, request)
                .await
                .unwrap()
        });
        for _ in 0..200 {
            let open = self.open_items();
            if open.len() > before {
                return (handle, open.last().unwrap().clone());
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        panic!("許可の要求が登録されなかった");
    }

    fn open_items(&self) -> Vec<String> {
        self.state
            .store()
            .open_approvals_of(&self.worker.thread_id)
            .unwrap()
            .into_iter()
            .map(|item| item.item_id)
            .collect()
    }

    async fn respond(&self, item_id: &str, version: i64, resolution: Value) -> (StatusCode, Value) {
        self.call(
            Method::POST,
            &format!("/api/approvals/{item_id}/respond"),
            Some(json!({ "version": version, "resolution": resolution })),
        )
        .await
    }
}

fn shell(command: &str) -> ToolRequest {
    ToolRequest::Shell {
        cwd: None,
        command: command.into(),
    }
}

async fn finished(handle: tokio::task::JoinHandle<ToolOutcome>) -> ToolOutcome {
    tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("回答のあと、待っていた要求が戻る")
        .unwrap()
}

// ---- 自動の判定 ----

#[tokio::test]
async fn safe_requests_are_allowed_without_asking() {
    let fx = Fixture::new();
    for request in [
        shell("cargo test --workspace"),
        shell("git status"),
        ToolRequest::File {
            op: FileOp::Write,
            path: "src/lib.rs".into(),
        },
    ] {
        let outcome = fx
            .state
            .request_tool_permission(&fx.worker.thread_id, None, request)
            .await
            .unwrap();
        assert_eq!(
            outcome,
            ToolOutcome::Allowed {
                decided_by: "rule".into()
            }
        );
    }
    assert!(fx.open_items().is_empty(), "自動で通したものは項目にしない");
    assert_eq!(fx.state.gateway.waiting(), 0);
}

#[tokio::test]
async fn forbidden_requests_are_denied_without_asking() {
    let fx = Fixture::new();
    let db = fx._dir.path().join("app-data").join("main.sqlite3");
    let outcome = fx
        .state
        .request_tool_permission(
            &fx.worker.thread_id,
            None,
            ToolRequest::File {
                op: FileOp::Write,
                path: db.to_string_lossy().into_owned(),
            },
        )
        .await
        .unwrap();
    match outcome {
        ToolOutcome::Denied { decided_by, reason } => {
            assert_eq!(decided_by, "rule");
            assert!(reason.contains("守っている場所"), "{reason}");
        }
        other => panic!("拒否になるはず: {other:?}"),
    }
    assert!(fx.open_items().is_empty());
}

#[tokio::test]
async fn unreadable_project_rules_fall_back_to_asking() {
    let fx = Fixture::new();
    let rules = std::path::Path::new(&fx.cwd).join(".acz");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("rules.toml"), "this is = not [valid").unwrap();

    // 規則を読めない間は、ふだん自動で通す操作も確認に回す。
    let (handle, item_id) = fx.request_in_background(shell("cargo build")).await;
    let item = fx.state.store().get_approval(&item_id).unwrap();
    let rules_hit = item.payload_json["reasons"]
        .as_array()
        .unwrap()
        .iter()
        .any(|reason| reason["rule"] == "project_rules_unreadable");
    assert!(rules_hit, "{}", item.payload_json);
    fx.respond(&item_id, 1, json!({ "decision": "allow" }))
        .await;
    assert!(finished(handle).await.is_allowed());

    // 規則が読めれば、元に戻る。緩める指定は効かない。
    std::fs::write(
        rules.join("rules.toml"),
        "[[shell]]\ncommand = \"npm publish\"\ndecision = \"allow\"\n",
    )
    .unwrap();
    let outcome = fx
        .state
        .request_tool_permission(&fx.worker.thread_id, None, shell("cargo build"))
        .await
        .unwrap();
    assert!(outcome.is_allowed());
    assert_eq!(fx.asks(shell("npm publish")).await, ["package_publish"]);
}

// ---- 回答待ち ----

#[tokio::test]
async fn a_request_needing_approval_waits_until_it_is_answered() {
    let fx = Fixture::new();
    let mut events = fx.state.subscribe();
    let (handle, item_id) = fx.request_in_background(shell("npm publish")).await;

    // 回答が出るまで、要求は戻らない。
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!handle.is_finished());
    assert_eq!(fx.state.gateway.waiting(), 1);
    assert_eq!(
        fx.state.activity_of(&fx.worker.thread_id),
        ThreadActivity::WaitingApproval
    );

    let created = serde_json::to_value(events.recv().await.unwrap()).unwrap();
    assert_eq!(created["type"], "approval.created");
    assert_eq!(created["item_id"], item_id);
    assert_eq!(created["kind"], "tool_permission");
    assert_parent_notice(&fx, &item_id, "tool_permission");

    // 画面には、何をしようとしているかと、止めた理由が出る。
    let (_, list) = fx.call(Method::GET, "/api/approvals", None).await;
    let shown = &list["approvals"][0];
    assert_eq!(shown["kind"], "tool_permission");
    assert_eq!(shown["payload_json"]["title"], "npm publish");
    assert_eq!(shown["payload_json"]["request"]["command"], "npm publish");
    assert_eq!(
        shown["payload_json"]["reasons"][0]["rule"],
        "package_publish"
    );

    let (status, body) = fx
        .respond(&item_id, 1, json!({ "decision": "allow" }))
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        finished(handle).await,
        ToolOutcome::Allowed {
            decided_by: "human:local".into()
        }
    );
    assert_eq!(fx.state.gateway.waiting(), 0);

    let mut resolved = None;
    while let Ok(event) = events.try_recv() {
        let event = serde_json::to_value(event).unwrap();
        if event["type"] == "approval.resolved" {
            resolved = Some(event);
        }
    }
    let resolved = resolved.expect("確定の知らせが届く");
    assert_eq!(resolved["item_id"], item_id);
    assert_eq!(resolved["state"], "answered");
    assert_eq!(
        fx.state.activity_of(&fx.worker.thread_id),
        ThreadActivity::Idle
    );
}

#[tokio::test]
async fn a_denial_reaches_the_waiting_request_with_its_reason() {
    let fx = Fixture::new();
    let (handle, item_id) = fx.request_in_background(shell("rm -rf build")).await;
    let (status, _) = fx
        .respond(
            &item_id,
            1,
            json!({ "decision": "deny", "reason": "今は消さない" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        finished(handle).await,
        ToolOutcome::Denied {
            decided_by: "human:local".into(),
            reason: "今は消さない".into()
        }
    );
}

#[tokio::test]
async fn malformed_answers_are_rejected_and_leave_the_request_waiting() {
    let fx = Fixture::new();
    let (handle, item_id) = fx.request_in_background(shell("npm publish")).await;
    for resolution in [
        json!({}),
        json!({ "decision": "maybe" }),
        json!("allow"),
        json!({ "decision": "allow", "extra": 1 }),
    ] {
        let (status, _) = fx.respond(&item_id, 1, resolution).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }
    assert!(!handle.is_finished());
    assert_eq!(fx.open_items(), vec![item_id.clone()]);
    fx.respond(&item_id, 1, json!({ "decision": "deny" })).await;
    assert!(!finished(handle).await.is_allowed());
}

// ---- 先勝ちと版 ----

#[tokio::test]
async fn only_the_first_of_two_simultaneous_answers_is_applied() {
    let fx = Fixture::new();
    for round in 0..10 {
        let (handle, item_id) = fx.request_in_background(shell("npm publish")).await;
        let allow = fx.respond(&item_id, 1, json!({ "decision": "allow" }));
        let deny = fx.respond(&item_id, 1, json!({ "decision": "deny", "reason": "だめ" }));
        let ((allow_status, allow_body), (deny_status, deny_body)) = tokio::join!(allow, deny);

        let statuses = [allow_status, deny_status];
        assert_eq!(
            statuses.iter().filter(|s| **s == StatusCode::OK).count(),
            1,
            "round {round}: 通るのは 1 件だけ: {statuses:?}"
        );
        let (winner_allowed, loser) = if allow_status == StatusCode::OK {
            (true, deny_body)
        } else {
            (false, allow_body)
        };
        assert_eq!(loser["error"], "already_resolved");
        assert_eq!(loser["resolved_by"], "human:local");

        // 待っていた要求が受け取るのは、勝った回答。
        assert_eq!(
            finished(handle).await.is_allowed(),
            winner_allowed,
            "round {round}"
        );
        let stored = fx.state.store().get_approval(&item_id).unwrap();
        assert_eq!(stored.state, ApprovalState::Answered);
        assert_eq!(
            stored.resolution_json.unwrap()["decision"],
            if winner_allowed { "allow" } else { "deny" }
        );
    }
}

#[tokio::test]
async fn an_answer_to_an_old_version_is_rejected() {
    let fx = Fixture::new();
    let (handle, item_id) = fx.request_in_background(shell("npm publish")).await;
    fx.state
        .store()
        .revise_approval(
            &item_id,
            1,
            json!({ "title": "npm publish（内容が変わった）" }),
        )
        .unwrap();

    let (status, body) = fx
        .respond(&item_id, 1, json!({ "decision": "allow" }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "version_mismatch");
    assert_eq!(body["current_version"], 2);
    assert!(!handle.is_finished(), "古い版への回答では進まない");

    let (status, _) = fx
        .respond(&item_id, 2, json!({ "decision": "allow" }))
        .await;
    assert_eq!(status, StatusCode::OK);
    assert!(finished(handle).await.is_allowed());

    let (status, body) = fx.respond(&item_id, 2, json!({ "decision": "deny" })).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"], "already_resolved");
    let (status, _) = fx
        .respond("missing", 1, json!({ "decision": "allow" }))
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn an_abandoned_request_is_withdrawn() {
    let fx = Fixture::new();
    let (handle, item_id) = fx.request_in_background(shell("npm publish")).await;
    // プロバイダ側が待つのをやめた。
    handle.abort();
    let _ = handle.await;

    let stored = fx.state.store().get_approval(&item_id).unwrap();
    assert_eq!(stored.state, ApprovalState::Cancelled);
    assert_eq!(fx.state.gateway.waiting(), 0);
    let (status, body) = fx
        .respond(&item_id, 1, json!({ "decision": "allow" }))
        .await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["state"], "cancelled");
}

#[tokio::test]
async fn stopping_a_thread_withdraws_its_pending_tool_permissions() {
    let fx = Fixture::new();
    let (handle, item_id) = fx.request_in_background(shell("npm publish")).await;
    let (status, body) = fx
        .agent(
            &fx.coordinator,
            "stop",
            json!({ "thread": fx.worker.thread_id }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["activity"], "stopped");

    match finished(handle).await {
        ToolOutcome::Denied { decided_by, .. } => {
            assert_eq!(
                decided_by,
                format!("coordinator:{}", fx.coordinator.thread_id)
            );
        }
        other => panic!("取り下げは拒否として戻る: {other:?}"),
    }
    assert_eq!(
        fx.state.store().get_approval(&item_id).unwrap().state,
        ApprovalState::Cancelled
    );
}

// ---- 問いへの回答 ----

#[tokio::test]
async fn an_answered_question_becomes_input_for_the_thread() {
    check_human_answer(&Fixture::new()).await;
}

#[tokio::test]
async fn full_access_still_waits_for_a_human_answer_to_ask() {
    let fx = Fixture::new();
    assert_eq!(fx.set_mode("full_access").await.0, StatusCode::OK);
    check_human_answer(&fx).await;
}

async fn check_human_answer(fx: &Fixture) {
    let (status, asked) = fx
        .agent(
            &fx.worker,
            "ask",
            json!({
                "title": "保存先の決め方",
                "summary": "設定の保存先を決めたい",
                "questions": [{ "question": "どこに保存しますか", "options": ["利用者ごと", "端末ごと"], "recommended": "利用者ごと" }],
            }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{asked}");
    let item_id = asked["item_id"].as_str().unwrap();
    assert_parent_notice(fx, item_id, "question");
    assert_eq!(
        fx.state.activity_of(&fx.worker.thread_id),
        ThreadActivity::WaitingApproval
    );

    let (status, _) = fx.respond(item_id, 1, json!("利用者ごと")).await;
    assert_eq!(
        status,
        StatusCode::BAD_REQUEST,
        "問いへの回答はオブジェクト"
    );
    let answer = json!({ "answers": [{ "choice": "利用者ごと", "note": "端末は共有するため" }] });
    let (status, _) = fx.respond(item_id, 1, answer.clone()).await;
    assert_eq!(status, StatusCode::OK);

    // 回答は記録に残り、次の入力として処理待ちに積まれる。
    let event = fx
        .state
        .store()
        .latest_event_of_kind(&fx.worker.thread_id, &[event_kind::QUESTION_ANSWERED])
        .unwrap()
        .expect("回答のイベント");
    assert_eq!(event.payload_json["title"], "保存先の決め方");
    assert_eq!(event.payload_json["resolution"], answer);
    assert_eq!(event.payload_json["answered_by"], "human:local");
    assert_eq!(fx.state.runtimes.snapshot(&fx.worker.thread_id).queued, 1);
    assert_eq!(
        fx.state.runtimes.begin_turn(&fx.worker.thread_id),
        Some(event.seq)
    );
}

// ---- スレッドの API ----

#[tokio::test]
async fn threads_can_be_created_read_and_written_to() {
    let fx = Fixture::new();
    let (status, created) = fx
        .call(
            Method::POST,
            "/api/threads",
            Some(json!({ "title": "序論の推敲", "cwd": fx.cwd })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{created}");
    let thread = &created["thread"];
    let thread_id = thread["thread_id"].as_str().unwrap().to_string();
    assert_eq!(thread["role"], "free");
    assert_eq!(thread["activity"], "idle");
    // 同じ作業フォルダのプロジェクトがあれば、それを使う。
    assert_eq!(thread["project_id"], fx.worker.project_id);

    for body in [
        // 空の題は、省いたものとして受ける。長すぎる題は受けない。
        json!({ "title": "x".repeat(201), "cwd": fx.cwd }),
        json!({ "title": "x", "cwd": "relative/path" }),
        json!({ "title": "x", "cwd": format!("{}/no-such-dir", fx.cwd) }),
    ] {
        let (status, _) = fx.call(Method::POST, "/api/threads", Some(body)).await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
    }

    let messages = format!("/api/threads/{thread_id}/messages");
    let (status, first) = fx
        .call(
            Method::POST,
            &messages,
            Some(json!({ "text": "はじめます" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    fx.call(Method::POST, &messages, Some(json!({ "text": "続きです" })))
        .await;
    let (status, _) = fx
        .call(Method::POST, &messages, Some(json!({ "text": "   " })))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = fx
        .call(
            Method::POST,
            "/api/threads/missing/messages",
            Some(json!({ "text": "x" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (status, read) = fx
        .call(
            Method::GET,
            &format!("/api/threads/{thread_id}/events"),
            None,
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let events = read["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["kind"], "user_message");
    assert_eq!(events[0]["payload_json"]["speaker"], "user");
    assert_eq!(events[0]["payload_json"]["text"], "はじめます");
    assert_eq!(read["thread"]["queued"], 2, "入力は処理待ちに積まれる");

    // 途中から読める。
    let after = first["event"]["seq"].as_i64().unwrap();
    let (_, rest) = fx
        .call(
            Method::GET,
            &format!("/api/threads/{thread_id}/events?after_seq={after}"),
            None,
        )
        .await;
    assert_eq!(rest["events"].as_array().unwrap().len(), 1);
    assert_eq!(rest["events"][0]["payload_json"]["text"], "続きです");
    let (status, _) = fx
        .call(Method::GET, "/api/threads/missing/events", None)
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (_, list) = fx.call(Method::GET, "/api/threads", None).await;
    let listed = list["threads"].as_array().unwrap();
    assert_eq!(listed.len(), 3);
    assert!(
        listed
            .iter()
            .all(|t| t["activity"].is_string() && t["open_approvals"].is_number())
    );
}

// ---- 統括の send・status・wait ----

#[tokio::test]
async fn send_delivers_a_coordinator_message_and_status_summarises_the_child() {
    let fx = Fixture::new();
    let child = &fx.worker.thread_id;
    let (status, sent) = fx
        .agent(
            &fx.coordinator,
            "send",
            json!({ "thread": child, "message": "方針を変えます。\n保存は後回しにしてください。" }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{sent}");
    assert_eq!(sent["queued"], 1);

    let (_, read) = fx
        .call(Method::GET, &format!("/api/threads/{child}/events"), None)
        .await;
    let event = &read["events"][0];
    assert_eq!(event["payload_json"]["speaker"], "coordinator");
    assert_eq!(
        event["payload_json"]["from_thread_id"],
        fx.coordinator.thread_id
    );

    fx.agent(
        &fx.worker,
        "ask",
        json!({ "title": "確認", "questions": [] }),
    )
    .await;
    let (status, body) = fx.agent(&fx.coordinator, "status", json!({})).await;
    assert_eq!(status, StatusCode::OK);
    let summary = &body["threads"][0];
    assert_eq!(summary["thread_id"], *child);
    assert_eq!(summary["activity"], "waiting_approval");
    assert_eq!(summary["queued"], 1);
    assert_eq!(summary["open_questions"], 1);
    assert_eq!(summary["open_tool_permissions"], 0);
    assert_eq!(summary["latest_message"]["speaker"], "coordinator");
    assert_eq!(
        summary["latest_message"]["summary"],
        "方針を変えます。 保存は後回しにしてください。"
    );
    assert!(summary.get("edited_files").is_some());
    assert!(summary.get("latest_reply").is_none());
}

#[tokio::test]
async fn wait_returns_when_the_child_becomes_quiescent() {
    let fx = Arc::new(Fixture::new());
    let child = fx.worker.thread_id.clone();

    // 何もしていない子は、すぐに戻る。
    let (status, idle) = fx
        .agent(
            &fx.coordinator,
            "wait",
            json!({ "thread": child, "timeout_seconds": 5 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{idle}");
    assert_eq!(idle["quiescent"], true);
    assert_eq!(idle["timed_out"], false);

    // 入力が積まれ、ターンを処理している間は戻らない。
    fx.agent(
        &fx.coordinator,
        "send",
        json!({ "thread": child, "message": "一つ目" }),
    )
    .await;
    fx.agent(
        &fx.coordinator,
        "send",
        json!({ "thread": child, "message": "二つ目" }),
    )
    .await;
    let waiting = {
        let fx = fx.clone();
        let child = child.clone();
        tokio::spawn(async move {
            fx.agent(
                &fx.coordinator,
                "wait",
                json!({ "thread": child, "timeout_seconds": 10 }),
            )
            .await
        })
    };
    let runtimes = fx.state.runtimes.clone();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(!waiting.is_finished(), "処理待ちがある間は待つ");

    assert!(runtimes.begin_turn(&child).is_some());
    tokio::time::sleep(Duration::from_millis(50)).await;
    runtimes.finish_turn(&child);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !waiting.is_finished(),
        "1 つ終わっても、次の入力が残っている"
    );

    // 2 つ目のターンの途中で、子が問いを出して終わる。
    assert!(runtimes.begin_turn(&child).is_some());
    fx.agent(
        &fx.worker,
        "ask",
        json!({ "title": "どちらにしますか", "questions": [] }),
    )
    .await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !waiting.is_finished(),
        "問いを出しても、ターンが終わるまでは待つ"
    );
    let reply = "確認した内容".repeat(80);
    let event = fx
        .state
        .store()
        .append_event(acz_core_domain::NewThreadEvent {
            thread_id: child.clone(),
            run_id: None,
            kind: event_kind::ASSISTANT_MESSAGE.into(),
            payload_json: json!({"speaker":"assistant","text":reply}),
        })
        .unwrap();
    runtimes.finish_turn(&child);

    let (status, done) = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .expect("落ち着いたら戻る")
        .unwrap();
    assert_eq!(status, StatusCode::OK);
    assert_eq!(done["quiescent"], true);
    assert_eq!(done["timed_out"], false);
    assert_eq!(
        done["activity"], "waiting_approval",
        "問いの回答待ちで落ち着いている"
    );
    assert_eq!(done["latest_reply"], json!({"seq":event.seq, "text":reply}));
    assert_eq!(done["open_questions"], 1);
    assert_eq!(done["queued"], 0);
}

#[tokio::test]
async fn wait_times_out_while_work_remains_and_returns_after_a_stop() {
    let fx = Arc::new(Fixture::new());
    let child = fx.worker.thread_id.clone();
    fx.agent(
        &fx.coordinator,
        "send",
        json!({ "thread": child, "message": "進めてください" }),
    )
    .await;

    let started = std::time::Instant::now();
    let (status, body) = fx
        .agent(
            &fx.coordinator,
            "wait",
            json!({ "thread": child, "timeout_seconds": 1 }),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["quiescent"], false);
    assert_eq!(body["timed_out"], true);
    assert!(body.get("latest_reply").is_none());
    assert!(started.elapsed() >= Duration::from_millis(900));

    // 止めると、処理待ちが捨てられて落ち着く。
    let waiting = {
        let fx = fx.clone();
        let child = child.clone();
        tokio::spawn(async move {
            fx.agent(
                &fx.coordinator,
                "wait",
                json!({ "thread": child, "timeout_seconds": 10 }),
            )
            .await
        })
    };
    tokio::time::sleep(Duration::from_millis(100)).await;
    fx.agent(&fx.coordinator, "stop", json!({ "thread": child }))
        .await;
    let (_, done) = tokio::time::timeout(Duration::from_secs(5), waiting)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done["quiescent"], true);
    assert_eq!(done["activity"], "stopped");
    assert_eq!(done.get("latest_reply"), Some(&Value::Null));

    // 止めたスレッドも、次の入力で動ける状態に戻る。
    fx.agent(
        &fx.coordinator,
        "send",
        json!({ "thread": child, "message": "再開してください" }),
    )
    .await;
    assert!(!fx.state.runtimes.snapshot(&child).stopped);
}

// ---- 承認モード ----

impl Fixture {
    async fn set_mode(&self, mode: &str) -> (StatusCode, Value) {
        self.call(
            Method::POST,
            "/api/approval-mode",
            Some(json!({ "mode": mode })),
        )
        .await
    }

    async fn ask(&self, request: ToolRequest) -> ToolOutcome {
        self.state
            .request_tool_permission(&self.worker.thread_id, None, request)
            .await
            .unwrap()
    }

    /// 確認に回ることを確かめて、要求を取り下げる。出た項目の理由を返す。
    async fn asks(&self, request: ToolRequest) -> Vec<String> {
        let (handle, item_id) = self.request_in_background(request).await;
        let item = self.state.store().get_approval(&item_id).unwrap();
        handle.abort();
        let _ = handle.await;
        item.payload_json["reasons"]
            .as_array()
            .unwrap()
            .iter()
            .map(|reason| reason["rule"].as_str().unwrap().to_string())
            .collect()
    }
}

#[tokio::test]
async fn the_approval_mode_decides_how_much_is_asked() {
    let fx = Fixture::new();
    let outside = fx._dir.path().join("outside").join("note.txt");
    let write_outside = || ToolRequest::File {
        op: FileOp::Write,
        path: outside.to_string_lossy().into_owned(),
    };
    let guarded_db = fx._dir.path().join("app-data").join("main.sqlite3");
    let guarded = |op| ToolRequest::File {
        op,
        path: guarded_db.to_string_lossy().into_owned(),
    };
    let allowed = |by: &str| ToolOutcome::Allowed {
        decided_by: by.into(),
    };

    // 最初は「default」。規則のとおりに確認する。
    let (status, body) = fx.call(Method::GET, "/api/approval-mode", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["mode"], "default");
    assert_eq!(
        body["modes"],
        json!(["request_review", "default", "auto", "turbo", "full_access"])
    );
    assert_eq!(fx.asks(write_outside()).await, ["write_outside_worktree"]);

    let (status, _) = fx.set_mode("yolo").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(fx.asks(write_outside()).await, ["write_outside_worktree"]);

    // 「auto」。この PC の中で完結する操作は通し、外へ出る操作は確認する。
    let (status, body) = fx.set_mode("auto").await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["mode"], "auto");
    assert_eq!(fx.ask(write_outside()).await, allowed("mode:auto"));
    assert_eq!(fx.asks(shell("rm -rf build")).await, ["destructive_delete"]);
    assert_eq!(fx.ask(shell("git status")).await, allowed("rule"));
    assert_eq!(fx.asks(shell("npm publish")).await, ["package_publish"]);
    assert!(fx.open_items().is_empty(), "通したものは項目にしない");

    // 「turbo」。確認止まりの規則は通す。拒否と、緩められない規則は、そのまま。
    fx.set_mode("turbo").await;
    assert_eq!(fx.ask(shell("npm publish")).await, allowed("mode:turbo"));
    let unreadable = || GateRequest::Unreadable {
        tool_name: "mystery".into(),
        input: json!({}),
    };
    let outcome = fx
        .state
        .request_permission(&fx.worker.thread_id, None, unreadable())
        .await
        .unwrap();
    assert_eq!(outcome, allowed("mode:turbo"));
    assert!(matches!(
        fx.ask(guarded(FileOp::Write)).await,
        ToolOutcome::Denied { .. }
    ));
    assert!(matches!(
        fx.ask(guarded(FileOp::Read)).await,
        ToolOutcome::Denied { .. }
    ));

    // プロジェクトの規則を読めないときは、Turbo でも確認する。
    let rules = std::path::Path::new(&fx.cwd).join(".acz");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("rules.toml"), "これは TOML ではない = = =").unwrap();
    assert_eq!(
        fx.asks(shell("git status")).await,
        ["project_rules_unreadable"]
    );
    std::fs::remove_file(rules.join("rules.toml")).unwrap();

    // 「request_review」。規則が通す操作も確認する。拒否は、聞かずに拒否する。
    fx.set_mode("request_review").await;
    assert_eq!(fx.asks(shell("git status")).await, ["request_review"]);
    assert!(matches!(
        fx.ask(guarded(FileOp::Write)).await,
        ToolOutcome::Denied { .. }
    ));
    fx.set_mode("auto").await;
    assert_eq!(
        fx.asks(unreadable_as_tool()).await.len(),
        1,
        "auto では、外へ出る操作は確認する"
    );
}

#[tokio::test]
async fn switching_to_turbo_or_full_access_keeps_pending_permissions() {
    for mode in ["turbo", "full_access"] {
        let fx = Fixture::new();
        let (handle, item_id) = fx.request_in_background(shell("npm publish")).await;
        let mut events = fx.state.subscribe();
        let (status, body) = fx.set_mode(mode).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["mode"], mode);
        assert_eq!(
            fx.call(Method::GET, "/api/approval-mode", None).await.1,
            body
        );
        let event = serde_json::to_value(events.try_recv().unwrap()).unwrap();
        assert_eq!(event, json!({"type": "approval.mode", "mode": mode}));

        let next = tokio::time::timeout(Duration::from_secs(5), fx.ask(shell("npm publish")))
            .await
            .unwrap();
        assert_eq!(
            next,
            ToolOutcome::Allowed {
                decided_by: format!("mode:{mode}")
            }
        );
        assert_eq!(fx.open_items(), std::slice::from_ref(&item_id));
        assert!(!handle.is_finished());
        assert_eq!(
            fx.respond(&item_id, 1, json!({"decision":"allow"})).await.0,
            StatusCode::OK
        );
        assert_eq!(
            finished(handle).await,
            ToolOutcome::Allowed {
                decided_by: "human:local".into()
            }
        );
    }
}

#[tokio::test]
async fn full_access_skips_all_tool_prompts_and_keeps_denials() {
    let fx = Fixture::new();
    let dir = std::path::Path::new(&fx.cwd).join(".acz");
    std::fs::create_dir_all(&dir).unwrap();
    let rules = dir.join("rules.toml");
    std::fs::write(
        &rules,
        r#"
        [[shell]]
        command = "cargo run"
        decision = "require_approval"
        [[shell]]
        command = "cargo build"
        decision = "deny"
    "#,
    )
    .unwrap();
    assert_eq!(fx.asks(shell("cargo run")).await, ["project_override"]);
    assert_eq!(fx.set_mode("full_access").await.0, StatusCode::OK);

    // 確認待ちに戻った場合も、試験が待ち続けないようにする。
    let check = |request| async {
        tokio::time::timeout(
            Duration::from_secs(5),
            fx.state
                .request_permission(&fx.worker.thread_id, None, request),
        )
        .await
        .expect("確認を待たない")
        .unwrap()
    };
    let allowed = ToolOutcome::Allowed {
        decided_by: "mode:full_access".into(),
    };
    for request in [
        GateRequest::Rules(vec![]),
        GateRequest::Rules(vec![shell("cargo run")]),
        GateRequest::Rules(vec![shell("rm -rf $DIR")]),
        GateRequest::Rules(vec![shell("env -S 'git status'")]),
        GateRequest::Unreadable {
            tool_name: "mystery".into(),
            input: json!({}),
        },
    ] {
        assert_eq!(check(request).await, allowed);
    }
    let batch = vec![
        shell("cargo run"),
        shell("cargo build"),
        shell("git status"),
    ];
    assert!(matches!(
        check(GateRequest::Rules(batch)).await,
        ToolOutcome::Denied { .. }
    ));

    std::fs::write(&rules, "[broken").unwrap();
    assert!(matches!(
        check(GateRequest::Rules(vec![shell("git status")])).await,
        ToolOutcome::Allowed { .. }
    ));
    for cmd in [
        "tee ../app-data/main.sqlite3",
        "cat ../app-data/main.sqlite3",
        "rm -rf ../outside",
        "git push",
    ] {
        assert!(
            matches!(
                check(GateRequest::Rules(vec![shell(cmd)])).await,
                ToolOutcome::Denied { .. }
            ),
            "{cmd}"
        );
    }
    assert!(fx.open_items().is_empty());
}

/// アプリ自身のデータの置き場所は守る。スレッド自身の一時ファイルと添付は除く。
#[tokio::test]
async fn the_apps_own_data_is_guarded_except_the_threads_own_files() {
    let mut fx = Fixture::new();
    let data = fx._dir.path().join("app");
    let id = fx.worker.thread_id.clone();
    let (scratch, other) = (data.join("scratch").join(&id), data.join("scratch/other"));
    let attachments = data.join("attachments");
    for dir in [
        &scratch,
        &other,
        &attachments.join(&id),
        &attachments.join("other"),
    ] {
        std::fs::create_dir_all(dir).unwrap();
    }
    fx.state = fx.state.with_data_dir(data.clone());
    let shown = |path: std::path::PathBuf| path.to_string_lossy().replace('\\', "/");
    let write = |path: std::path::PathBuf| ToolRequest::File {
        op: FileOp::Write,
        path: shown(path),
    };
    let store = data.join("acz.sqlite3");
    let read = |path: std::path::PathBuf| ToolRequest::File {
        op: FileOp::Read,
        path: shown(path),
    };
    let search = |path: std::path::PathBuf| ToolRequest::File {
        op: FileOp::Search,
        path: shown(path),
    };
    // プロジェクトの規則で通す設定にしても、拒否は解けない。
    let rules = std::path::Path::new(&fx.cwd).join(".acz");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(
        rules.join("rules.toml"),
        "[[shell]]\ncommand = \"sqlite3\"\ndecision = \"allow\"\n\
         [[shell]]\ncommand = \"cat\"\ndecision = \"allow\"\n",
    )
    .unwrap();
    for mode in ["request_review", "default", "auto", "turbo", "full_access"] {
        fx.set_mode(mode).await;
        // 読むことも書くことも、どのモードでも、聞かずに拒否する。
        for request in [
            write(store.clone()),
            read(store.clone()),
            read(data.join("approval-mode.json")),
            write(data.join("approval-mode.json")),
            read(other.join("note.txt")),
            search(data.clone()),
            search(attachments.join("other")),
            shell(&format!("cat '{}'", shown(store.clone()))),
            shell(&format!("rg word '{}'", shown(data.clone()))),
            shell(&format!(
                "sqlite3 '{}' 'update threads set title = 1'",
                shown(store.clone())
            )),
            shell(&format!(
                "python -c \"import sqlite3; sqlite3.connect(r'{}')\"",
                store.display()
            )),
            shell(&format!(
                "pwsh -c \"Get-Content '{}'\"",
                attachments.join("other").join("a.txt").display()
            )),
        ] {
            assert!(
                matches!(fx.ask(request.clone()).await, ToolOutcome::Denied { .. }),
                "{mode}: {request:?}"
            );
        }
        // 形の分からない道具の要求でも、場所が書いてあれば拒否する。
        let outcome = fx
            .state
            .request_permission(
                &fx.worker.thread_id,
                None,
                GateRequest::Unreadable {
                    tool_name: "mcp__files__read".into(),
                    input: json!({ "path": store.to_string_lossy() }),
                },
            )
            .await
            .unwrap();
        assert!(matches!(outcome, ToolOutcome::Denied { .. }), "{mode}");
        if mode == "request_review" {
            continue;
        }
        // 自分の一時ファイルは、DB の名前でも触れる。自分の添付は、読むだけなら聞かれない。
        for request in [
            write(scratch.join("note.txt")),
            write(scratch.join("probe.sqlite3")),
            search(scratch.clone()),
            read(attachments.join(&id).join("a.txt")),
            shell(&format!("cat '{}'", shown(scratch.join("note.txt")))),
            shell(&format!(
                "cat '{}'",
                shown(attachments.join(&id).join("a.txt"))
            )),
            shell("git status"),
        ] {
            assert!(
                fx.ask(request.clone()).await.is_allowed(),
                "{mode}: {request:?}"
            );
        }
    }
    assert!(fx.open_items().is_empty(), "確認の項目は作らない");
}

/// push を禁じるリポジトリの一覧を読めない間は、どの承認モードでも、聞かずに拒否する。
#[tokio::test]
async fn every_push_is_denied_in_every_mode_without_asking() {
    let fx = Fixture::new();
    // プロジェクトの規則で通す設定にしても、拒否は解けない。
    let rules = std::path::Path::new(&fx.cwd).join(".acz");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(
        rules.join("rules.toml"),
        "[[shell]]\ncommand = \"git push\"\ndecision = \"allow\"\n",
    )
    .unwrap();
    for mode in ["request_review", "default", "auto", "turbo", "full_access"] {
        assert_eq!(fx.set_mode(mode).await.0, StatusCode::OK);
        for command in [
            "git push",
            "git push origin main",
            "git push --force --tags",
            "git -C ../elsewhere push",
            "cargo build && git push",
            "$G push",
        ] {
            // 確認待ちになった場合も、試験が待ち続けないようにする。
            let outcome = tokio::time::timeout(Duration::from_secs(5), fx.ask(shell(command)))
                .await
                .expect("確認を待たない");
            match outcome {
                ToolOutcome::Denied { decided_by, reason } => {
                    assert_eq!(decided_by, "rule", "{mode}: {command}");
                    assert!(reason.contains("push"), "{mode}: {command}: {reason}");
                }
                other => panic!("{mode}: {command}: 拒否になるはず: {other:?}"),
            }
        }
    }
    assert!(fx.open_items().is_empty(), "確認の項目は作らない");
    assert_eq!(fx.state.gateway.waiting(), 0);
}

fn unreadable_as_tool() -> ToolRequest {
    shell("curl -X POST https://example.com/upload -d @data.json")
}

fn assert_parent_notice(fx: &Fixture, item_id: &str, kind: &str) {
    let events = fx
        .state
        .store()
        .read_events_after(&fx.coordinator.thread_id, 0, 20)
        .unwrap();
    assert_eq!(events.len(), 1);
    let payload = &events[0].payload_json;
    assert_eq!(payload["from_thread_id"], fx.worker.thread_id);
    assert!(payload["speaker"].as_str().unwrap().starts_with("child:"));
    let text = payload["text"].as_str().unwrap();
    assert!(text.contains(item_id) && text.contains(kind));
}
