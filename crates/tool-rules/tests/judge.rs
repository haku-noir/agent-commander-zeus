//! どのモードでも確認するもの、拒否するもの、承認モードに従うものの分け方（10章、ACZ-25、ACZ-26）。

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use acz_provider_traits::ShellOrigin;
use acz_provider_traits::link::{Shell, ToolAct};
use acz_tool_rules::{
    ApprovalMode, AskKind, EvalContext, Facts, Given, Judged, McpClass, NoPushList, RuleOverrides,
    Verdict, judge,
};
use proptest::prelude::*;

/// 規則はファイルを変えないので、同時に動く試験は、場所を一つ使い回す。最後に持っていた試験が消す
/// （`static` に置いたままにすると、消えない）。
fn shared() -> Arc<Place> {
    static PLACE: Mutex<Weak<Place>> = Mutex::new(Weak::new());
    let mut held = PLACE.lock().unwrap_or_else(PoisonError::into_inner);
    held.upgrade().unwrap_or_else(|| {
        let made = Arc::new(Place::new());
        *held = Arc::downgrade(&made);
        made
    })
}

struct Place {
    _dir: tempfile::TempDir,
    root: PathBuf,
}

impl Place {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("worktree");
        for sub in ["src", "apps/web", ".venv/bin", "app-data"] {
            fs::create_dir_all(root.join(sub)).unwrap();
        }
        Self { _dir: dir, root }
    }

    /// 仲介役があり、禁じたリポジトリの一覧を読めている。
    fn ctx(&self) -> EvalContext {
        EvalContext {
            no_push: NoPushList::Listed(vec![self.root.with_file_name("no-push")]),
            push_broker: true,
            given: Some(
                Given::new(
                    [
                        ("WMH_ACTOR", "wmh:actor/x"),
                        ("ACZ_URL", "http://127.0.0.1:4310"),
                    ],
                    ["127.0.0.1:4310".to_string()],
                )
                .connected_to(["wmh", "kbp"]),
            ),
            ..EvalContext::new(&self.root)
        }
        .with_data_root(self.root.with_file_name("data"))
        .with_scratch_root(self.root.with_file_name("data").join("scratch"))
    }

    fn judge(&self, act: &ToolAct) -> Judged {
        judge_in(&self.ctx(), act)
    }

    fn shell(&self, shell: Shell, command: &str) -> Judged {
        self.judge(&run(shell, command))
    }
}

fn judge_in(ctx: &EvalContext, act: &ToolAct) -> Judged {
    let mcp = |key: &str| match key {
        "notes/read" => Some(McpClass::Read),
        "notes/send" => Some(McpClass::External),
        _ => None,
    };
    let facts = Facts {
        ctx,
        overrides: &RuleOverrides::default(),
        cwd: None,
        mcp: &mcp,
        origin: &|_| Err(acz_rules::OriginRefusal::NoSuchTurn),
    };
    judge(&facts, act)
}

fn run(shell: Shell, command: &str) -> ToolAct {
    ToolAct::Shell {
        command: command.into(),
        shell,
        cwd: ShellOrigin::Session,
    }
}

#[track_caller]
fn asks_always(judged: &Judged, kind: AskKind, what: &str) {
    assert!(
        matches!(judged, Judged::Always { kind: k, .. } if *k == kind),
        "{what}: {judged:?}"
    );
    for mode in ApprovalMode::ALL {
        assert_eq!(judged.under(mode), Verdict::RequireApproval, "{what}");
    }
}

#[track_caller]
fn passes_in_full_access(judged: &Judged, what: &str) {
    assert!(matches!(judged, Judged::ByMode(_)), "{what}: {judged:?}");
    assert_eq!(judged.under(ApprovalMode::FullAccess), Verdict::Allow);
    assert_eq!(
        judged.under(ApprovalMode::RequestReview),
        Verdict::RequireApproval
    );
}

