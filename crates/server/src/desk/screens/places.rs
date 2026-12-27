//! 作業場所の一覧、登録の前の下調べ、登録、worktreeを作る、片付ける。

use std::path::Path;

use acz_cli::ask::Warning;
use acz_store::{GitPlace, Item, NewWorkspace, Operation, RepositoryRow, WorkspaceRow};
use acz_workspace_git::{Oid, Reading};
use axum::Router;
use axum::extract::Path as Url;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Done, number, short};
use crate::desk::Desk;
use crate::desk::changes::Change;
use crate::desk::folders::{self, Followed, follow};
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::places::make_for_user;
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    let one = |rest| format!("/api/v1/workspaces/{{workspace}}{rest}");
    Router::new()
        .route("/api/v1/workspaces", get(list).post(add))
        .route("/api/v1/workspaces/look", get(look))
        .route(&one("/worktrees"), post(worktree))
        .route(&one("/archive"), post(archive))
}

/// `acz setup` が呼ぶ、同じ処理の口
pub(super) fn terminal() -> Router<Hub> {
    Router::new().route("/terminal/v1/setup/workspaces", get(list))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    #[serde(default)]
    archived: bool,
}

#[derive(Serialize)]
struct All {
    workspaces: Vec<WorkspaceRow>,
}

