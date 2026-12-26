//! まとめての読み取りと、値を足す場所の見分け。許可の判断と同じ規則で見る（docs/DETAIL.md 9章、10章）。

use std::path::{Path, PathBuf};

use acz_provider_traits::ShellOrigin;
use acz_provider_traits::link::{Shell, ToolAct};
use acz_tool_rules::{EvalContext, Facts, Judged, RuleOverrides, judge, touched};

struct Place {
    _dir: tempfile::TempDir,
    work: PathBuf,
}

/// `work/a/closed` が、守っている場所。`work` はGitのリポジトリ。
fn place() -> Place {
    let dir = tempfile::tempdir().unwrap();
    let work = dir.path().join("work");
    for folder in ["a/closed/sub", "a/open", "src/deep", ".git"] {
        std::fs::create_dir_all(work.join(folder)).unwrap();
    }
    for file in ["a/closed/a.txt", "a/open/a.txt", "src/c.rs", "list.txt"] {
        std::fs::write(work.join(file), "x").unwrap();
    }
    Place { _dir: dir, work }
}

impl Place {
    fn closed(&self) -> PathBuf {
        self.work.join("a").join("closed")
    }

    fn judged(&self, act: &ToolAct) -> Judged {
        let ctx = EvalContext::new(&self.work).with_data_root(self.closed());
        let facts = Facts {
            ctx: &ctx,
            overrides: &RuleOverrides::default(),
            cwd: None,
            mcp: &|_| None,
            origin: &|_| Ok(()),
        };
        judge(&facts, act)
    }

    fn touches(&self, act: &ToolAct) -> bool {
        self.which(act, "", &[self.closed()]) == [0]
    }

    fn which(&self, act: &ToolAct, raw: &str, places: &[PathBuf]) -> Vec<usize> {
        touched(&EvalContext::new(&self.work), None, act, raw, places)
    }
}

fn run(command: &str, shell: Shell) -> ToolAct {
    ToolAct::Shell {
        command: command.into(),
        shell,
        cwd: ShellOrigin::Session,
    }
}

fn is_guarded(judged: &Judged) -> bool {
    let reasons = match judged {
        Judged::Always { reasons, .. } | Judged::Deny { reasons } => reasons,
        _ => return false,
    };
    reasons
        .iter()
        .any(|reason| reason.contains("守っている場所"))
}

/// 守っている場所の中身を読む、名指ししないコマンド。必ず確認し、値も足す
#[test]
fn reading_everything_below_is_always_asked_and_counted() {
    let place = place();
    for command in [
        "cat */*/a.txt",
        "cat a/*/a.txt",
        "cat a/c*/a.txt",
        "cat a/[a-c]losed/*",
        "wc -l **/*.txt",
        "grep word */*/*",
        "grep -r word *",
        "for f in a/*/*; do cat x; done",
        "find . -type f -exec cat {} +",
        "find a -name '*.txt' -exec grep -n word {} \\;",
        "find . -name '*.txt' | xargs cat",
        "find . -name closed -o -name x -prune -exec cat {} +",
        "find . -not -name open -type f -exec cat {} +",
        "find . -type f | grep txt | sort | xargs -I{} cat {}",
        "find . -type f -print0 | xargs -0 rg word",
        "git ls-files | xargs cat",
        "cat list.txt | xargs cat",
        "fd txt | xargs cat",
        "fd txt -x cat",
        "git grep word",
        "git grep -n word HEAD",
        "git diff",
        "git diff HEAD~1",
        "git diff main...feature",
        "git diff --stat -p",
        "git diff -- '*.txt'",
        "git diff -- a",
        "git diff a",
        "git show",
        "git show HEAD",
        "git log -p",
        "git log -p -3 -- a",
        "git stash show -p",
        "git add -p",
        "git archive HEAD",
        "cd src && git diff",
        "git -C src show HEAD",
        "git diff -- ':(exclude)closed'",
        "git diff -- ':!a/open'",
        "git diff -- . ':!*.rs'",
        "rg word",
        "rg word -g '!open'",
        "rg -A 3 word",
        "rg -n word -t rust",
        "grep -rn -m 1 word",
        "rg -e word",
        "rg word -g list.txt",
        "rg word --sort path",
        "diff -r . ../other",
        "bash -c 'git diff'",
    ] {
        let act = run(command, Shell::Posix);
        let judged = place.judged(&act);
        assert!(
            is_guarded(&judged) && matches!(judged, Judged::Always { .. }),
            "{command}: {judged:?}"
        );
        assert!(place.touches(&act), "{command}");
    }
    for command in [
        "Get-ChildItem -Recurse | Get-Content",
        "Get-ChildItem -Recurse -Exclude closed | Get-Content",
        "gci -r -Filter *.txt | ForEach-Object { Get-Content $_ }",
        "Get-ChildItem -Recurse -File | Where-Object Length | Select-String word",
        "Select-String -Path **/*.txt word",
        "Get-Content a/*/a.txt",
        "git diff",
    ] {
        let act = run(command, Shell::PowerShell);
        assert!(
            is_guarded(&place.judged(&act)),
            "{command}: {:?}",
            place.judged(&act)
        );
        assert!(place.touches(&act), "{command}");
    }
}

