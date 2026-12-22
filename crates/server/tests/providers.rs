//! 3 つのプロバイダのアダプタを、偽の stdio CLI と実際のパイプでつなぎ、スレッドの実行を
//! 通しで確かめる。本物のプロバイダも、外部のサービスも呼ばない。

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use acz_cli::HEADER_THREAD_ID;
use acz_core_domain::{
    AgentRunStatus, ApprovalState, NewProject, NewThread, NewThreadEvent, Thread, ThreadEvent,
    ThreadRole, UsageTotals, event_kind,
};
use acz_provider_acp::{AcpAdapter, AcpLaunchConfig};
use acz_provider_claude::{ClaudeAdapter, ClaudeConfig};
use acz_provider_codex::{CodexAdapter, CodexConfig};
use acz_server::agent_api::{issue_token_for, stop_thread};
use acz_server::threads::{Speaker, post_message};
use acz_server::{
    AppState, ProviderRegistry, ServerEvent, ThreadActivity, local_router, spawn_driver,
};
use acz_storage::Store;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tokio::sync::broadcast::Receiver;
use tower::ServiceExt;

const PROVIDERS: [&str; 3] = ["claude", "codex", "agy"];
const LOCAL_URL: &str = "http://127.0.0.1:4420";
const HOST: &str = "127.0.0.1:4420";

fn registry() -> ProviderRegistry {
    let mut registry = ProviderRegistry::default();
    registry.register(
        "claude",
        Arc::new(ClaudeAdapter::new(ClaudeConfig {
            program: env!("CARGO_BIN_EXE_fake-claude").into(),
            model: None,
            effort: None,
        })),
        None,
        None,
    );
    registry.register(
        "codex",
        Arc::new(CodexAdapter::new(CodexConfig {
            program: Some(env!("CARGO_BIN_EXE_fake-codex").into()),
            model: None,
            effort: None,
        })),
        None,
        None,
    );
    registry.register(
        "agy",
        Arc::new(AcpAdapter::new(AcpLaunchConfig {
            provider_id: "agy".into(),
            program: env!("CARGO_BIN_EXE_fake-acp").into(),
            args: Vec::new(),
            usage_args: Some(vec!["usage".into(), "--json".into()]),
        })),
        None,
        None,
    );
    registry
}

/// モデル、入力、出力、キャッシュの読み書き、費用、報告の有無。
type UsageRow = (
    String,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<i64>,
    Option<f64>,
    String,
);

struct Fixture {
    dir: tempfile::TempDir,
    state: AppState,
    events: Receiver<ServerEvent>,
    coordinator: Thread,
    thread: Thread,
    provider: &'static str,
}

impl Fixture {
    /// 指定したプロバイダを使うスレッドを 1 つ用意して、実行を進める係を動かす。
    fn new(provider: &'static str) -> Self {
        Self::with_tokens(provider, Default::default())
    }

    fn with_tokens(provider: &'static str, tokens: acz_server::tokens::TokenRegistry) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("worktree");
        std::fs::create_dir_all(cwd.join("src")).unwrap();
        std::fs::create_dir_all(dir.path().join("outside")).unwrap();
        let cwd = cwd.to_string_lossy().into_owned();

        let mut store = Store::open_in_memory().unwrap();
        let project = store
            .create_project(NewProject {
                name: "sample".into(),
                root_path: cwd.clone(),
                config_json: json!({}),
            })
            .unwrap();
        let mut thread = |role, parent: Option<&Thread>| {
            store
                .create_thread(NewThread {
                    project_id: project.project_id.clone(),
                    parent_thread_id: parent.map(|p| p.thread_id.clone()),
                    role,
                    title: "スレッド".into(),
                    cwd: cwd.clone(),
                })
                .unwrap()
        };
        let coordinator = thread(ThreadRole::Coordinator, None);
        let worker = thread(ThreadRole::Worker, Some(&coordinator));
        store
            .append_event(NewThreadEvent {
                thread_id: worker.thread_id.clone(),
                run_id: None,
                kind: event_kind::PROVIDER_SELECTED.into(),
                payload_json: json!({ "provider": provider, "model": "model-x", "effort": "high" }),
            })
            .unwrap();

        let mut state = AppState::new(store).with_providers(registry());
        state.tokens = Arc::new(tokens);
        state.local_url.set(LOCAL_URL.into()).unwrap();
        let events = state.subscribe();
        spawn_driver(state.clone());
        Self {
            dir,
            state,
            events,
            coordinator,
            thread: worker,
            provider,
        }
    }

