//! コマンド文字列をイベントとして流すだけのプロバイダ。
use acz_core_domain::{NewAgentRun, NewProject, NewThread, ProviderKind, ThreadRole};
use acz_provider_claude::events_of;
use acz_provider_traits::{NormalizedStreamEvent as Event, *};
use acz_server::{AppState, ProviderRegistry, spawn_driver, threads};
use acz_storage::Store;
use serde_json::{Value, json};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

#[derive(Default)]
struct Fake {
    events: EventChannel,
    answer: Mutex<Option<ApprovalResponse>>,
    ready: tokio::sync::Notify,
}
impl ProviderAdapter for Fake {
    fn provider_id(&self) -> &str {
        "claude"
    }
    fn kind(&self) -> ProviderKind {
        ProviderKind::ClaudeNative
    }
    fn start_session(&self, _: &SessionConfig) -> Result<SessionHandle, ProviderError> {
        Ok(SessionHandle { id: "s".into() })
    }
    fn resume_session(&self, _: &str, c: &SessionConfig) -> Result<SessionHandle, ProviderError> {
        self.start_session(c)
    }
    fn send_turn(&self, _: &SessionHandle, _: TurnInput) -> Result<(), ProviderError> {
        self.ready.notify_one();
        Ok(())
    }
    fn respond_approval(
        &self,
        _: &SessionHandle,
        _: &str,
        answer: ApprovalResponse,
    ) -> Result<(), ProviderError> {
        *self.answer.lock().unwrap() = Some(answer);
        Ok(())
    }
    fn cancel(&self, _: &SessionHandle) -> Result<(), ProviderError> {
        Ok(())
    }
    fn shutdown(&self, _: &SessionHandle) -> Result<(), ProviderError> {
        Ok(())
    }
    fn stream_events(&self, _: &SessionHandle) -> Result<EventStream, ProviderError> {
        self.events.take()
    }
}

fn block(id: &str, cmd: &str) -> Value {
    json!({"type":"tool_use","id":id,"name":"Bash","input":{"command":cmd}})
}
fn call(id: &str, cmd: &str) -> Value {
    json!({"type":"assistant","message":{"content":[block(id,cmd)]}})
}
fn result(id: &str, error: bool) -> Value {
    json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":id,"is_error":error,"content":"Shell cwd was reset to worktree"}]}})
}
fn ask(id: Option<&str>, cmd: &str) -> Value {
    json!({"type":"control_request","request_id":"permission","request":{"subtype":"can_use_tool","tool_use_id":id,"tool_name":"Bash","input":{"command":cmd}}})
}

#[derive(Debug, PartialEq)]
enum Answer {
    Allow,
    Ask,
    Deny,
}
use Answer::*;