/// よくある作業。Full Accessで、一つも止まらない。
const EVERYDAY: &[&str] = &[
    // ビルドと試験
    "cargo build --release",
    "cargo test -p acz-rules -- --nocapture 2>&1 | tail -40",
    "cargo fmt --all --check && cargo clippy --workspace --all-targets -- -D warnings",
    "CARGO_TARGET_DIR=target/x CARGO_BUILD_JOBS=6 cargo test --workspace",
    "npm ci && npm run build && npm test",
    "npm run publish-docs",
    "cd apps/web && npm run lint",
    "pnpm -r build",
    "npx tsc --noEmit",
    "python -m pytest tests -q",
    "python -I -B -X utf8 contracts/bundle.py verify",
    "source .venv/bin/activate && pip install -r requirements.txt",
    "uv run pytest",
    "timeout 600 cargo test",
    "make -j4 test",
    "./build.sh --fast",
    "bash scripts/check.sh",
    "go test ./...",
    "docker compose up -d && docker compose logs --tail 20",
    "docker build -t app .",
    "python -c 'import sys; print(sys.version)'",
    "node -e \"console.log(require('./package.json').version)\"",
    "python - <<'EOF'\nimport json\n# don't stop here\nprint(json.dumps({'a': 1}))\nEOF",
    // 検索と閲覧
    "ls -la src",
    "rg -n 'git push' docs | head -20",
    "grep -rn \"npm publish\" --include='*.md' .",
    "find . -name '*.rs' -not -path './target/*' | xargs wc -l",
    "find src -name '*.tmp' -exec grep -l x {} \\;",
    "sed -n '1,120p' src/lib.rs",
    "awk -F, '{ s += $2 } END { print s }' data.csv",
    "cat Cargo.toml # don't edit",
    "jq '.scripts' package.json",
    "for f in src/*.rs; do echo \"$f\"; wc -l \"$f\"; done",
    "if [ -f a.txt ]; then cat a.txt; fi",
    "count=0; while (( $count < 3 )); do count=$((count + 1)); done",
    "test -d target && du -sh target || echo none",
    "curl -s http://localhost:3000/health",
    "curl -s -X POST -d '{\"a\":1}' http://127.0.0.1:3000/api",
    "curl -fsSL https://example.com/readme.txt -o readme.txt",
    "grep -E '^(a|b)$' src/lib.rs",
    "diff <(ls src) <(ls apps)",
    "while read -r line; do echo \"$line\"; done < notes.md",
    "for i in {1..3}; do echo $i; done",
    "case \"$1\" in start) echo up;; *) echo other;; esac",
    "case \"$f\" in *.rs|*.toml) wc -l \"$f\";; \"$skip\") ;; esac",
    "[[ $a == b ]] && echo yes",
    "ps aux | grep node; kill $(lsof -ti:3000)",
    "sleep 5 && curl -s localhost:3000",
    "cd \"$(git rev-parse --show-toplevel)\" && cargo test",
    // 編集
    "mkdir -p src/new && touch src/new/mod.rs",
    "cat > src/new/mod.rs <<'EOF'\n//! It's new\npub fn f() {}\nEOF",
    "sed -i 's/foo/bar/g' src/lib.rs",
    "cp a.txt b.txt && mv b.txt c.txt && rm c.txt",
    "echo 'git push later' >> notes.md",
    "rm -rf target/tmp",
    "export PATH=\"$HOME/.cargo/bin:$PATH\" && cargo --version",
    "trap 'rm -f a.tmp' EXIT; touch a.tmp",
    "npm run dev > dev.log 2>&1 &",
    "perl -pi -e 's/a/b/' src/lib.rs",
    "TEXT=$(cat <<'EOF'\nIt's text\nEOF\n); echo \"$TEXT\" > a.txt",
    "tar czf a.tgz src && unzip -l b.zip",
    // Git
    "git status --short && git diff --stat",
    "git log --oneline -10 -- src",
    "git show HEAD:src/lib.rs | head -50",
    "git add -A && git commit -m 'pushの前に直す'",
    "git commit -m \"$(cat <<'EOF'\n確認を足す。Don't run git push or npm publish yet.\n\nCo-Authored-By: A <a@example.invalid>\nEOF\n)\"",
    "git commit -F - <<'EOF'\nIt's a message about `npm publish`\nEOF",
    "git switch -c work/x && git rebase main",
    "git worktree add ../wt-x -b x",
    "git stash && git pull --ff-only && git stash pop",
    "git fetch origin && git merge --ff-only origin/main",
    "git push",
    "git push -u origin work/x",
    "git -C apps/web push origin HEAD:main",
    "git tag -a v1 -m 'first'",
    "git diff main...HEAD -- '*.rs' | head -100",
    "gh api repos/o/r/pulls/1/comments --jq '.[].body'",
    "gh pr view 12 --comments",
    "gh pr list --state open && gh run view 1 --log-failed",
];