/// 除いたつもりで、除けていない書き方。どれも、本物の道具で読めることを確かめた
#[test]
fn an_exclusion_that_does_not_work_is_not_believed() {
    let place = place();
    for command in [
        "rg word -g '!closed' -g '*'",
        "rg word -g '!closed/**' -g '*.txt'",
        "rg -g'!closed' -ig '*.txt' word",
        "rg word --glob='!closed/**' --glob='*.txt'",
        "rg word -g '!./a/closed'",
        "rg word -g '!CLOSED'",
        "rg word -g '!closed/*'",
        "rg word a -g '!a/open'",
        "grep -r word . --exclude-dir=CLOSED",
        "grep -r word . --exclude-dir=./closed",
        "grep -r word . --exclude-dir=a/closed",
        "find . -not -path 'a/closed/*' -type f -exec cat {} +",
        "find . -not -path './A/CLOSED/*' -type f -exec cat {} +",
        "find . -not -path ./a/closed -type f -exec cat {} +",
        "find . -not -name closed -type f -exec cat {} +",
        "find . -name CLOSED -prune -o -type f -exec cat {} +",
        "find a -path ./a/closed -prune -o -type f -exec cat {} +",
        "git diff -- . ':!A/CLOSED'",
        "git diff -- . ':!closed'",
    ] {
        let act = run(command, Shell::Posix);
        assert!(
            is_guarded(&place.judged(&act)),
            "{command}: {:?}",
            place.judged(&act)
        );
        assert!(place.touches(&act), "{command}");
    }
}

/// 道を絞ったもの、除いたもの、名前だけのもの、台本の中は、確認も、値も増やさない
#[test]
fn a_narrowed_read_is_neither_asked_nor_counted() {
    let place = place();
    for command in [
        "cat src/*",
        "cat *",
        "wc -l */*",
        "cat a/open/*",
        "cat a/o*/a.txt",
        "cat **.rs",
        "ls",
        "ls */*",
        "ls -R",
        "rm */*.tmp",
        "find . -type f",
        "find src -type f -exec cat {} +",
        "find src -type f | xargs cat",
        "find . -type f | xargs rm",
        "find . -not -path './a/closed/*' -type f -exec cat {} +",
        "find . -path ./a/closed -prune -o -type f -exec cat {} +",
        "find . -name closed -prune -o -type f -print | xargs cat",
        "ls src | xargs cat",
        "echo src/c.rs | xargs cat",
        "git status",
        "git log",
        "git log --oneline -5",
        "git log -p -- src",
        "git diff --stat",
        "git diff --name-only",
        "git show --name-status HEAD",
        "git show HEAD:src/c.rs",
        "git diff src",
        "git diff HEAD -- src a/open",
        "git diff -- ':(exclude)a/closed'",
        "git diff -- . ':!a/closed/**'",
        "cd src && git diff -- ':(top,exclude)a/closed'",
        "cd src && git grep word",
        "git grep word -- src",
        "git ls-files src | xargs cat",
        "git add -A && git commit -m x",
        "rg word src",
        "rg -A 3 word src",
        "rg -e word src",
        "rg word -g '!closed'",
        "rg word -g '!a/closed/**'",
        "rg word -g '!a'",
        "rg word -g '*.txt' -g '!a/closed/**'",
        "rg word --iglob '!CLOSED'",
        "rg word -g '!closed/'",
        "rg word -g '!**/closed/**'",
        "rg word a -g '!a/closed'",
        "grep -r word . --exclude-dir=closed",
        "grep -r word . --exclude-dir closed/",
        "find . -not -path '*/closed/*' -type f -exec cat {} +",
        "find . -ipath './A/CLOSED' -prune -o -type f -exec cat {} +",
        "find a -not -path 'a/closed/*' -type f | xargs cat",
        "git diff -- . ':(exclude,icase)A/CLOSED'",
        "git diff -- . ':!./a/closed'",
        "cargo test 2>&1 | rg FAIL",
        "grep -n 'end$' src/c.rs",
        "sed -n '$p' src/c.rs",
        "awk '{print $1}' src/c.rs",
        "npm test",
        "python tool.py",
    ] {
        let act = run(command, Shell::Posix);
        assert!(
            !is_guarded(&place.judged(&act)),
            "{command}: {:?}",
            place.judged(&act)
        );
        assert!(!place.touches(&act), "{command}");
    }
    for command in [
        "Get-ChildItem | Get-Content",
        "Get-ChildItem src -Recurse | Get-Content",
        "Get-ChildItem -Recurse",
    ] {
        let act = run(command, Shell::PowerShell);
        assert!(
            !is_guarded(&place.judged(&act)),
            "{command}: {:?}",
            place.judged(&act)
        );
    }
}