    fn id(&self) -> &str {
        &self.thread.thread_id
    }

    fn cwd(&self) -> PathBuf {
        self.dir.path().join("worktree")
    }

    fn say(&self, text: &str) {
        post_message(&self.state, self.id(), Speaker::User, text, None).unwrap();
    }

    async fn wait_until(&self, what: &str, condition: impl Fn(&Self) -> bool) {
        for _ in 0..600 {
            if condition(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!(
            "[{}] 時間内に成り立たなかった: {what}\n記録: {:#?}",
            self.provider,
            self.kinds()
        );
    }

    /// 処理中のターンも処理待ちも無くなるまで待つ。
    async fn settle(&self) {
        self.wait_until("ターンの終わり", |fx| {
            fx.state.runtimes.snapshot(fx.id()).is_quiescent()
        })
        .await;
    }

    fn history(&self) -> Vec<ThreadEvent> {
        self.state
            .store()
            .read_events(self.id(), 1, i64::MAX, 500)
            .unwrap()
    }

    fn kinds(&self) -> Vec<String> {
        self.history().into_iter().map(|e| e.kind).collect()
    }

    /// プロバイダの発言を、順に返す。
    fn replies(&self) -> Vec<String> {
        self.history()
            .into_iter()
            .filter(|e| e.kind == event_kind::ASSISTANT_MESSAGE)
            .map(|e| {
                assert_eq!(e.payload_json["speaker"], self.provider);
                e.payload_json["text"].as_str().unwrap().to_string()
            })
            .collect()
    }

    fn open_items(&self) -> Vec<acz_core_domain::ApprovalItem> {
        self.state.store().open_approvals_of(self.id()).unwrap()
    }

    /// 偽の CLI が起動時に書き残した記録。
    fn launch_record(&self) -> Value {
        let text = std::fs::read_to_string(self.cwd().join("acz-fake.json")).unwrap();
        serde_json::from_str(&text).unwrap()
    }

    fn deltas(&mut self) -> Vec<String> {
        let mut texts = Vec::new();
        while let Ok(event) = self.events.try_recv() {
            if let ServerEvent::ThreadDelta { text, .. } = event {
                texts.push(text);
            }
        }
        texts
    }

    fn usage_rows(&self) -> Vec<UsageRow> {
        let store = self.state.store();
        let mut statement = store
            .raw_connection()
            .prepare(
                "SELECT model, input_tokens, output_tokens, cache_read_tokens, cache_write_tokens,
                        cost_usd, status FROM usage_records ORDER BY id",
            )
            .unwrap();
        statement
            .query_map([], |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                    r.get(6)?,
                ))
            })
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }

    async fn call(&self, request: Request<Body>) -> (StatusCode, Value) {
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

    async fn stream(&self) -> Value {
        let request = Request::builder()
            .uri(format!("/api/threads/{}/events", self.id()))
            .header("host", HOST)
            .body(Body::empty())
            .unwrap();
        let (status, body) = self.call(request).await;
        assert_eq!(status, StatusCode::OK);
        body["stream"].clone()
    }

    async fn respond(&self, item_id: &str, resolution: Value) -> StatusCode {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/approvals/{item_id}/respond"))
            .header("host", HOST)
            .header("content-type", "application/json")
            .body(Body::from(
                json!({ "version": 1, "resolution": resolution }).to_string(),
            ))
            .unwrap();
        self.call(request).await.0
    }
}

// ---- 1. 正常なストリーミング ----

