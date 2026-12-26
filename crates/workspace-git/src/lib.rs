//! Git の worktree と差分を読む口と、編集の衝突の観測。
//!
//! `git` コマンドを呼んで結果を解釈する。作業フォルダに書くのは、worktree の作成（`worktree`）だけ。
//! コピーオンライトでの複製は、まだ無い。

mod bounded;
mod changed;
mod diff;
mod origin;
mod outgoing;
mod parse;
mod remote;
#[cfg(feature = "tally")]
pub mod tally;
mod worktree;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use acz_os_platform::{FsCapabilities, detect_capabilities};
pub use changed::Snapshot;
pub use diff::{Diff, DiffLimits, FileDiff};
pub use origin::{Roots, is_ref_name};
pub use outgoing::{Change, Changes, ObjectKind, Objects, Oid, ReadError, Reading};
pub use parse::parse_worktree_list;
pub use remote::{
    BadDestination, Destination, Outside, Pushed, RemoteError, SendRef, UserConfig, has_hook,
};
pub use worktree::{Failed, NotAdded, Worktree, is_worktree_name};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeInfo {
    pub path: String,
    pub head: Option<String>,
    /// `refs/heads/` を除いたブランチ名。HEAD が切り離されていれば `None`。
    pub branch: Option<String>,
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
    use super::*;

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
