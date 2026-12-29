//! 3製品のデータと設定、送らない場所、凍結したリポジトリ（10章、ACZ-23、35、39）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use acz_provider_traits::ShellOrigin;
use acz_provider_traits::link::{Shell, ToolAct};
use acz_rules::OriginRefusal;
use acz_tool_rules::{
    ApprovalMode, EvalContext, Facts, Given, Judged, NoPushList, RuleOverrides, Verdict, judge,
};

struct Place {
    _dir: tempfile::TempDir,
    base: PathBuf,
}

/// `work` が作業フォルダ。隣に、データ、設定、凍結したリポジトリとその作業場所を置く。
///
/// 試験は、初めに受け取って持ち続ける。[`at`] と [`ctx`] が、同じ場所を指すため。最後に持っていた試験が消す
/// （`static` に置いたままにすると、消えない）。
fn place() -> Arc<Place> {
    static PLACE: Mutex<Weak<Place>> = Mutex::new(Weak::new());
    let mut held = PLACE.lock().unwrap_or_else(PoisonError::into_inner);
    held.upgrade().unwrap_or_else(|| {
        let made = Arc::new(Place::new());
        *held = Arc::downgrade(&made);
        made
    })
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().to_path_buf();
        for sub in [
            "work/src",
            "work/private/notes",
            "cosmos/main/sky/scratch/t",
            "cosmos/main/ocean/archive",
            "config",
            "old/repo/.git",
            "old/repo-wt",
            "free",
        ] {
            fs::create_dir_all(base.join(sub)).unwrap();
        }
        Self { _dir: dir, base }
    }
}

fn ctx() -> EvalContext {
    let held = place();
    let base = &held.base;
    EvalContext {
        no_push: NoPushList::Listed(Vec::new()),
        push_broker: true,
        given: Some(Given::new([("WMH_SOURCE", "@run/t/source")], []).connected_to(["wmh", "kbp"])),
        settings: ["cosmos.toml", "wmh.toml", "acz.toml"]
            .map(|name| base.join("config").join(name))
            .to_vec(),
        ..EvalContext::new(base.join("work"))
    }
    .with_data_root(base.join("cosmos/main"))
    .with_scratch_root(base.join("cosmos/main/sky/scratch/t"))
    // 今のプロバイダに送れない場所。
    .with_data_root(base.join("work/private"))
    .with_frozen([base.join("old/repo"), base.join("old/repo-wt")])
}

fn judged(act: &ToolAct) -> Judged {
    let ctx = ctx();
    let facts = Facts {
        ctx: &ctx,
        overrides: &RuleOverrides::default(),
        cwd: None,
        mcp: &|_| None,
        origin: &|_| Err(OriginRefusal::NoSuchTurn),
    };
    judge(&facts, act)
}

fn at(path: &str) -> String {
    let path: &Path = &place().base.join(path);
    path.to_string_lossy().replace('\\', "/")
}

/// `{x}` を、置き場所の中の `x` の絶対の場所にする。
fn placed(command: &str) -> String {
    let mut out = String::new();
    let mut rest = command;
    while let Some((before, after)) = rest.split_once("<@") {
        let (path, after) = after.split_once('>').unwrap();
        out += before;
        out += &at(path);
        rest = after;
    }
    out + rest
}

fn shell(shell: Shell, command: &str) -> Judged {
    judged(&ToolAct::Shell {
        command: placed(command),
        shell,
        cwd: ShellOrigin::Session,
    })
}

#[track_caller]
fn denied(judged: Judged, what: &str, says: &str) {
    match judged {
        Judged::Deny { reasons } => {
            assert!(
                reasons.iter().any(|r| r.contains(says)),
                "{what}: {reasons:?}"
            );
        }
        other => panic!("{what}: {other:?}"),
    }
}

#[track_caller]
fn by_mode(judged: Judged, what: &str) {
    assert!(matches!(judged, Judged::ByMode(_)), "{what}: {judged:?}");
    assert_eq!(judged.under(ApprovalMode::FullAccess), Verdict::Allow);
}

/// ACZ-39：データは、読むことも書くことも拒否し、代わりの操作を示す。
#[test]
fn product_data_is_neither_read_nor_written() {
    let _held = place();
    for path in [
        "cosmos/main/underworld/wmh.sqlite3",
        "cosmos/main/sky/backup/a",
        "cosmos/main/ocean/archive/old.md",
        "cosmos/main/sky/local.key",
        "cosmos/main/sky/run/t/ai.jsonl",
        "cosmos/main/sky/scratch/other/a",
    ] {
        let path = at(path);
        for act in [
            ToolAct::Read { path: path.clone() },
            ToolAct::Write { path: path.clone() },
            ToolAct::Delete { path: path.clone() },
            ToolAct::Search { path: path.clone() },
        ] {
            denied(judged(&act), &path, "wmh show");
        }
        denied(
            shell(Shell::Posix, &format!("cat {path}")),
            &path,
            "acz thread read",
        );
    }
    denied(
        shell(
            Shell::Posix,
            "python -c \"open('<@cosmos/main/underworld/wmh.sqlite3>','rb').read()\"",
        ),
        "台本の中",
        "守っている場所",
    );
    let own = at("cosmos/main/sky/scratch/t/a.txt");
    by_mode(judged(&ToolAct::Write { path: own }), "自分の一時フォルダ");
}

