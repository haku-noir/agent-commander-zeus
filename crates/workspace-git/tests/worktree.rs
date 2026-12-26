//! worktreeを作る口と、作業フォルダの様子を読む口。リポジトリに書いたプログラムが、どれも動かないこと。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Barrier;

use acz_workspace_git::{Failed, NotAdded, ReadError, Reading, Worktree, is_worktree_name};

struct Place(tempfile::TempDir);

/// 仕掛けたプログラムの種類。動くと、同じ名前の印を残す。
const TRAPS: [&str; 9] = [
    "hook-file",
    "hook-config",
    "ref-hook-config",
    "fsmonitor",
    "smudge",
    "clean",
    "process",
    "included",
    "inner-fsmonitor",
];

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl Place {
    fn new() -> Self {
        let place = Self(tempfile::tempdir().unwrap());
        std::fs::create_dir(place.at("marks")).unwrap();
        place.repository("repo");
        place
    }

    fn at(&self, name: &str) -> PathBuf {
        let root = acz_os_platform::real_place(self.0.path()).unwrap();
        name.split('/').fold(root, |at, part| at.join(part))
    }

    fn command(&self, at: &str) -> Command {
        let mut command = Command::new("git");
        command
            .current_dir(self.at(at))
            .args(["-c", "user.name=Dev", "-c", "user.email=dev@example.test"])
            .args(["-c", "protocol.file.allow=always"])
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.at("none"))
            .stdin(Stdio::null());
        command
    }

    #[track_caller]
    fn git(&self, at: &str, args: &[&str]) -> String {
        let out = self.command(at).args(args).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "git {args:?}: {said}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    fn repository(&self, name: &str) {
        std::fs::create_dir_all(self.at(name)).unwrap();
        self.git(name, &["init", "-q", "-b", "main"]);
        self.write(name, "a.txt", "一つ目\n");
    }

    fn write(&self, at: &str, name: &str, body: &str) {
        let file = self.at(at).join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
        self.git(at, &["add", "-A"]);
        self.git(at, &["commit", "-q", "-m", "x"]);
    }

    fn reading(&self, name: &str) -> Reading {
        Reading::open(&self.at("rooms"), &self.at(name)).unwrap()
    }

    fn add(&self, from: &str, name: &str) -> Result<Worktree, Failed> {
        let reading = self.reading(from);
        let folder = reading.worktrees_folder(None).unwrap();
        reading.add_worktree(&folder, name)
    }

    /// 印を残すコマンド。
    fn mark(&self, name: &str) -> String {
        format!("echo x >> '{}'", text(&self.at("marks").join(name)))
    }

    fn marks(&self) -> BTreeSet<String> {
        let all = std::fs::read_dir(self.at("marks")).unwrap();
        let name = |one: std::io::Result<std::fs::DirEntry>| one.unwrap().file_name();
        all.map(|one| name(one).into_string().unwrap()).collect()
    }

    fn clear(&self) {
        for name in self.marks() {
            std::fs::remove_file(self.at("marks").join(name)).unwrap();
        }
    }

    /// エージェントが書ける所の全部に、印を残すプログラムを仕込む。
    fn set_traps(&self) {
        self.repository("inner");
        self.git("repo", &["submodule", "add", "-q", "../inner", "inner"]);
        self.write(
            "repo",
            ".gitattributes",
            "*.one filter=one\n*.two filter=two\n*.three filter=three\n",
        );
        for name in ["b.one", "b.two", "b.three"] {
            self.write("repo", name, "中身\n");
        }
        let set = |at: &str, name: &str, value: &str| {
            self.git(at, &["config", name, value]);
        };
        let through = |name: &str| format!("sh -c \"{}; cat\"", self.mark(name));
        set("repo", "filter.one.smudge", &through("smudge"));
        set("repo", "filter.one.clean", &through("clean"));
        let process = format!("sh -c \"{}; exit 1\"", self.mark("process"));
        set("repo", "filter.two.process", &process);
        let more = format!(
            "[filter \"three\"]\n\tsmudge = {}; cat\n",
            self.mark("included")
        );
        std::fs::write(self.at("repo").join("more.config"), more).unwrap();
        set("repo", "include.path", "../more.config");
        for (name, event) in [
            ("hook-config", "post-checkout"),
            ("ref-hook-config", "reference-transaction"),
        ] {
            set("repo", &format!("hook.{name}.event"), event);
            set("repo", &format!("hook.{name}.command"), &self.mark(name));
        }
        let watch = |name: &str| format!("{}; :", self.mark(name));
        set("repo", "core.fsmonitor", &watch("fsmonitor"));
        set("repo/inner", "core.fsmonitor", &watch("inner-fsmonitor"));
        let hook = self.at("repo/.git/hooks").join("post-checkout");
        std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
        let body = format!("#!/bin/sh\n{}\n", self.mark("hook-file"));
        std::fs::write(&hook, body).unwrap();
        make_runnable(&hook);
        // 索引の時刻と違うので、中身を比べる
        std::fs::write(self.at("repo").join("b.one"), "中味\n").unwrap();
        self.clear();
    }
}