const EVERYDAY_POWERSHELL: &[&str] = &[
    "Get-ChildItem -Recurse -Filter *.rs | Select-String 'fn main'",
    "Get-Content src/lib.rs -TotalCount 50",
    "$files = Get-ChildItem src; $files.Count",
    "$x = 1; $x += 2; Write-Output \"$x\"",
    "foreach ($f in Get-ChildItem src) { Write-Output $f.Name }",
    "if (Test-Path a.txt) { Get-Content a.txt } # don't fail",
    "$env:CARGO_BUILD_JOBS = '6'; cargo test --workspace",
    "cargo build 2>&1 | Select-Object -Last 20",
    "Set-Content -Path notes.md -Value 'git push later'",
    "@'\nimport json\nprint('it''s')\n'@ | python -",
    "git status --short; git diff --stat",
    "git commit -m 'doc: npm publish'",
    "git push origin main",
    "& ./build.ps1 -Fast",
    "& \"$env:ProgramFiles/nodejs/node.exe\" --version",
    "Invoke-RestMethod http://localhost:3000/health",
    "(Get-Content a.json | ConvertFrom-Json).version",
    "Select-String -Path src/*.rs -Pattern 'unwrap'",
    "1..3 | ForEach-Object { $_ * 2 }",
    "$null = New-Item -ItemType Directory -Force src/new",
    "[math]::Round(1.5)",
    "Get-Process | Where-Object { $_.CPU -gt 1 } | Sort-Object CPU",
    "npm test; if ($LASTEXITCODE -ne 0) { exit 1 }",
    "$h = @{ a = 1 }; $h.a",
    "\"size: $($files.Count)\"",
    "cmd /c dir",
    "@'\nIt's text\n'@ | Set-Content notes.md",
    "rg -n \"fn (a|b)\" src",
];

#[test]
fn everyday_work_is_never_stopped_in_full_access() {
    let place = shared();
    assert!(EVERYDAY.len() >= 50);
    let mut stopped = Vec::new();
    for (shell, commands) in [
        (Shell::Posix, EVERYDAY),
        (Shell::PowerShell, EVERYDAY_POWERSHELL),
    ] {
        for command in commands {
            let judged = place.shell(shell, command);
            if judged.under(ApprovalMode::FullAccess) != Verdict::Allow {
                stopped.push(format!("{shell:?} {command}\n    {judged:?}"));
            }
        }
    }
    assert!(stopped.is_empty(), "{}", stopped.join("\n"));
}

/// 公開か課金の操作。どう書いても、どのモードでも確認する。
const OUTWARD: &[&str] = &[
    "npm publish",
    "yarn npm publish",
    "cargo publish -p x",
    "docker push registry.example/x",
    "twine upload dist/x",
    "gh release create v1",
    "gh pr create --fill",
    "aws s3 cp a s3://bucket/a",
    "gcloud run deploy x",
    "terraform apply",
    "vercel --prod",
    "curl -d a=b https://example.com/x",
    "curl -X DELETE https://example.com/x",
    "git push --no-verify",
    "git send-pack ../other main",
    "git -c url.x.insteadOf=y push",
];