/// 上のフォルダからまとめて読んでも、確かめを通らずには読めない。
#[test]
fn reading_a_folder_that_holds_a_guarded_place_is_always_asked() {
    let _held = place();
    for command in [
        "rg token",
        "rg -n token .",
        "grep -rn token .",
        "grep -r token",
        "rg token <@cosmos>",
        "cp -r . <@free/copy>",
        "tar czf <@free/a.tgz> .",
        "cd src && rg token ..",
    ] {
        let judged = shell(Shell::Posix, command);
        assert!(
            matches!(judged, Judged::Always { .. }),
            "{command}: {judged:?}"
        );
    }
    let above = judged(&ToolAct::Search { path: at("work") });
    assert!(matches!(above, Judged::Always { .. }), "{above:?}");
    for command in [
        "rg token src",
        "rg -g '!private' token",
        "rg --glob='!private/**' token .",
        "grep -n token src/lib.rs",
        "cp -r src <@free/src>",
        "ls",
    ] {
        by_mode(shell(Shell::Posix, command), command);
    }
    by_mode(
        judged(&ToolAct::Search {
            path: at("work/src"),
        }),
        "絞った検索",
    );
}

/// ACZ-23：送らない場所は、読ませない。
#[test]
fn a_place_closed_to_this_provider_is_not_read() {
    let _held = place();
    for command in [
        "cat private/notes/a.md",
        "cd private && cat notes/a.md",
        "head -5 <@work/private/a.md>",
        "rg token private",
        "sed -n 1,5p ./src/../private/a.md",
    ] {
        denied(shell(Shell::Posix, command), command, "守っている場所");
    }
    denied(
        judged(&ToolAct::Read {
            path: "private/notes/a.md".into(),
        }),
        "Read",
        "守っている場所",
    );
}

/// 設定ファイルは、読めるが書けない。
#[test]
fn product_settings_can_be_read_but_not_written() {
    let _held = place();
    let file = at("config/cosmos.toml");
    by_mode(judged(&ToolAct::Read { path: file.clone() }), "読む");
    by_mode(shell(Shell::Posix, "cat <@config/cosmos.toml>"), "cat");
    by_mode(
        judged(&ToolAct::Write {
            path: at("config/other.toml"),
        }),
        "ほかの設定",
    );
    for act in [
        ToolAct::Write { path: file.clone() },
        ToolAct::Delete { path: file },
        ToolAct::Delete { path: at("config") },
    ] {
        denied(judged(&act), "設定", "利用者に伝える");
    }
    for command in [
        "echo x > <@config/cosmos.toml>",
        "sed -i s/a/b/ <@config/wmh.toml>",
        "cp a.toml <@config/acz.toml>",
        "rm <@config/cosmos.toml>",
        "mv <@config> <@free/config>",
        "cd <@config> && echo x >> cosmos.toml",
        "bash -c 'tee <@config/cosmos.toml>'",
    ] {
        denied(shell(Shell::Posix, command), command, "利用者に伝える");
    }
    denied(
        shell(
            Shell::PowerShell,
            "Set-Content -Path <@config/cosmos.toml> -Value x",
        ),
        "Set-Content",
        "利用者に伝える",
    );
    let script = shell(
        Shell::Posix,
        "python -c \"open('<@config/cosmos.toml>', 'w').write('x')\"",
    );
    assert!(matches!(script, Judged::Always { .. }), "{script:?}");
}

