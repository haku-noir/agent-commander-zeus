//! プロバイダの途中切替（引継ぎ、元のプロバイダへの復帰、再開の失敗）、利用上限のあとの切替、
//! 差分と編集の衝突を、偽の stdio CLI と一時的な Git リポジトリで確かめる。

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use acz_cli::HEADER_THREAD_ID;
use acz_core_domain::{
    AgentRun, AgentRunStatus, NewProject, NewThread, NewThreadEvent, Thread, ThreadEvent,
    ThreadRole, event_kind,
};
use acz_provider_acp::{AcpAdapter, AcpLaunchConfig};
use acz_provider_claude::{ClaudeAdapter, ClaudeConfig};
use acz_provider_codex::{CodexAdapter, CodexConfig};
use acz_server::agent_api::{issue_token_for, stop_thread};
use acz_server::threads::{Speaker, post_message};
use acz_server::{AppState, ProviderRegistry, ServerEvent, local_router, spawn_driver};
use acz_storage::Store;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use tower::ServiceExt;

const HOST: &str = "127.0.0.1:4420";
const HANDOFF_REPLY: &str = "引継ぎを受け取りました";

fn registry() -> ProviderRegistry {
    let mut registry = ProviderRegistry::default();
    registry.register(
        "claude",
        Arc::new(ClaudeAdapter::new(ClaudeConfig {
            program: acz_fake_provider::binary("fake-claude"),
            model: None,
            effort: None,
        })),
        None,
        None,
    );
    registry.register(
        "codex",
        Arc::new(CodexAdapter::new(CodexConfig {
            program: Some(acz_fake_provider::binary("fake-codex")),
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
            program: acz_fake_provider::binary("fake-acp"),
            args: Vec::new(),
            usage_args: None,
        })),
        None,
        None,
    );
    registry
}

fn git(dir: &Path, args: &[&str]) {
    let status = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.invalid",
        ])
        .args(["-c", "commit.gpgsign=false"])
        .args(args)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

struct Fixture {
    dir: tempfile::TempDir,
    state: AppState,
    thread: Thread,
    project_id: String,
}

impl Fixture {
    /// Git のリポジトリを作業フォルダにしたスレッドを 1 つ用意する。
    fn new(provider: &str) -> Self {
        Self::build(provider, false)
    }

    /// `scratch` なら、一時ファイルの置き場所を持つ構成にする。
    fn build(provider: &str, scratch: bool) -> Self {
        Self::with_role(provider, scratch, ThreadRole::Worker)
    }

    fn with_role(provider: &str, scratch: bool, role: ThreadRole) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().join("worktree");
        std::fs::create_dir_all(cwd.join("src")).unwrap();
        git(&cwd, &["init", "-q", "-b", "main"]);
        // 偽の CLI が書き残すファイルは、変更として数えない。
        std::fs::write(cwd.join(".gitignore"), "acz-fake*\n").unwrap();
        std::fs::write(cwd.join("src/settings.rs"), "// 設定\n").unwrap();
        git(&cwd, &["add", "."]);
        git(&cwd, &["commit", "-q", "-m", "最初のコミット"]);
        std::fs::write(cwd.join("src/settings.rs"), "// 設定\n// 保存をつなぐ\n").unwrap();
        let cwd = cwd.to_string_lossy().into_owned();

        let mut store = Store::open_in_memory().unwrap();
        let project = store
            .create_project(NewProject {
                name: "sample".into(),
                root_path: cwd.clone(),
                config_json: json!({}),
            })
            .unwrap();
        let thread = store
            .create_thread(NewThread {
                project_id: project.project_id.clone(),
                parent_thread_id: None,
                role,
                title: "スレッド".into(),
                cwd: cwd.clone(),
            })
            .unwrap();
        store
            .append_event(NewThreadEvent {
                thread_id: thread.thread_id.clone(),
                run_id: None,
                kind: event_kind::PROVIDER_SELECTED.into(),
                payload_json: json!({ "provider": provider }),
            })
            .unwrap();

