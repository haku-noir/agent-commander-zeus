//! 差分と編集中のファイルを読む口。リポジトリに書いたプログラムが動かず、索引を書き直さないこと。

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use acz_workspace_git::{Diff, DiffLimits, FileDiff, Reading, find_worktree_conflicts};

struct Place(tempfile::TempDir);

fn text(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl Place {
    fn new() -> Self {
        let place = Self(tempfile::tempdir().unwrap());
        std::fs::create_dir(place.at("marks")).unwrap();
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
            .args([
                "-c",
                "protocol.file.allow=always",
                "-c",
                "core.autocrlf=false",
            ])
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", self.at("none"))
            .stdin(Stdio::null());
        command
    }

    #[track_caller]
    fn git(&self, at: &str, args: &[&str]) {
        let out = self.command(at).args(args).output().unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "git {args:?}: {said}");
    }

    fn put(&self, at: &str, name: &str, body: impl AsRef<[u8]>) {
        let file = self.at(at).join(name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, body).unwrap();
    }

    fn commit(&self, at: &str) {
        self.git(at, &["add", "-A"]);
        self.git(at, &["commit", "-q", "-m", "x"]);
    }

    fn repository(&self, name: &str) {
        std::fs::create_dir_all(self.at(name)).unwrap();
        self.git(name, &["init", "-q", "-b", "main"]);
    }

    fn reading(&self, name: &str) -> Reading {
        Reading::open(&self.at("rooms"), &self.at(name)).unwrap()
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

    fn set(&self, at: &str, name: &str, value: &str) {
        self.git(at, &["config", name, value]);
    }
}

fn of<'a>(diff: &'a Diff, path: &str) -> &'a FileDiff {
    let found = diff.files.iter().find(|one| one.path == path);
    found.unwrap_or_else(|| panic!("{path} がない: {diff:?}"))
}

