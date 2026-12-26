//! 会話から、作業場所を作る口（10章「作業場所を作る」）。`acz workspace create`。
//!
//! 順番：送り直しの照合 → 元の場所を調べる → 行を入れる（ここで、同じ名前、凍結、送れない場所を断る） → Git →
//! 使えるようにし、操作IDを残す。Gitを動かす間、DBの書き込みは持たない。

use std::path::Path;

use acz_cli::ask::{Made, Told, Warning};
use acz_cli::workspaces::{CREATE_PATH, Create};
use acz_os_platform::real_place;
use acz_store::{Item, Making, NewWorktree, Operation, TurnError, UNFIT, WorkspaceRow, Writer};
use acz_workspace_git::{Failed, NotAdded, Reading, Worktree, is_worktree_name};
use axum::Router;
use axum::routing::post;

use super::agents::{Acting, Agent, Asked};
use super::changes::Change;
use super::http::{Body, Hub, Json, Refused};
use super::screens::git_place;

pub fn router() -> Router<Hub> {
    Router::new().route(CREATE_PATH, post(create))
}

async fn create(agent: Agent, Body(asked): Body<Asked<Create>>) -> Result<Json<Told>, Refused> {
    let made = agent.change("workspace_create", asked, |acting, ask| {
        make(acting, &ask.name)
    });
    made.await.map(Json)
}

fn make(acting: &Acting<'_>, name: &str) -> Result<Told, Refused> {
    let before = |writer: &mut Writer, operation: &Operation<'_>| {
        writer.done_before(operation).map_err(TurnError::from)
    };
    if let Some(items) = acting.save(before)? {
        return told(acting, items, true, vec![]);
    }
    if !is_worktree_name(name) {
        let say = "名前は、英数字と `-` `_` `.` の、64文字までで書く。`-` と `.` では始めず、`.` と `.lock` では\
                   終えない。OSの機器の名前（`nul` など）も使えない";
        return Err(Refused::invalid(say));
    }
    let from = acting.workspace()?;
    let row = workspace(acting, &from.to_string())?;
    let here = acting.here();
    let closed = || Refused::blocked("今の作業場所のフォルダがないか、開けない");
    let place = real_place(Path::new(&row.path)).map_err(|_| closed())?;
    let rooms = here.data.sky().join("push");
    let git = git_place(&rooms, &place)?;
    let git = git.ok_or_else(|| Refused::blocked("今の作業場所は、Gitのリポジトリではない"))?;
    let reading = Reading::open(&rooms, &place).map_err(|why| unmade(&why.into()))?;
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
    let me = acting.me();
    let making = acting.save(|writer, operation| writer.begin_worktree(operation, me, &new))?;
    let making = match making {
        Making::Again(items) => return told(acting, items, true, vec![]),
        Making::Now(making) => making,
    };
    let drop = |left| {
        let done = acting.save(|writer, _| writer.drop_worktree(making, left));
        if left {
            acting.tell(Change::Notices);
        }
        // 残せなければ、行は「作っている」のまま残り、次に始めたときに片付く
        let _ = done;
    };
    let made = reading.add_worktree(&folder, name);
    let made = made.map_err(|Failed { why, left }| {
        drop(left);
        unmade(&why)
    })?;
    let done = acting.apply(|writer, operation| writer.finish_worktree(operation, making));
    let done = done.inspect_err(|_| drop(true))?;
    acting.tell(Change::Workspaces);
    told(acting, done.items, done.again, warnings(&made))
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
    let all = acting.read(|reader| reader.workspaces(true))?;
    let found = all.into_iter().find(|row| row.id == id);
    found.ok_or_else(|| Refused::not_found("その作業場所はない"))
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
            branch: row.name,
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