        let mut state = AppState::new(store).with_providers(registry());
        if scratch {
            state = state.with_scratch_dir(dir.path().join("data").join("scratch"));
            state.agent_path = Some(dir.path().join("fake-agent-tools").to_str().unwrap().into());
        }
        spawn_driver(state.clone());
        Self {
            dir,
            state,
            thread,
            project_id: project.project_id,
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

    fn configure(&self, config: Value) {
        self.state
            .store()
            .set_project_config(&self.project_id, &config)
            .unwrap();
    }

    fn history(&self) -> Vec<ThreadEvent> {
        self.state
            .store()
            .read_events(self.id(), 1, i64::MAX, 500)
            .unwrap()
    }

    fn of_kind(&self, kind: &str) -> Vec<ThreadEvent> {
        self.history()
            .into_iter()
            .filter(|e| e.kind == kind)
            .collect()
    }

    /// プロバイダの発言を、話者つきで順に返す。
    fn replies(&self) -> Vec<(String, String)> {
        self.of_kind(event_kind::ASSISTANT_MESSAGE)
            .into_iter()
            .map(|e| {
                (
                    e.payload_json["speaker"].as_str().unwrap().to_string(),
                    e.payload_json["text"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    fn runs(&self) -> Vec<AgentRun> {
        let ids: Vec<String> = {
            let store = self.state.store();
            let mut statement = store
                .raw_connection()
                .prepare("SELECT run_id FROM agent_runs ORDER BY rowid")
                .unwrap();
            statement
                .query_map([], |r| r.get(0))
                .unwrap()
                .collect::<Result<_, _>>()
                .unwrap()
        };
        ids.iter()
            .map(|id| self.state.store().get_agent_run(id).unwrap())
            .collect()
    }

    fn provider(&self) -> Option<String> {
        acz_server::driver::launch_choice(&self.state, self.id()).map(|c| c.provider)
    }

    /// 偽の CLI が受け取った指示を、受け取った順に返す。
    fn prompts(&self) -> Vec<(String, String)> {
        std::fs::read_to_string(self.cwd().join("acz-fake-prompts.jsonl"))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let record: Value = serde_json::from_str(line).unwrap();
                (
                    record["provider"].as_str().unwrap().to_string(),
                    record["prompt"].as_str().unwrap().to_string(),
                )
            })
            .collect()
    }

    async fn wait_until(&self, what: &str, condition: impl Fn(&Self) -> bool) {
        for _ in 0..800 {
            if condition(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let kinds: Vec<String> = self.history().into_iter().map(|e| e.kind).collect();
        panic!(
            "時間内に成り立たなかった: {what}\n記録: {kinds:#?}\n発言: {:#?}",
            self.replies()
        );
    }

    async fn settle(&self) {
        self.wait_until("ターンの終わり", |fx| {
            fx.state.runtimes.snapshot(fx.id()).is_quiescent()
        })
        .await;
    }

    /// 発言が `count` 件になり、ターンが終わるまで待つ。
    async fn replied(&self, count: usize) {
        self.wait_until("発言の保存", |fx| fx.replies().len() >= count)
            .await;
        self.settle().await;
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

    async fn promote(&self, confirm: bool, agent: bool) -> StatusCode {
        let mut builder = Request::builder()
            .method(Method::POST)
            .uri(format!("/api/threads/{}/promote", self.id()))
            .header("host", HOST)
            .header("origin", format!("http://{HOST}"))
            .header("sec-fetch-site", "same-origin")
            .header("content-type", "application/json");
        if agent {
            let token = issue_token_for(&self.state, &self.thread, 60000);
            builder = builder
                .header("authorization", format!("Bearer {token}"))
                .header(HEADER_THREAD_ID, self.id());
        }
        local_router(self.state.clone(), None)
            .oneshot(
                builder
                    .body(Body::from(json!({"confirm":confirm}).to_string()))
                    .unwrap(),
            )
            .await
            .unwrap()
            .status()
    }

    async fn switch(&self, body: Value) -> (StatusCode, Value) {
        self.call(
            Method::POST,
            &format!("/api/threads/{}/switch-provider", self.id()),
            Some(body),
        )
        .await
    }

    async fn close(&self) {
        stop_thread(&self.state, &self.thread, "test").unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// ---- 切替と、元のプロバイダへの復帰 ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn promotion_preserves_the_same_live_conversation() {
    let fx = Fixture::with_role("codex", false, ThreadRole::Free);
    fx.say("first");
    fx.replied(1).await;
    let before = fx.state.store().get_thread(fx.id()).unwrap();
    let session = fx.state.sessions.get(fx.id()).unwrap();
    let token = session.control_token();
    let status = || async {
        let request = Request::builder()
            .method(Method::POST)
            .uri("/agent/v1/status")
            .header("host", HOST)
            .header("content-type", "application/json")
            .header("authorization", format!("Bearer {token}"))
            .header(HEADER_THREAD_ID, fx.id())
            .body(Body::from("{}"))
            .unwrap();
        local_router(fx.state.clone(), None)
            .oneshot(request)
            .await
            .unwrap()
            .status()
    };
    let path = format!("/api/threads/{}/promote", fx.id());
    assert_eq!(
        fx.call(Method::POST, &path, Some(json!({"confirm":true})))
            .await
            .0,
        StatusCode::FORBIDDEN
    );
    assert_eq!(fx.promote(true, true).await, StatusCode::FORBIDDEN);
    assert_eq!(fx.promote(false, false).await, StatusCode::FORBIDDEN);
    assert_eq!(status().await, StatusCode::FORBIDDEN);
    assert_eq!(fx.promote(true, false).await, StatusCode::OK);
    assert_eq!(status().await, StatusCode::OK);
    assert_eq!(fx.promote(true, false).await, StatusCode::CONFLICT);
    let after = fx.state.store().get_thread(fx.id()).unwrap();
    assert_eq!(after.role, ThreadRole::Coordinator);
    assert_eq!(after.cwd, before.cwd);
    fx.say("second");
    fx.replied(2).await;
    assert!(Arc::ptr_eq(
        &session,
        &fx.state.sessions.get(fx.id()).unwrap()
    ));
    assert_eq!(fx.runs().len(), 1);
    assert_eq!(fx.of_kind(event_kind::THREAD_PROMOTED).len(), 1);
    assert!(fx.of_kind(event_kind::HANDOFF_INJECTED).is_empty());
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn busy_inputs_are_delivered_once_in_provider_order() {
    for provider in ["codex", "claude", "agy"] {
        let fx = Fixture::new(provider);
        fx.say("hold-delivery");
        fx.wait_until("実行中", |f| !f.prompts().is_empty()).await;
        let path = format!("/api/threads/{}/messages", fx.id());
        let (status, queue) = fx
            .call(
                Method::POST,
                &path,
                Some(json!({"text":"later","delivery":"queue"})),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED);
        assert_eq!(
            queue["delivery"],
            if provider != "agy" {
                "staged"
            } else {
                "queued"
            }
        );
        assert_eq!(fx.prompts().len(), 1);
        let (_, now) = fx
            .call(
                Method::POST,
                &path,
                Some(json!({"text":"during","delivery":"now"})),
            )
            .await;
        if provider == "agy" {
            assert_eq!(now["delivery"], "queued");
            assert_eq!(fx.prompts().len(), 1);
            std::fs::write(fx.cwd().join("release-delivery"), "").unwrap();
        } else {
            assert_eq!(now["delivery"], "steered");
        }
        fx.settle().await;
        let prompts = fx.prompts();
        assert_eq!(prompts.len(), 3);
        assert_eq!(prompts[1].1, "during");
        assert_eq!(prompts[2].1, "later");
        if provider == "claude" {
            assert_eq!(fx.replies().len(), 2);
            assert_eq!(fx.replies()[1].1, "after");
        }
        fx.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn refused_steer_goes_to_next_turn_once() {
    let fx = Fixture::new("codex");
    fx.say("hold-delivery");
    fx.wait_until("開始", |f| !f.prompts().is_empty()).await;
    let (_, now) = fx
        .call(
            Method::POST,
            &format!("/api/threads/{}/messages", fx.id()),
            Some(json!({"text":"reject-now","delivery":"now"})),
        )
        .await;
    assert_eq!(now["delivery"], "queued");
    fx.settle().await;
    assert_eq!(fx.prompts().len(), 2);
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn context_is_local_to_the_session_and_refreshes_after_compaction() {
    let fx = Fixture::new("codex");
    let context = || acz_server::threads::current_of(&fx.state, fx.id()).usage["context"].clone();
    let sample = json!({"used":125,"limit":500});
    assert_eq!(context(), Value::Null);
    fx.say("一度目 scenario:usage");
    fx.replied(1).await;
    assert_eq!(context(), sample);
    fx.say("test-compact scenario:usage");
    fx.replied(2).await;
    assert_eq!(context(), Value::Null);
    fx.say("再計測 scenario:usage");
    fx.replied(3).await;
    assert_eq!(context(), sample);
    fx.switch(json!({"provider":"claude"})).await;
    fx.replied(4).await;
    assert_eq!(context(), Value::Null);
    fx.switch(json!({"provider":"codex"})).await;
    fx.replied(5).await;
    assert_eq!(context(), Value::Null);
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_thread_moves_from_claude_to_codex_and_back_with_a_delta() {
    let fx = Fixture::new("claude");
    fx.say("最初の依頼です scenario:usage");
    fx.replied(1).await;

    // Claude から Codex へ。状況の全体を引き継ぐ。
    let (status, body) = fx.switch(json!({ "provider": "codex" })).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    assert_eq!(body["from_provider"], "claude");
    assert_eq!(body["handoff"], true);
    fx.replied(2).await;
    assert_eq!(
        fx.replies()[1],
        ("codex".to_string(), HANDOFF_REPLY.to_string())
    );

    let injected = fx.of_kind(event_kind::HANDOFF_INJECTED);
    assert_eq!(injected.len(), 1);
    let first = &injected[0].payload_json;
    assert_eq!(
        (
            first["from_provider"].as_str(),
            first["to_provider"].as_str()
        ),
        (Some("claude"), Some("codex"))
    );
    assert_eq!(first["mode"], "full");
    assert_eq!(first["fallback"], false);
    assert!(first["bytes"].as_u64().unwrap() <= 16_000);
    let packet = first["packet"].as_str().unwrap();
    for expected in [
        "# ACZ 引継ぎ",
        "claude から codex へ",
        "- ブランチ: main",
        "src/settings.rs",
        "最初のコミット",
        "[User] 最初の依頼です scenario:usage",
        "[Claude] 集計",
        "省いた会話はありません",
    ] {
        assert!(
            packet.contains(expected),
            "引継ぎに無い: {expected}\n{packet}"
        );
    }
    // 新しいプロバイダは、記録したのと同じ文章を受け取っている。
    assert_eq!(
        fx.prompts().last().unwrap(),
        &("codex".to_string(), packet.to_string())
    );

    // 新しい実行には、切替元の実行が刻まれる。
    let runs = fx.runs();
    assert_eq!(runs.len(), 2);
    assert_eq!(
        (runs[0].provider_id.as_str(), runs[1].provider_id.as_str()),
        ("claude", "codex")
    );
    assert_eq!(
        runs[1].handoff_from_run_id.as_deref(),
        Some(runs[0].run_id.as_str())
    );
    assert_eq!(runs[0].status, AgentRunStatus::Stopped);

    fx.say("コーデックスで続けます scenario:usage");
    fx.replied(3).await;

    // Codex から Claude へ戻る。前のセッションの続きから始め、離れていた間の分だけを渡す。
    let (status, _) = fx.switch(json!({ "provider": "claude" })).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    fx.replied(4).await;
    assert_eq!(
        fx.replies()[3],
        ("claude".to_string(), HANDOFF_REPLY.to_string())
    );

    let injected = fx.of_kind(event_kind::HANDOFF_INJECTED);
    assert_eq!(injected.len(), 2);
    let back = &injected[1].payload_json;
    assert_eq!(back["mode"], "delta");
    assert_eq!(back["fallback"], false);
    let delta = back["packet"].as_str().unwrap();
    assert!(delta.starts_with("# ACZ 引継ぎ（差分）"));
    assert!(
        delta.contains("[User] コーデックスで続けます scenario:usage"),
        "{delta}"
    );
    assert!(delta.contains("[Codex] 集計"));
    assert!(delta.contains("src/settings.rs"), "いまの変更の量: {delta}");
    assert!(
        !delta.contains("最初の依頼です"),
        "相手が覚えている分は渡さない: {delta}"
    );
    assert!(!delta.contains("## 2. 作業場所の状態"));

    let record: Value =
        serde_json::from_str(&std::fs::read_to_string(fx.cwd().join("acz-fake.json")).unwrap())
            .unwrap();
    let args: Vec<&str> = record["args"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        args.join(" ").contains("--resume claude-session-1"),
        "{args:?}"
    );
    let runs = fx.runs();
    assert_eq!(runs.len(), 3);
    assert_eq!(
        runs[2].handoff_from_run_id.as_deref(),
        Some(runs[1].run_id.as_str())
    );

    // スレッドの使用量は、プロバイダをまたいで合算する。
    let totals = fx.state.store().usage_totals(fx.id()).unwrap();
    assert_eq!(totals.input_tokens, Some(200));
    assert_eq!(totals.output_tokens, Some(40));
    assert_eq!(totals.cost_usd, None);
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_resume_falls_back_to_the_full_packet() {
    for (home, away) in [("claude", "codex"), ("codex", "agy"), ("agy", "claude")] {
        let fx = Fixture::new(home);
        fx.say("最初の依頼です scenario:stream");
        fx.replied(1).await;
        fx.switch(json!({ "provider": away })).await;
        fx.replied(2).await;

        // 元のプロバイダの側で、前のセッションが失われた。
        fx.state
            .store()
            .raw_connection()
            .execute(
                "UPDATE agent_runs SET native_session_id = 'gone' WHERE provider_id = ?1",
                [home],
            )
            .unwrap();
        let (status, _) = fx.switch(json!({ "provider": home })).await;
        assert_eq!(status, StatusCode::ACCEPTED, "{home}");
        fx.replied(3).await;
        assert_eq!(
            fx.replies()[2],
            (home.to_string(), HANDOFF_REPLY.to_string()),
            "{home}"
        );

        // 最後に渡したのは、状況の全体。最初の会話も含む。
        let injected = fx.of_kind(event_kind::HANDOFF_INJECTED);
        let last = &injected.last().unwrap().payload_json;
        assert_eq!(last["mode"], "full", "{home}");
        let packet = last["packet"].as_str().unwrap();
        assert!(
            packet.contains("[User] 最初の依頼です scenario:stream"),
            "{home}: {packet}"
        );
        assert_eq!(fx.prompts().last().unwrap().1, packet, "{home}");

        if home == "claude" {
            // claude は起動してから再開の失敗が分かるので、差分を渡したあとでやり直す。
            assert_eq!(injected.len(), 3, "切替、差分、やり直し");
            assert_eq!(injected[1].payload_json["mode"], "delta");
            assert_eq!(last["fallback"], true);
        } else {
            // 再開を断られた時点で分かるので、最初から全体を渡す。
            assert_eq!(injected.len(), 2, "{home}");
            assert_eq!(last["fallback"], false);
        }
        // やり直した実行にも、切替元の実行が刻まれる。
        let runs = fx.runs();
        let away_run = runs.iter().find(|run| run.provider_id == away).unwrap();
        let last_run = runs.last().unwrap();
        assert_eq!(last_run.provider_id, home);
        assert_eq!(
            last_run.handoff_from_run_id.as_deref(),
            Some(away_run.run_id.as_str())
        );
        fx.close().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_input_uses_one_full_packet_only_when_resume_fails() {
    for (home, missing) in [
        ("codex", Some("gone")),
        ("agy", Some("gone")),
        ("claude", Some("gone")),
        ("codex", None),
    ] {
        let fx = Fixture::new(home);
        fx.say("保存する依頼 scenario:stream");
        fx.replied(1).await;
        assert!(fx.of_kind(event_kind::HANDOFF_INJECTED).is_empty());
        fx.close().await;
        fx.state
            .store()
            .raw_connection()
            .execute(
                "UPDATE agent_runs SET native_session_id = ?1 WHERE provider_id = ?2",
                (missing, home),
            )
            .unwrap();

        fx.say("再開の依頼 scenario:stream");
        fx.replied(2).await;
        let injected = fx.of_kind(event_kind::HANDOFF_INJECTED);
        assert_eq!(injected.len(), 1, "{home}: {missing:?}");
        let record = &injected[0].payload_json;
        assert_eq!(record["mode"], "full");
        assert_eq!(record["fallback"], true);
        assert_eq!(record["from_provider"], home);
        assert_eq!(record["to_provider"], home);
        let packet = record["packet"].as_str().unwrap();
        assert!(packet.contains("保存する依頼"));
        assert!(!packet.contains("再開の依頼"));
        let sent = fx.prompts().pop().unwrap().1;
        assert!(sent.starts_with(packet));
        assert_eq!(sent.matches("再開の依頼").count(), 1);

        // 新しい実行を正常に再開できれば、同じ状況を重ねて渡さない。
        fx.close().await;
        fx.say("通常の続き scenario:stream");
        fx.replied(3).await;
        assert_eq!(fx.of_kind(event_kind::HANDOFF_INJECTED).len(), 1, "{home}");
        assert_eq!(fx.prompts().pop().unwrap().1, "通常の続き scenario:stream");
        fx.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_packet_honours_project_limits() {
    let fx = Fixture::new("codex");
    fx.configure(json!({
        "handoff_max_tokens": 1500,
    }));
    for n in 0..6 {
        fx.say(&format!(
            "依頼 {n} {} scenario:stream",
            "長い説明".repeat(40)
        ));
        fx.replied(n + 1).await;
    }
    fx.switch(json!({ "provider": "agy" })).await;
    fx.replied(7).await;

    let injected = fx.of_kind(event_kind::HANDOFF_INJECTED);
    let payload = &injected[0].payload_json;
    let packet = payload["packet"].as_str().unwrap();
    assert!(packet.len() <= 1500, "{}", packet.len());
    assert_eq!(payload["bytes"], packet.len());
    // 入りきらない古い会話は省き、読み方を案内する。
    let omitted = payload["omitted"].as_array().expect("省いた範囲");
    let (from, to) = (omitted[0].as_i64().unwrap(), omitted[1].as_i64().unwrap());
    assert!(packet.contains(&format!("seq {from}..{to} omitted")));
    assert!(packet.contains(&format!("acz read --from-seq {from} --to-seq {to}")));
    assert!(!packet.contains("依頼 0 "));
    fx.close().await;
}

// ---- 利用上限のあとの切替 ----

#[tokio::test(flavor = "multi_thread")]
async fn after_a_rate_limit_nothing_switches_unless_asked() {
    let fx = Fixture::new("claude");
    let mut events = fx.state.subscribe();
    fx.say("続けてください scenario:rate-limit");
    fx.wait_until("上限到達", |fx| {
        !fx.of_kind(event_kind::RATE_LIMIT_REACHED).is_empty()
    })
    .await;
    fx.settle().await;

    // 既定では、自動では切り替えない。
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(fx.provider().as_deref(), Some("claude"));
    assert!(fx.of_kind(event_kind::AUTO_FALLBACK_SCHEDULED).is_empty());
    assert!(fx.of_kind(event_kind::HANDOFF_INJECTED).is_empty());

    // 切り替えられないもの。
    let (status, body) = fx.switch(json!({ "provider": "claude" })).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::CONFLICT, Some("already_using"))
    );
    let (status, body) = fx.switch(json!({ "provider": "other" })).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("provider_unknown"))
    );
    let (status, body) = fx.switch(json!({ "profile": "nobody" })).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("profile_not_found"))
    );
    let (status, _) = fx.switch(json!({})).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = fx
        .call(
            Method::POST,
            "/api/threads/missing/switch-provider",
            Some(json!({ "provider": "agy" })),
        )
        .await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    // 手で切り替える。
    let (status, body) = fx
        .switch(json!({ "provider": "agy", "model": "model-y" }))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    fx.replied(1).await;
    assert_eq!(
        fx.replies()[0],
        ("agy".to_string(), HANDOFF_REPLY.to_string())
    );
    let selected = fx.of_kind(event_kind::PROVIDER_SELECTED);
    let switch = &selected.last().unwrap().payload_json;
    assert_eq!(switch["reason"], "manual");
    assert_eq!(switch["model"], "model-y");
    assert_eq!(switch["from_provider"], "claude");

    // 上限に達した実行の状態は残り、スレッドは新しいプロバイダで動ける。
    let runs = fx.runs();
    assert_eq!(runs[0].status, AgentRunStatus::RateLimited);
    assert_eq!(runs[1].status, AgentRunStatus::Idle);
    let (_, list) = fx.call(Method::GET, "/api/threads", None).await;
    let view = &list["threads"][0];
    assert_eq!(view["provider"], "agy");
    assert_eq!(view["rate_limited"], false);
    assert_eq!(view["fallback_pending"], false);

    // 引継ぎの記録は、画面にも知らせる。
    let mut announced = false;
    while let Ok(event) = events.try_recv() {
        if let ServerEvent::ThreadEvent { kind, .. } = event {
            announced |= kind == event_kind::HANDOFF_INJECTED;
        }
    }
    assert!(announced);
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_opted_in_project_falls_back_automatically_after_the_grace_period() {
    let fx = Fixture::new("claude");
    fx.configure(json!({
        "auto_fallback": true,
        // いまのプロバイダと、有効でない名前は飛ばす。
        "fallback_order": ["claude", "unknown", "codex", "agy"],
        "fallback_grace_seconds": 0.4,
    }));
    fx.say("続けてください scenario:rate-limit");
    fx.wait_until("切替の予約", |fx| {
        !fx.of_kind(event_kind::AUTO_FALLBACK_SCHEDULED).is_empty()
    })
    .await;
    let scheduled = &fx.of_kind(event_kind::AUTO_FALLBACK_SCHEDULED)[0].payload_json;
    assert_eq!(scheduled["provider"], "codex");
    assert_eq!(scheduled["from_provider"], "claude");
    // 猶予の間は、まだ切り替わっていない。
    assert_eq!(fx.provider().as_deref(), Some("claude"));
    let (_, list) = fx.call(Method::GET, "/api/threads", None).await;
    assert_eq!(list["threads"][0]["fallback_pending"], true);

    fx.replied(1).await;
    assert_eq!(
        fx.replies()[0],
        ("codex".to_string(), HANDOFF_REPLY.to_string())
    );
    let selected = fx.of_kind(event_kind::PROVIDER_SELECTED);
    assert_eq!(
        selected.last().unwrap().payload_json["reason"],
        "auto_fallback"
    );
    assert_eq!(
        fx.of_kind(event_kind::HANDOFF_INJECTED)[0].payload_json["mode"],
        "full"
    );
    let runs = fx.runs();
    assert_eq!(runs[0].status, AgentRunStatus::RateLimited);
    assert_eq!(
        runs[1].handoff_from_run_id.as_deref(),
        Some(runs[0].run_id.as_str())
    );
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn choosing_to_wait_cancels_the_automatic_fallback() {
    let fx = Fixture::new("claude");
    fx.configure(json!({
        "auto_fallback": true, "fallback_order": ["codex"], "fallback_grace_seconds": 0.8,
    }));
    fx.say("続けてください scenario:rate-limit");
    fx.wait_until("切替の予約", |fx| {
        !fx.of_kind(event_kind::AUTO_FALLBACK_SCHEDULED).is_empty()
    })
    .await;

    let hold = format!("/api/threads/{}/hold", fx.id());
    let (status, body) = fx.call(Method::POST, &hold, None).await;
    assert_eq!(
        (status, body["cancelled"].as_bool()),
        (StatusCode::OK, Some(true))
    );
    let (_, again) = fx.call(Method::POST, &hold, None).await;
    assert_eq!(again["cancelled"], false);

    tokio::time::sleep(Duration::from_millis(1300)).await;
    assert_eq!(
        fx.provider().as_deref(),
        Some("claude"),
        "待つと決めたら切り替えない"
    );
    assert!(fx.of_kind(event_kind::HANDOFF_INJECTED).is_empty());

    // 切り替える先の順番が書かれていなければ、有効にしてあっても予約しない。
    let fx = Fixture::new("claude");
    fx.configure(json!({ "auto_fallback": true }));
    fx.say("続けてください scenario:rate-limit");
    fx.wait_until("上限到達", |fx| {
        !fx.of_kind(event_kind::RATE_LIMIT_REACHED).is_empty()
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(fx.of_kind(event_kind::AUTO_FALLBACK_SCHEDULED).is_empty());
}

// ---- 差分と、編集の衝突 ----

#[tokio::test(flavor = "multi_thread")]
async fn the_diff_shows_uncommitted_changes_and_conflicts_across_worktrees() {
    let fx = Fixture::new("claude");
    let mut events = fx.state.subscribe();
    let main = fx.cwd();
    let second = fx.dir.path().join("second");
    git(
        &main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "work/second",
            second.to_str().unwrap(),
        ],
    );
    let plain = fx.dir.path().join("plain");
    std::fs::create_dir(&plain).unwrap();

    let thread = |title: &str, cwd: &Path| {
        fx.state
            .store()
            .create_thread(NewThread {
                project_id: fx.project_id.clone(),
                parent_thread_id: None,
                role: ThreadRole::Worker,
                title: title.into(),
                cwd: cwd.to_string_lossy().into_owned(),
            })
            .unwrap()
    };
    let input = acz_server::handoff::gather(&fx.state, &fx.thread, "claude", "codex");
    assert!(
        input
            .parallel
            .iter()
            .any(|s| s.contains("work/second HEAD") && s.ends_with("second"))
    );
    let other = thread("別の worktree", &second);
    let outside = thread("Git の外", &plain);

    // 作業フォルダの、コミットしていない変更。
    let diff_of = |id: &str| format!("/api/threads/{id}/diff");
    let (status, diff) = fx.call(Method::GET, &diff_of(fx.id()), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(diff["available"], true);
    assert_eq!(diff["truncated"], false);
    assert_eq!(diff["files"][0]["path"], "src/settings.rs");
    let text = diff["diff"].as_str().unwrap();
    assert!(
        text.contains("+// 保存をつなぐ") && text.contains("diff --git"),
        "{text}"
    );
    assert_eq!(diff["conflicts"].as_array().unwrap().len(), 0);

    // 変更の無い worktree と、Git の外のフォルダ。
    let (_, clean) = fx.call(Method::GET, &diff_of(&other.thread_id), None).await;
    assert_eq!(
        (
            clean["available"].as_bool(),
            clean["files"].as_array().unwrap().len()
        ),
        (Some(true), 0)
    );
    let (status, none) = fx
        .call(Method::GET, &diff_of(&outside.thread_id), None)
        .await;
    assert_eq!(
        (status, none["available"].as_bool()),
        (StatusCode::OK, Some(false))
    );
    let (status, _) = fx.call(Method::GET, &diff_of("missing"), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let (_, before) = fx.call(Method::GET, "/api/workspace/conflicts", None).await;
    assert_eq!(before["conflicts"].as_array().unwrap().len(), 0);

    // もう一方の worktree でも、同じファイルを編集した。
    std::fs::write(second.join("src/settings.rs"), "// 設定\n// 別の案\n").unwrap();
    std::fs::write(second.join("src/other.rs"), "// 重ならない\n").unwrap();
    let (status, found) = fx.call(Method::GET, "/api/workspace/conflicts", None).await;
    assert_eq!(status, StatusCode::OK);
    let conflicts = found["conflicts"].as_array().unwrap();
    assert_eq!(conflicts.len(), 1, "{found}");
    assert_eq!(conflicts[0]["path"], "src/settings.rs");
    let mut expected = vec![fx.id().to_string(), other.thread_id.clone()];
    expected.sort();
    assert_eq!(conflicts[0]["thread_ids"], json!(expected));

    // 衝突は画面へ知らせ、差分にも添える。
    let mut announced = Vec::new();
    while let Ok(event) = events.try_recv() {
        if let ServerEvent::WorkspaceConflicts { conflicts } = event {
            announced.push(conflicts);
        }
    }
    assert_eq!(announced.len(), 1, "変わったときだけ知らせる");
    assert_eq!(announced[0][0].path, "src/settings.rs");
    let (_, diff) = fx.call(Method::GET, &diff_of(&other.thread_id), None).await;
    assert_eq!(diff["conflicts"][0]["path"], "src/settings.rs");
    assert_eq!(diff["files"].as_array().unwrap().len(), 2);

    // 同じ内容のままなら、もう一度は知らせない。
    fx.call(Method::GET, "/api/workspace/conflicts", None).await;
    assert!(
        !events
            .try_recv()
            .is_ok_and(|e| matches!(e, ServerEvent::WorkspaceConflicts { .. }))
    );

    // 片方が変更を戻すと、衝突は消え、それも知らせる。
    git(&second, &["checkout", "--", "src/settings.rs"]);
    let (_, after) = fx.call(Method::GET, "/api/workspace/conflicts", None).await;
    assert_eq!(after["conflicts"].as_array().unwrap().len(), 0);
    let cleared = events.try_recv().is_ok_and(
        |e| matches!(e, ServerEvent::WorkspaceConflicts { conflicts } if conflicts.is_empty()),
    );
    assert!(cleared);
}

// ---- 指定の保持、巻き戻し、分岐 ----

impl Fixture {
    fn note(&self, kind: &str, payload: Value) -> i64 {
        self.state
            .store()
            .append_event(NewThreadEvent {
                thread_id: self.id().to_string(),
                run_id: None,
                kind: kind.into(),
                payload_json: payload,
            })
            .unwrap()
            .seq
    }

    fn choice(&self) -> (String, Option<String>, Option<String>) {
        let choice = acz_server::driver::launch_choice(&self.state, self.id()).unwrap();
        (choice.provider, choice.model, choice.effort)
    }

    /// 本文が `text` で始まる、人の発言の番号。
    fn seq_of(&self, text: &str) -> i64 {
        self.of_kind(event_kind::USER_MESSAGE)
            .into_iter()
            .find(|e| e.payload_json["text"].as_str().unwrap().starts_with(text))
            .unwrap()
            .seq
    }

    async fn rewind(&self, to_seq: i64) -> (StatusCode, Value) {
        self.call(
            Method::POST,
            &format!("/api/threads/{}/rewind", self.id()),
            Some(json!({ "to_seq": to_seq })),
        )
        .await
    }

    /// 偽の CLI の、直近の起動の引数。
    fn last_args(&self) -> String {
        let record: Value = serde_json::from_str(
            &std::fs::read_to_string(self.cwd().join("acz-fake.json")).unwrap(),
        )
        .unwrap();
        record["args"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join(" ")
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_long_thread_keeps_its_provider_model_and_effort() {
    let mut fx = Fixture::new("claude");
    fx.note(
        event_kind::PROVIDER_SELECTED,
        json!({ "provider": "codex", "model": "m-1", "effort": "max" }),
    );
    // ツールの実行が続いて、指定の記録が遠くなっても、見失わない。
    for n in 0..300 {
        fx.note(
            event_kind::TOOL_CALL,
            json!({ "call_id": n, "name": "shell", "input": {} }),
        );
    }
    let chosen = (
        "codex".to_string(),
        Some("m-1".to_string()),
        Some("max".to_string()),
    );
    assert_eq!(fx.choice(), chosen);

    // 別のプロバイダへ移って戻ると、前に使っていたモデルと努力度で再開する。
    let (status, _) = fx.switch(json!({ "provider": "claude" })).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(fx.choice(), ("claude".to_string(), None, None));
    let (status, _) = fx.switch(json!({ "provider": "codex" })).await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(fx.choice(), chosen);

    // 指定した欄だけが変わる。
    let (status, _) = fx
        .switch(json!({ "provider": "codex", "effort": "low" }))
        .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        fx.choice(),
        (
            "codex".to_string(),
            Some("m-1".to_string()),
            Some("low".to_string())
        )
    );

    // 画面で選べる候補を返す。
    let (status, health) = fx.call(Method::GET, "/api/health", None).await;
    assert_eq!(status, StatusCode::OK);
    let options = &health["provider_options"];
    assert_eq!(options["codex"]["efforts"][0], "low");
    assert!(options["claude"]["models"].as_array().unwrap().is_empty());
    assert!(options["agy"]["model"].is_null());
    // 役割の名前は、表にあるものだけを返す。
    assert_eq!(health["profiles"], json!([]));
    fx.state.profiles = std::sync::Arc::new(acz_server::profiles::ProfileSource::new(
        [("reviewer".to_string(), Default::default())].into(),
        None,
    ));
    let (_, health) = fx.call(Method::GET, "/api/health", None).await;
    assert_eq!(health["profiles"], json!(["reviewer"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn claude_rewind_branches_at_the_retained_reply_once() {
    let fx = Fixture::new("claude");
    fx.say("native-claude scenario:stream");
    fx.replied(1).await;
    fx.say("discard scenario:stream");
    fx.replied(2).await;
    assert_eq!(fx.rewind(fx.seq_of("discard") - 1).await.0, StatusCode::OK);
    fx.say("continue scenario:stream");
    fx.replied(3).await;
    assert!(fx.last_args().contains("--fork-session"));
    assert_eq!(
        fx.runs().last().unwrap().native_session_id.as_deref(),
        Some("claude-copy")
    );
    assert_eq!(fx.prompts().last().unwrap().1, "continue scenario:stream");
    fx.say("next scenario:stream");
    fx.replied(4).await;
    assert_eq!(fx.of_kind(event_kind::HISTORY_RESTORED).len(), 1);
    assert!(fx.of_kind(event_kind::HANDOFF_INJECTED).is_empty());
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rewinding_starts_a_new_session_from_what_was_kept() {
    let fx = Fixture::new("claude");
    fx.say("一つ目の依頼です scenario:stream");
    fx.replied(1).await;
    fx.say("二つ目の依頼です scenario:stream");
    fx.replied(2).await;
    let before = fx.history().len();

    // 場所の指定が正しくなければ、何もしない。
    let last = fx.history().last().unwrap().seq;
    for bad in [-1, last, last + 10] {
        let (status, body) = fx.rewind(bad).await;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{bad}: {body}");
    }
    assert_eq!(fx.history().len(), before);

    let (status, body) = fx.rewind(fx.seq_of("二つ目") - 1).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["discarded_turns"], 2);
    assert_eq!(body["forgotten_providers"], json!(["claude"]));
    // 記録は消さない。取り消した範囲を覚えているセッションは、続きから使わない。
    assert_eq!(fx.history().len(), before + 1);
    assert!(fx.runs().iter().all(|run| run.native_session_id.is_none()));
    assert_eq!(fx.provider().as_deref(), Some("claude"));

    // 同じ場所へ、もう一度は戻せない（取り消す会話が無い）。
    let (status, _) = fx.rewind(fx.seq_of("二つ目") - 1).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    fx.say("やり直しの依頼です");
    fx.replied(3).await;
    assert!(!fx.last_args().contains("--resume"), "{}", fx.last_args());
    let (provider, prompt) = fx.prompts().last().unwrap().clone();
    assert_eq!(provider, "claude");
    assert!(prompt.starts_with("# ACZ 引継ぎ"), "{prompt}");
    assert!(prompt.contains("新しいセッションで、これまでの作業の続きから始めます"));
    assert!(prompt.contains("[User] 一つ目の依頼です"), "{prompt}");
    assert!(
        !prompt.contains("二つ目の依頼です"),
        "取り消した会話は渡さない: {prompt}"
    );
    assert!(
        prompt.ends_with("# 利用者からの新しい入力\nやり直しの依頼です"),
        "{prompt}"
    );
    assert_eq!(
        prompt.matches("やり直しの依頼です").count(),
        1,
        "これから渡す入力を、会話に重ねて載せない"
    );
    let injected = fx.of_kind(event_kind::HANDOFF_INJECTED);
    assert_eq!(injected.len(), 1);
    assert_eq!(injected[0].payload_json["mode"], "full");
    assert_eq!(injected[0].payload_json["from_provider"], "claude");
    assert_eq!(injected[0].payload_json["to_provider"], "claude");

    // 状況を渡すのは 1 回だけ。次からは、入力をそのまま渡す。
    fx.say("続きの依頼です scenario:stream");
    fx.replied(4).await;
    assert_eq!(
        fx.prompts().last().unwrap().1,
        "続きの依頼です scenario:stream"
    );
    assert_eq!(fx.of_kind(event_kind::HANDOFF_INJECTED).len(), 1);

    // 処理中のスレッドは、巻き戻せない。
    fx.say("時間のかかる依頼です scenario:slow");
    fx.wait_until("処理中", |fx| {
        fx.state.runtimes.snapshot(fx.id()).turn_active
    })
    .await;
    let (status, body) = fx.rewind(fx.seq_of("続きの依頼") - 1).await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"], "thread_busy");
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn rewinding_to_before_a_switch_resumes_the_original_session() {
    let fx = Fixture::new("claude");
    fx.say("最初の依頼です scenario:stream");
    fx.replied(1).await;
    fx.switch(json!({ "provider": "codex" })).await;
    fx.replied(2).await;
    fx.say("コーデックスで続けます scenario:stream");
    fx.replied(3).await;

    let switched = fx
        .of_kind(event_kind::PROVIDER_SELECTED)
        .into_iter()
        .find(|e| e.payload_json["from_provider"] == "claude")
        .unwrap()
        .seq;
    let (status, body) = fx.rewind(switched - 1).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    // 切替の前のプロバイダは、取り消した範囲を見ていない。プロバイダも、その時点のものに戻る。
    assert_eq!(body["forgotten_providers"], json!(["codex"]));
    assert_eq!(body["thread"]["provider"], "claude");
    assert_eq!(fx.provider().as_deref(), Some("claude"));

    // 元のセッションの続きから、入力をそのまま渡す。
    fx.say("クロードで続けます scenario:stream");
    fx.replied(4).await;
    assert!(
        fx.last_args().contains("--resume claude-session-1"),
        "{}",
        fx.last_args()
    );
    assert_eq!(
        fx.prompts().last().unwrap(),
        &(
            "claude".to_string(),
            "クロードで続けます scenario:stream".to_string()
        )
    );
    assert_eq!(
        fx.of_kind(event_kind::HANDOFF_INJECTED).len(),
        1,
        "取り消した分だけ"
    );

    // もう一度 Codex へ移ると、新しいセッションに、残した会話だけを渡す。
    fx.switch(json!({ "provider": "codex" })).await;
    fx.replied(5).await;
    let injected = fx.of_kind(event_kind::HANDOFF_INJECTED);
    let last = &injected.last().unwrap().payload_json;
    assert_eq!(last["mode"], "full");
    let packet = last["packet"].as_str().unwrap();
    assert!(packet.contains("[User] 最初の依頼です"), "{packet}");
    assert!(packet.contains("[User] クロードで続けます"), "{packet}");
    assert!(!packet.contains("コーデックスで続けます"), "{packet}");
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fork_continues_from_a_copy_on_another_provider() {
    let fx = Fixture::new("claude");
    fx.say("最初の依頼です scenario:stream");
    fx.replied(1).await;
    fx.say("二つ目の依頼です scenario:stream");
    fx.replied(2).await;
    let before = fx.history();
    let at = fx.of_kind(event_kind::ASSISTANT_MESSAGE)[0].seq;
    let uri = format!("/api/threads/{}/fork", fx.id());

    let (status, _) = fx
        .call(Method::POST, &uri, Some(json!({ "at_seq": at + 1000 })))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = fx
        .call(Method::POST, &uri, Some(json!({ "provider": "unknown" })))
        .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, body) = fx
        .call(
            Method::POST,
            &uri,
            Some(json!({ "at_seq": at, "provider": "codex" })),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let fork = body["thread"]["thread_id"].as_str().unwrap().to_string();
    assert_ne!(fork, fx.id());
    assert_eq!(body["thread"]["title"], "スレッド（分岐）");
    assert_eq!(body["thread"]["provider"], "codex");
    assert_eq!(body["thread"]["cwd"], fx.thread.cwd);

    let events = |id: &str| fx.state.store().read_events(id, 1, i64::MAX, 500).unwrap();
    let kinds: Vec<String> = events(&fork).into_iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        [
            event_kind::USER_MESSAGE,
            event_kind::ASSISTANT_MESSAGE,
            event_kind::PROVIDER_SELECTED,
            event_kind::THREAD_FORKED
        ]
    );
    assert_eq!(fx.history(), before, "分岐元は変わらない");
    // 分岐しただけでは、プロバイダを起動しない。
    assert!(fx.state.runtimes.snapshot(&fork).is_quiescent());

    // 分岐先の最初の入力で、写した会話から組み立てた状況を渡す。
    post_message(&fx.state, &fork, Speaker::User, "分岐で続けます", None).unwrap();
    fx.wait_until("分岐先の返事", |fx| {
        events(&fork)
            .iter()
            .filter(|e| e.kind == event_kind::ASSISTANT_MESSAGE)
            .count()
            >= 2
            && fx.state.runtimes.snapshot(&fork).is_quiescent()
    })
    .await;
    let (provider, prompt) = fx.prompts().last().unwrap().clone();
    assert_eq!(provider, "codex");
    assert!(prompt.starts_with("# ACZ 引継ぎ"), "{prompt}");
    assert!(prompt.contains("claude から codex へ"), "{prompt}");
    assert!(prompt.contains("[User] 最初の依頼です"), "{prompt}");
    assert!(!prompt.contains("二つ目の依頼です"), "{prompt}");
    assert!(
        prompt.ends_with("# 利用者からの新しい入力\n分岐で続けます"),
        "{prompt}"
    );
    assert_eq!(fx.history(), before);

    // 場所を指定しなければ、いまの最後までを、同じプロバイダで写す。
    let (status, body) = fx.call(Method::POST, &uri, Some(json!({}))).await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    assert_eq!(body["thread"]["provider"], "claude");
    let whole = body["thread"]["thread_id"].as_str().unwrap().to_string();
    assert_eq!(
        events(&whole)
            .iter()
            .filter(|e| e.kind == event_kind::USER_MESSAGE)
            .count(),
        2
    );
    let fork_thread = fx.state.store().get_thread(&fork).unwrap();
    stop_thread(&fx.state, &fork_thread, "test").unwrap();
    fx.close().await;
}

// ---- 圧縮通知 ----

#[tokio::test(flavor = "multi_thread")]
async fn compaction_notices_survive_reload_once_without_handoff() {
    let fx = Fixture::build("codex", true);
    fx.say("compact-test scenario:stream");
    fx.replied(1).await;
    fx.say("scenario:stream");
    fx.replied(2).await;
    for _ in 0..2 {
        let phases: Vec<_> = fx
            .of_kind("system_notice")
            .into_iter()
            .filter_map(|e| e.payload_json.get("compaction").cloned())
            .collect();
        assert_eq!(
            json!(phases),
            json!(["started", "completed", "started", "failed"])
        );
        assert!(fx.of_kind("handoff_injected").is_empty());
    }
    fx.close().await;
}

// ---- 一時ファイルの置き場所 ----

#[tokio::test(flavor = "multi_thread")]
async fn child_completion_keeps_the_parent_listening_for_approvals_and_text() {
    let fx = Fixture::build("codex", true);
    fx.say("parallel-test scenario:git-status");
    fx.replied(1).await;
    assert_eq!(fx.replies()[0].1, "許可されたので実行しました");
    fx.say("scenario:stream");
    fx.replied(2).await;
    assert_eq!(fx.replies()[1].1, "こんにちは");
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn codex_adds_only_this_threads_scratch_to_each_turn() {
    for enabled in [true, false] {
        let fx = Fixture::build("codex", enabled);
        for turn in 1..=2 {
            fx.say("確認 scenario:stream");
            fx.replied(turn).await;
            let params: Value = serde_json::from_slice(
                &std::fs::read(fx.cwd().join("acz-fake-turn.json")).unwrap(),
            )
            .unwrap();
            if enabled {
                let start: Value =
                    serde_json::from_slice(&std::fs::read(fx.cwd().join("acz-fake.json")).unwrap())
                        .unwrap();
                assert_eq!(start["env"]["test_path"], true);
                assert_eq!(
                    params["sandboxPolicy"],
                    json!({
                        "type": "workspaceWrite",
                        "writableRoots": [fx.dir.path().join("data").join("scratch").join(fx.id())],
                        "networkAccess": false
                    })
                );
            } else {
                assert!(params.get("sandboxPolicy").is_none());
            }
        }
        fx.close().await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn each_thread_gets_a_scratch_directory_it_can_use_without_asking() {
    use acz_server::ToolOutcome;
    use acz_tool_rules::{FileOp, ToolRequest};

    let fx = Fixture::build("claude", true);
    let scratch = fx.dir.path().join("data").join("scratch").join(fx.id());
    assert!(!scratch.exists(), "使うまでは作らない");

    fx.say("最初の依頼です scenario:stream");
    fx.replied(1).await;
    assert!(scratch.is_dir());
    // 置き場所は、環境変数と、新しいセッションの最初の入力の案内で伝える。
    let record: Value =
        serde_json::from_str(&std::fs::read_to_string(fx.cwd().join("acz-fake.json")).unwrap())
            .unwrap();
    assert_eq!(
        record["env"]["ACZ_SCRATCH_DIR"].as_str(),
        Some(scratch.to_string_lossy().as_ref())
    );
    assert_eq!(record["env"]["test_path"], true);
    let first = fx.prompts().last().unwrap().1.clone();
    assert!(
        first.starts_with("最初の依頼です scenario:stream\n"),
        "{first}"
    );
    assert!(
        first.contains(scratch.to_string_lossy().as_ref()),
        "{first}"
    );
    assert!(first.contains("ACZ_SCRATCH_DIR"), "{first}");
    // 記録に残す発言は、利用者が書いたまま。
    assert_eq!(
        fx.of_kind(event_kind::USER_MESSAGE)[0].payload_json["text"],
        "最初の依頼です scenario:stream"
    );
    // 動いているセッションには、もう一度は伝えない。
    fx.say("二つ目の依頼です scenario:stream");
    fx.replied(2).await;
    assert_eq!(
        fx.prompts().last().unwrap().1,
        "二つ目の依頼です scenario:stream"
    );

    // 置き場所の中は、作業フォルダの中と同じに扱う。
    let ask = |request: ToolRequest| {
        let state = fx.state.clone();
        let id = fx.id().to_string();
        async move { state.request_tool_permission(&id, None, request).await }
    };
    let by_rule = ToolOutcome::Allowed {
        decided_by: "rule".into(),
    };
    for request in [
        ToolRequest::File {
            op: FileOp::Write,
            path: scratch.join("edit.py").to_string_lossy().into_owned(),
        },
        ToolRequest::Shell {
            cwd: None,
            command: "mkdir -p \"$ACZ_SCRATCH_DIR/demo\" && rm -rf $ACZ_SCRATCH_DIR/demo".into(),
        },
    ] {
        assert_eq!(ask(request.clone()).await.unwrap(), by_rule, "{request:?}");
    }
    // ほかのスレッドの置き場所は、作業フォルダの外。確認に回る。
    let other = scratch.with_file_name("other-thread").join("edit.py");
    let pending = tokio::time::timeout(
        Duration::from_millis(300),
        ask(ToolRequest::File {
            op: FileOp::Write,
            path: other.to_string_lossy().into_owned(),
        }),
    )
    .await;
    assert!(pending.is_err(), "回答を待つはず");
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn saved_instructions_follow_the_project_across_switches_and_clear_on_resume() {
    let fx = Fixture::new("claude");
    let global = "/api/instructions/global";
    let local = format!("/api/instructions/projects/{}", fx.project_id);
    let change = |body: &str, revision: i64| Some(json!({"body":body, "revision":revision}));
    assert_eq!(
        fx.call(Method::GET, global, None).await.1,
        json!({"body":"","revision":0})
    );
    assert_eq!(
        fx.call(
            Method::POST,
            "/api/instructions/projects/missing",
            change("誤り", 0)
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        fx.call(Method::POST, global, change(&"あ".repeat(1366), 0))
            .await
            .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        fx.call(Method::POST, global, change("横断の指示", 0))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        fx.call(Method::POST, &local, change("個別の指示", 0))
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        fx.call(Method::POST, &local, change("上書き", 0)).await.0,
        StatusCode::CONFLICT
    );
    let other = fx
        .state
        .store()
        .create_project(NewProject {
            name: "other".into(),
            root_path: "other".into(),
            config_json: json!({}),
        })
        .unwrap();
    let other_url = format!("/api/instructions/projects/{}", other.project_id);
    assert_eq!(
        fx.call(Method::POST, &other_url, change("別プロジェクト", 0))
            .await
            .0,
        StatusCode::OK
    );
    fx.say("最初の依頼 scenario:stream");
    fx.replied(1).await;
    assert_eq!(
        fx.switch(json!({"provider":"codex"})).await.0,
        StatusCode::ACCEPTED
    );
    fx.replied(2).await;
    for (_, prompt) in fx.prompts() {
        assert!(prompt.contains("横断の指示") && prompt.contains("個別の指示"));
        assert!(!prompt.contains("別プロジェクト"));
    }
    for event in fx.history() {
        if [event_kind::USER_MESSAGE, event_kind::HANDOFF_INJECTED].contains(&event.kind.as_str()) {
            assert!(!event.payload_json.to_string().contains("個別の指示"));
        }
    }
    assert_eq!(
        fx.call(Method::POST, &local, change("", 1)).await.0,
        StatusCode::OK
    );
    assert_eq!(
        fx.switch(json!({"provider":"claude"})).await.0,
        StatusCode::ACCEPTED
    );
    fx.replied(3).await;
    let prompt = fx.prompts().pop().unwrap().1;
    assert!(
        prompt.contains("横断の指示")
            && !prompt.contains("個別の指示")
            && prompt.contains("以前の保存指示は無効")
    );
    fx.close().await;
}

async fn codex_with_two_turns() -> (Fixture, i64) {
    let fx = Fixture::new("codex");
    fx.say("native-retained");
    fx.replied(1).await;
    let at = fx.of_kind(event_kind::ASSISTANT_MESSAGE)[0].seq;
    fx.say("native-discarded");
    fx.replied(2).await;
    (fx, at)
}

fn assert_codex_fork_request(fx: &Fixture) {
    let req: Value =
        serde_json::from_slice(&std::fs::read(fx.cwd().join("acz-fake-fork.json")).unwrap())
            .unwrap();
    assert_eq!(req["threadId"], "codex-thread-1");
    assert_eq!(req["lastTurnId"], "native-1");
    assert_eq!(req["approvalPolicy"], "on-request");
    assert_eq!(req["approvalsReviewer"], "user");
    assert_eq!(req["sandbox"], "workspace-write");
}

#[tokio::test(flavor = "multi_thread")]
async fn codex_native_rewind_continues_the_retained_turn_only() {
    let (fx, at) = codex_with_two_turns().await;
    let (status, body) = fx.rewind(at).await;
    assert_eq!(status, StatusCode::OK, "{body}");
    fx.say("native-continue");
    fx.replied(3).await;
    assert_codex_fork_request(&fx);
    assert_eq!(fx.replies().last().unwrap().1, "codex-copy");
    assert_eq!(fx.prompts().last().unwrap().1, "native-continue");
    assert!(fx.of_kind(event_kind::HANDOFF_INJECTED).is_empty());
    assert_eq!(
        fx.runs().last().unwrap().native_session_id.as_deref(),
        Some("codex-copy")
    );
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn codex_native_fork_at_an_earlier_reply_leaves_the_source_alone() {
    let (fx, at) = codex_with_two_turns().await;
    let before = fx.history();
    let (status, body) = fx
        .call(
            Method::POST,
            &format!("/api/threads/{}/fork", fx.id()),
            Some(json!({"at_seq":at})),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    let fork = body["thread"]["thread_id"].as_str().unwrap();
    post_message(&fx.state, fork, Speaker::User, "native-branch", None).unwrap();
    fx.wait_until("分岐先の返信", |fx| {
        fx.state.runtimes.snapshot(fork).is_quiescent()
            && fx
                .state
                .store()
                .events_of_kind(fork, event_kind::ASSISTANT_MESSAGE)
                .unwrap()
                .len()
                >= 2
    })
    .await;
    assert_codex_fork_request(&fx);
    assert_eq!(fx.history(), before);
    assert_eq!(fx.prompts().last().unwrap().1, "native-branch");
    assert!(
        fx.state
            .store()
            .events_of_kind(fork, event_kind::HANDOFF_INJECTED)
            .unwrap()
            .is_empty()
    );
    let thread = fx.state.store().get_thread(fork).unwrap();
    stop_thread(&fx.state, &thread, "test").unwrap();
    fx.say("native-original");
    fx.replied(3).await;
    assert_eq!(fx.replies().last().unwrap().1, "codex-thread-1");
    fx.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn codex_native_history_mismatch_uses_full_handoff_without_discarded_turn() {
    let (fx, at) = codex_with_two_turns().await;
    std::fs::write(fx.cwd().join("acz-fake-ignore-cut"), "").unwrap();
    assert_eq!(fx.rewind(at).await.0, StatusCode::OK);
    fx.say("native-retry");
    fx.replied(3).await;
    assert_codex_fork_request(&fx);
    let injected = fx.of_kind(event_kind::HANDOFF_INJECTED);
    assert_eq!(injected.len(), 1);
    assert_eq!(injected[0].payload_json["mode"], "full");
    let prompts = fx.prompts();
    assert_eq!(prompts.len(), 3);
    let prompt = &prompts.last().unwrap().1;
    assert!(prompt.contains("native-retained") && prompt.contains("native-retry"));
    assert!(!prompt.contains("native-discarded"));
    fx.close().await;
}

#[tokio::test]
async fn explicit_fallback_uses_role_then_enabled_providers_and_respects_hold() {
    let mut f = Fixture::new("claude");
    f.configure(json!({"auto_fallback":true,"fallback_grace_seconds":60}));
    let policy = format!("/api/threads/{}/rate-limit-policy", f.id());
    let (_, list) = f.call(Method::GET, "/api/threads", None).await;
    assert_eq!(list["threads"][0]["rate_limit_action"], "auto_fallback");
    f.state = f.state.clone().with_profiles(
        [(
            "role".into(),
            acz_server::Profile {
                fallback: Some(vec!["disabled:model".into(), "codex:special".into()]),
                ..Default::default()
            },
        )]
        .into(),
    );
    f.note(
        event_kind::PROVIDER_SELECTED,
        json!({"provider":"claude","profile":"role"}),
    );
    f.state.resume_clock = Arc::new(|| 100);
    for (action, reset, expected) in [
        ("manual", None, None),
        ("auto_fallback", Some(99), Some("codex")),
        ("auto_fallback", Some(100), Some("agy")),
        ("auto_fallback", Some(101), Some("agy")),
        ("auto_fallback", None, Some("agy")),
    ] {
        if expected.is_some() {
            use acz_provider_traits::*;
            f.state.accept_quota(ProviderQuotaSnapshot {
                provider: "codex".into(),
                windows: vec![QuotaWindow {
                    status: QuotaStatus::Exhausted,
                    resets_at_ms: reset,
                    ..QuotaWindow::unknown("5h", Some(300))
                }],
                observed_at_ms: 1,
                source: "test".into(),
            });
        }
        assert_eq!(
            f.call(
                Method::PATCH,
                &policy,
                Some(json!({"rate_limit_action":action}))
            )
            .await
            .0,
            StatusCode::OK
        );
        acz_server::handoff::schedule_auto_fallback(&f.state, f.id(), "claude");
        assert_eq!(
            f.of_kind(event_kind::AUTO_FALLBACK_SCHEDULED)
                .last()
                .and_then(|e| e.payload_json["provider"].as_str()),
            expected
        );
        assert_eq!(
            acz_server::handoff::hold(&f.state, f.id()).unwrap(),
            expected.is_some()
        );
    }
}