/// ACZ-57：仕掛けは、普通の `git` では全部が動き、ACZの口では一つも動かない
#[test]
fn acz_57_reading_a_diff_runs_nothing_and_leaves_the_index() {
    let place = Place::new();
    place.repository("inner");
    place.put("inner", ".gitattributes", "*.fl filter=f\n");
    place.put("inner", "c.fl", "中身\n");
    place.commit("inner");

    place.repository("repo");
    place.put(
        "repo",
        ".gitattributes",
        "*.tc diff=conv\n*.ex diff=ext\n*.fl filter=f\n",
    );
    for name in ["a.txt", "b.tc", "b.ex", "b.fl"] {
        place.put("repo", name, "中身\n");
    }
    place.git("repo", &["submodule", "add", "-q", "../inner", "inner"]);
    place.commit("repo");
    // 部分モジュールは、指すコミットも、作業フォルダも変える
    place.put("repo/inner", "d.txt", "足した\n");
    place.commit("repo/inner");
    // 同じ大きさで変える。大きさが違うと、`filter` を通さずに分かる
    place.put("repo/inner", "c.fl", "中味\n");
    for name in ["b.tc", "b.ex", "b.fl"] {
        place.put("repo", name, "中身の後\n");
    }
    place.put("repo", "new.txt", "新しい\n");

    let textconv = format!("{}; cat", place.mark("textconv"));
    place.set("repo", "diff.conv.textconv", &textconv);
    let watch = |name: &str| format!("{}; :", place.mark(name));
    place.set("repo", "diff.ext.command", &watch("command"));
    place.set("repo", "diff.external", &watch("external"));
    let through = |name: &str| format!("sh -c \"{}; cat\"", place.mark(name));
    place.set("repo", "filter.f.clean", &through("clean"));
    place.set("repo", "core.fsmonitor", &watch("fsmonitor"));
    place.set("repo/inner", "core.fsmonitor", &watch("inner-fsmonitor"));
    place.set("repo/inner", "filter.f.clean", &through("inner-clean"));
    place.set("repo/inner", "diff.external", &watch("inner-external"));
    let hook = format!("#!/bin/sh\n{}\n", place.mark("hooks-path"));
    place.put("hooks", "post-index-change", hook);
    let _ = Command::new("chmod")
        .arg("+x")
        .arg(place.at("hooks/post-index-change"))
        .status();
    place.set("repo", "core.hooksPath", &text(&place.at("hooks")));
    place.clear();

    // 仕掛けが働くことを、先に確かめる
    for args in [
        &["status"][..],
        &["diff", "HEAD"],
        &["diff", "--no-ext-diff", "HEAD"],
        &["diff", "--submodule=diff", "HEAD"],
    ] {
        let _ = place.command("repo").args(args).output().unwrap();
    }
    let _ = place
        .command("repo/inner")
        .args(["diff", "HEAD"])
        .output()
        .unwrap();
    let all = [
        "clean",
        "command",
        "external",
        "fsmonitor",
        "hooks-path",
        "inner-clean",
        "inner-external",
        "inner-fsmonitor",
        "textconv",
    ];
    assert_eq!(place.marks(), all.map(String::from).into());
    // 中身は同じで、日時だけ違う。普通の `git diff` は、索引を書き直す
    std::thread::sleep(std::time::Duration::from_millis(20));
    place.put("repo", "a.txt", "中身\n");
    place.clear();
    let indexes = || {
        let read = |name| std::fs::read(place.at(name)).unwrap();
        (
            read("repo/.git/index"),
            read("repo/.git/modules/inner/index"),
        )
    };
    let before = indexes();

    let reading = place.reading("repo");
    let diff = reading.diff(DiffLimits::default()).unwrap();
    let edits = reading.edits().unwrap();
    assert_eq!(place.marks(), BTreeSet::new());
    assert!(before == indexes(), "索引を書き直した");

    let paths: Vec<&str> = diff.files.iter().map(|one| one.path.as_str()).collect();
    assert_eq!(paths, ["b.ex", "b.fl", "b.tc", "inner", "new.txt"]);
    assert_eq!(edits.paths, paths);
    assert!(!diff.cut);
    for name in ["b.ex", "b.fl", "b.tc"] {
        let file = of(&diff, name);
        let patch = file.patch.as_deref().unwrap();
        assert!(patch.contains("\n-中身\n+中身の後\n"), "{patch}");
        assert_eq!(
            (file.code.as_str(), file.binary, file.cut),
            (" M", false, false)
        );
    }
    let inner = of(&diff, "inner").patch.as_deref().unwrap();
    assert!(inner.contains("+Subproject commit "), "{inner}");
    let new = of(&diff, "new.txt");
    assert_eq!(
        (new.code.as_str(), new.size, &new.patch, new.cut),
        ("??", Some("新しい\n".len() as u64), &None, false)
    );
}

#[test]
fn large_and_binary_files_are_marked_and_cut() {
    let place = Place::new();
    place.repository("repo");
    for name in ["1-long.txt", "2-bytes.bin", "3-huge.txt", "4-gone.txt"] {
        place.put("repo", name, "一\n");
    }
    place.put("repo", "name with space.txt", "一\n");
    place.commit("repo");
    place.put("repo", "1-long.txt", "長い行\n".repeat(1000));
    place.put("repo", "2-bytes.bin", [0_u8, 1, 2, 3]);
    place.put("repo", "3-huge.txt", "大きい行\n".repeat(400_000));
    std::fs::remove_file(place.at("repo/4-gone.txt")).unwrap();
    place.put("repo", "name with space.txt", "二\n");

    let reading = place.reading("repo");
    let limits = DiffLimits {
        each: 1000,
        ..DiffLimits::default()
    };
    let diff = reading.diff(limits).unwrap();
    let long = of(&diff, "1-long.txt");
    assert!(long.cut && long.patch.as_ref().unwrap().len() <= 1000);
    for name in ["2-bytes.bin", "3-huge.txt"] {
        let file = of(&diff, name);
        assert!(file.binary && !file.cut, "{file:?}");
        assert!(file.patch.as_ref().unwrap().len() < 300, "{file:?}");
    }
    // 一つが上限を超えても、後のファイルは読める
    let gone = of(&diff, "4-gone.txt");
    assert!(gone.patch.as_ref().unwrap().contains("-一") && !gone.cut);
    let spaced = of(&diff, "name with space.txt");
    assert!(spaced.patch.as_ref().unwrap().contains("+二"), "{spaced:?}");

    // 合計の上限に達したら、その先は途中までとする
    let limits = DiffLimits {
        all: 500,
        ..DiffLimits::default()
    };
    let diff = reading.diff(limits).unwrap();
    let kept: usize = diff
        .files
        .iter()
        .filter_map(|one| one.patch.as_ref())
        .map(String::len)
        .sum();
    assert!(kept <= 500, "{kept}");
    assert!(of(&diff, "1-long.txt").cut && of(&diff, "name with space.txt").cut);

    let limits = DiffLimits {
        files: 2,
        ..DiffLimits::default()
    };
    let diff = reading.diff(limits).unwrap();
    assert_eq!((diff.files.len(), diff.cut), (2, true));
}