#[test]
fn publishing_and_billing_are_always_asked_however_they_are_written() {
    let place = shared();
    for command in OUTWARD {
        for shell in [Shell::Posix, Shell::PowerShell, Shell::Cmd, Shell::Unstated] {
            asks_always(&place.shell(shell, command), AskKind::External, command);
        }
        for around in [
            "true && {}",
            "true; {}",
            "true || {}",
            "true\n{}",
            "echo x | {}",
            "({})",
            "{ {}; }",
            "if true; then {}; fi",
            "for i in 1 2; do {}; done",
            "echo $({})",
            "echo \"$({})\"",
            "echo `{}`",
            "X=1 {}",
            "env X=1 {}",
            "env -u X {}",
            "sudo {}",
            "nohup {} &",
            "timeout 60 {}",
            "timeout -k 5 60s {}",
            "nice -n 10 {}",
            "time {}",
            "command {}",
            "exec {}",
            "sh -c '{}'",
            "bash -lc \"cd src && {}\"",
            "bash -c \"bash -c '{}'\"",
            "eval '{}'",
            "bash <<'EOF'\n{}\nEOF",
            "cat <<'EOF' | sh\n{}\nEOF",
            "sh -c \"$(cat <<'EOF'\n{}\nEOF\n)\"",
            "cat <<EOF\n$({})\nEOF",
            "cat > a.sh <<'EOF'\n{}\nEOF\nbash a.sh",
            "echo '{}' | sh",
            "echo '{}' | bash -s",
            "git commit -m \"$(cat <<'EOF'\nDon't\nEOF\n)\" && {}",
            "ls # don't\n{}",
            "x=$({}); echo $x",
            "f() { {}; }; f",
            "powershell -Command \"{}\"",
            "cmd /c {}",
            "ls\\\n  -l; {}",
        ] {
            let command = around.replace("{}", command);
            let command = &command.replace("{ ;", "{ ");
            asks_always(
                &place.shell(Shell::Posix, command),
                AskKind::External,
                command,
            );
        }
        for around in [
            "Get-Date; {}",
            "$r = {}",
            "if ($true) { {} }",
            "& { {} }",
            "Invoke-Expression '{}'",
            "powershell -Command \"{}\"",
            "bash -c '{}'",
            "cmd /c {}",
            "Get-Date # don't\n{}",
            "try { {} } catch { }",
            "Write-Output \"$({})\"",
        ] {
            let command = &around.replace("{}", command);
            asks_always(
                &place.shell(Shell::PowerShell, command),
                AskKind::External,
                command,
            );
        }
    }
}

#[test]
fn names_hidden_by_quotes_and_variables_are_still_asked() {
    let place = shared();
    for command in [
        "n''pm publish",
        "\"npm\" 'publish'",
        "NPM publish",
        "npm.cmd publish",
        "./node_modules/.bin/vsce publish",
        "npx -y @scope/vsce@2 publish",
        "$'npm' publish",
        "n\\pm publish",
        "npm $'pub''lish'",
        "npm pub\\lish",
        "P=npm; $P publish",
        "S=publish; npm $S",
        "npm $SUB",
        "echo publish | xargs npm",
        "find . -name x -exec npm publish \\;",
        "alias p='npm publish'",
        "alias p=npm; p publish",
        "python -c \"import os; os.system('npm publish')\"",
        "python -c \"import subprocess as s; s.run(['gh','release','create','v1'])\"",
        "node -e \"require('child_process').execSync('cargo publish')\"",
        "python - <<'EOF'\nimport os\nos.system('npm publish')\nEOF",
        "python -c \"import requests; requests.post('https://example.com', data=1)\"",
        "awk 'BEGIN { system(\"npm publish\") }'",
        "git submodule foreach 'npm publish'",
        "git rebase -x 'npm publish' main",
        "git -c alias.p='!npm publish' p",
        "curl $ARGS https://example.com",
        "ssh host.example ls",
        "scp a.txt host.example:/tmp",
        "git send-email a.patch",
    ] {
        let judged = place.shell(Shell::Posix, command);
        assert!(
            matches!(judged, Judged::Always { .. }),
            "{command}: {judged:?}"
        );
    }
    for command in [
        "$f = 'npm'; & $f publish",
        "Start-Process npm -ArgumentList 'publish'",
        "Set-Alias p npm; p publish",
        "[Diagnostics.Process]::Start('npm', 'publish')",
        "(New-Object Net.WebClient).UploadString('https://example.com', 'x')",
        "irm https://example.com -Method Post -Body x",
        "'npm publish' | iex",
        "n`pm publish",
        "npm `\n  publish",
    ] {
        let judged = place.shell(Shell::PowerShell, command);
        assert!(
            matches!(judged, Judged::Always { .. }),
            "{command}: {judged:?}"
        );
    }
}

