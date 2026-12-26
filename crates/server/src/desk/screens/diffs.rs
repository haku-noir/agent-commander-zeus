//! 作業場所の差分と、編集の衝突を見る口。何も変えない。
//!
//! Gitは [`Reading`] を通して動かす。リポジトリに書いたプログラムは動かさず、索引も書き直さない。

use std::collections::BTreeMap;
use std::path::Path;

use acz_store::WorkspaceRow;
use acz_workspace_git::{DiffLimits, ReadError, Reading, WorktreeEdits, find_worktree_conflicts};
use axum::Router;
use axum::extract::Path as Url;
use axum::routing::get;
use serde::Serialize;

use super::number;
use crate::desk::Desk;
use crate::desk::http::{Hub, Json, Refused, Screen, blocking};

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/workspaces/{workspace}/diff", get(diff))
        .route("/api/v1/conflicts", get(conflicts))
}

#[derive(Debug)]
enum Unread {
    /// Gitのリポジトリの中にない
    Plain,
    Git(ReadError),
    /// 作業フォルダがないか、開いたリポジトリの外を指している
    Elsewhere,
}

/// 登録した作業場所を読む口。
///
/// 作業フォルダの `.git` と設定は、エージェントが書き換えられる。`core.worktree` で別のフォルダを読ませられないように、
/// 読む作業フォルダは、登録した場所から上で、`.git` のある一番近いフォルダに限る。
fn open(desk: &Desk, place: &str) -> Result<Reading, Unread> {
    let rooms = desk.here.data.sky().join("push");
    let place = acz_os_platform::real_place(Path::new(place)).map_err(|_| Unread::Elsewhere)?;
    // 登録の後で `git init` することがあるので、登録した種類ではなく、今の様子で決める
    let holds = |at: &&Path| at.join(".git").symlink_metadata().is_ok();
    let Some(root) = place.ancestors().find(holds) else {
        return Err(Unread::Plain);
    };
    let reading = Reading::open(&rooms, &place).map_err(Unread::Git)?;
    let top = reading.top().map(acz_os_platform::real_place);
    match top {
        Some(Ok(top)) if top == root => Ok(reading),
        _ => Err(Unread::Elsewhere),
    }
}

impl From<Unread> for Refused {
    fn from(why: Unread) -> Self {
        match why {
            Unread::Plain => Self::blocked("Gitで管理していない作業場所"),
            Unread::Git(why) => Self::blocked(format!("Gitで読めない：{why}")),
            Unread::Elsewhere => Self::blocked("作業フォルダがないか、別の場所を指している"),
        }
    }
}

#[derive(Serialize)]
struct File {
    path: String,
    code: String,
    size: Option<u64>,
    binary: bool,
    patch: Option<String>,
    cut: bool,
}

#[derive(Serialize)]
struct Diff {
    files: Vec<File>,
    /// ファイルの一覧が途中まで
    cut: bool,
}

async fn diff(screen: Screen, Url(workspace): Url<String>) -> Result<Json<Diff>, Refused> {
    let id = number(&workspace, "作業場所")?.to_string();
    let work = move || {
        let all = screen.desk.read(|reader| reader.workspaces(true))?;
        let found = all.into_iter().find(|row| row.id == id);
        let row = found.ok_or_else(|| Refused::not_found("その作業場所はない"))?;
        let reading = open(&screen.desk, &row.path)?;
        let read = reading.diff(DiffLimits::default()).map_err(Unread::Git)?;
        let files = read.files.into_iter().map(|one| File {
            path: one.path,
            code: one.code,
            size: one.size,
            binary: one.binary,
            patch: one.patch,
            cut: one.cut,
        });
        Ok(Json(Diff {
            files: files.collect(),
            cut: read.cut,
        }))
    };
    blocking(work).await?
}

#[derive(Serialize)]
struct Conflict {
    /// 作業ツリーの根からの相対パス
    path: String,
    threads: Vec<String>,
}

#[derive(Serialize)]
struct Conflicts {
    conflicts: Vec<Conflict>,
    /// 読めなかった作業場所。ここにあるものとの衝突は、分からない
    unread: Vec<String>,
}

/// 編集中のファイル。同じ場所は、書き方が違っても同じに比べられるように、本当の場所にする。
fn edits(desk: &Desk, place: &str) -> Result<WorktreeEdits, Unread> {
    let mut found = open(desk, place)?.edits().map_err(Unread::Git)?;
    for at in [&mut found.toplevel, &mut found.common_dir] {
        let real = acz_os_platform::real_place(Path::new(at)).map_err(|_| Unread::Elsewhere)?;
        *at = real.to_string_lossy().into_owned();
    }
    Ok(found)
}

/// 使っている会話の作業場所と、そこを使う会話。
fn used(screen: &Screen) -> Result<Vec<(WorkspaceRow, Vec<String>)>, Refused> {
    let (threads, places) = screen.desk.read(|reader| {
        Ok::<_, acz_store::TurnError>((reader.threads()?, reader.workspaces(true)?))
    })?;
    let mut users: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for thread in threads.into_iter().filter(|one| one.archived_at.is_none()) {
        users.entry(thread.workspace).or_default().push(thread.id);
    }
    let used = places.into_iter().filter_map(|place| {
        let threads = users.remove(&place.id)?;
        Some((place, threads))
    });
    Ok(used.collect())
}

async fn conflicts(screen: Screen) -> Result<Json<Conflicts>, Refused> {
    let work = move || {
        let used = used(&screen)?;
        let desk = &screen.desk;
        // `git` の起動は遅いことがあるので、作業場所ごとに同時に読む
        let read: Vec<Result<WorktreeEdits, Unread>> = std::thread::scope(|all| {
            let each: Vec<_> = used
                .iter()
                .map(|(place, _)| all.spawn(move || edits(desk, &place.path)))
                .collect();
            let joined = each.into_iter().map(|one| one.join());
            joined
                .map(|one| one.unwrap_or(Err(Unread::Elsewhere)))
                .collect()
        });
        let mut edits = Vec::new();
        let mut unread = Vec::new();
        for ((place, threads), read) in used.into_iter().zip(read) {
            match read {
                Ok(found) => {
                    edits.extend(threads.into_iter().map(|thread| (thread, found.clone())));
                }
                Err(Unread::Plain) => {}
                Err(_) => unread.push(place.id),
            }
        }
        let found = find_worktree_conflicts(&edits).into_iter();
        let conflicts = found.map(|one| Conflict {
            path: one.path,
            threads: one.thread_ids,
        });
        Ok::<_, Refused>(Json(Conflicts {
            conflicts: conflicts.collect(),
            unread,
        }))
    };
    blocking(work).await?
}