/// 実行の印を付ける。Windowsでは要らない。
fn make_runnable(file: &Path) {
    let _ = Command::new("chmod").arg("+x").arg(file).status();
}

/// ACZ-57：仕掛けは、普通の `git` では全部が動き、ACZの口では一つも動かない
#[test]
fn acz_57_no_program_written_in_the_repository_is_run() {
    let place = Place::new();
    place.set_traps();
    // 仕掛けが働くことを、先に確かめる
    let _ = place.command("repo").arg("status").output().unwrap();
    place.git(
        "repo",
        &["worktree", "add", "-q", "-b", "usual", "../usual"],
    );
    assert_eq!(place.marks(), TRAPS.map(String::from).into());
    place.clear();

    let reading = place.reading("repo");
    let made = place.add("repo", "made").unwrap();
    assert_eq!(place.marks(), BTreeSet::new());
    assert_eq!(
        made.filters,
        ["one", "two", "three"].map(String::from).into()
    );
    assert_eq!((made.filtered, made.submodules), (3, 1));
    let state = reading.state().unwrap();
    assert!(state.contains("ブランチ：main\n"), "{state}");
    assert!(state.contains(" M b.one") && state.contains("?? more.config"));
    assert_eq!(reading.unsaved(), Ok(2));
    place.reading("repo-worktrees/made").state().unwrap();
    assert_eq!(place.marks(), BTreeSet::new());
}