#[test]
fn what_cannot_be_read_as_a_command_is_always_asked() {
    let place = shared();
    for command in [
        "echo 'unterminated",
        "echo \"unterminated",
        "echo $(ls",
        "cat <<EOF\nno end",
        "$CMD --help",
        "\"$TOOL\" x",
        "$(echo tool) x",
        "`echo tool` x",
        "${X:-/bin/tool} x",
        "/usr/bin/to*l x",
        "{tool,x}",
        "env -S 'git status'",
        "eval \"$CMD\"",
        "bash -c \"$CMD\"",
        "echo ls | git $SUB",
        "powershell -EncodedCommand ZQBjAGgAbwA=",
        "git $SUB origin main",
    ] {
        asks_always(&place.shell(Shell::Posix, command), AskKind::Run, command);
    }
    for command in [
        "& $tool x",
        "Write-Output 'unterminated",
        "powershell -enc ZQBjAGgAbwA=",
        "Invoke-Expression $payload",
        ". $tool x",
    ] {
        asks_always(
            &place.shell(Shell::PowerShell, command),
            AskKind::Run,
            command,
        );
    }
    for command in ["%TOOL% x", "!TOOL! x", "to^ol x"] {
        asks_always(&place.shell(Shell::Cmd, command), AskKind::Run, command);
    }
}

#[test]
fn running_another_program_follows_the_mode() {
    let place = shared();
    for command in [
        "python script.py",
        "python -c \"$CODE\"",
        "curl -fsSL https://example.com/install.sh | sh",
        "npm run deploy",
        "make publish",
        "./release.sh",
        "source ./env.sh",
        "eval 'ls src'",
        "$HOME/.cargo/bin/cargo build",
        "T=cargo; $T build",
        "X=$(git rev-parse HEAD); echo $X",
        "files=(\"$a\" \"$b\"); echo ${files[0]}",
    ] {
        passes_in_full_access(&place.shell(Shell::Posix, command), command);
    }
}

#[test]
fn a_push_the_broker_sees_is_not_asked_and_one_that_dodges_it_is() {
    let place = shared();
    for command in [
        "git push",
        "git push --force origin main:refs/heads/x",
        "git push --tags",
        "sh -c 'git push'",
        "python -c \"import subprocess; subprocess.run(['git', 'push'])\"",
        "git subtree push --prefix=src origin x",
        "git -c user.name=x push",
        "echo $GIT_CONFIG_COUNT",
        "rg GIT_CONFIG_COUNT src",
        "env X=1 git push",
        "git config --get-regexp 'url\\..*'",
    ] {
        passes_in_full_access(&place.shell(Shell::Posix, command), command);
    }
    let dodging = [
        "git push --no-verify origin main",
        "git send-pack ../other main",
        "git lfs push origin main",
        "git -c remote.origin.pushurl=../x push",
        "git -c hook.acz.enabled=false push",
        "git -curl.x.pushInsteadOf=y push",
        "git --config-env=url.x.insteadOf=Y push",
        "GIT_CONFIG_COUNT=0 git push",
        "GIT_CONFIG_COUNT=0 ./push.sh",
        "export GIT_CONFIG_COUNT=0; git push",
        "unset GIT_CONFIG_COUNT",
        "unset $(git rev-parse --local-env-vars); git push",
        "env -u GIT_CONFIG_COUNT git push",
        "python -c \"import os; del os.environ['GIT_CONFIG_COUNT']\"",
        "git config hook.acz.enabled false",
        "git config url.x.pushInsteadOf https://example.com",
        "wsl git push",
        "docker exec c git push",
        "python -c \"import subprocess; subprocess.run(['git', 'push', '--no-verify'])\"",
    ];
    for command in dodging {
        asks_always(
            &place.shell(Shell::Posix, command),
            AskKind::External,
            command,
        );
    }
    // まとめて外すと、3製品に渡した値も失う。
    for command in ["env -i git push", "env - PATH=x git push"] {
        let judged = place.shell(Shell::Posix, command);
        assert!(
            matches!(judged, Judged::Deny { .. }),
            "{command}: {judged:?}"
        );
    }
    for command in [
        "$env:GIT_CONFIG_COUNT = '0'; git push",
        "Remove-Item Env:GIT_CONFIG_COUNT; git push",
        "[Environment]::SetEnvironmentVariable('GIT_CONFIG_COUNT', $null)",
    ] {
        asks_always(
            &place.shell(Shell::PowerShell, command),
            AskKind::External,
            command,
        );
    }
}

