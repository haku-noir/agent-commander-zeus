//! 作業場所の差分と、worktree の間の編集の衝突。
//!
//! どちらも Git の読み取りだけで調べる。作業場所には何も書かない。

use std::collections::BTreeMap;
use std::path::Path as FsPath;
use std::time::Duration;

use acz_core_domain::ThreadStatus;
use acz_workspace_git::{
    EditConflict, GitCli, WorktreeEdits, find_worktree_conflicts, worktree_edits,
};
use axum::extract::{Path, State};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::error::ApiError;
use crate::state::{AppState, ServerEvent};

/// 1 回に返す差分の大きさの上限。
const MAX_DIFF_BYTES: usize = 256 * 1024;
/// 画面を表示している間に、衝突を調べ直す間隔。
const CONFLICT_INTERVAL: Duration = Duration::from_secs(15);

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/threads/{thread_id}/diff", get(thread_diff))
        .route("/api/workspace/conflicts", get(conflicts))
}

/// スレッドの作業フォルダの、コミット済みの内容からの差分。
async fn thread_diff(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let thread = state.store().get_thread(&thread_id)?;
    let cwd = thread.cwd.clone();
    let diff = tokio::task::spawn_blocking(move || {
        if !FsPath::new(&cwd).is_dir() {
            return None;
        }
        GitCli::new(&cwd).working_diff(MAX_DIFF_BYTES).ok()
    })
    .await
    .map_err(|_| ApiError::internal("処理が中断されました"))?;
    let conflicts: Vec<EditConflict> = state
        .conflicts()
        .into_iter()
        .filter(|conflict| conflict.thread_ids.contains(&thread_id))
        .collect();
    Ok(Json(match diff {
        Some(diff) => json!({
            "available": true,
            "files": diff.files,
            "diff": diff.diff,
            "truncated": diff.truncated,
            "max_bytes": MAX_DIFF_BYTES,
            "conflicts": conflicts,
        }),
        // Git のリポジトリでない作業フォルダでは、差分を出せない。
        None => json!({
            "available": false, "files": [], "diff": "", "truncated": false,
            "max_bytes": MAX_DIFF_BYTES, "conflicts": conflicts,
        }),
    }))
}

async fn conflicts(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let found = refresh_conflicts(&state).await;
    Ok(Json(json!({ "conflicts": found })))
}

/// いまの衝突を調べる。保管していないスレッドの作業フォルダを、Git で読む。
fn detect(state: &AppState) -> Vec<EditConflict> {
    let threads = state.store().list_threads().unwrap_or_default();
    // 同じ作業フォルダは 1 回だけ読む。
    let mut by_cwd: BTreeMap<String, Option<WorktreeEdits>> = BTreeMap::new();
    let mut edits = Vec::new();
    for thread in threads
        .iter()
        .filter(|thread| thread.status != ThreadStatus::Archived)
    {
        let worktree = by_cwd
            .entry(thread.cwd.clone())
            .or_insert_with(|| worktree_edits(FsPath::new(&thread.cwd)));
        if let Some(worktree) = worktree {
            edits.push((thread.thread_id.clone(), worktree.clone()));
        }
    }
    find_worktree_conflicts(&edits)
}

/// 衝突を調べ直し、前と変わっていたら画面へ知らせる。
pub async fn refresh_conflicts(state: &AppState) -> Vec<EditConflict> {
    let found = {
        let state = state.clone();
        tokio::task::spawn_blocking(move || detect(&state))
            .await
            .unwrap_or_default()
    };
    if state.replace_conflicts(found.clone()) {
        state.publish(ServerEvent::WorkspaceConflicts {
            conflicts: found.clone(),
        });
    }
    found
}

/// 待たずに、衝突を調べ直す。
pub fn refresh_conflicts_soon(state: &AppState) {
    let state = state.clone();
    tokio::spawn(async move {
        refresh_conflicts(&state).await;
    });
}

/// 画面を表示している接続がある間、決まった間隔で衝突を調べ直す。
pub fn spawn_conflict_watcher(state: AppState) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(CONFLICT_INTERVAL).await;
            if state.viewers.visible() > 0 {
                refresh_conflicts(&state).await;
            }
        }
    })
}