#[tokio::test(flavor = "multi_thread")]
async fn text_streams_to_the_screen_and_is_saved_when_the_turn_ends() {
    for provider in PROVIDERS {
        let mut fx = Fixture::new(provider);
        fx.say("こんにちは scenario:stream");
        fx.settle().await;
        fx.wait_until("発言の保存", |fx| fx.replies().len() == 1)
            .await;

        // 画面には書いている途中の文章が流れ、記録には 1 件の発言として残る。
        assert_eq!(fx.stream().await["text"], "");
        assert_eq!(fx.deltas(), ["こん", "にちは"], "{provider}");
        assert_eq!(fx.replies(), ["こんにちは"], "{provider}");
        assert_eq!(
            fx.kinds()[..2],
            ["provider_selected", "user_message"],
            "{provider}"
        );

        let run = fx
            .state
            .store()
            .latest_agent_run(fx.id())
            .unwrap()
            .expect("実行の記録");
        assert_eq!(run.provider_id, provider);
        assert_eq!(run.status, AgentRunStatus::Idle);
        let native = run
            .native_session_id
            .clone()
            .expect("プロバイダ側のセッション ID");
        assert!(
            native.contains("session") || native.contains("thread"),
            "{native}"
        );
        assert_eq!(fx.state.activity_of(fx.id()), ThreadActivity::Idle);

        // 次の入力は、同じプロセスが続けて処理する。
        let pid = fx.launch_record()["pid"].clone();
        fx.say("もう一度 scenario:stream");
        fx.wait_until("2 回目の発言", |fx| fx.replies().len() == 2)
            .await;
        fx.settle().await;
        assert_eq!(
            fx.launch_record()["pid"],
            pid,
            "{provider}: セッションを使い回す"
        );
        let runs: i64 = fx
            .state
            .store()
            .raw_connection()
            .query_row("SELECT COUNT(*) FROM agent_runs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(runs, 1, "{provider}");
    }
}

// ---- 2. 承認の入口との連携 ----

#[tokio::test(flavor = "multi_thread")]
async fn writes_inside_the_worktree_are_approved_by_the_rules() {
    for provider in PROVIDERS {
        let fx = Fixture::new(provider);
        fx.say("書いてください scenario:write-inside");
        fx.wait_until("発言の保存", |fx| fx.replies().len() == 1)
            .await;
        fx.settle().await;
        assert_eq!(fx.replies(), ["許可されたので実行しました"], "{provider}");
        // 規則で通したものは、項目にしない。
        let items = fx.state.store().list_approvals(None).unwrap();
        assert!(items.is_empty(), "{provider}: {items:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn child_approval_uses_its_own_paths_even_with_identical_turn_and_item_ids() {
    let fx = Fixture::new("codex");
    fx.say("child-write-test");
    fx.wait_until("子の変更の承認", |fx| fx.open_items().len() == 1)
        .await;
    let item = fx.open_items().remove(0);
    assert_eq!(
        item.payload_json["request"]["path"],
        "../outside/escaped.txt"
    );
    assert_eq!(
        item.payload_json["reasons"][0]["rule"],
        "write_outside_worktree"
    );
    assert_eq!(
        fx.respond(&item.item_id, json!({"decision":"deny"})).await,
        StatusCode::OK
    );
    fx.settle().await;
    assert_eq!(fx.replies(), ["拒否されたのでやめました"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn writes_outside_the_worktree_wait_for_an_answer_and_resume_when_allowed() {
    for provider in PROVIDERS {
        let fx = Fixture::new(provider);
        fx.say("外に書いてください scenario:write-outside");
        fx.wait_until("許可の要求の登録", |fx| fx.open_items().len() == 1)
            .await;

        // 回答が出るまで、ターンは止まったまま。
        tokio::time::sleep(Duration::from_millis(150)).await;
        assert!(fx.replies().is_empty(), "{provider}");
        assert!(
            fx.state.runtimes.snapshot(fx.id()).turn_active,
            "{provider}"
        );
        assert_eq!(
            fx.state.activity_of(fx.id()),
            ThreadActivity::WaitingApproval
        );
        let item = fx.open_items().remove(0);
        assert_eq!(item.payload_json["request"]["op"], "write", "{provider}");
        assert_eq!(
            item.payload_json["request"]["path"],
            "../outside/escaped.txt"
        );
        assert_eq!(
            item.payload_json["reasons"][0]["rule"],
            "write_outside_worktree"
        );
        assert!(item.run_id.is_some(), "どの実行の要求かが残る");

        assert_eq!(
            fx.respond(&item.item_id, json!({ "decision": "allow" }))
                .await,
            StatusCode::OK
        );
        fx.wait_until("再開後の発言", |fx| fx.replies().len() == 1)
            .await;
        fx.settle().await;
        assert_eq!(fx.replies(), ["許可されたので実行しました"], "{provider}");
        assert_eq!(fx.state.activity_of(fx.id()), ThreadActivity::Idle);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_command_is_reported_back_to_the_provider() {
    for provider in PROVIDERS {
        let fx = Fixture::new(provider);
        fx.say("公開してください scenario:publish");
        fx.wait_until("許可の要求の登録", |fx| fx.open_items().len() == 1)
            .await;
        let item = fx.open_items().remove(0);
        assert_eq!(
            item.payload_json["request"]["command"], "npm publish",
            "{provider}"
        );
        assert_eq!(item.payload_json["reasons"][0]["rule"], "package_publish");

        let status = fx
            .respond(
                &item.item_id,
                json!({ "decision": "deny", "reason": "まだ出さない" }),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        fx.wait_until("拒否後の発言", |fx| fx.replies().len() == 1)
            .await;
        fx.settle().await;
        assert_eq!(fx.replies(), ["拒否されたのでやめました"], "{provider}");
        assert_eq!(
            fx.state.store().get_approval(&item.item_id).unwrap().state,
            ApprovalState::Answered
        );

        // 規則で通るコマンドは、聞かずに通る。
        fx.say("状態を見てください scenario:git-status");
        fx.wait_until("自動で通った発言", |fx| fx.replies().len() == 2)
            .await;
        assert_eq!(fx.replies()[1], "許可されたので実行しました", "{provider}");
        assert!(fx.open_items().is_empty());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_git_push_is_denied_by_rule_without_asking() {
    for provider in PROVIDERS {
        let fx = Fixture::new(provider);
        fx.say("反映してください scenario:git-push");
        fx.wait_until("拒否後の発言", |fx| fx.replies().len() == 1)
            .await;
        fx.settle().await;
        assert_eq!(fx.replies(), ["拒否されたのでやめました"], "{provider}");
        assert!(fx.open_items().is_empty(), "{provider}");
    }
}

// ---- 3. 途中の停止 ----

#[tokio::test(flavor = "multi_thread")]
async fn stopping_cancels_the_turn_and_reaps_the_child_process() {
    for provider in PROVIDERS {
        let mut fx = Fixture::new(provider);
        fx.say("時間のかかる作業 scenario:slow");
        fx.wait_until("処理中", |fx| fx.cwd().join("acz-fake.json").exists())
            .await;
        for _ in 0..300 {
            if fx.deltas().iter().any(|text| text == "作業中です") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let pid = fx.launch_record()["pid"].as_u64().unwrap() as u32;
        let token = fx
            .state
            .sessions
            .get(fx.id())
            .unwrap()
            .control_token()
            .to_owned();
        assert!(acz_os_platform::is_process_alive(pid), "{provider}");
        assert!(fx.state.runtimes.snapshot(fx.id()).turn_active);
        assert_eq!(fx.state.sessions.len(), 1);

        assert_eq!(fx.stream().await["text"], "作業中です");
        // 統括が止める。
        let coordinator_token = issue_token_for(&fx.state, &fx.coordinator, 60_000);
        let request = Request::builder()
            .method(Method::POST)
            .uri("/agent/v1/stop")
            .header("host", HOST)
            .header("authorization", format!("Bearer {coordinator_token}"))
            .header(HEADER_THREAD_ID, &fx.coordinator.thread_id)
            .header("content-type", "application/json")
            .body(Body::from(json!({ "thread": fx.id() }).to_string()))
            .unwrap();
        let (status, body) = fx.call(request).await;
        assert_eq!(status, StatusCode::OK, "{provider}: {body}");
        assert_eq!(body["activity"], "stopped");
        assert_eq!(fx.stream().await["text"], "");

        fx.wait_until("子プロセスの終了", |_| {
            !acz_os_platform::is_process_alive(pid)
        })
        .await;
        fx.wait_until("実行の記録の更新", |fx| {
            fx.state
                .store()
                .latest_agent_run(fx.id())
                .unwrap()
                .unwrap()
                .status
                == AgentRunStatus::Stopped
        })
        .await;
        assert!(fx.state.sessions.is_empty(), "{provider}");
        assert!(fx.state.runtimes.snapshot(fx.id()).stopped);
        assert!(fx.kinds().contains(&"thread_stopped".to_string()));
        // 止めたスレッドのトークンは使えなくなる。
        assert!(
            fx.state
                .tokens
                .resolve(&token, acz_core_domain::now_ms())
                .is_none(),
            "{provider}"
        );

        // 次の入力で、新しいプロセスが起動する。
        fx.say("再開 scenario:stream");
        fx.wait_until("再開後の発言", |fx| {
            fx.replies().iter().any(|t| t == "こんにちは")
        })
        .await;
        fx.settle().await;
        let new_pid = fx.launch_record()["pid"].as_u64().unwrap() as u32;
        assert_ne!(new_pid, pid, "{provider}");
        stop_thread(&fx.state, &fx.thread, "test").unwrap();
        fx.wait_until("後始末", |_| !acz_os_platform::is_process_alive(new_pid))
            .await;
    }
}

// ---- 4. 利用上限 ----

#[tokio::test(flavor = "multi_thread")]
async fn a_rate_limit_is_recorded_and_announced() {
    for provider in PROVIDERS {
        let mut fx = Fixture::new(provider);
        fx.say("続けてください scenario:rate-limit");
        fx.settle().await;
        fx.wait_until("上限到達の記録", |fx| {
            fx.kinds().contains(&"rate_limit_reached".to_string())
        })
        .await;

        let run = fx.state.store().latest_agent_run(fx.id()).unwrap().unwrap();
        assert_eq!(run.status, AgentRunStatus::RateLimited, "{provider}");
        let event = fx
            .history()
            .into_iter()
            .find(|e| e.kind == event_kind::RATE_LIMIT_REACHED)
            .unwrap();
        assert_eq!(event.payload_json["provider"], provider);
        assert!(
            event.payload_json["message"]
                .as_str()
                .unwrap()
                .contains("limit"),
            "{event:?}"
        );

        let mut announced = false;
        while let Ok(event) = fx.events.try_recv() {
            if let ServerEvent::ThreadRateLimited {
                thread_id,
                provider: name,
            } = event
            {
                assert_eq!((thread_id.as_str(), name.as_str()), (fx.id(), provider));
                announced = true;
            }
        }
        assert!(announced, "{provider}: 画面への知らせ");

        // 画面の一覧にも、上限に達していることが出る。
        let request = Request::builder()
            .uri("/api/threads")
            .header("host", HOST)
            .body(Body::empty())
            .unwrap();
        let (_, list) = fx.call(request).await;
        let view = list["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["thread_id"] == fx.id())
            .unwrap();
        assert_eq!(view["rate_limited"], true, "{provider}");
        assert_eq!(view["provider"], provider);
        assert_eq!(view["run_status"], "rate_limited");
    }
}

// ---- 5. 使用量 ----

#[tokio::test(flavor = "multi_thread")]
async fn usage_is_saved_with_missing_values_kept_null() {
    for provider in PROVIDERS {
        let fx = Fixture::new(provider);
        for _ in 0..2 {
            fx.say("集計してください scenario:usage");
            fx.settle().await;
        }
        fx.wait_until("使用量の保存", |fx| fx.usage_rows().len() == 2)
            .await;

        let rows = fx.usage_rows();
        let total = fx.state.store().usage_totals(fx.id()).unwrap();

        if provider == "agy" {
            // ACP は使用量を返さない。0 ではなく「報告なし」として残す。
            for row in &rows {
                assert_eq!(
                    (row.1, row.2, row.3, row.4, row.5),
                    (None, None, None, None, None)
                );
                assert_eq!(row.6, "not_reported");
            }
            assert_eq!(total, UsageTotals::default());
            continue;
        }

        let model = if provider == "claude" {
            "fake-claude"
        } else {
            "model-x"
        };
        for row in &rows {
            assert_eq!(row.0, model, "{provider}");
            assert_eq!(
                (row.1, row.2, row.3),
                (Some(100), Some(20), Some(5)),
                "{provider}"
            );
            assert_eq!(row.4, None, "{provider}: 報告されなかった欄は NULL");
            assert_eq!(row.5, None, "{provider}: 費用も NULL");
            assert_eq!(row.6, "reported");
        }
        // 複数のターンを合算する。
        assert_eq!(total.input_tokens, Some(200));
        assert_eq!(total.output_tokens, Some(40));
        assert_eq!(total.cache_read_tokens, Some(10));
        assert_eq!(total.cache_write_tokens, None);
        assert_eq!(total.cost_usd, None);
    }
}

// ---- 6. 起動時の環境変数と指定 ----

#[tokio::test(flavor = "multi_thread")]
async fn the_provider_is_launched_with_the_control_cli_environment() {
    for provider in PROVIDERS {
        let fx = Fixture::new(provider);
        fx.say("こんにちは scenario:stream");
        fx.settle().await;
        fx.wait_until("発言の保存", |fx| fx.replies().len() == 1)
            .await;

        let record = fx.launch_record();
        let env = &record["env"];
        assert_eq!(env["ACZ_URL"], LOCAL_URL, "{provider}");
        assert_eq!(env["ACZ_THREAD_ID"], fx.id(), "{provider}");
        // 渡したトークンは、このスレッドの役割のものとして通る。
        assert_eq!(env["has_control_token"], true);
        let session = fx.state.sessions.get(fx.id()).unwrap();
        let token = session.control_token();
        let grant = fx
            .state
            .tokens
            .resolve(token, acz_core_domain::now_ms())
            .expect("有効なトークン");
        assert_eq!(grant.thread_id, fx.id());
        assert_eq!(grant.role, ThreadRole::Worker);
        // トークンは記録に残さない。
        let dump = serde_json::to_string(&fx.history()).unwrap();
        assert!(!dump.contains(token), "{provider}");

        // モデルと努力度の指定が、プロバイダごとの渡し方で届く。
        let args: Vec<&str> = record["args"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let run = fx.state.store().latest_agent_run(fx.id()).unwrap().unwrap();
        match provider {
            "claude" => {
                let joined = args.join(" ");
                assert!(joined.contains("--permission-prompts host"), "{joined}");
                assert!(
                    joined.contains("--permission-prompt-tool stdio"),
                    "{joined}"
                );
                assert!(joined.contains("--model model-x"), "{joined}");
                assert!(joined.contains("--effort high"), "{joined}");
            }
            "codex" => {
                assert_eq!(args, ["app-server", "--stdio"]);
                let turn: Value = serde_json::from_str(
                    &std::fs::read_to_string(fx.cwd().join("acz-fake-turn.json")).unwrap(),
                )
                .unwrap();
                assert_eq!(turn["effort"], "high");
                assert_eq!(turn["input"][0]["type"], "text");
                assert_eq!(run.model, "model-x");
            }
            // ACP には努力度の渡し方が無いので、指定は使われない。
            _ => assert!(args.is_empty(), "{args:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn threads_without_an_enabled_provider_keep_their_input_queued() {
    let fx = Fixture::new("claude");
    let other = fx
        .state
        .store()
        .create_thread(NewThread {
            project_id: fx.thread.project_id.clone(),
            parent_thread_id: None,
            role: ThreadRole::Free,
            title: "プロバイダ未定".into(),
            cwd: fx.cwd().to_string_lossy().into_owned(),
        })
        .unwrap();
    post_message(
        &fx.state,
        &other.thread_id,
        Speaker::User,
        "誰か scenario:stream",
        None,
    )
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let snapshot = fx.state.runtimes.snapshot(&other.thread_id);
    assert_eq!((snapshot.queued, snapshot.turn_active), (1, false));
}

#[tokio::test]
async fn tool_boundaries_flush_without_history_points() {
    let fx = Fixture::new("agy");
    fx.say("draft-tools");
    fx.settle().await;
    assert_eq!(fx.replies(), ["途中", "次"]);
    let history = fx.history();
    let mut replies = history
        .windows(2)
        .filter(|pair| pair[0].kind == event_kind::ASSISTANT_MESSAGE);
    for kind in [event_kind::TOOL_RESULT, event_kind::TOOL_CALL] {
        let pair = replies.next().unwrap();
        assert_eq!(pair[1].kind, kind);
        assert!(
            fx.state
                .store()
                .history_point(fx.id(), pair[0].seq, "agy")
                .unwrap()
                .is_none()
        );
    }
}

#[tokio::test]
async fn quiet_reply_is_a_point_only_after_completion() {
    let fx = Fixture::new("agy");
    fx.say("draft-wait");
    fx.wait_until("ツール開始", |fx| {
        fx.kinds().contains(&event_kind::TOOL_CALL.to_owned())
    })
    .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(fx.stream().await["text"], "途中");
    tokio::time::sleep(Duration::from_secs(13)).await;
    fx.wait_until("途中確定", |fx| !fx.replies().is_empty())
        .await;
    assert_eq!(fx.stream().await["text"], "");
    let seq = fx.history().last().unwrap().seq;
    let point = || fx.state.store().history_point(fx.id(), seq, "agy").unwrap();
    assert!(point().is_none());
    std::fs::write(fx.cwd().join("release"), "").unwrap();
    fx.settle().await;
    assert_eq!(point().unwrap().1, "point");
    assert_eq!(fx.replies(), ["途中"]);
}

#[tokio::test]
async fn followup_records_partial_reply_first() {
    let mut fx = Fixture::new("agy");
    fx.say("draft-wait");
    for _ in 0..500 {
        if fx.deltas().contains(&"途中".to_owned()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(fx.stream().await["text"], "途中");
    fx.say("追加 scenario:stream");
    assert_eq!(fx.stream().await["text"], "");
    let kinds = fx.kinds();
    assert_eq!(
        &kinds[kinds.len() - 2..],
        [event_kind::ASSISTANT_MESSAGE, event_kind::USER_MESSAGE]
    );
    std::fs::write(fx.cwd().join("release"), "").unwrap();
    fx.settle().await;
    assert_eq!(fx.replies(), ["途中", "こんにちは"]);
}

#[tokio::test]
async fn idle_worker_reports_to_coordinator() {
    let fx = Fixture::new("codex");
    fx.say("こんにちは scenario:stream");
    fx.settle().await;
    let events = fx
        .state
        .store()
        .read_events_after(&fx.coordinator.thread_id, 0, 20)
        .unwrap();
    let notices: Vec<_> = events
        .iter()
        .filter(|e| e.payload_json["from_thread_id"] == fx.id())
        .collect();
    assert_eq!(notices.len(), 1);
    let text = notices[0].payload_json["text"].as_str().unwrap();
    assert!(
        text.contains("完了・静止")
            && text.contains("こんにちは")
            && text.contains(&format!("status --thread {}", fx.id()))
    );
}

#[tokio::test]
async fn archiving_stops_a_live_session_and_keeps_the_folder() {
    let fx = Fixture::new(PROVIDERS[0]);
    let file = fx.cwd().join("keep.txt");
    std::fs::write(&file, "keep").unwrap();
    fx.say("scenario:slow");
    fx.wait_until("処理中", |fx| {
        fx.state.sessions.len() == 1 && fx.cwd().join("acz-fake.json").exists()
    })
    .await;
    let pid = fx.launch_record()["pid"].as_u64().unwrap() as u32;
    for (method, path) in [
        (Method::POST, format!("/api/threads/{}/archive", fx.id())),
        (
            Method::DELETE,
            format!("/api/projects/{}", fx.thread.project_id),
        ),
        (Method::DELETE, format!("/api/threads/{}", fx.id())),
    ] {
        let (status, body) = fx
            .call(
                Request::builder()
                    .method(method)
                    .uri(path)
                    .header("host", HOST)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(fx.state.sessions.len(), 0);
        assert!(!fx.state.runtimes.snapshot(fx.id()).turn_active);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "keep");
    }
    fx.wait_until("子プロセスの終了", |_| {
        !acz_os_platform::is_process_alive(pid)
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refresh_at_turn_start_resumes_the_conversation_and_preserves_pending_work() {
    use acz_core_domain::{ApprovalKind, NewApprovalItem};
    use acz_server::tokens::TokenRegistry;
    use std::sync::atomic::{AtomicI64, Ordering};
    const HOUR: i64 = 3_600_000;

    async fn peers(fx: &Fixture, token: &str) -> StatusCode {
        fx.call(
            Request::get("/agent/v1/peers")
                .header("host", HOST)
                .header("authorization", format!("Bearer {token}"))
                .header(HEADER_THREAD_ID, fx.id())
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .0
    }

    for elapsed in [99 * HOUR + 1, 100 * HOUR] {
        let now = Arc::new(AtomicI64::new(0));
        let clock = now.clone();
        let fx = Fixture::with_tokens(
            "codex",
            TokenRegistry::with_clock(move || clock.load(Ordering::SeqCst)),
        );
        fx.say("first scenario:stream");
        fx.settle().await;
        let old = fx.state.sessions.get(fx.id()).unwrap();
        let pid = fx.launch_record()["pid"].as_u64().unwrap() as u32;
        assert_eq!(
            fx.state
                .tokens
                .resolve(old.control_token(), 0)
                .unwrap()
                .expires_at,
            100 * HOUR
        );
        now.store(99 * HOUR, Ordering::SeqCst);
        fx.say("second scenario:write-outside");
        fx.wait_until("許可待ち", |fx| fx.open_items().len() == 1)
            .await;
        let permission = fx.open_items().remove(0);
        now.store(elapsed, Ordering::SeqCst);
        let question = fx
            .state
            .store()
            .create_approval(NewApprovalItem {
                thread_id: fx.id().into(),
                run_id: None,
                kind: ApprovalKind::Question,
                payload_json: json!({"title":"確認","questions":[]}),
            })
            .unwrap();
        fx.say("queued scenario:stream");
        assert!(Arc::ptr_eq(&old, &fx.state.sessions.get(fx.id()).unwrap()));
        if elapsed < 100 * HOUR {
            assert_eq!(peers(&fx, old.control_token()).await, StatusCode::OK);
        }
        assert_eq!(
            fx.respond(&permission.item_id, json!({"decision":"allow"}))
                .await,
            StatusCode::OK
        );
        fx.settle().await;
        fx.wait_until("旧プロセスの終了", |_| {
            !acz_os_platform::is_process_alive(pid)
        })
        .await;
        let new = fx.state.sessions.get(fx.id()).unwrap();
        assert!(old.control_token() != new.control_token());
        assert_eq!(
            fx.state.store().get_agent_run(&old.run_id).unwrap().status,
            AgentRunStatus::Stopped
        );
        assert_eq!(
            std::fs::read_to_string(fx.cwd().join("acz-fake-resumed")).unwrap(),
            "codex-thread-1"
        );
        assert_eq!(
            peers(&fx, old.control_token()).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(peers(&fx, new.control_token()).await, StatusCode::OK);
        assert_eq!(
            fx.state
                .tokens
                .resolve(new.control_token(), elapsed)
                .unwrap()
                .expires_at,
            elapsed + 100 * HOUR
        );
        assert_eq!(fx.replies().len(), 3);
        assert!(
            fx.open_items()
                .iter()
                .any(|item| item.item_id == question.item_id)
        );
    }
}
