//! 会話から、作業場所を作る口と、移る口（10章「作業場所を作る」「作業場所を移る」）。`acz workspace create`、`use`。
//! 作る手順は、画面の口（`screens/places.rs`）と共に使う。
//!
//! 順番：送り直しの照合 → 元の場所を調べる → 行を入れる（ここで、同じ名前、凍結、送れない場所を断る） → Git →
//! 使えるようにし、操作IDを残す。Gitを動かす間、DBの書き込みは持たない。

use std::path::Path;

use acz_cli::ask::{Made, Told, Warning};
use acz_cli::workspaces::{CREATE_PATH, Create, USE_PATH, Use};
use acz_os_platform::real_place;
use acz_rules::ThreadId;
use acz_store::{
    Item, Making, NewWorktree, Operation, TurnError, UNFIT, Ulid, WorkspaceRow, Writer,
};
use acz_workspace_git::{Failed, NotAdded, Worktree, is_worktree_name};
use axum::Router;
use axum::routing::post;

use super::Desk;
use super::agents::{Acting, Agent, Asked};
use super::changes::Change;
use super::http::{Body, Hub, Json, Refused};
use super::letters::number;
use super::screens::git_place;
use super::talks::settled;

/// 作業フォルダの規則のファイル（7章）。
const RULES: &str = ".acz/rules.toml";

pub fn router() -> Router<Hub> {
    Router::new()
        .route(CREATE_PATH, post(create))
        .route(USE_PATH, post(move_to))
}

async fn create(agent: Agent, Body(asked): Body<Asked<Create>>) -> Result<Json<Told>, Refused> {
    let made = agent.change("workspace_create", asked, |acting, ask| {
        make(acting, &ask.name)
    });
    made.await.map(Json)
}

/// 移る。変えるのは、会話の作業場所だけ。次の準備で、前のSessionと場所が違うと分かり、新しいSessionで引き継ぐ。
async fn move_to(agent: Agent, Body(asked): Body<Asked<Use>>) -> Result<Json<Told>, Refused> {
    let moved = agent.change("workspace_use", asked, |acting, ask| {
        let to = number(&ask.workspace, "作業場所")?;
        // 前に移っていれば、フォルダが今はなくても、前の返事を返す
        let mut row = None;
        if acting.save(done_before)?.is_none() {
            row = workspace(acting, &to.to_string()).ok();
        }
        let there = row.is_some_and(|row| {
            let place = Path::new(&row.path);
            place.is_dir() && real_place(place).is_ok_and(|real| real == place)
        });
        let me = acting.me();
        let done =
            acting.apply(|writer, operation| writer.use_workspace(operation, me, to, there))?;
        let row = workspace(acting, &to.to_string())?;
        Ok(Told {
            items: done.items,
            again: done.again,
            warnings: vec![],
            seen: None,
            place: Some(Made {
                path: row.path,
                branch: None,
            }),
        })
    });
    moved.await.map(Json)
}

fn done_before(
    writer: &mut Writer,
    operation: &Operation<'_>,
) -> Result<Option<Vec<Item>>, TurnError> {
    writer.done_before(operation).map_err(TurnError::from)
}

fn make(acting: &Acting<'_>, name: &str) -> Result<Told, Refused> {
    if let Some(items) = acting.save(done_before)? {
        return told(acting, items, true, vec![]);
    }
    let from = acting.workspace()?;
    let me = Some(acting.me());
    let made = acting.operation(|desk, operation| build(desk, operation, me, from, name))?;
    told(acting, made.items, made.again, made.warnings)
}

/// 作った作業場所
pub(in crate::desk) struct Built {
    pub items: Vec<Item>,
    /// 前に受けた操作の送り直し
    pub again: bool,
    pub warnings: Vec<Warning>,
}

/// 画面から、利用者が `from` の作業場所から作る
pub(in crate::desk) fn make_for_user(
    desk: &Desk,
    operation: &Operation<'_>,
    from: Ulid,
    name: &str,
) -> Result<Built, Refused> {
    if let Some(items) = save(desk, operation, done_before)? {
        return Ok(Built {
            items,
            again: true,
            warnings: vec![],
        });
    }
    build(desk, operation, None, from, name)
}

