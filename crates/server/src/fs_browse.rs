//! 作業フォルダを選ぶための、読み取り専用のフォルダの一覧。どちらの口にも出す。
//!
//! 返すのは、フォルダの名前と場所、Git のリポジトリかどうかだけ。ファイルの一覧も中身も
//! 返さない。見せる範囲は、起点（`roots`）の中だけに限る。起点は、設定の `browse_roots`
//! があればそれだけを使い、無ければ、登録済みのプロジェクトの親、
//! ホームの `dev` から決める。

use std::path::{Path, PathBuf};

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::error::ApiError;
use crate::state::AppState;

/// 1 回に返すフォルダの数の上限。
pub const MAX_ENTRIES: usize = 200;
/// 一覧に出さないフォルダの名前。
const SKIPPED: &[&str] = &[".git", "node_modules", "target", "__pycache__"];

pub fn router() -> Router<AppState> {
    Router::new().route("/api/fs/browse", get(browse))
}

/// フォルダを選ぶ画面に見せてよい範囲の設定。
#[derive(Debug, Clone, Default)]
pub struct BrowseSettings {
    /// 設定の `browse_roots`。あれば、この中だけを見せる。
    pub roots: Option<Vec<PathBuf>>,
}

/// 登録済みのプロジェクトの候補。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct KnownProject {
    name: String,
    path: String,
    is_git_repo: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Folder {
    name: String,
    path: String,
    is_git_repo: bool,
}

/// リンクをたどった後の、実際の場所。存在するフォルダでなければ `None`。
fn real_dir(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    let real = std::fs::canonicalize(path).ok()?;
    real.is_dir().then_some(real)
}

/// 画面に返す形の場所。長いパスのための頭の印は外す。
fn shown(path: &Path) -> String {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}"),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).to_string(),
    }
}

fn name_of(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| shown(path))
}

pub(crate) fn is_git_repo(path: &Path) -> bool {
    // 別の worktree では `.git` がファイルになる。
    path.join(".git").exists()
}

/// ほかの起点の中にある起点と、重なりを除く。
fn distinct_roots(candidates: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    for candidate in candidates.iter().filter_map(|path| real_dir(path)) {
        if roots.iter().any(|root| candidate.starts_with(root)) {
            continue;
        }
        roots.retain(|root| !root.starts_with(&candidate));
        roots.push(candidate);
    }
    roots
}

/// 見せてよい起点。
fn roots_of(state: &AppState) -> Vec<PathBuf> {
    if let Some(configured) = &state.browse.roots {
        return distinct_roots(configured.clone());
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(projects) = state.store().list_projects() {
        for project in projects {
            let root = PathBuf::from(project.root_path);
            candidates.push(root.parent().map(Path::to_path_buf).unwrap_or(root));
        }
    }
    let home = acz_os_platform::home_root();
    candidates.extend(home.as_ref().map(|home| home.join("dev")));
    let roots = distinct_roots(candidates);
    if roots.is_empty() {
        return distinct_roots(home.into_iter().collect());
    }
    roots
}

/// 登録済みのプロジェクトのうち、フォルダが存在するものを返す。
fn known_projects(state: &AppState) -> Vec<KnownProject> {
    let projects = state.store().list_projects().unwrap_or_default();
    projects
        .into_iter()
        .filter_map(|project| {
            let real = real_dir(Path::new(&project.root_path))?;
            Some(KnownProject {
                name: match project.name.is_empty() {
                    true => name_of(&real),
                    false => project.name,
                },
                path: shown(&real),
                is_git_repo: is_git_repo(&real),
            })
        })
        .collect()
}

/// フォルダの直下のフォルダ（名前順）と、上限で切ったかどうか。
fn subfolders(dir: &Path) -> (Vec<Folder>, bool) {
    let mut folders: Vec<Folder> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            // リンクの先がフォルダのものも含める。開くときに、範囲の中かを確かめ直す。
            (!SKIPPED.contains(&name.as_str()) && path.is_dir()).then(|| Folder {
                is_git_repo: is_git_repo(&path),
                path: shown(&path),
                name,
            })
        })
        .collect();
    folders.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    });
    let truncated = folders.len() > MAX_ENTRIES;
    folders.truncate(MAX_ENTRIES);
    (folders, truncated)
}

#[derive(Debug, Deserialize)]
struct BrowseQuery {
    /// 開くフォルダ（絶対パス）。省略すると、起点と候補だけを返す。
    path: Option<String>,
}

async fn browse(
    State(state): State<AppState>,
    Query(query): Query<BrowseQuery>,
) -> Result<Json<Value>, ApiError> {
    let roots = roots_of(&state);
    let mut body = json!({
        "known_projects": known_projects(&state),
        "roots": roots
            .iter()
            .map(|root| json!({ "name": name_of(root), "path": shown(root) }))
            .collect::<Vec<_>>(),
        "current": null,
        "parent": null,
        "entries": [],
        "truncated": false,
    });
    let Some(path) = query.path.filter(|path| !path.trim().is_empty()) else {
        return Ok(Json(body));
    };

    let requested = Path::new(&path);
    if !requested.is_absolute() {
        return Err(ApiError::bad_request(
            "フォルダは絶対パスで指定してください",
        ));
    }
    // `..` とリンクをたどった後の場所で、範囲の中かを確かめる。
    let current = real_dir(requested).ok_or_else(|| ApiError::not_found("フォルダがありません"))?;
    if !roots.iter().any(|root| current.starts_with(root)) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "outside_browse_roots",
            "見せてよい範囲の外のフォルダです",
        ));
    }
    let parent = current
        .parent()
        .filter(|parent| roots.iter().any(|root| parent.starts_with(root)));
    let (entries, truncated) = subfolders(&current);
    body["current"] = json!({
        "name": name_of(&current),
        "path": shown(&current),
        "is_git_repo": is_git_repo(&current),
    });
    body["parent"] = json!(parent.map(shown));
    body["entries"] = json!(entries);
    body["truncated"] = json!(truncated);
    Ok(Json(body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_long_path_marker_is_removed_from_shown_paths() {
        // 試験には、どの PC の場所でもない、頭の印だけの形を使う。
        assert_eq!(shown(Path::new(r"\\?\work\repo")), r"work\repo");
        assert_eq!(
            shown(Path::new(r"\\?\UNC\host\share\repo")),
            r"\\host\share\repo"
        );
        assert_eq!(shown(Path::new("work/repo")), "work/repo");
    }

    #[test]
    fn nested_and_repeated_roots_collapse_to_the_outer_one() {
        let dir = tempfile::tempdir().unwrap();
        let outer = dir.path().join("outer");
        let inner = outer.join("inner");
        std::fs::create_dir_all(&inner).unwrap();
        let roots = distinct_roots(vec![
            inner.clone(),
            outer.clone(),
            outer.clone(),
            dir.path().join("missing"),
        ]);
        assert_eq!(roots, vec![std::fs::canonicalize(&outer).unwrap()]);
    }
}