#[test]
fn the_middle_of_a_long_line_is_not_read_as_the_next_file() {
    let place = Place::new();
    place.repository("repo");
    place.put("repo", "a.txt", "一\n");
    place.commit("repo");
    // 差分の行は `+` で始まる。64 KBで分けた2つめの塊が、見出しの形で始まるようにする
    let head = "x".repeat((64 << 10) - 1);
    let fake = "diff --git a/b.txt b/b.txt";
    place.put("repo", "a.txt", format!("{head}{fake}\n+にせ\n"));
    place.put("repo", "b.txt", "まだ\n");
    let limits = DiffLimits {
        each: 1 << 20,
        ..DiffLimits::default()
    };
    let diff = place.reading("repo").diff(limits).unwrap();
    let long = of(&diff, "a.txt").patch.as_deref().unwrap();
    assert!(
        long.contains(fake) && long.ends_with("++にせ\n"),
        "続きがない"
    );
    assert_eq!(of(&diff, "b.txt").patch, None);
}

#[test]
fn a_repository_without_a_commit_is_compared_with_nothing() {
    let place = Place::new();
    place.repository("repo");
    place.put("repo", "staged.txt", "置いた\n");
    place.git("repo", &["add", "-A"]);
    place.put("repo", "loose.txt", "まだ\n");
    let diff = place.reading("repo").diff(DiffLimits::default()).unwrap();
    let staged = of(&diff, "staged.txt");
    assert!(staged.patch.as_ref().unwrap().contains("+置いた"));
    assert_eq!(of(&diff, "loose.txt").patch, None);
}

#[test]
fn the_same_file_edited_in_two_worktrees_of_one_repository_is_a_conflict() {
    let place = Place::new();
    place.repository("main");
    place.put("main", "shared.txt", "一\n");
    place.put("main", "other.txt", "一\n");
    place.commit("main");
    place.git(
        "main",
        &["worktree", "add", "-q", "-b", "second", "../second"],
    );
    // 関係のない別のリポジトリ。同じ名前のファイルがあっても衝突ではない
    place.repository("unrelated");
    place.put("unrelated", "shared.txt", "一\n");
    place.put("main", "shared.txt", "二\n");
    place.put("main", "other.txt", "二\n");
    place.put("second", "shared.txt", "三\n");

    let edits = |thread: &str, name: &str| {
        let edits = place.reading(name).edits().unwrap();
        (thread.to_string(), edits)
    };
    let conflicts = find_worktree_conflicts(&[
        edits("t-main", "main"),
        edits("t-main-2", "main"),
        edits("t-second", "second"),
        edits("t-unrelated", "unrelated"),
    ]);
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(conflicts[0].path, "shared.txt");
    assert_eq!(conflicts[0].thread_ids, ["t-main", "t-main-2", "t-second"]);
    // 同じworktreeを使うスレッドだけなら、衝突ではない
    let same = find_worktree_conflicts(&[edits("a", "main"), edits("b", "main")]);
    assert!(same.is_empty());
}
