//! `acz` の実行ファイルを実際に起動し、ローカルのサーバーを呼ぶ結合試験。
//! サーバーは空いているポートで動かし、保存層はメモリ上に置く。

use std::collections::BTreeMap;
use std::process::Command;

use acz_cli::{ENV_THREAD_ID, ENV_TOKEN, ENV_URL};
use acz_core_domain::{NewProject, NewThread, Thread, ThreadRole, event_kind};
use acz_server::agent_api::issue_token_for;
use acz_server::{AppState, Profile, ServerConfig, start};
use acz_storage::Store;
use serde_json::{Value, json};

const CTL: &str = env!("CARGO_BIN_EXE_acz");

struct Output {
    ok: bool,
    stdout: String,
    stderr: String,
}

impl Output {
    #[track_caller]
    fn json(&self) -> Value {
        assert!(self.ok, "成功するはず: {}", self.stderr);
        serde_json::from_str(&self.stdout).unwrap_or_else(|e| panic!("{e}: {}", self.stdout))
    }

    #[track_caller]
    fn refused_with(&self, status: u16) {
        assert!(!self.ok, "失敗するはず: {}", self.stdout);
        assert!(
            self.stderr.contains(&format!("HTTP {status}")),
            "HTTP {status} で断られるはず: {}",
            self.stderr
        );
        assert!(self.stdout.is_empty(), "失敗のときは標準出力に何も出さない");
    }
}

struct Fixture {
    dir: tempfile::TempDir,
    state: AppState,
    url: String,
    coordinator: Thread,
    worker: Thread,
    free: Thread,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let cwd = dir.path().to_string_lossy().into_owned();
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
        let free = thread(ThreadRole::Free, None, "フリー");