async fn list(screen: Screen, Params(which): Params<Which>) -> Result<Json<All>, Refused> {
    let read = move || screen.desk.read(|reader| reader.workspaces(which.archived));
    let workspaces = blocking(read).await??;
    Ok(Json(All { workspaces }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Add {
    operation: String,
    /// 絶対の場所。
    path: String,
    /// 書かなければ、フォルダの名前。
    name: Option<String>,
}

/// 登録する。もうある場所なら、その行を返す。Gitのリポジトリなら、履歴の最初のコミットから見分ける。
async fn add(screen: Screen, Body(add): Body<Add>) -> Result<Json<Done>, Refused> {
    let id = number(&add.operation, "操作")?;
    let name = short(add.name.as_deref(), "名前")?;
    let caller = screen.caller();
    let work = move || {
        let input = json!({ "path": add.path, "name": add.name });
        let new = place(&screen.desk, &add.path, name)?;
        let operation = Operation {
            id,
            name: "workspace",
            caller: &caller,
            input: &input,
        };
        let save = |runner: &acz_runner::Runner| runner.save(|w| w.add_workspace(&operation, &new));
        let done = settled(screen.desk.talks.ask(save))?;
        screen.desk.changes.tell(Change::Workspaces);
        Ok::<_, Refused>(Json(done.into()))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct New {
    operation: String,
    /// フォルダとブランチの名前
    name: String,
}

#[derive(Serialize)]
struct Made {
    items: Vec<Item>,
    again: bool,
    warnings: Vec<Warning>,
    path: String,
    branch: String,
}

/// この作業場所のリポジトリから、worktreeと新しいブランチを作る。
async fn worktree(
    screen: Screen,
    Url(workspace): Url<String>,
    Body(new): Body<New>,
) -> Result<Json<Made>, Refused> {
    let from = number(&workspace, "作業場所")?;
    let id = number(&new.operation, "操作")?;
    let caller = screen.caller();
    let work = move || {
        let input = json!({ "workspace": workspace, "name": new.name });
        let operation = Operation {
            id,
            name: "worktree",
            caller: &caller,
            input: &input,
        };
        let built = make_for_user(&screen.desk, &operation, from, &new.name)?;
        let made = built.items.first();
        let made = made.and_then(|item| item.reference.rsplit('/').next());
        let all = screen.desk.read(|reader| reader.workspaces(true))?;
        let row = all.into_iter().find(|row| Some(&*row.id) == made);
        let row = row.ok_or_else(Refused::internal)?;
        Ok::<_, Refused>(Json(Made {
            items: built.items,
            again: built.again,
            warnings: built.warnings,
            path: row.path,
            branch: row.name,
        }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Once {
    operation: String,
}

/// 作業場所を片付ける。フォルダとブランチは消さない。
async fn archive(
    screen: Screen,
    Url(workspace): Url<String>,
    Body(once): Body<Once>,
) -> Result<Json<Done>, Refused> {
    let target = number(&workspace, "作業場所")?;
    let id = number(&once.operation, "操作")?;
    let caller = screen.caller();
    let work = move || {
        let input = json!({ "workspace": workspace });
        let operation = Operation {
            id,
            name: "workspace_archive",
            caller: &caller,
            input: &input,
        };
        let save =
            |runner: &acz_runner::Runner| runner.save(|w| w.archive_workspace(&operation, target));
        let done = settled(screen.desk.talks.ask(save))?;
        screen.desk.changes.tell(Change::Workspaces);
        Ok::<_, Refused>(Json(done.into()))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct At {
    path: String,
}

#[derive(Serialize)]
struct Looked {
    /// 本当の場所と、付ける名前
    path: String,
    name: String,
    git: bool,
    /// 最初のコミット。同じものがあれば、同じリポジトリ
    roots: Vec<String>,
    /// もう登録して使っている作業場所
    workspace: Option<String>,
    /// 登録すると当たり得るリポジトリの、今の設定
    repositories: Vec<RepositoryRow>,
}

/// 登録の前に、登録と同じ見方で調べる。何も書かない。
async fn look(screen: Screen, Params(at): Params<At>) -> Result<Json<Looked>, Refused> {
    let work = move || {
        let found = place(&screen.desk, &at.path, None)?;
        let roots = found.git.as_ref().map(|git| git.roots.clone());
        let roots = roots.unwrap_or_default();
        let (workspace, known, all) = screen.desk.read(|reader| {
            let (workspace, known) = reader.placed(&found.path, &roots)?;
            Ok::<_, acz_store::TurnError>((workspace, known, reader.repositories()?))
        })?;
        let all = all.into_iter();
        Ok::<_, Refused>(Json(Looked {
            path: found.path,
            name: found.name,
            git: found.git.is_some(),
            roots,
            workspace,
            repositories: all.filter(|one| known.contains(&one.id)).collect(),
        }))
    };
    blocking(work).await?
}

fn place(desk: &Desk, path: &str, name: Option<String>) -> Result<NewWorkspace, Refused> {
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(Refused::invalid("作業場所は、絶対の場所で書く"));
    }
    // 別の書き方で、同じ場所を二つに分けない。ネットワークの場所は、開かずに断る
    let real = match follow(path) {
        Followed::At(real) => Some(real),
        Followed::Network => {
            return Err(Refused::invalid("ネットワークの場所は、作業場所にできない"));
        }
        Followed::Unreadable | Followed::Missing => None,
    };
    let real = real.filter(|real| real.is_dir());
    let real = real.ok_or_else(|| Refused::invalid("そのフォルダがないか、開けない"))?;
    if folders::is_within(&real, &folders::products(desk)) {
        let say = "3製品のデータと設定の場所の中は、作業場所にできない";
        return Err(Refused::blocked(say));
    }
    let git = git_place(&desk.here.data.sky().join("push"), &real)?;
    let git = git.map(|(git, _)| git);
    let folder = real.file_name().unwrap_or(real.as_os_str());
    Ok(NewWorkspace {
        name: name.unwrap_or_else(|| folder.to_string_lossy().into_owned()),
        path: real.to_string_lossy().into_owned(),
        git,
    })
}

/// Gitの様子と、それを読んだ口。リポジトリの中なのに読めなければ、登録しない。普通のフォルダとして登録すると、禁止も凍結も効かなくなる。
pub(in crate::desk) fn git_place(
    rooms: &Path,
    place: &Path,
) -> Result<Option<(GitPlace, Reading)>, Refused> {
    // 見られないものは、あるとみなす
    let there = |at: &Path| match at.symlink_metadata() {
        Ok(_) => true,
        Err(error) => error.kind() != std::io::ErrorKind::NotFound,
    };
    let bare = |at: &Path| {
        ["HEAD", "objects", "refs"]
            .iter()
            .all(|name| there(&at.join(name)))
    };
    let mut above = place.ancestors();
    let Some(top) = above.find(|at| there(&at.join(".git")) || bare(at)) else {
        return Ok(None);
    };
    let read = |reading: Reading| Ok((reading.roots(&reading.local_tips()?)?, reading));
    let (roots, reading) = Reading::open(rooms, place).and_then(read).map_err(|why| {
        Refused::blocked(format!("Gitのリポジトリを読めないので、登録しない：{why}"))
    })?;
    let git = GitPlace {
        worktree: is_worktree(&top.join(".git")),
        roots: roots.found.iter().map(Oid::to_string).collect(),
        cut: roots.cut,
    };
    Ok(Some((git, reading)))
}

/// `git worktree` で足した場所か。印がファイルで、本体の `worktrees` の中を指す。サブモジュールも印はファイルになる。
fn is_worktree(mark: &Path) -> bool {
    let told = std::fs::read_to_string(mark).unwrap_or_default();
    let to = told.trim().strip_prefix("gitdir: ").map(Path::new);
    let holder = to.and_then(Path::parent).and_then(Path::file_name);
    holder.is_some_and(|name| name == "worktrees")
}
