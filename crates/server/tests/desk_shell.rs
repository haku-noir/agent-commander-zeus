//! Claudeのシェルの現在地を、道具の呼び出しと結果だけから追う。
//!
//! Claudeは、`cd` した場所を次のコマンドへ引き継ぐが、場所を伝えない。取り違えると、守っているデータへの書き込みを、
//! 作業フォルダの中のことと見誤る。

mod common;

use acz_provider_traits::ShellOrigin;
use acz_provider_traits::link::{Permission, Shell, ToolAct};
use serde_json::json;

use common::{Desk, Told};

const DB: &str = "echo x > ../../app-data/main.sqlite3";

#[derive(Debug, Clone, PartialEq)]
enum Answer {
    Allows,
    Asks,
    Denies,
}
use Answer::*;

/// 会話に出たこと。
#[derive(Debug, Clone)]
enum Step {
    Call(&'static str, String),
    /// 別のエージェントの呼び出し、裏で動かしたもの、PowerShell。
    Aside(&'static str, String),
    Background(&'static str, String),
    PowerShell(&'static str, String),
    /// シェルのほかの道具。
    File(&'static str),
    Done(&'static str, Option<bool>),
    Denied(&'static str),
    /// 番号と、コマンド。許すかを問い合わせる。
    Ask(&'static str, String),
    NextAnswer,
    /// フォルダを、なければ作り、あれば名前を変える。
    Swap(&'static str),
}
use Step::*;

fn act(command: &str, shell: Shell, cwd: ShellOrigin) -> ToolAct {
    ToolAct::Shell {
        command: command.into(),
        shell,
        cwd,
    }
}

fn tracked(id: &str, command: &str) -> ToolAct {
    let call_id = Some(id.to_string());
    act(command, Shell::Posix, ShellOrigin::Tracked { call_id })
}

fn call(id: &'static str, command: &str) -> Step {
    Call(id, command.into())
}

fn result(id: &'static str, failed: bool) -> Step {
    Done(id, Some(failed))
}

fn ask(id: &'static str, command: &str) -> Step {
    Ask(id, command.into())
}

/// 最後の問い合わせの答え。
fn check(resumed: bool, steps: Vec<Step>, expected: Answer) {
    let desk = Desk::new();
    desk.open(resumed);
    let mut last = None;
    for step in &steps {
        let none = json!({});
        match step {
            Call(id, command) => desk.call(id, none, tracked(id, command)),
            Aside(id, command) => {
                desk.call(id, none, act(command, Shell::Posix, ShellOrigin::Unknown));
            }
            Background(id, command) => {
                desk.call(
                    id,
                    json!({ "run_in_background": true }),
                    tracked(id, command),
                );
            }
            PowerShell(id, command) => {
                desk.call(
                    id,
                    none,
                    act(command, Shell::PowerShell, ShellOrigin::Session),
                );
            }
            File(id) => {
                let path = "note".into();
                desk.call(id, none, ToolAct::Read { path });
            }
            Done(id, failed) => desk.result(id, *failed, Permission::Allowed),
            Denied(id) => desk.result(id, Some(false), Permission::Denied),
            Ask(id, command) => last = Some(desk.rule_as(id, &tracked(id, command))),
            NextAnswer => desk.answer_ended(),
            Swap(dir) => {
                let dir = desk.work.join(dir);
                match dir.exists() {
                    true => std::fs::rename(dir, desk.work.join("moved")).unwrap(),
                    false => std::fs::create_dir(dir).unwrap(),
                }
            }
        }
    }
    let got = match last.expect("問い合わせがない") {
        Told::Allow => Allows,
        Told::Ask(_) => Asks,
        Told::Deny => Denies,
    };
    assert_eq!(got, expected, "{steps:?}");
}

fn after(mut steps: Vec<Step>, command: &str, expected: Answer) {
    steps.extend([call("b", command), ask("b", command)]);
    check(false, steps, expected);
}

#[test]
fn unprompted_moves_and_pre_call_snapshots() {
    let src = vec![call("a", "cd src"), result("a", false)];
    after(src.clone(), DB, Denies);
    let mut next = src.clone();
    next.push(NextAnswer);
    after(next, DB, Denies);
    // 断ったコマンドでは、移っていない
    let denied = "cd src && echo x > ../../app-data/main.sqlite3";
    let steps = vec![call("a", denied), ask("a", denied), Denied("a")];
    after(steps, "echo x > ../app-data/main.sqlite3", Denies);
    after(src.clone(), "echo x > ok.txt", Allows);
    let deep = vec![call("a", "cd ../elsewhere/deep"), result("a", false)];
    after(deep, DB, Denies);
    // 起点にこの呼び出し自身の移動先を混ぜると、二重に src に入り、拒否になる
    let cmd = "cd src && echo x > ../../../app-data/main.sqlite3";
    check(false, vec![call("a", cmd), ask("a", cmd)], Asks);
    check(false, vec![call("a", cmd), ask("", cmd)], Denies);
    let cmd = "cd src && echo x > ok.txt";
    check(false, vec![call("a", cmd), ask("a", cmd)], Allows);
    let cmd = "echo x > ../../app-data/main.sqlite3; cd ..";
    for id in ["b", "", "missing"] {
        let mut steps = src.clone();
        steps.extend([call("b", cmd), ask(id, cmd)]);
        check(false, steps, Denies);
    }
}

#[test]
fn errors_parallel_background_and_children_keep_both_paths() {
    let src = || "cd src".to_string();
    for steps in [
        vec![call("a", "cd src")],
        vec![call("a", "cd src"), result("a", true)],
        vec![
            call("a", "cd src"),
            call("other", "pwd"),
            result("other", false),
            result("a", false),
        ],
        vec![Aside("a", src()), result("a", false)],
        vec![Background("a", src()), result("a", false)],
        vec![
            PowerShell("a", "Set-Location src".into()),
            result("a", false),
        ],
    ] {
        after(steps.clone(), DB, Denies);
        after(steps, "echo x > ../app-data/main.sqlite3", Denies);
    }
}

#[test]
fn missing_status_preserves_the_origin_without_a_gap() {
    let mut files = vec![call("a", "cd src"), result("a", false)];
    for id in ["f1", "f2", "f3"] {
        files.extend([File(id), Done(id, None)]);
    }
    after(files.clone(), "echo x > ../ok.txt", Allows);
    after(files, DB, Denies);
    // シェルの成否が分からなければ、移った先と、移る前の両方を残す
    let shell = vec![call("a", "cd src"), Done("a", None)];
    after(shell.clone(), DB, Denies);
    after(shell.clone(), "echo x > ../app-data/main.sqlite3", Denies);
    after(shell, "echo x > data.db", Allows);
}

#[test]
fn confirmation_uses_the_directory_at_call_time() {
    for (dir, expected) in [("src", Allows), ("created_later", Asks)] {
        let steps = vec![
            call("a", &format!("cd '{dir}'; grep x a")),
            Swap(dir),
            result("a", false),
        ];
        after(steps, "echo x > ../ok.txt", expected);
    }
    let cmd = "echo x > local.db";
    let make = "cd \"$ACZ_SCRATCH_DIR\" && cat > a.py <<'E'\npass\nE\npython a.py; echo x";
    check(
        true,
        vec![
            call("a", make),
            result("a", false),
            call("b", cmd),
            ask("b", cmd),
        ],
        Allows,
    );
}

#[test]
fn shell_exits_expansions_and_traps_keep_their_origins() {
    let completed = |cmd: &str| vec![call("a", cmd), result("a", false)];
    for cmd in [
        "cd src; exit 0",
        "exec true; cd src",
        "cd src; logout",
        "cd src; return 0",
        "cd src; eval 'exit 0'",
    ] {
        after(completed(cmd), "echo x > ../app-data/main.sqlite3", Denies);
        after(completed(cmd), DB, Denies);
        after(completed(cmd), "echo x > local.db", Allows);
    }
    for cmd in [
        r"c\d src",
        "$'cd' src",
        r"push\d src",
        "$'pushd' src",
        "A=cd; $A src",
    ] {
        after(completed(cmd), DB, Denies);
        after(completed(cmd), "echo x > ../ok.txt", Allows);
    }
    for cmd in [
        r"pushd src; pop\d",
        "pushd src; $'popd'",
        "C=./x.exe; $C status",
        "trap 'echo ok' EXIT",
        "$C src | cat",
        "\"$HOME/x.exe\" src",
    ] {
        after(completed(cmd), "echo x > ../app-data/main.sqlite3", Denies);
        after(completed(cmd), "echo x > local.db", Allows);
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
        after(completed(cmd), "echo x > local.db", Asks);
        after(completed(cmd), "cat note", Allows);
    }
}

#[test]
fn child_input_and_local_variables_cross_only_the_intended_boundary() {
    let completed = |cmd: &str| vec![call("a", cmd), result("a", false)];
    for receiver in [
        "python - <<'E'",
        "node - <<'E'",
        "bash <<'E'",
        "python - <<'E' 2>&1 | tail",
    ] {
        let cmd = format!("cd src; {receiver}\ncd ..\nE");
        after(completed(&cmd), DB, Denies);
        after(completed(&cmd), "echo x > ../ok.txt", Allows);
    }
    after(
        completed("$reader <<'E'\ncd src\nE"),
        "echo x > local.db",
        Asks,
    );
    for cmd in [
        r#"S="$ACZ_SCRATCH_DIR"; cd "$S""#,
        r#"U=$(cygpath -u "$ACZ_SCRATCH_DIR"); cd $U && echo ok"#,
        r#"export U=$(cygpath -m "$ACZ_SCRATCH_DIR"); cd "$U""#,
    ] {
        after(completed(cmd), "echo x > local.db", Allows);
        after(completed(cmd), DB, Denies);
    }
    for cmd in [
        "W=.; cd $W/src",
        "export W=src; cd \"$W\"",
        "W=src; for x in a; do echo $x; done; cd $W",
    ] {
        after(completed(cmd), DB, Denies);
        after(completed(cmd), "echo x > ../ok.txt", Allows);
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
        after(completed(cmd), "echo x > local.db", Asks);
    }
    after(
        vec![
            call("a", "S=src"),
            result("a", false),
            call("c", "cd $S"),
            result("c", false),
        ],
        "echo x > local.db",
        Asks,
    );
    after(
        vec![],
        "W=../elsewhere/deep; cd $W && echo x > ../../app-data/main.sqlite3",
        Denies,
    );
}

#[test]
fn gaps_resume_and_recovery() {
    let cmd = "echo x > a.sqlite3";
    for (resumed, expected) in [(false, Allows), (true, Asks)] {
        check(resumed, vec![call("b", cmd), ask("b", cmd)], expected);
    }
    // 呼び出しを見ていない結果と、結果を聞かないまま終わった応答
    after(vec![result("missing", false)], cmd, Asks);
    after(vec![call("a", "true"), NextAnswer], cmd, Asks);
    let mut steps = vec![call("a", r#"cd "$UNKNOWN""#), result("a", false)];
    after(steps.clone(), cmd, Asks);
    steps.extend([call("s", r#"cd "$ACZ_SCRATCH_DIR""#), result("s", false)]);
    after(steps, "cat > tmp.py <<'E'\nx\nE", Allows);
}