/// 道が文字で分からないものは、許可を変えずに、値だけを足す。作業フォルダと重ならない場所には足さない
#[test]
fn an_unclear_path_is_counted_but_not_asked() {
    let place = place();
    let away = place.work.with_file_name("away");
    for command in [
        "cat $F",
        "cat \"$F\"",
        "head -5 $(git ls-files)",
        "grep word \"$DIR/x\"",
    ] {
        let act = run(command, Shell::Posix);
        assert!(
            !is_guarded(&place.judged(&act)),
            "{command}: {:?}",
            place.judged(&act)
        );
        assert!(place.touches(&act), "{command}");
        assert_eq!(
            place.which(&act, "", std::slice::from_ref(&away)),
            [0usize; 0],
            "{command}"
        );
    }
}

/// 読む道具の種類ごとに、触れた場所だけを返す
#[test]
fn each_touched_place_is_told() {
    let place = place();
    let shown = |path: &Path| path.to_string_lossy().replace('\\', "/");
    let away = place.work.with_file_name("away");
    let places = [place.closed(), away.clone(), place.work.join("src")];
    let of = |act: ToolAct| place.which(&act, "", &places);
    let path = |path: &str| path.to_string();
    let file = shown(&place.closed().join("a.txt"));
    assert_eq!(of(ToolAct::Read { path: file.clone() }), [0]);
    assert_eq!(
        of(ToolAct::Read {
            path: path("a/open/../closed/a.txt")
        }),
        [0]
    );
    assert_eq!(
        of(ToolAct::Read {
            path: path("a/open/a.txt")
        }),
        [0usize; 0]
    );
    assert_eq!(
        of(ToolAct::Search {
            path: path("a/closed")
        }),
        [0]
    );
    assert_eq!(of(ToolAct::Search { path: path(".") }), [0, 2]);
    assert_eq!(
        of(ToolAct::Search {
            path: path("a/open")
        }),
        [0usize; 0]
    );
    assert_eq!(
        of(ToolAct::Write {
            path: path("src/n.rs")
        }),
        [2]
    );
    assert_eq!(
        of(ToolAct::Many(vec![
            ToolAct::Write {
                path: path("src/n.rs")
            },
            ToolAct::Delete { path: file.clone() },
        ])),
        [0, 2]
    );
    for command in [
        "cd a/closed && cat a.txt".to_string(),
        format!("cat {file} | acz send --body -"),
        "python -c \"print(open('a/closed/a.txt').read())\"".into(),
        "git show HEAD:a/closed/a.txt".into(),
    ] {
        assert_eq!(of(run(&command, Shell::Posix)), [0], "{command}");
    }
    assert_eq!(
        of(run(&format!("cat {}/x", shown(&away)), Shell::Posix)),
        [1]
    );
    // 中身の分からない道具は、書いてある場所だけ
    let server = ToolAct::Mcp {
        server: "files".into(),
        tool: "read".into(),
    };
    let raw = format!("{{\"path\":\"{file}\"}}");
    assert_eq!(place.which(&server, &raw, &places), [0]);
    assert_eq!(place.which(&ToolAct::Unknown, &raw, &places), [0]);
    assert_eq!(
        place.which(&server, "{\"path\":\"b\"}", &places),
        [0usize; 0]
    );
    assert_eq!(of(ToolAct::Web { url: None }), [0usize; 0]);
    // 場所が作業フォルダを含めば、どのコマンドも、その中で動く
    let around = [place.work.clone()];
    assert_eq!(
        place.which(&run("cargo test", Shell::Posix), "", &around),
        [0]
    );
}

/// `*` の多い型でも、すぐに終わる。総当たりだと、判断のスレッドが戻らない
#[test]
fn a_pattern_full_of_stars_is_read_at_once() {
    let place = place();
    let closed = place.work.join("a".repeat(60));
    std::fs::create_dir_all(&closed).unwrap();
    let stars = "*a".repeat(20);
    for (command, reads) in [
        (format!("cat {stars}/x"), true),
        (format!("cat {stars}*b/x"), false),
    ] {
        let act = run(&command, Shell::Posix);
        let found = place.which(&act, "", std::slice::from_ref(&closed));
        assert_eq!(found.len(), usize::from(reads), "{command}");
    }
}