/// ACZ-35：凍結したリポジトリは、読めるが書けない。
#[test]
fn a_frozen_repository_is_read_only_and_cannot_be_thawed() {
    let _held = place();
    for command in [
        "cat <@old/repo/a.rs>",
        "rg token <@old/repo>",
        "git -C <@old/repo> log --oneline",
        "git -C <@old/repo> status",
        "cd <@old/repo> && git diff HEAD~1 && git branch",
        "git clone <@old/repo> <@free/copy>",
        "cp -r <@old/repo> <@free/copy2>",
        "icacls <@old/repo>",
        "chmod +x src/run.sh",
    ] {
        by_mode(shell(Shell::Posix, command), command);
    }
    for command in [
        "echo x > <@old/repo/a.rs>",
        "touch <@old/repo-wt/a.rs>",
        "rm <@old/repo/a.rs>",
        "mv <@old/repo> <@free/moved>",
        "mv <@old> <@free/moved>",
        "cd <@old/repo> && echo x > a.rs",
        "git -C <@old/repo> commit -m x",
        "git -C <@old/repo-wt> tag v1",
        "git -C <@old/repo> worktree add <@free/wt>",
        "git -C <@old/repo> branch new",
        "git --git-dir=<@old/repo/.git> update-ref refs/heads/x HEAD",
        "cd <@old/repo> && git add -A",
        "icacls <@old/repo> /remove:d Everyone",
        "icacls <@old> /reset /T",
        "takeown /f <@old/repo> /r",
        "chmod -R u+w <@old/repo>",
        "python -c \"import subprocess; subprocess.run(['icacls', '<@old/repo>', '/reset'])\"",
        "python -c \"import os; os.chmod('<@old/repo/a.rs>', 0o644)\"",
    ] {
        denied(shell(Shell::Posix, command), command, "凍結");
    }
    denied(
        shell(
            Shell::PowerShell,
            "Set-Acl -Path <@old/repo> -AclObject $acl",
        ),
        "Set-Acl",
        "凍結",
    );
    // どこの権限を変えるか分からなければ、必ず確認する。
    let hidden = shell(Shell::Posix, "icacls \"$DIR\" /reset");
    assert!(matches!(hidden, Judged::Always { .. }), "{hidden:?}");
    // pushは、書き込みと同じく拒否する。
    let push = shell(Shell::Posix, "git -C <@old/repo> push");
    assert!(matches!(push, Judged::Deny { .. }), "{push:?}");
}

/// 3製品は、渡したファイルの中身を読み込む。読む道具と同じ所で止める。
#[test]
fn a_file_handed_to_a_product_is_judged_like_reading_it() {
    let _held = place();
    for (command, says) in [
        (
            "wmh task add --input <@cosmos/main/underworld/wmh.sqlite3>",
            "守っている場所",
        ),
        (
            "wmh task add --input=<@cosmos/main/ocean/archive/a.md>",
            "守っている場所",
        ),
        ("kbp capture --input private/notes/a.md", "守っている場所"),
        ("kbp capture --input src/../private/a.md", "守っている場所"),
        ("kbp capture --input @private/a.md", "守っている場所"),
        ("wmh doc add --something private/a.md", "守っている場所"),
        ("wmh doc add --something=private/a.md", "守っている場所"),
        ("wmh doc add private/a.md", "守っている場所"),
        (
            "cd src && kbp capture --input ../private/a.md",
            "守っている場所",
        ),
        (
            "wmh show x; kbp capture --input private/a.md",
            "守っている場所",
        ),
    ] {
        denied(shell(Shell::Posix, command), command, says);
    }
    for command in [
        "kbp capture --input .env",
        "kbp capture --input ~/.ssh/id_ed25519",
        "kbp capture --input config/server.pem",
        "wmh doc add ~/.ssh/id_rsa",
        "cd src && kbp capture --input .env",
    ] {
        let judged = shell(Shell::Posix, command);
        assert_eq!(
            judged.under(ApprovalMode::Default),
            Verdict::RequireApproval,
            "{command}"
        );
    }
    // 外のファイルは、3製品だけのコマンドとしては許さず、承認モードに従う。
    for command in [
        "wmh task add --input <@free/a.json>",
        "wmh task add --input ../free/a.json",
    ] {
        by_mode(shell(Shell::Posix, command), command);
    }
    for command in [
        "wmh task add --input src/a.json",
        "wmh task add --input <@work/src/a.json>",
        "wmh task add --input <@cosmos/main/sky/scratch/t/a.json>",
        "wmh task add --input - <<'EOF'\n{\"note\": \"<@cosmos/main/a>\"}\nEOF",
        "wmh question ask --input src/a.json --source @run/t/source",
        "kbp search private",
        "kbp search .env の扱い",
        "wmh task cancel x --reason private",
        "wmh show wmh:task/01J@2 git:abc@def:private/a.md",
    ] {
        assert_eq!(shell(Shell::Posix, command), Judged::Allow, "{command}");
    }
}

/// 現在地が分からなければ、作業フォルダからの場所としても確かめ、尋ねずには許さない。
#[test]
fn a_relative_file_from_an_unknown_place_is_not_waved_through() {
    let _held = place();
    let from = |command: &str| {
        judged(&ToolAct::Shell {
            command: command.into(),
            shell: Shell::Posix,
            cwd: ShellOrigin::Tracked { call_id: None },
        })
    };
    denied(
        from("kbp capture --input private/a.md"),
        "不明な現在地",
        "守っている場所",
    );
    by_mode(from("kbp capture --input src/a.json"), "不明な現在地");
    assert_eq!(from("wmh show x"), Judged::Allow);
}