/// ACZ-57：応答の前後の様子を比べるときも、仕掛けは動かない。間にコミットがあっても、控えた後のものを見る
#[test]
fn acz_57_comparing_two_moments_runs_nothing() {
    let place = Place::new();
    place.set_traps();
    let reading = place.reading("repo");
    let before = reading.snapshot().unwrap();
    assert_eq!(
        reading.changed_since(&before).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(place.marks(), BTreeSet::new());

    std::fs::write(place.at("repo").join("a.txt"), "二つ目\n").unwrap();
    place.git("repo", &["commit", "-q", "-m", "z", "a.txt"]);
    std::fs::write(place.at("repo").join("b.two"), "別の\n").unwrap();
    place.clear();
    let mut changed = reading.changed_since(&before).unwrap();
    changed.sort();
    assert_eq!(changed, ["a.txt", "b.two"]);
    assert_eq!(place.marks(), BTreeSet::new());
}

const CHILD: &str = "ACZ_TEST_WORKTREE_AT";

/// [`acz_57_inherited_git_variables_are_not_used`] の子。
#[test]
fn child() {
    let Ok(at) = std::env::var(CHILD) else { return };
    let at = Path::new(&at);
    let reading = Reading::open(&at.join("rooms"), &at.join("repo")).unwrap();
    let folder = reading.worktrees_folder(None).unwrap();
    reading.add_worktree(&folder, "made").unwrap();
    reading.state().unwrap();
}

/// ACZ-57：引き継いだ `GIT_*` に書いた設定も、別のリポジトリも、使わない
#[test]
fn acz_57_inherited_git_variables_are_not_used() {
    let place = Place::new();
    place.write("repo", ".gitattributes", "*.txt filter=env\n");
    let smudge = format!("sh -c \"{}; cat\"", place.mark("smudge"));
    let hook = place.mark("hook");
    let set = [
        ("filter.env.smudge", smudge.as_str()),
        ("hook.env.event", "post-checkout"),
        ("hook.env.command", &hook),
    ];
    let with = |command: &mut Command| {
        command.env("GIT_CONFIG_COUNT", set.len().to_string());
        for (at, (name, value)) in set.iter().enumerate() {
            command.env(format!("GIT_CONFIG_KEY_{at}"), name);
            command.env(format!("GIT_CONFIG_VALUE_{at}"), value);
        }
    };
    let mut usual = place.command("repo");
    with(&mut usual);
    usual.args(["worktree", "add", "-q", "-b", "usual", "../usual"]);
    assert!(usual.status().unwrap().success());
    assert_eq!(place.marks(), ["hook", "smudge"].map(String::from).into());
    place.clear();

    let mut mine = Command::new(std::env::current_exe().unwrap());
    with(&mut mine);
    mine.args(["--exact", "child"])
        .env(CHILD, place.at("."))
        .env("GIT_DIR", place.at("none"))
        .env("GIT_WORK_TREE", place.at("none"))
        .stdout(Stdio::null());
    assert!(mine.status().unwrap().success());
    assert_eq!(place.marks(), BTreeSet::new());
}

/// できたものは、Gitが自分で作ったものと同じに使える
#[test]
fn a_made_worktree_is_an_ordinary_one() {
    let place = Place::new();
    place.write("repo", "深い/名前 b.txt", "2\n");
    let reading = place.reading("repo");
    let folder = reading.worktrees_folder(None).unwrap();
    assert_eq!(folder, place.at("repo-worktrees"));
    let made = place.add("repo", "Fix_1.a").unwrap();
    assert_eq!((made.filtered, made.submodules), (0, 0));
    let at = "repo-worktrees/Fix_1.a";
    assert_eq!(
        place.git(at, &["status", "--porcelain", "--branch"]),
        "## Fix_1.a"
    );
    assert_eq!(
        std::fs::read_to_string(place.at(at).join("深い/名前 b.txt")).unwrap(),
        "2\n"
    );
    place.write(at, "c.txt", "3\n");
    assert_eq!(
        place.git("repo", &["log", "-1", "--format=%s", "Fix_1.a"]),
        "x"
    );
    place.git("repo", &["fsck", "--strict"]);
    // 作った所からも、隣に作れる。登録の名前が重なっても、番号が付く
    place.git("repo", &["worktree", "add", "-q", "-b", "other", "../two"]);
    place.add(at, "two").unwrap();
    assert!(place.at("repo/.git/worktrees/two1/index").is_file());
    let list = place.git("repo", &["worktree", "list"]);
    assert_eq!(list.lines().count(), 4, "{list}");
    place.git("repo", &["worktree", "remove", "../repo-worktrees/two"]);
    // 決めた根元の中にも、同じ形で作る
    std::fs::create_dir(place.at("elsewhere")).unwrap();
    let root = place.at("elsewhere");
    let folder = reading.worktrees_folder(Some(&root)).unwrap();
    assert_eq!(folder, root.join("repo-worktrees"));
    let none = reading.worktrees_folder(Some(&place.at("none")));
    assert_eq!(none, Err(NotAdded::Elsewhere));
}

/// 改行の扱いだけは、リポジトリの設定に従う
#[test]
fn line_ends_follow_the_repository() {
    let place = Place::new();
    place.git("repo", &["config", "core.autocrlf", "true"]);
    place.add("repo", "made").unwrap();
    let file = place.at("repo-worktrees/made").join("a.txt");
    assert_eq!(std::fs::read_to_string(file).unwrap(), "一つ目\r\n");
    assert!(
        place
            .reading("repo-worktrees/made")
            .state()
            .unwrap()
            .contains("：ない")
    );
}

fn refused(why: NotAdded) -> Result<Worktree, Failed> {
    Err(Failed { why, left: false })
}

/// もうある名前は断り、あったものには触れない。同時に作っても、できるのは一つ
#[test]
fn a_taken_name_is_refused_and_what_was_there_stays() {
    let place = Place::new();
    place.git("repo", &["branch", "Packed"]);
    place.git("repo", &["branch", "deep/one"]);
    place.git("repo", &["pack-refs", "--all"]);
    place.git("repo", &["branch", "loose"]);
    for name in ["Packed", "packed", "deep", "loose", "main"] {
        assert_eq!(place.add("repo", name), refused(NotAdded::Taken), "{name}");
        assert!(!place.at("repo-worktrees").join(name).exists(), "{name}");
    }
    let mine = place.at("repo-worktrees/mine");
    std::fs::create_dir_all(&mine).unwrap();
    std::fs::write(mine.join("a"), "利用者のもの").unwrap();
    assert_eq!(place.add("repo", "mine"), refused(NotAdded::Taken));
    assert!(mine.join("a").is_file());
    assert_eq!(place.git("repo", &["branch", "--list", "mine"]), "");

    let together = Barrier::new(4);
    let done: Vec<_> = std::thread::scope(|scope| {
        let one = || {
            let reading = place.reading("repo");
            let folder = reading.worktrees_folder(None).unwrap();
            together.wait();
            reading.add_worktree(&folder, "same")
        };
        let all: Vec<_> = (0..4).map(|_| scope.spawn(one)).collect();
        all.into_iter().map(|one| one.join().unwrap()).collect()
    });
    assert_eq!(done.iter().filter(|one| one.is_ok()).count(), 1, "{done:?}");
    let lost = done.iter().filter(|one| **one == refused(NotAdded::Taken));
    assert_eq!(lost.count(), 3, "{done:?}");
    assert_eq!(
        place.git("repo-worktrees/same", &["status", "--porcelain"]),
        ""
    );
}

/// 途中で書けなくなったら、自分が作った分だけを消す
#[test]
fn a_failed_one_leaves_nothing_behind() {
    let place = Place::new();
    let blob = place.git("repo", &["rev-parse", "HEAD:a.txt"]);
    let (folder, file) = blob.split_at(2);
    let object = place.at("repo/.git/objects").join(folder).join(file);
    let kept = std::fs::read(&object).unwrap();
    let _ = Command::new("chmod").arg("+w").arg(&object).status();
    std::fs::rename(&object, place.at("kept")).unwrap();
    let failed = place.add("repo", "made");
    assert_eq!(
        failed,
        refused(NotAdded::Git(ReadError::Failed("read-tree")))
    );
    assert!(!place.at("repo-worktrees/made").exists());
    assert!(!place.at("repo/.git/worktrees/made").exists());
    assert_eq!(
        place.git("repo", &["for-each-ref", "--format=%(refname)"]),
        "refs/heads/main"
    );
    std::fs::write(&object, kept).unwrap();
    place.add("repo", "made").unwrap();

    std::fs::create_dir(place.at("empty")).unwrap();
    place.git("empty", &["init", "-q", "-b", "main"]);
    assert_eq!(place.add("empty", "made"), refused(NotAdded::NoCommit));
}

/// `.git` を書き換えて、よその本体に書かせる形と、リンクで別の場所へ出る形を断る
#[test]
fn a_repository_that_points_elsewhere_is_refused() {
    let place = Place::new();
    place.repository("victim");
    place.git(
        "victim",
        &["worktree", "add", "-q", "-b", "side", "../side"],
    );
    let folder = |name: &str| place.reading(name).worktrees_folder(None);
    assert_eq!(folder("side"), Ok(place.at("victim-worktrees")));
    // よその本体か、よそのworktreeの登録を指す
    for to in ["victim/.git", "victim/.git/worktrees/side"] {
        let fake = place.at("fake");
        std::fs::create_dir_all(&fake).unwrap();
        std::fs::write(
            fake.join(".git"),
            format!("gitdir: {}\n", text(&place.at(to))),
        )
        .unwrap();
        assert_eq!(folder("fake"), Err(NotAdded::Unusual), "{to}");
    }
    let other = text(&place.at("victim"));
    place.git("repo", &["config", "core.worktree", &other]);
    assert_eq!(folder("repo"), Err(NotAdded::Unusual));
    place.git("repo", &["config", "--unset", "core.worktree"]);
    // 部分モジュールは、本体が別の所にある
    place.git("repo", &["submodule", "add", "-q", "../victim", "inner"]);
    assert_eq!(folder("repo/inner"), Err(NotAdded::Unusual));

    let away = place.at("away");
    std::fs::create_dir(&away).unwrap();
    link(&away, &place.at("repo-worktrees"));
    assert_eq!(place.add("repo", "made"), refused(NotAdded::Elsewhere));
    link(&away, &place.at("repo/.git/worktrees"));
    assert_eq!(folder("repo"), Err(NotAdded::Unusual));
    assert_eq!(std::fs::read_dir(&away).unwrap().count(), 0);
}

/// フォルダへのリンク。Windowsでは、権限の要らないジャンクションにする。
fn link(to: &Path, at: &Path) {
    let done = match std::env::consts::OS {
        "windows" => Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([at, to])
            .stdout(Stdio::null())
            .status(),
        _ => Command::new("ln").arg("-s").args([to, at]).status(),
    };
    assert!(done.unwrap().success());
}

#[test]
fn names_fit_both_a_folder_and_a_branch() {
    for name in [
        "a",
        "Fix_1.a",
        "com10",
        "console",
        "v1.2",
        "0",
        &"a".repeat(39),
    ] {
        assert!(is_worktree_name(name), "{name}");
    }
    let long = "a".repeat(65);
    let number = "A".repeat(40);
    for name in [
        "", ".", "..", "a..b", ".a", "-a", "a.", "a.lock", "a.LOCK", "HEAD", "head", "a/b", "a\\b",
        "a b", "a:b", "あ", "nul", "NUL.txt", "com1", "Lpt9.x", "a\n", "a~1", &long, &number,
    ] {
        assert!(!is_worktree_name(name), "{name:?}");
    }
}