        let profiles = BTreeMap::from([(
            "implementer".to_string(),
            Profile {
                provider: Some("codex".into()),
                model: Some("model-a".into()),
                effort: Some("high".into()),
                ..Profile::default()
            },
        )]);
        let state = AppState::new(store).with_profiles(profiles);
        let config = ServerConfig {
            local_port: 0,
            ..ServerConfig::default()
        };
        let running = start(&config, state.clone()).await.unwrap();
        Self {
            dir,
            state,
            url: format!("http://{}", running.local_addr),
            coordinator,
            worker,
            free,
        }
    }

    fn file(&self, name: &str, content: &str) -> String {
        let path = self.dir.path().join(name);
        std::fs::write(&path, content).unwrap();
        path.to_string_lossy().into_owned()
    }

    /// スレッドのトークンで CLI を起動する。
    async fn ctl(&self, thread: &Thread, args: &[&str]) -> Output {
        let token = issue_token_for(&self.state, thread, 60_000);
        self.ctl_with(&self.url, &token, &thread.thread_id, args)
            .await
    }

    async fn ctl_with(&self, url: &str, token: &str, thread_id: &str, args: &[&str]) -> Output {
        let mut command = Command::new(CTL);
        command
            .args(args)
            .env(ENV_URL, url)
            .env(ENV_TOKEN, token)
            .env(ENV_THREAD_ID, thread_id);
        let output = tokio::task::spawn_blocking(move || command.output())
            .await
            .unwrap()
            .unwrap();
        Output {
            ok: output.status.success(),
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        }
    }

    fn children_of(&self, parent: &Thread) -> Vec<Thread> {
        self.state
            .store()
            .list_threads()
            .unwrap()
            .into_iter()
            .filter(|t| t.parent_thread_id.as_deref() == Some(parent.thread_id.as_str()))
            .collect()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_worker_asks_and_reads() {
    let fx = Fixture::new().await;
    let questions = fx.file(
        "questions.json",
        r#"[{"question":"保存先はどこにしますか","options":["利用者ごと","端末ごと"],"recommended":"利用者ごと"}]"#,
    );
    let asked = fx
        .ctl(
            &fx.worker,
            &[
                "ask",
                "--title",
                "保存先の決め方",
                "--summary",
                "設定の保存先",
                "--questions-file",
                &questions,
            ],
        )
        .await
        .json();
    let item = fx
        .state
        .store()
        .get_approval(asked["item_id"].as_str().unwrap())
        .unwrap();
    assert_eq!(item.payload_json["title"], "保存先の決め方");
    assert_eq!(
        item.payload_json["questions"][0]["recommended"],
        "利用者ごと"
    );

    let read = fx
        .ctl(&fx.worker, &["read", "--from-seq", "1", "--to-seq", "100"])
        .await
        .json();
    let kinds: Vec<&str> = read["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["approval_opened"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_coordinator_spawns_sends_checks_waits_and_stops() {
    let fx = Fixture::new().await;
    let prompt = fx.file(
        "prompt.md",
        "設定画面を作ってください。\n保存はまだつながなくてよいです。",
    );

    // 役割の名前から、プロバイダ・モデル・努力度が決まる。
    let spawned = fx
        .ctl(
            &fx.coordinator,
            &[
                "spawn",
                "--profile",
                "implementer",
                "--prompt-file",
                &prompt,
            ],
        )
        .await
        .json();
    assert_eq!(
        spawned["title"], "設定画面を作ってください。 保存はまだつながなくてよいです。",
        "題は最初の指示から取る"
    );
    assert_eq!(spawned["provider"], "codex");
    assert_eq!(spawned["model"], "model-a");
    assert_eq!(spawned["effort"], "high");
    let child_id = spawned["child_thread_id"].as_str().unwrap().to_string();

    let child = fx.state.store().get_thread(&child_id).unwrap();
    assert_eq!(child.role, ThreadRole::Worker);
    assert_eq!(
        child.parent_thread_id.as_deref(),
        Some(fx.coordinator.thread_id.as_str())
    );
    let events = fx
        .state
        .store()
        .read_events(&child_id, 1, i64::MAX, 10)
        .unwrap();
    assert_eq!(events[0].kind, event_kind::THREAD_SPAWNED);
    assert_eq!(child.project_id, fx.coordinator.project_id);
    assert_eq!(child.cwd, fx.coordinator.cwd);
    assert_eq!(events[1].kind, event_kind::USER_MESSAGE);
    assert_eq!(events[1].payload_json["speaker"], "coordinator");

    // 明示した指定は、役割の既定値より優先される。
    let explicit = fx
        .ctl(
            &fx.coordinator,
            &[
                "spawn",
                "--profile",
                "implementer",
                "--provider",
                "claude",
                "--model",
                "model-x",
                "--prompt-file",
                &prompt,
            ],
        )
        .await
        .json();
    assert_eq!(
        (explicit["provider"].as_str(), explicit["model"].as_str()),
        (Some("claude"), Some("model-x"))
    );

    // 表に無い役割、決まらないプロバイダ、知らないプロバイダ、空の指示では起動できない。
    let before = fx.children_of(&fx.coordinator).len();
    let empty = fx.file(
        "empty.md", " 
",
    );
    for (args, file) in [
        (vec!["--profile", "nobody"], &prompt),
        (vec![], &prompt),
        (vec!["--provider", "other"], &prompt),
        (vec!["--provider", "claude"], &empty),
    ] {
        let mut full = vec!["spawn"];
        full.extend(args);
        full.extend(["--prompt-file", file.as_str()]);
        fx.ctl(&fx.coordinator, &full).await.refused_with(400);
    }
    assert_eq!(
        fx.children_of(&fx.coordinator).len(),
        before,
        "断った起動はスレッドを作らない"
    );

    // 役割を指定しなくても、プロバイダだけで起動できる。長い指示の題は、先頭の 40 字まで。
    let long = fx.file("long.md", &"調".repeat(60));
    let by_provider = fx
        .ctl(
            &fx.coordinator,
            &["spawn", "--provider", "agy", "--prompt-file", &long],
        )
        .await
        .json();
    assert_eq!(by_provider["title"], format!("{}…", "調".repeat(40)));

    let message = fx.file("message.md", "保存先は利用者ごとにしてください。");
    let sent = fx
        .ctl(
            &fx.coordinator,
            &["send", "--thread", &child_id, "--message-file", &message],
        )
        .await
        .json();
    assert_eq!(sent["queued"], 2, "最初の指示と、いまの指示");

    let status = fx.ctl(&fx.coordinator, &["status"]).await.json();
    assert_eq!(
        status["threads"].as_array().unwrap().len(),
        4,
        "もとからの子と、起動した 3 つ"
    );
    let one = fx
        .ctl(&fx.coordinator, &["status", "--thread", &child_id])
        .await
        .json();
    let summary = &one["threads"][0];
    assert_eq!(
        summary["latest_message"]["summary"],
        "保存先は利用者ごとにしてください。"
    );
    assert_eq!(summary["queued"], 2);
    assert_eq!(summary["open_questions"], 0);

    // 処理待ちが残っている間は、待っても落ち着かない。
    let waited = fx
        .ctl(
            &fx.coordinator,
            &["wait", "--thread", &child_id, "--timeout", "1"],
        )
        .await
        .json();
    assert_eq!(waited["quiescent"], false);
    assert_eq!(waited["timed_out"], true);

    let stopped = fx
        .ctl(&fx.coordinator, &["stop", "--thread", &child_id])
        .await
        .json();
    assert_eq!(stopped["activity"], "stopped");
    assert_eq!(stopped["queued"], 0);
    let waited = fx
        .ctl(
            &fx.coordinator,
            &["wait", "--thread", &child_id, "--timeout", "5"],
        )
        .await
        .json();
    assert_eq!(waited["quiescent"], true);
    assert_eq!(waited["activity"], "stopped");
    let last = fx
        .state
        .store()
        .latest_event_of_kind(&child_id, &[event_kind::THREAD_STOPPED])
        .unwrap();
    assert!(last.is_some(), "止めたことが記録に残る");
}

#[tokio::test(flavor = "multi_thread")]
async fn workers_and_free_threads_cannot_use_coordinator_commands() {
    let fx = Fixture::new().await;
    let prompt = fx.file("prompt.md", "x");
    let message = fx.file("message.md", "x");
    let target = fx.worker.thread_id.clone();
    let before = fx.state.store().list_threads().unwrap().len();

    for thread in [&fx.worker, &fx.free] {
        let commands: Vec<Vec<&str>> = vec![
            vec!["spawn", "--provider", "claude", "--prompt-file", &prompt],
            vec!["send", "--thread", &target, "--message-file", &message],
            vec!["status"],
            vec!["wait", "--thread", &target, "--timeout", "1"],
            vec!["stop", "--thread", &target],
        ];
        for args in commands {
            fx.ctl(thread, &args).await.refused_with(403);
        }
    }
    assert_eq!(fx.state.store().list_threads().unwrap().len(), before);
    assert_eq!(fx.state.runtimes.snapshot(&target).queued, 0);
    assert!(!fx.state.runtimes.snapshot(&target).stopped);

    // フリーのスレッドも、自分のスレッドへの操作は使える。
    let read = fx
        .ctl(&fx.free, &["read", "--from-seq", "1", "--to-seq", "2"])
        .await;
    assert!(read.ok, "{}", read.stderr);

    // 統括でも、自分が起動していないスレッドは操作できない。
    fx.ctl(&fx.coordinator, &["stop", "--thread", &fx.free.thread_id])
        .await
        .refused_with(403);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cli_refuses_bad_tokens_and_non_local_servers() {
    let fx = Fixture::new().await;
    let args = ["read", "--from-seq", "1", "--to-seq", "2"];

    fx.ctl_with(&fx.url, "not-a-token", &fx.worker.thread_id, &args)
        .await
        .refused_with(401);
    // ほかのスレッドのトークンで、別のスレッドを名乗ることはできない。
    let token = issue_token_for(&fx.state, &fx.worker, 60_000);
    fx.ctl_with(&fx.url, &token, &fx.free.thread_id, &args)
        .await
        .refused_with(403);

    // この PC の外の URL には、トークンを送らない。
    let outside = fx
        .ctl_with(
            "http://example.invalid:4420",
            &token,
            &fx.worker.thread_id,
            &args,
        )
        .await;
    assert!(!outside.ok);
    assert!(outside.stderr.contains(ENV_URL), "{}", outside.stderr);

    // 引数の誤りは、サーバーを呼ぶ前に分かる。
    let usage = fx.ctl(&fx.worker, &["read", "--from-seq", "x"]).await;
    assert!(!usage.ok);
    let help = fx.ctl(&fx.worker, &["--help"]).await;
    assert!(help.ok && help.stdout.contains("--profile") && help.stdout.contains("--timeout"));
}

#[tokio::test(flavor = "multi_thread")]
async fn peers_are_listed_and_messaged_through_the_cli() {
    let fx = Fixture::new().await;

    let worker_peers = fx.ctl(&fx.worker, &["peers"]).await.json();
    assert_eq!(worker_peers["peers"].as_array().unwrap().len(), 0);
    let sender = fx
        .state
        .store()
        .create_thread(NewThread {
            project_id: fx.coordinator.project_id.clone(),
            parent_thread_id: None,
            role: ThreadRole::Coordinator,
            title: "別統括".into(),
            cwd: fx.coordinator.cwd.clone(),
        })
        .unwrap();
    let peers = fx.ctl(&sender, &["peers"]).await.json();
    let listed = peers["peers"].as_array().unwrap();
    assert_eq!(listed.len(), 1, "{peers}");
    assert_eq!(listed[0]["thread_id"], fx.coordinator.thread_id.as_str());
    assert_eq!(listed[0]["title"], "統括");
    assert_eq!(listed[0]["relation"], "workspace");

    let message = fx.file("peer.md", "途中経過を共有します");
    let sent = fx
        .ctl(
            &sender,
            &[
                "message",
                "--thread",
                &fx.coordinator.thread_id,
                "--message-file",
                &message,
            ],
        )
        .await
        .json();
    let seq = sent["seq"].as_i64().unwrap();
    let received = fx
        .state
        .store()
        .read_events(&fx.coordinator.thread_id, seq, seq, 1)
        .unwrap()
        .remove(0);
    assert_eq!(received.kind, event_kind::USER_MESSAGE);
    assert_eq!(received.payload_json["speaker"], "peer:別統括");
    assert_eq!(received.payload_json["text"], "途中経過を共有します");
    assert_eq!(
        received.payload_json["from_thread_id"],
        sender.thread_id.as_str()
    );

    // フリーのスレッドは使えず、フリーのスレッドへも送れない。
    fx.ctl(&fx.free, &["peers"]).await.refused_with(403);
    fx.ctl(
        &fx.free,
        &[
            "message",
            "--thread",
            &fx.worker.thread_id,
            "--message-file",
            &message,
        ],
    )
    .await
    .refused_with(403);
    fx.ctl(
        &fx.worker,
        &[
            "message",
            "--thread",
            &fx.free.thread_id,
            "--message-file",
            &message,
        ],
    )
    .await
    .refused_with(403);
}
