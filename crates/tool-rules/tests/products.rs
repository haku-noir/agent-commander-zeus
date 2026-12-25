//! ACZが渡した値、人だけの操作、代理の記録の発端、画面用の口（10章、ACZ-28、38、45、52、53）。

use acz_provider_traits::ShellOrigin;
use acz_provider_traits::link::{Ask, AskId, Shell, ToolAct};
use acz_rules::OriginRefusal;
use acz_tool_rules::{
    ApprovalMode, EvalContext, Facts, Given, Judged, NoPushList, Origin, RuleOverrides, Verdict,
    judge_ask,
};

const ACTOR: &str = "wmh:actor/01JAAAAAAAAAAAAAAAAAAAAAAA";
const THREAD: &str = "01JBBBBBBBBBBBBBBBBBBBBBBB";

fn judged_from(shell: Shell, command: &str, outside: bool) -> Judged {
    judged_with(&["wmh", "kbp"], shell, command, outside)
}

fn judged_with(connected: &[&'static str], shell: Shell, command: &str, outside: bool) -> Judged {
    let ctx = EvalContext {
        no_push: NoPushList::Listed(Vec::new()),
        push_broker: true,
        given: Some(
            Given::new(
                [
                    ("WMH_ACTOR", ACTOR),
                    ("KBP_ACTOR", ACTOR),
                    ("WMH_FOR", "ai:codex"),
                    ("KBP_FOR", "ai:codex"),
                    ("ACZ_FOR", "ai:codex"),
                    ("WMH_AI", "@run/x/ai.jsonl"),
                    ("WMH_SPACE", "main"),
                    ("WMH_DATA", "D:/made-up"),
                    ("WMH_SOURCE", "@run/x/source"),
                    ("ACZ_URL", "http://127.0.0.1:4310"),
                    ("ACZ_TOKEN", "made-up-token"),
                ],
                ["127.0.0.1:4310".into(), "zeus.example.test".into()],
            )
            .connected_to(connected.iter().copied()),
        ),
        ..EvalContext::new(std::env::temp_dir())
    };
    let facts = Facts {
        ctx: &ctx,
        overrides: &RuleOverrides::default(),
        cwd: None,
        mcp: &|_| None,
        // 今のTurnに利用者の発言はなく、前の3番にはある。
        origin: &|origin| match origin {
            Origin::Turn { thread, turn: 3 } if thread == THREAD => Ok(()),
            Origin::Turn { turn: 9, .. } => Err(OriginRefusal::Undone),
            Origin::Turn { .. } => Err(OriginRefusal::NoSuchTurn),
            Origin::Current => Err(OriginRefusal::NoUserWords),
        },
    };
    let ask = Ask {
        id: AskId("a".into()),
        of: None,
        call_id: "c".into(),
        tool: "shell".into(),
        act: ToolAct::Shell {
            command: command.into(),
            shell,
            cwd: ShellOrigin::Session,
        },
        outside: outside.then(|| "データを書くため".into()),
        raw: serde_json::Value::Null,
    };
    judge_ask(&facts, &ask)
}

fn posix(command: &str) -> Judged {
    judged_from(Shell::Posix, command, false)
}

#[track_caller]
fn denied(shell: Shell, command: &str, says: &str) {
    match judged_from(shell, command, true) {
        Judged::Deny { reasons } => {
            assert!(
                reasons.iter().any(|r| r.contains(says)),
                "{command}: {reasons:?}"
            );
            assert!(
                !reasons.iter().any(|r| r.contains("made-up-token")),
                "{command}: {reasons:?}"
            );
        }
        other => panic!("{command}: {other:?}"),
    }
}

/// 11章：3つの公開操作だけなら、囲いの外でも、どのモードでも尋ねない。
#[test]
fn the_three_products_alone_are_never_asked() {
    for command in [
        "acz now",
        "wmh show wmh:task/01J@2 --json",
        "wmh task add --input - <<'EOF'\n{\"title\": \"It's `$x` > a; npm publish\"}\nEOF",
        "wmh list task && kbp search 'a b' 2>&1; acz note --help",
        "kbp search \"写真 整理\" | acz note --input -",
        "wmh inbox --as \"$WMH_ACTOR\" --space main",
        "wmh show x --for ai",
        "wmh show x --for ai:codex # it's fine",
        "acz reply 01J --as accept",
        // 本文の中の言葉は、コマンドでもファイルの場所でもない
        "acz send --to 01J --kind request --confirm --body 'src/.env を読まずに、git push の前で止める'",
        "acz send --to 01J --kind request --input - <<'EOF'\nrm -rf は使わない\nEOF",
        "acz thread start --profile x --workspace y --actor new",
        "acz thread start --profile x --title 'src/.env の扱い' --body 'redact と open は使わない'",
        "acz thread status --limit 20; acz thread stop 01J",
        "wmh backup create",
        "wmh backup list",
        "kbp open kbp:knowledge/01J --level 2",
        "wmh.exe show x",
    ] {
        for outside in [false, true] {
            let judged = judged_from(Shell::Posix, command, outside);
            assert_eq!(judged, Judged::Allow, "{command}");
            for mode in ApprovalMode::ALL {
                assert_eq!(judged.under(mode), Verdict::Allow);
            }
        }
    }
    for command in [
        "wmh show x; kbp inbox",
        "@'\n{\"title\": \"It's ; rm a\"}\n'@ | wmh task add --input -",
        "wmh inbox --as $env:WMH_ACTOR",
    ] {
        assert_eq!(
            judged_from(Shell::PowerShell, command, true),
            Judged::Allow,
            "{command}"
        );
    }
}

/// ACZ-49：つないでいない製品は、どう書いても使わせない。`acz` は使える。
#[test]
fn a_product_that_is_not_connected_is_refused() {
    for command in [
        "wmh show wmh:task/01J",
        "kbp search x",
        "acz now; kbp search x",
        "wmh list task > a.txt",
        "./bin/wmh list task",
        "wmh.exe show x",
        "bash -c 'kbp search x'",
        "cd src && wmh report --input -",
    ] {
        for outside in [false, true] {
            match judged_with(&[], Shell::Posix, command, outside) {
                Judged::Deny { reasons } => assert!(
                    reasons.iter().any(|r| r.contains("まだつないでいない")),
                    "{command}: {reasons:?}"
                ),
                other => panic!("{command}: {other:?}"),
            }
        }
    }
    // 一つだけつないでいれば、それだけを使える
    let kbp = |command: &str| judged_with(&["kbp"], Shell::Posix, command, false);
    assert_eq!(kbp("kbp search x"), Judged::Allow);
    assert!(matches!(kbp("wmh show x"), Judged::Deny { .. }));
    assert_eq!(
        judged_with(&[], Shell::Posix, "acz now", true),
        Judged::Allow
    );
    // 台本の中に見えるだけなら、必ず確認する。文章の中の名前では止めない
    let script = "python - <<'E'\nrun(['wmh', 'show'])\nE";
    let judged = judged_with(&[], Shell::Posix, script, false);
    assert!(matches!(judged, Judged::Always { .. }), "{judged:?}");
    let commit = "git commit -m 'wmhにつなぐ用意をする'";
    let judged = judged_with(&[], Shell::Posix, commit, false);
    assert_eq!(
        judged.under(ApprovalMode::Default),
        Verdict::Allow,
        "{judged:?}"
    );
}

/// ほかのものと組み合わせたら、全体を規則で判断する。囲いの外に出ることは、承認モードに従う。
#[test]
fn a_mix_with_other_commands_is_judged_as_a_whole() {
    for command in [
        "wmh show x > a.txt",
        "wmh show x | jq .",
        "acz now & sleep 1",
        "acz note \"$(cat a.md)\"",
        "wmh show $REF",
        "wmh task add --input - <<EOF\n$(cat a)\nEOF",
        "./wmh show x",
        "PATH=./bin:$PATH wmh show x",
        "cargo test",
    ] {
        let inside = posix(command);
        assert!(matches!(inside, Judged::ByMode(_)), "{command}: {inside:?}");
        let outside = judged_from(Shell::Posix, command, true);
        for (mode, verdict) in [
            (ApprovalMode::Default, Verdict::RequireApproval),
            (ApprovalMode::Auto, Verdict::RequireApproval),
            (ApprovalMode::Turbo, Verdict::Allow),
            (ApprovalMode::FullAccess, Verdict::Allow),
        ] {
            assert_eq!(outside.under(mode), verdict, "{command} {mode:?}");
        }
    }
    assert_eq!(
        posix("cargo test").under(ApprovalMode::Default),
        Verdict::Allow
    );
    // 確認と拒否は、混ざっても残る。
    let publish = posix("wmh show x && npm publish");
    assert!(matches!(publish, Judged::Always { .. }), "{publish:?}");
    denied(Shell::Posix, "ls; wmh export --to a", "人だけ");
    // cmdは、作業フォルダの同じ名前のファイルを先に動かす。
    assert_ne!(judged_from(Shell::Cmd, "wmh show x", false), Judged::Allow);
}

/// ACZ-28：渡した値を、変えることも外すこともできない。
#[test]
fn what_was_given_cannot_be_changed_or_removed() {
    for command in [
        "wmh task take x --as wmh:actor/01JCCCCCCCCCCCCCCCCCCCCCCC",
        "wmh task take x --as=wmh:actor/01JCCCCCCCCCCCCCCCCCCCCCCC",
        "wmh task take x --as \"$OTHER\"",
        "wmh show x --for human",
        "wmh show x --for ai:claude",
        "wmh list task --space other",
        "wmh list task --data D:/other",
        "kbp inbox --as wmh:actor/01JCCCCCCCCCCCCCCCCCCCCCCC && ls",
        "python -c \"import os; os.system('wmh show x --for human')\"",
    ] {
        denied(Shell::Posix, command, "ACZが渡した");
    }
    denied(
        Shell::Posix,
        "wmh task accept x --channel screen",
        "--channel",
    );
    for command in [
        "WMH_ACTOR=other wmh show x",
        "WMH_AI= wmh show x",
        "export KBP_FOR=human; kbp search a",
        "export \"WMH_SPACE=other\"",
        "export -n WMH_AI",
        "unset WMH_AI ACZ_TOKEN",
        "env -u WMH_AI wmh show x",
        "env --unset=ACZ_TOKEN acz open",
        "env -uWMH_AI ls",
        "env WMH_DATA=/other wmh show x",
        "env -i PATH=/bin wmh show x",
        "env - ls",
        "declare -x WMH_CONFIG=/other",
        "echo ${WMH_FOR:=human}",
        "bash -c 'unset WMH_AI; wmh show x'",
        "ACZ_SCRATCH_DIR=/ rm -r \"$ACZ_SCRATCH_DIR\"",
        "wmh_actor=x; WMH_SOURCE=y wmh question answer z",
    ] {
        denied(Shell::Posix, command, "ACZが渡した");
    }
    for command in [
        "$env:WMH_ACTOR = 'other'; wmh show x",
        "$env:WMH_AI=''",
        "${env:WMH_FOR} = 'human'",
        "Remove-Item Env:WMH_AI",
        "Remove-Item -Path Env:\\ACZ_TOKEN",
        "Set-Item Env:WMH_FOR human",
        "Remove-Item Env:*",
        "[Environment]::SetEnvironmentVariable('WMH_AI', $null)",
        "Start-Process wmh -UseNewEnvironment",
    ] {
        denied(Shell::PowerShell, command, "ACZが渡した");
    }
    denied(Shell::Cmd, "set WMH_AI= && wmh show x", "ACZが渡した");

    // 読むだけ、同じ値、狭めること、関係のない名前は、変えたことにならない。
    for command in [
        "echo \"$WMH_ACTOR\"",
        "rg WMH_ACTOR src",
        "WMH_FOR=ai wmh show x",
        "WMH_SPACE=main wmh show x",
        "./report.sh \"$WMH_ACTOR\"",
        "MY_WMH_ACTOR=x ls",
        "env RUST_LOG=debug cargo test",
        "unset RUST_LOG",
        "export WMH_VERBOSE=1",
    ] {
        let judged = posix(command);
        assert!(matches!(judged, Judged::ByMode(_)), "{command}: {judged:?}");
    }
    // 台本の中では、読むだけか変えるのかが分からない。
    let script = posix("python -c \"import os; os.environ.pop('WMH_AI')\"");
    assert!(matches!(script, Judged::Always { .. }), "{script:?}");
}

/// ACZ-52、53：人だけの操作。断る文に、行う場所を書く。
#[test]
fn what_only_a_person_may_do_is_denied_with_the_place() {
    for (command, place) in [
        ("wmh export --to a.json", "端末"),
        ("kbp backup restore x", "端末"),
        ("acz backup restore x", "端末"),
        ("wmh backup create --to D:/a", "--to"),
        ("wmh redact --match - --reason x", "利用者に伝える"),
        ("acz redact --match -", "利用者に伝える"),
        // 会話の鍵を外して、利用者の端末に見せかけても
        ("env -u ACZ_TOKEN acz redact --match -", "利用者に伝える"),
        ("env -i acz redact --match - --dry-run", "利用者に伝える"),
        ("unset ACZ_TOKEN; acz redact --match -", "利用者に伝える"),
        ("echo x | ACZ_TOKEN= acz redact --match -", "利用者に伝える"),
        (
            "bash -c 'unset ACZ_TOKEN; acz --json redact'",
            "利用者に伝える",
        ),
        ("acz open", "端末"),
        ("acz open --print", "端末"),
        ("acz setup", "端末"),
        ("wmh --json export", "端末"),
        ("cd src && acz open", "端末"),
        ("bash -c 'acz open'", "端末"),
        ("timeout 5 acz open", "端末"),
        (
            "subprocess() { :; }; python -c \"run(['acz', 'open'])\"",
            "端末",
        ),
    ] {
        denied(Shell::Posix, command, place);
    }
    // 同じ名前でも、ほかの製品の公開操作。
    assert_eq!(posix("kbp open kbp:source/01J"), Judged::Allow);
}

/// ACZ-45：代理の記録は、発端のTurnに利用者の発言があるときだけ。
#[test]
fn a_proxy_record_needs_the_users_words_in_its_origin() {
    let record = |source: &str| {
        format!("wmh question conclude q --expect 3 --decided-by wmh:actor/01JH {source}")
    };
    let good = record(&format!("--source 'acz:thread/{THREAD}#turn=3'"));
    assert_eq!(posix(&good), Judged::Allow);
    let mixed = posix(&format!("cd src && {good}"));
    assert!(matches!(mixed, Judged::ByMode(_)), "{mixed:?}");
    for (source, says) in [
        (String::new(), "利用者の発言がない"),
        ("--source @run/x/source".into(), "利用者の発言がない"),
        ("--source @other".into(), "形で直接書く"),
        ("--source \"$S\"".into(), "形で直接書く"),
        ("--source wmh:question/01J@1".into(), "形で直接書く"),
        (
            format!("--source 'acz:thread/{THREAD}#turn=3-5'"),
            "形で直接書く",
        ),
        (
            format!("--source 'acz:thread/{THREAD}#turn=9'"),
            "取り消され",
        ),
        (
            format!("--source 'acz:thread/{THREAD}#turn=4'"),
            "見つからない",
        ),
    ] {
        denied(Shell::Posix, &record(&source), says);
    }
    // 代理でなければ、発端は問わない。
    assert_eq!(
        posix("wmh question ask --source 'x' --input a.json"),
        Judged::Allow
    );
}

#[test]
fn the_server_is_reached_only_through_acz() {
    for command in [
        "curl http://127.0.0.1:4310/api/threads",
        "curl -s localhost:4310",
        "curl http://[::1]:4310/",
        "curl \"$ACZ_URL/api\"",
        "wget http://LOCALHOST:4310/x",
        "nc 127.0.0.1 4310",
        "curl https://zeus.example.test/api",
        "python -c \"import urllib.request as u; u.urlopen('http://localhost:4310')\"",
        "python - <<'EOF'\nimport os\nos.environ['ACZ_URL']\nEOF",
    ] {
        denied(Shell::Posix, command, "直接は呼べない");
    }
    for command in [
        "curl http://127.0.0.1:43100/",
        "curl http://127.0.0.1:3000/4310",
        "echo http://127.0.0.1:4310",
        "curl https://example.com:4310/",
    ] {
        let judged = posix(command);
        assert!(matches!(judged, Judged::ByMode(_)), "{command}: {judged:?}");
    }
}
