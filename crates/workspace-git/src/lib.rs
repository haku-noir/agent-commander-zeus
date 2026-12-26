//! Git の worktree と差分を読む口と、編集の衝突の観測。
//!
//! `git` コマンドを呼んで結果を解釈する。作業フォルダに書くのは、worktree の作成（`worktree`）だけ。
//! コピーオンライトでの複製は、まだ無い。

mod bounded;
mod changed;
mod origin;
mod outgoing;
mod parse;
mod remote;
#[cfg(feature = "tally")]
pub mod tally;
mod worktree;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::{Deserialize, Serialize};

pub use acz_os_platform::{FsCapabilities, detect_capabilities};
pub use changed::Snapshot;
pub use origin::{Roots, is_ref_name};
pub use outgoing::{Change, Changes, ObjectKind, Objects, Oid, ReadError, Reading};
pub use parse::{parse_status, parse_worktree_list};
pub use remote::{
    BadDestination, Destination, Outside, Pushed, RemoteError, SendRef, UserConfig, has_hook,
};
pub use worktree::{Failed, NotAdded, Worktree, is_worktree_name};

#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("git を実行できません: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("git が失敗しました（{command}）: {stderr}")]
    Failed { command: String, stderr: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub path: String,
    pub head: Option<String>,
    /// `refs/heads/` を除いたブランチ名。HEAD が切り離されていれば `None`。
    pub branch: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStatus {
    /// `git status --porcelain` の先頭 2 文字。
    pub code: String,
    pub path: String,
}

/// 作業ディレクトリの状態を読む口。
pub trait WorkspaceVcs: Send + Sync {
    fn worktrees(&self) -> Result<Vec<WorktreeInfo>, GitError>;
    fn status(&self) -> Result<Vec<FileStatus>, GitError>;
    fn diff_stat(&self) -> Result<String, GitError>;
}

/// `git` コマンドを呼ぶ実装。
#[derive(Debug, Clone)]
pub struct GitCli {
    dir: PathBuf,
}

impl GitCli {
    pub fn new(dir: impl Into<PathBuf>) -> Self {
        Self { dir: dir.into() }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn run(&self, args: &[&str]) -> Result<String, GitError> {
        let output = Command::new("git")
            .arg("-C")
            .arg(&self.dir)
            .args(args)
            .stdin(Stdio::null())
            .output()?;
        if output.status.success() {
            Ok(String::from_utf8_lossy(&output.stdout).into_owned())
        } else {
            Err(GitError::Failed {
                command: args.join(" "),
                stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
            })
        }
    }
}

/// 作業ディレクトリの差分。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkingDiff {
    pub files: Vec<FileStatus>,
    /// ユニファイド形式の差分。上限を超えた分は切ってある。
    pub diff: String,
    pub truncated: bool,
}

impl GitCli {
    fn line(&self, args: &[&str]) -> Result<String, GitError> {
        Ok(self.run(args)?.trim().to_string())
    }

    /// 変更のあるファイルの一覧（`git status --short` の出力そのまま）。
    pub fn status_short(&self) -> Result<String, GitError> {
        self.run(&["-c", "core.quotePath=false", "status", "--short"])
    }

    /// いまのブランチ。HEAD が切り離されていれば `None`。
    pub fn current_branch(&self) -> Result<Option<String>, GitError> {
        let name = self.line(&["rev-parse", "--abbrev-ref", "HEAD"])?;
        Ok((name != "HEAD" && !name.is_empty()).then_some(name))
    }

    /// 直近のコミットを、新しい順に 1 行ずつ。コミットが無ければ空。
    pub fn recent_commits(&self, count: usize) -> Vec<String> {
        self.run(&["log", &format!("-{count}"), "--pretty=format:%h %s"])
            .map(|out| out.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    /// 作業ツリーの根。
    pub fn toplevel(&self) -> Result<String, GitError> {
        self.line(&["rev-parse", "--show-toplevel"])
    }

    /// worktree が共有しているリポジトリの本体の場所。同じなら、同じリポジトリの worktree。
    pub fn common_dir(&self) -> Result<String, GitError> {
        self.line(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
    }

    /// コミット済みの内容からの差分を、上限つきで読む。
    pub fn working_diff(&self, max_bytes: usize) -> Result<WorkingDiff, GitError> {
        let files = self.status()?;
        let args = [
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-color",
            "--no-ext-diff",
        ];
        // コミットがまだ無いリポジトリでは、HEAD との比較ができない。
        let full = self
            .run(&[&args[..], &["HEAD"]].concat())
            .or_else(|_| self.run(&args))?;
        let truncated = full.len() > max_bytes;
        let mut end = full.len().min(max_bytes);
        while end > 0 && !full.is_char_boundary(end) {
            end -= 1;
        }
        Ok(WorkingDiff {
            files,
            diff: full[..end].to_string(),
            truncated,
        })
    }
}

/// worktree 1 つの、編集中のファイル。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeEdits {
    /// 作業ツリーの根。
    pub toplevel: String,
    /// 共有しているリポジトリの本体の場所。
    pub common_dir: String,
    /// 根からの相対パス。
    pub paths: Vec<String>,
}

/// 作業ディレクトリの、編集中のファイルを読む。Git で読めなければ `None`。
pub fn worktree_edits(dir: &Path) -> Option<WorktreeEdits> {
    if !dir.is_dir() {
        return None;
    }
    let cli = GitCli::new(dir);
    Some(WorktreeEdits {
        toplevel: cli.toplevel().ok()?,
        common_dir: cli.common_dir().ok()?,
        paths: cli
            .status()
            .ok()?
            .into_iter()
            .map(|file| file.path)
            .collect(),
    })
}

/// 同じリポジトリの別々の worktree が、同じファイルを編集していることを探す。
///
/// `edits` は、スレッドと、そのスレッドの worktree の編集中のファイル。同じ worktree を
/// 使っているスレッドどうしは、衝突として数えない。
pub fn find_worktree_conflicts(edits: &[(String, WorktreeEdits)]) -> Vec<EditConflict> {
    let mut by_file: BTreeMap<(String, String), BTreeMap<String, Vec<String>>> = BTreeMap::new();
    for (thread_id, worktree) in edits {
        for path in &worktree.paths {
            by_file
                .entry((worktree.common_dir.clone(), path.replace('\\', "/")))
                .or_default()
                .entry(worktree.toplevel.clone())
                .or_default()
                .push(thread_id.clone());
        }
    }
    by_file
        .into_iter()
        .filter(|(_, worktrees)| worktrees.len() > 1)
        .map(|((_, path), worktrees)| {
            let mut thread_ids: Vec<String> = worktrees.into_values().flatten().collect();
            thread_ids.sort();
            thread_ids.dedup();
            EditConflict { path, thread_ids }
        })
        .collect()
}

impl WorkspaceVcs for GitCli {
    fn worktrees(&self) -> Result<Vec<WorktreeInfo>, GitError> {
        Ok(parse_worktree_list(&self.run(&[
            "worktree",
            "list",
            "--porcelain",
        ])?))
    }

    fn status(&self) -> Result<Vec<FileStatus>, GitError> {
        // パスを引用符で包ませないために `core.quotePath` を切る。
        Ok(parse_status(&self.run(&[
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain",
            "--untracked-files=all",
        ])?))
    }

    fn diff_stat(&self) -> Result<String, GitError> {
        self.run(&["diff", "--stat"])
    }
}

/// 複数のスレッドが同じファイルを編集中であること。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EditConflict {
    pub path: String,
    pub thread_ids: Vec<String>,
}

/// スレッドごとの編集中ファイルから、2 つ以上のスレッドが触っているものを探す。
/// パスは、同じリポジトリの根からの相対パスにそろえて渡す。
pub fn find_edit_conflicts(dirty: &[(String, Vec<String>)]) -> Vec<EditConflict> {
    let mut by_path: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (thread_id, paths) in dirty {
        for path in paths {
            let threads = by_path.entry(path.replace('\\', "/")).or_default();
            if !threads.contains(thread_id) {
                threads.push(thread_id.clone());
            }
        }
    }
    by_path
        .into_iter()
        .filter(|(_, threads)| threads.len() > 1)
        .map(|(path, thread_ids)| EditConflict { path, thread_ids })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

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

    #[test]
    fn reads_status_and_worktrees_of_a_real_repository() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("tracked.txt"), "one\n").unwrap();
        git(repo, &["add", "."]);
        git(repo, &["commit", "-q", "-m", "init"]);

        let cli = GitCli::new(repo);
        assert!(cli.status().unwrap().is_empty());

        fs::write(repo.join("tracked.txt"), "two\n").unwrap();
        fs::write(repo.join("new file.txt"), "new\n").unwrap();
        let mut status = cli.status().unwrap();
        status.sort_by(|a, b| a.path.cmp(&b.path));
        assert_eq!(status.len(), 2);
        assert_eq!(status[0].path, "new file.txt");
        assert_eq!(status[0].code, "??");
        assert_eq!(status[1].path, "tracked.txt");
        assert!(cli.diff_stat().unwrap().contains("tracked.txt"));

        let worktrees = cli.worktrees().unwrap();
        assert_eq!(worktrees.len(), 1);
        assert_eq!(worktrees[0].branch.as_deref(), Some("main"));
        assert!(worktrees[0].head.is_some());
    }

    #[test]
    fn a_directory_that_is_not_a_repository_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        // 親に別のリポジトリがあっても拾わないよう、探索の上限をこのディレクトリにする。
        let result = Command::new("git")
            .arg("-C")
            .arg(dir.path())
            .env("GIT_CEILING_DIRECTORIES", dir.path())
            .args(["status", "--porcelain"])
            .output()
            .unwrap();
        assert!(!result.status.success());
    }

    #[test]
    fn the_same_file_edited_in_two_worktrees_of_one_repository_is_a_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let main = dir.path().join("main");
        fs::create_dir(&main).unwrap();
        git(&main, &["init", "-q", "-b", "main"]);
        fs::write(main.join("shared.txt"), "one\n").unwrap();
        fs::write(main.join("other.txt"), "one\n").unwrap();
        git(&main, &["add", "."]);
        git(&main, &["commit", "-q", "-m", "init"]);
        let second = dir.path().join("second");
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
        // 関係のない別のリポジトリ。同じ名前のファイルがあっても衝突ではない。
        let unrelated = dir.path().join("unrelated");
        fs::create_dir(&unrelated).unwrap();
        git(&unrelated, &["init", "-q", "-b", "main"]);
        fs::write(unrelated.join("shared.txt"), "x\n").unwrap();

        fs::write(main.join("shared.txt"), "two\n").unwrap();
        fs::write(main.join("other.txt"), "two\n").unwrap();
        fs::write(second.join("shared.txt"), "three\n").unwrap();

        let edits = |thread: &str, path: &Path| (thread.to_string(), worktree_edits(path).unwrap());
        let conflicts = find_worktree_conflicts(&[
            edits("t-main", &main),
            edits("t-main-2", &main),
            edits("t-second", &second),
            edits("t-unrelated", &unrelated),
        ]);
        assert_eq!(conflicts.len(), 1, "{conflicts:?}");
        assert_eq!(conflicts[0].path, "shared.txt");
        assert_eq!(conflicts[0].thread_ids, ["t-main", "t-main-2", "t-second"]);

        // 同じ worktree を使うスレッドだけなら、衝突ではない。
        let same = find_worktree_conflicts(&[edits("a", &main), edits("b", &main)]);
        assert!(same.is_empty());
        assert!(worktree_edits(&dir.path().join("missing")).is_none());
    }

    #[test]
    fn the_working_diff_is_capped() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        git(repo, &["init", "-q", "-b", "main"]);
        fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(repo, &["add", "."]);
        git(repo, &["commit", "-q", "-m", "init"]);
        fs::write(repo.join("a.txt"), "two\nthree\n").unwrap();
        fs::write(repo.join("new.txt"), "new\n").unwrap();

        let cli = GitCli::new(repo);
        let diff = cli.working_diff(64 * 1024).unwrap();
        assert!(!diff.truncated);
        assert!(diff.diff.contains("-one") && diff.diff.contains("+two"));
        assert_eq!(diff.files.len(), 2, "追跡していないファイルも一覧には出る");
        let small = cli.working_diff(40).unwrap();
        assert!(small.truncated && small.diff.len() <= 40);

        assert_eq!(cli.current_branch().unwrap().as_deref(), Some("main"));
        assert_eq!(cli.recent_commits(5).len(), 1);
        assert!(cli.status_short().unwrap().contains("a.txt"));
    }

    #[test]
    fn files_edited_by_two_threads_are_conflicts() {
        let conflicts = find_edit_conflicts(&[
            (
                "thread-1".into(),
                vec!["src/a.rs".into(), "src/b.rs".into()],
            ),
            (
                "thread-2".into(),
                vec!["src\\b.rs".into(), "src/c.rs".into()],
            ),
            ("thread-3".into(), vec!["src/b.rs".into()]),
        ]);
        assert_eq!(
            conflicts,
            vec![EditConflict {
                path: "src/b.rs".into(),
                thread_ids: vec!["thread-1".into(), "thread-2".into(), "thread-3".into()],
            }]
        );
    }
}