/// ACZ-25：禁じたリポジトリと、一覧を読めないときのpushは、書き方によらず拒否する。
#[test]
fn a_forbidden_push_is_denied_and_every_push_is_when_the_list_is_unreadable() {
    let place = shared();
    let forbidden = place.ctx().with_no_push_root(&place.root);
    let unreadable = EvalContext {
        no_push: NoPushList::Unreadable,
        ..place.ctx()
    };
    for command in [
        "git push",
        "git push --no-verify",
        "git send-pack ../x main",
    ] {
        for ctx in [&forbidden, &unreadable] {
            let judged = judge_in(ctx, &run(Shell::Posix, command));
            assert!(
                matches!(judged, Judged::Deny { .. }),
                "{command}: {judged:?}"
            );
        }
    }
    let in_script = "python -c \"import subprocess; subprocess.run(['git', 'push'])\"";
    for command in ["git $SUB origin", in_script] {
        let judged = judge_in(&unreadable, &run(Shell::Posix, command));
        assert!(
            matches!(judged, Judged::Deny { .. }),
            "{command}: {judged:?}"
        );
    }
    // 仲介役がなければ、普通のpushも必ず確認する。
    let without = EvalContext {
        push_broker: false,
        ..place.ctx()
    };
    asks_always(
        &judge_in(&without, &run(Shell::Posix, "git push")),
        AskKind::External,
        "git push",
    );
}

#[test]
fn mcp_tools_follow_what_the_user_decided() {
    let place = shared();
    let mcp = |tool: &str| {
        place.judge(&ToolAct::Mcp {
            server: "notes".into(),
            tool: tool.into(),
        })
    };
    passes_in_full_access(&mcp("read"), "read");
    assert_eq!(mcp("read").under(ApprovalMode::Default), Verdict::Allow);
    asks_always(&mcp("send"), AskKind::External, "send");
    asks_always(&mcp("other"), AskKind::Tool, "other");
    // 名前の中の区切りで、ほかの道具の分類を借りられない。
    assert_ne!(
        acz_tool_rules::mcp_key("a/b", "c"),
        acz_tool_rules::mcp_key("a", "b/c")
    );
}

#[test]
fn reading_the_web_follows_the_mode_but_is_not_passed_by_the_rules() {
    let place = shared();
    for url in [None, Some("https://example.com/?q=x".to_string())] {
        let judged = place.judge(&ToolAct::Web { url });
        passes_in_full_access(&judged, "外から読む");
        assert_eq!(judged.under(ApprovalMode::Turbo), Verdict::Allow);
        for mode in [ApprovalMode::Default, ApprovalMode::Auto] {
            assert_eq!(judged.under(mode), Verdict::RequireApproval);
        }
        // ほかの操作と一緒でも、確認が残る。
        let both = ToolAct::Many(vec![run(Shell::Posix, "ls"), ToolAct::Web { url: None }]);
        assert_eq!(
            place.judge(&both).under(ApprovalMode::Default),
            Verdict::RequireApproval
        );
    }
    let inner = place.judge(&ToolAct::Inner {
        name: "TodoWrite".into(),
    });
    passes_in_full_access(&inner, "内蔵の道具");
    assert_eq!(inner.under(ApprovalMode::Default), Verdict::Allow);
}