/// 何度かに分けて保存する操作の、一回分
fn save<T: Send, E: Into<Refused> + Send>(
    desk: &Desk,
    operation: &Operation<'_>,
    run: impl FnOnce(&mut Writer, &Operation<'_>) -> Result<T, E> + Send,
) -> Result<T, Refused> {
    let run = |writer: &mut Writer| run(writer, operation);
    settled(desk.talks.ask(|runner| runner.save(run)))
}

fn row(desk: &Desk, id: &str) -> Result<WorkspaceRow, Refused> {
    let all = desk.read(|reader| reader.workspaces(true))?;
    let found = all.into_iter().find(|row| row.id == id);
    found.ok_or_else(|| Refused::not_found("その作業場所はない"))
}

fn build(
    desk: &Desk,
    operation: &Operation<'_>,
    me: Option<ThreadId>,
    from: Ulid,
    name: &str,
) -> Result<Built, Refused> {
    if !is_worktree_name(name) {
        let say = "名前は、英数字と `-` `_` `.` の、64文字までで書く。`-` と `.` では始めず、`.` と `.lock` では\
                   終えない。OSの機器の名前（`nul` など）も使えない";
        return Err(Refused::invalid(say));
    }
    let row_from = row(desk, &from.to_string())?;
    let here = &desk.here;
    let closed = || Refused::blocked("今の作業場所のフォルダがないか、開けない");
    let place = real_place(Path::new(&row_from.path)).map_err(|_| closed())?;
    let rooms = here.data.sky().join("push");
    let git = git_place(&rooms, &place)?;
    let none = || Refused::blocked("今の作業場所は、Gitのリポジトリではない");
    let (git, reading) = git.ok_or_else(none)?;
    // 一部のフォルダだけを任されているときに、リポジトリの全部を渡さない
    let top = reading.top().and_then(|top| real_place(top).ok());
    if top.is_none_or(|top| top != place) {
        let say = "今の作業場所は、リポジトリの根ではないので、作れない";
        return Err(Refused::blocked(say));
    }
    let folder = reading.worktrees_folder(here.worktrees.as_deref());
    let folder = folder.map_err(|why| unmade(&why))?;
    let to = folder.join(name);
    let kept = [here.data.path(), &here.config].into_iter();
    let mut kept = kept.filter_map(|kept| real_place(kept).ok());
    if kept.any(|kept| to.starts_with(kept)) {
        return Err(Refused::blocked(UNFIT));
    }
    let new = NewWorktree {
        from,
        name: name.into(),
        path: to.to_string_lossy().into_owned(),
        there: to.symlink_metadata().is_ok(),
        git,
    };
    let making = save(desk, operation, |writer, operation| {
        writer.begin_worktree(operation, me, &new)
    })?;
    let making = match making {
        Making::Again(items) => {
            return Ok(Built {
                items,
                again: true,
                warnings: vec![],
            });
        }
        Making::Now(making) => making,
    };
    let drop = |left| {
        let done = save(desk, operation, |writer, _| {
            writer.drop_worktree(making, left)
        });
        if left {
            desk.changes.tell(Change::Notices);
        }
        // 残せなければ、行は「作っている」のまま残り、次に始めたときに片付く
        let _ = done;
    };
    let made = reading.add_worktree(&folder, name);
    let made = made.map_err(|Failed { why, left }| {
        drop(left);
        unmade(&why)
    })?;
    let done = save(desk, operation, |writer, operation| {
        writer.finish_worktree(operation, making)
    });
    let done = done.inspect_err(|_| drop(true))?;
    desk.changes.tell(Change::Workspaces);
    let mut warned = warnings(&made);
    if place.join(RULES).exists() && !to.join(RULES).exists() {
        warned.push(Warning {
            code: "rules_not_carried".into(),
            message: format!(
                "元の作業場所の `{RULES}`（実行許可を厳しくする規則）は、コミットに入っていないので、新しい作業場所には\
                 ない。要るかを確かめる"
            ),
            reference: None,
        });
    }
    let again = matches!(done, acz_store::Applied::Again(_));
    let (acz_store::Applied::First(items) | acz_store::Applied::Again(items)) = done;
    Ok(Built {
        items,
        again,
        warnings: warned,
    })
}

fn unmade(why: &NotAdded) -> Refused {
    Refused::blocked(match why {
        NotAdded::Elsewhere => UNFIT.into(),
        NotAdded::Taken => format!("{why}。別の名前にする"),
        NotAdded::NoCommit => format!("{why}ので、作業場所を作れない。先に、最初のコミットを作る"),
        _ => format!("作業場所を作れない：{why}"),
    })
}

fn workspace(acting: &Acting<'_>, id: &str) -> Result<WorkspaceRow, Refused> {
    acting.operation(|desk, _| row(desk, id))
}

fn told(
    acting: &Acting<'_>,
    items: Vec<Item>,
    again: bool,
    warnings: Vec<Warning>,
) -> Result<Told, Refused> {
    let made = items
        .first()
        .and_then(|item| item.reference.rsplit('/').next());
    let row = workspace(acting, made.unwrap_or_default())?;
    Ok(Told {
        items,
        again,
        warnings,
        seen: None,
        place: Some(Made {
            path: row.path,
            branch: Some(row.name),
        }),
    })
}

/// 書き出したものが、いつもの `git` と違うところ。
fn warnings(made: &Worktree) -> Vec<Warning> {
    let mut all = vec![];
    let mut add = |code: &str, message: String| {
        all.push(Warning {
            code: code.into(),
            message,
            reference: None,
        });
    };
    if made.filtered > 0 {
        // 名前は、リポジトリに書かれた文字
        let plain = |name: &&String| {
            let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
            name.len() <= 32 && name.bytes().all(plain)
        };
        let names: Vec<&str> = made.filters.iter().filter(plain).map(|n| &**n).collect();
        let names = names[..names.len().min(5)].join("、");
        add(
            "filters_not_applied",
            format!(
                "{}個のファイルには、`.gitattributes` の `filter`（{names}）を掛けていない。LFSのファイルには、中身の\
                 代わりに、指し先の文が入っている。要るなら、作った作業場所で `git lfs pull` を行う",
                made.filtered
            ),
        );
    }
    if made.submodules > 0 {
        add(
            "submodules_not_fetched",
            format!(
                "部分モジュール{}個は、取り込んでいない。要るなら、作った作業場所で `git submodule update --init` を行う",
                made.submodules
            ),
        );
    }
    all
}