async fn check(resumed: bool, lines: Vec<Value>, expected: Answer) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("work");
    let data = dir.path().join("app-data");
    for path in [
        root.join("src"),
        data.clone(),
        dir.path().join("elsewhere/deep"),
    ] {
        std::fs::create_dir_all(path).unwrap();
    }
    let cwd = root.to_str().unwrap().to_owned();
    let mut store = Store::open_in_memory().unwrap();
    let project = store
        .create_project(NewProject {
            name: "test".into(),
            root_path: cwd.clone(),
            config_json: json!({}),
        })
        .unwrap();
    let id = store
        .create_thread(NewThread {
            project_id: project.project_id,
            parent_thread_id: None,
            cwd,
            role: ThreadRole::Free,
            title: "fixture".into(),
        })
        .unwrap()
        .thread_id;
    let fake = Arc::new(Fake::default());
    if resumed {
        store
            .start_agent_run(NewAgentRun {
                thread_id: id.clone(),
                provider_kind: fake.kind(),
                provider_id: fake.provider_id().into(),
                model: "test".into(),
                native_session_id: Some("prior".into()),
                handoff_from_run_id: None,
            })
            .unwrap();
    }
    let mut registry = ProviderRegistry::default();
    registry.register("claude", fake.clone(), None, None);
    registry.set_default("claude");
    let state = AppState::new(store)
        .with_providers(registry)
        .with_data_roots(vec![data])
        .with_scratch_dir(dir.path().join("scratch"));
    let driver = spawn_driver(state.clone());
    threads::post_message(&state, &id, threads::Speaker::User, "test", None).unwrap();
    // セッション準備時の通知の読み取りが済んでから、偽のターンを開始する。
    tokio::time::timeout(Duration::from_secs(5), fake.ready.notified())
        .await
        .unwrap();
    for line in &lines {
        match line["type"].as_str() {
            Some("probe") => {
                // 許可応答を待てば、呼び出し直前の確認は完了している。
                let target = root.join(line["dir"].as_str().unwrap());
                let cmd = format!(
                    "cd '{}'; grep x a",
                    target.to_string_lossy().replace('\\', "/")
                );
                for input in [call("probe", &cmd), ask(Some("probe"), &cmd)] {
                    for event in events_of(&input, &mut false) {
                        fake.events.emit(event);
                    }
                }
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        if let Some(answer) = fake.answer.lock().unwrap().take() {
                            assert!(matches!(answer, ApprovalResponse::Allow), "{answer:?}");
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
                if target.exists() {
                    std::fs::rename(target, root.join("moved")).unwrap();
                } else {
                    std::fs::create_dir(target).unwrap();
                }
            }
            Some("denied") => {
                tokio::time::timeout(Duration::from_secs(5), async {
                    loop {
                        if let Some(answer) = fake.answer.lock().unwrap().take() {
                            assert!(matches!(answer, ApprovalResponse::Deny { .. }));
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                })
                .await
                .unwrap();
            }
            Some("next_turn") => {
                fake.events.emit(Event::TurnCompleted {
                    stop_reason: TurnStopReason::EndTurn,
                });
                threads::post_message(&state, &id, threads::Speaker::User, "next", None).unwrap();
                tokio::time::timeout(Duration::from_secs(5), fake.ready.notified())
                    .await
                    .unwrap();
            }
            Some("gap") => fake.events.emit(Event::StreamGap),
            Some("explicit") => fake.events.emit(Event::ApprovalRequest {
                request_id: "r".into(),
                tool_name: "shell".into(),
                input: line.clone(),
                intent: ToolIntent::Shell {
                    command: DB.into(),
                    cwd: ShellOrigin::Directory("src".into()),
                },
            }),
            _ => {
                for event in events_of(line, &mut false) {
                    fake.events.emit(event);
                }
            }
        }
    }
    let got = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if let Some(answer) = fake.answer.lock().unwrap().take() {
                break if matches!(answer, ApprovalResponse::Allow) {
                    Allow
                } else {
                    Deny
                };
            }
            if state.gateway.waiting() > 0 {
                break Ask;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("no answer: {lines:?}"));
    driver.abort();
    assert_eq!(got, expected, "{lines:?}");
}
const DB: &str = "echo x > ../../app-data/main.sqlite3";
async fn after(mut lines: Vec<Value>, command: &str, expected: Answer) {
    lines.extend([call("b", command), ask(Some("b"), command)]);
    check(false, lines, expected).await;
}

#[tokio::test]
async fn unprompted_moves_and_pre_call_snapshots() {
    let src = vec![call("a", "cd src"), result("a", false)];
    after(src.clone(), DB, Deny).await;
    after(
        vec![
            call("a", "cd src"),
            result("a", false),
            json!({"type":"next_turn"}),
        ],
        DB,
        Deny,
    )
    .await;
    let denied = "cd src && echo x > ../../app-data/main.sqlite3";
    after(
        vec![
            call("a", denied),
            ask(Some("a"), denied),
            json!({"type":"denied"}),
            result("a", false),
        ],
        "echo x > ../app-data/main.sqlite3",
        Deny,
    )
    .await;
    after(src.clone(), "echo x > ok.txt", Allow).await;
    after(
        vec![call("a", "cd ../elsewhere/deep"), result("a", false)],
        DB,
        Deny,
    )
    .await;
    check(false, vec![json!({"type":"explicit"})], Deny).await;
    // 起点にこの呼び出し自身の移動先を混ぜると、二重に src に入り拒否になる。
    let cmd = "cd src && echo x > ../../../app-data/main.sqlite3";
    check(false, vec![call("a", cmd), ask(Some("a"), cmd)], Ask).await;
    check(false, vec![call("a", cmd), ask(None, cmd)], Deny).await;
    let cmd = "cd src && echo x > ok.txt";
    check(false, vec![call("a", cmd), ask(Some("a"), cmd)], Allow).await;
    let cmd = "echo x > ../../app-data/main.sqlite3; cd ..";
    for id in [Some("b"), None, Some("missing")] {
        let mut lines = src.clone();
        lines.extend([call("b", cmd), ask(id, cmd)]);
        check(false, lines, Deny).await;
    }
}

#[tokio::test]
async fn errors_parallel_background_and_children_keep_both_paths() {
    let mut child = call("a", "cd src");
    child["parent_tool_use_id"] = json!("parent");
    let mut background = call("a", "cd src");
    background["message"]["content"][0]["input"]["run_in_background"] = json!(true);
    let mut ps = call("a", "Set-Location src");
    ps["message"]["content"][0]["name"] = json!("PowerShell");
    let parallel = json!({"type":"assistant","message":{"content":[block("a","cd src"),block("other","pwd")]}});
    for lines in [
        vec![call("a", "cd src")],
        vec![call("a", "cd src"), result("a", true)],
        vec![parallel, result("other", false), result("a", false)],
        vec![child, result("a", false)],
        vec![background, result("a", false)],
        vec![ps, result("a", false)],
    ] {
        after(lines.clone(), DB, Deny).await;
        after(lines, "echo x > ../app-data/main.sqlite3", Deny).await;
    }
}

#[tokio::test]
async fn missing_status_preserves_the_origin_without_a_gap() {
    let omitted = |id: &str| {
        json!({"type":"user","message":{"content":[{
            "type":"tool_result","tool_use_id":id,"content":"ok"
        }]}})
    };
    let mut files = vec![call("a", "cd src"), result("a", false)];
    for name in ["Write", "Read", "Edit", "Grep"] {
        files.push(json!({"type":"assistant","message":{"content":[{
            "type":"tool_use","id":name,"name":name,"input":{"file_path":"note"}
        }]}}));
        files.push(omitted(name));
    }
    after(files.clone(), "echo x > ../ok.txt", Allow).await;
    after(files, DB, Deny).await;

    let shell = vec![call("a", "cd src"), omitted("a")];
    after(shell.clone(), DB, Deny).await;
    after(shell.clone(), "echo x > ../app-data/main.sqlite3", Deny).await;
    after(shell, "echo x > data.db", Allow).await;

    let mut malformed = omitted("a");
    malformed["message"]["content"][0]["is_error"] = json!("false");
    after(
        vec![call("a", "cd src"), malformed],
        "echo x > data.db",
        Ask,
    )
    .await;
}

#[tokio::test]
async fn confirmation_uses_the_directory_at_call_time() {
    for (dir, expected) in [("src", Allow), ("created_later", Ask)] {
        after(
            vec![json!({"type":"probe","dir":dir}), result("probe", false)],
            "echo x > ../ok.txt",
            expected,
        )
        .await;
    }
    let cmd = "echo x > local.db";
    check(
        true,
        vec![
            call(
                "a",
                "cd \"$ACZ_SCRATCH_DIR\" && cat > a.py <<'E'\npass\nE\npython a.py; echo x",
            ),
            result("a", false),
            call("b", cmd),
            ask(Some("b"), cmd),
        ],
        Allow,
    )
    .await;
}

#[tokio::test]
async fn shell_exits_expansions_and_traps_keep_their_origins() {
    let completed = |cmd: &str| vec![call("a", cmd), result("a", false)];
    for cmd in [
        "cd src; exit 0",
        "exec true; cd src",
        "cd src; logout",
        "cd src; return 0",
        "cd src; eval 'exit 0'",
    ] {
        after(completed(cmd), "echo x > ../app-data/main.sqlite3", Deny).await;
        after(completed(cmd), DB, Deny).await;
        after(completed(cmd), "echo x > local.db", Allow).await;
    }
    for cmd in [
        r"c\d src",
        "$'cd' src",
        r"push\d src",
        "$'pushd' src",
        "A=cd; $A src",
    ] {
        after(completed(cmd), DB, Deny).await;
        after(completed(cmd), "echo x > ../ok.txt", Allow).await;
    }
    for cmd in [
        r"pushd src; pop\d",
        "pushd src; $'popd'",
        "C=./x.exe; $C status",
        "trap 'echo ok' EXIT",
        "$C src | cat",
        "\"$HOME/x.exe\" src",
    ] {
        after(completed(cmd), "echo x > ../app-data/main.sqlite3", Deny).await;
        after(completed(cmd), "echo x > local.db", Allow).await;
    }
    for cmd in [
        r#""$(echo cd)" src"#,
        "$C src",
        "source <(echo 'cd src')",
        ". <(echo 'cd src')",
        "trap 'cd src' DEBUG",
        "trap \"$body\" EXIT",
        "`echo cd` src",
        "shopt -s lastpipe; true | cd src",
        "cd src < <(true)",
    ] {
        after(completed(cmd), "echo x > local.db", Ask).await;
        after(completed(cmd), "cat note", Allow).await;
    }
}

#[tokio::test]
async fn child_input_and_local_variables_cross_only_the_intended_boundary() {
    let completed = |cmd: &str| vec![call("a", cmd), result("a", false)];
    for receiver in [
        "python - <<'E'",
        "node - <<'E'",
        "bash <<'E'",
        "python - <<'E' 2>&1 | tail",
    ] {
        let cmd = format!("cd src; {receiver}\ncd ..\nE");
        after(completed(&cmd), DB, Deny).await;
        after(completed(&cmd), "echo x > ../ok.txt", Allow).await;
    }
    after(
        completed("$reader <<'E'\ncd src\nE"),
        "echo x > local.db",
        Ask,
    )
    .await;
    for cmd in [
        r#"S="$ACZ_SCRATCH_DIR"; cd "$S""#,
        r#"U=$(cygpath -u "$ACZ_SCRATCH_DIR"); cd $U && echo ok"#,
        r#"export U=$(cygpath -m "$ACZ_SCRATCH_DIR"); cd "$U""#,
    ] {
        after(completed(cmd), "echo x > local.db", Allow).await;
        after(completed(cmd), DB, Deny).await;
    }
    for cmd in [
        "W=.; cd $W/src",
        "export W=src; cd \"$W\"",
        "W=src; for x in a; do echo $x; done; cd $W",
    ] {
        after(completed(cmd), DB, Deny).await;
        after(completed(cmd), "echo x > ../ok.txt", Allow).await;
    }
    for cmd in [
        "S=src; read S; cd $S",
        "S=src; S=src; cd $S",
        "true && S=src; cd $S",
        "S=src; printf -v S a; cd $S",
        "S=src; source x; cd $S",
        r"S=src; r\ead S; cd $S",
        "S=src; if true; then S=a; fi; cd $S",
    ] {
        after(completed(cmd), "echo x > local.db", Ask).await;
    }
    after(
        vec![
            call("a", "S=src"),
            result("a", false),
            call("c", "cd $S"),
            result("c", false),
        ],
        "echo x > local.db",
        Ask,
    )
    .await;
    after(
        vec![],
        "W=../elsewhere/deep; cd $W && echo x > ../../app-data/main.sqlite3",
        Deny,
    )
    .await;
}

#[tokio::test]
async fn gaps_resume_and_recovery() {
    let cmd = "echo x > a.sqlite3";
    for resumed in [false, true] {
        check(
            resumed,
            vec![call("b", cmd), ask(Some("b"), cmd)],
            if resumed { Ask } else { Allow },
        )
        .await;
    }
    after(vec![json!({"type":"gap"})], cmd, Ask).await;
    after(vec![result("missing", false)], cmd, Ask).await;
    let mut lines = vec![call("a", r#"cd "$UNKNOWN""#), result("a", false)];
    after(lines.clone(), cmd, Ask).await;
    lines.extend([call("s", r#"cd "$ACZ_SCRATCH_DIR""#), result("s", false)]);
    after(lines, "cat > tmp.py <<'E'\nx\nE", Allow).await;
}