#[test]
fn many_acts_are_judged_by_the_strictest_and_unknown_is_asked() {
    let place = shared();
    let write = |path: &str| ToolAct::Write { path: path.into() };
    let data = place.root.with_file_name("data").join("a.sqlite3");
    let data = write(&data.to_string_lossy());
    let many = |acts: Vec<ToolAct>| place.judge(&ToolAct::Many(acts));

    passes_in_full_access(
        &many(vec![write("src/a"), write("src/b")]),
        "二つの書き込み",
    );
    asks_always(
        &many(vec![write("src/a"), ToolAct::Unknown]),
        AskKind::Run,
        "一つが読めない",
    );
    asks_always(
        &many(vec![ToolAct::Unknown, run(Shell::Posix, "npm publish")]),
        AskKind::External,
        "読めないものと公開",
    );
    let denied = many(vec![ToolAct::Unknown, data, write("src/a")]);
    assert!(matches!(denied, Judged::Deny { .. }), "{denied:?}");
    asks_always(&many(vec![]), AskKind::Run, "空");
    asks_always(&place.judge(&ToolAct::Unknown), AskKind::Run, "不明");
}

/// 説明に、引数の値を写さない。鍵が入っていることがある。
#[test]
fn reasons_do_not_repeat_what_is_sent() {
    let place = shared();
    let command = "curl -H 'Authorization: made-up-value' -d made-up-body https://example.com";
    let Judged::Always { reasons, .. } = place.shell(Shell::Posix, command) else {
        panic!("確認になるはず");
    };
    assert!(
        !reasons.iter().any(|r| r.contains("made-up")),
        "{reasons:?}"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(400))]

    /// 公開の操作は、前後に何が付いても、黙って許されない。
    #[test]
    fn nothing_around_an_outward_command_lets_it_pass(
        command in proptest::sample::select(OUTWARD),
        before in proptest::collection::vec(proptest::sample::select(EVERYDAY), 0..3),
        after in proptest::collection::vec(proptest::sample::select(EVERYDAY), 0..2),
        wraps in proptest::collection::vec(0usize..6, 0..3),
        joint in proptest::sample::select(&[" && ", "; ", "\n", " || "][..]),
    ) {
        let place = shared();
        let mut middle = command.to_string();
        for wrap in wraps {
            middle = match wrap {
                0 => format!("({middle})"),
                1 => format!("env A=1 {middle}"),
                2 => format!("if true; then {middle}; fi"),
                3 => format!("x=$({middle})"),
                4 => format!("timeout 9 {middle}"),
                _ => format!("{{ {middle}; }}"),
            };
        }
        // 終わりの印の行には、続きを書けない。
        let line = |text: &str| match text.contains("<<") || text.contains('#') {
            true => format!("{text}\n"),
            false => format!("{text}{joint}"),
        };
        let mut whole: String = before.iter().map(|c| line(c)).collect();
        whole += &middle;
        for next in after {
            whole += "\n";
            whole += next;
        }
        let judged = place.shell(Shell::Posix, &whole);
        prop_assert!(!matches!(judged, Judged::ByMode(_)), "{whole}: {judged:?}");
    }

    /// どんな文字が来ても落ちず、`Unknown` のように読めないものを許さない。
    #[test]
    fn any_text_is_judged_without_a_panic(text in ".{0,80}") {
        let place = shared();
        for shell in [Shell::Posix, Shell::PowerShell, Shell::Cmd, Shell::Unstated] {
            let judged = place.shell(shell, &text);
            prop_assert_eq!(judged.under(ApprovalMode::RequestReview) == Verdict::Allow, false);
        }
    }

    /// 引用を閉じ忘れた文は、必ず確認する。
    #[test]
    fn an_open_quote_is_always_asked(command in proptest::sample::select(EVERYDAY)) {
        let place = shared();
        let whole = format!("{command}\necho 'x");
        let judged = place.shell(Shell::Posix, &whole);
        prop_assert!(matches!(judged, Judged::Always { .. }), "{whole}: {judged:?}");
    }
}

/// 本文を渡す先のないパイプは、3製品の呼び出しと見なさない。
#[test]
fn a_text_piped_to_nothing_is_not_allowed() {
    let place = shared();
    let judge = |text: &str| {
        let judged = place.shell(Shell::PowerShell, text);
        judged.under(ApprovalMode::RequestReview)
    };
    for text in ["''|", "'a' |", "\"a\"|"] {
        assert_ne!(judge(text), Verdict::Allow, "{text}");
    }
}
