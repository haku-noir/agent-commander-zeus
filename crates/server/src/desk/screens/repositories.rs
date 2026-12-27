//! リポジトリの公開の区分、pushの方針、凍結。エージェントは、どれも呼べない。

use std::time::{Duration, Instant};

use acz_broker::{Broker, FreezeReport};
use acz_os_platform::Unreached;
use acz_rules::{Audience, PushPolicy, ThreadId};
use acz_store::{Applied, Operation, RepositoryChange, RepositoryRow, Ulid};
use acz_workspace_git::is_ref_name;
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, patch, post};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::pushes::broker;
use super::{Done, number, same_generation, started};
use crate::desk::Desk;
use crate::desk::changes::{Change, thread};
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::talks::{Talks, settled};
use crate::desk::works::{Kind, Work};

pub(super) fn router() -> Router<Hub> {
    let one = |rest: &str| format!("/api/v1/repositories/{{repository}}{rest}");
    Router::new()
        .route("/api/v1/repositories", get(list))
        .route(&one(""), patch(change))
        .route(&one("/look"), post(look))
        .route(&one("/freeze"), post(freeze))
        .route(&one("/thaw"), post(thaw))
        .route(&one("/check"), post(check))
        .route("/api/v1/works", get(works))
}

#[derive(Serialize)]
struct All {
    repositories: Vec<RepositoryRow>,
}

async fn list(screen: Screen) -> Result<Json<All>, Refused> {
    let read = move || screen.desk.read(|reader| reader.repositories());
    let repositories = blocking(read).await??;
    Ok(Json(All { repositories }))
}

#[derive(Serialize)]
struct Works {
    works: Vec<Work>,
}

/// 長くかかる仕事の様子。新しい順。
async fn works(screen: Screen) -> Json<Works> {
    let works = screen.desk.works.all();
    Json(Works { works })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    /// `public`、`private`、`local`
    audience: Option<String>,
    /// `deny`、`listed`、`confirm`
    push_policy: Option<String>,
    /// `listed` のとき、送ってよいブランチとタグ。`refs/heads/main` のように、名前の全体。
    push_refs: Option<Vec<String>>,
    /// DBの世代
    generation: String,
    /// 見ていた区分と方針。違えば `conflict`。知らずに緩めないため
    seen: Seen,
}

/// 決めていないものは `null` か、書かない
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    audience: Option<String>,
    push_policy: Option<String>,
    push_refs: Option<Vec<String>>,
}

fn audience(name: &str) -> Result<Audience, Refused> {
    Ok(match name {
        "public" => Audience::Public,
        "private" => Audience::Private,
        "local" => Audience::Local,
        _ => return Err(Refused::invalid("その公開の区分はない")),
    })
}

fn policy(name: Option<&str>, refs: Option<Vec<String>>) -> Result<Option<PushPolicy>, Refused> {
    let of = |name: &str| name.starts_with("refs/heads/") || name.starts_with("refs/tags/");
    Ok(Some(match (name, refs) {
        (None, None) => return Ok(None),
        (Some("deny"), None) => PushPolicy::Deny,
        (Some("confirm"), None) => PushPolicy::Confirm,
        (Some("listed"), Some(mut refs)) if !refs.is_empty() => {
            if !refs.iter().all(|name| of(name) && is_ref_name(name)) {
                let say = "ブランチとタグは、`refs/heads/main` のように、名前の全体で書く";
                return Err(Refused::invalid(say));
            }
            refs.sort();
            refs.dedup();
            PushPolicy::Listed(refs)
        }
        (Some("listed"), _) => return Err(Refused::invalid("`listed` には、`push_refs` が要る")),
        (_, Some(_)) => return Err(Refused::invalid("`push_refs` は、`listed` のときだけ書く")),
        _ => return Err(Refused::invalid("そのpushの方針はない")),
    }))
}

/// 公開の区分と、pushの方針を決める。
async fn change(
    screen: Screen,
    Path(repository): Path<String>,
    Body(ask): Body<Ask>,
) -> Result<Json<Done>, Refused> {
    let id = number(&ask.operation, "操作")?;
    let input = json!({ "repository": repository, "audience": ask.audience,
                        "push_policy": ask.push_policy, "push_refs": ask.push_refs,
                        "seen": ask.seen });
    let seen = ask.seen;
    let change = RepositoryChange {
        audience: ask.audience.as_deref().map(audience).transpose()?,
        policy: policy(ask.push_policy.as_deref(), ask.push_refs)?,
        seen: Some((
            seen.audience.as_deref().map(audience).transpose()?,
            policy(seen.push_policy.as_deref(), seen.push_refs)?,
        )),
    };
    let work = move || {
        same_generation(&screen.desk, &ask.generation)?;
        let operation = Operation {
            id,
            name: "repository",
            caller: &screen.caller(),
            input: &input,
        };
        let save = |writer: &mut acz_store::Writer| {
            writer.change_repository(&operation, &repository, &change)
        };
        let done = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        // 許しが終わることもある
        for change in [Change::Repositories, Change::Workspaces, Change::Approvals] {
            screen.desk.changes.tell(change);
        }
        Ok(Json(done.into()))
    };
    blocking(work).await?
}

// ── 凍結 ──

fn unreached(all: &[Unreached]) -> Value {
    let each = all
        .iter()
        .map(|one| json!({ "path": one.path, "why": one.why }));
    each.collect()
}

fn report(report: &FreezeReport) -> Value {
    // `done` が偽なら、間に別の操作があって、やめた
    json!({ "done": report.done, "places": report.places, "more": report.more,
            "unreached": unreached(&report.unreached) })
}

fn known(screen: &Screen, repository: &str) -> Result<(), Refused> {
    let all = screen.desk.read(|reader| reader.repositories())?;
    let found = all.iter().any(|one| one.id == repository);
    let none = || Refused::not_found("そのリポジトリはない");
    found.then_some(()).ok_or_else(none)
}

/// 凍結の前に、保存していない変更と、見つからない場所を調べる。何も変えない。
async fn look(screen: Screen, Path(repository): Path<String>) -> Result<Json<Work>, Refused> {
    let broker = broker(&screen).await?;
    let work = move || {
        known(&screen, &repository)?;
        let of = repository.clone();
        let look = move |_: &Desk, _| {
            let before = broker.before_freeze(&repository)?;
            let places = before.places.iter();
            let places = places.map(|one| json!({ "path": one.path, "unsaved": one.unsaved }));
            let places: Value = places.collect();
            Ok(json!({ "places": places, "gone": unreached(&before.gone) }))
        };
        started(&screen, Kind::Look, &of, look).map(Json)
    };
    blocking(work).await?
}

/// 凍結のOSの設定が、全部に付いているかを見る。何も変えない。
async fn check(screen: Screen, Path(repository): Path<String>) -> Result<Json<Work>, Refused> {
    let broker = broker(&screen).await?;
    let work = move || {
        known(&screen, &repository)?;
        let of = repository.clone();
        let check = move |_: &Desk, _| broker.check_frozen(&repository).map(|done| report(&done));
        started(&screen, Kind::Check, &of, check).map(Json)
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Only {
    operation: String,
}

#[derive(Serialize)]
struct Begun {
    /// 前に受けた操作の送り直し。何も始めていない
    again: bool,
    /// 始めた仕事。送り直しなら、今の様子。サーバーが落ちた後なら `null`
    work: Option<Work>,
}

impl Begun {
    fn again(screen: &Screen, repository: &str) -> Self {
        let turns = |one: &Work| matches!(one.kind, Kind::Freeze | Kind::Thaw);
        let mut all = screen.desk.works.all().into_iter();
        Self {
            again: true,
            work: all.find(|one| turns(one) && one.of == repository),
        }
    }
}

/// 凍結か解除で変わったものを、画面に知らせる。
fn tell(desk: &Desk, threads: &[ThreadId]) {
    for change in [Change::Repositories, Change::Workspaces, Change::Notices] {
        desk.changes.tell(change);
    }
    threads.iter().for_each(|who| desk.changes.thread(*who));
}

/// 頼んだ操作を、凍結と解除の順番に並べる。`press` が偽を返せば、送り直し。
fn pressed<T>(
    screen: &Screen,
    (id, name): (Ulid, &str),
    repository: &str,
    press: impl FnOnce(&Operation<'_>) -> T,
) -> T {
    press(&Operation {
        id,
        name,
        caller: &screen.caller(),
        input: &json!({ "repository": repository }),
    })
}

/// 凍結する。印を保存した時から、pushも、道具の書き込みも、次の応答も断る。動いている応答とCLIが終わってから、
/// OSの設定を付ける。
async fn freeze(
    screen: Screen,
    Path(repository): Path<String>,
    Body(ask): Body<Only>,
) -> Result<Json<Begun>, Refused> {
    let id = number(&ask.operation, "操作")?;
    let broker = broker(&screen).await?;
    let work = move || {
        let _order = screen.desk.works.in_order();
        let mark = |operation: &Operation<'_>| broker.mark_frozen(operation, &repository);
        let marked = pressed(&screen, (id, "freeze"), &repository, mark);
        if let Applied::Again(_) = marked.ok_or_else(Refused::unavailable)?? {
            return Ok(Json(Begun::again(&screen, &repository)));
        }
        let of = repository.clone();
        let rest = move |desk: &Desk, mine| stop_and_ban(desk, &broker, &repository, mine);
        let work = Some(started(&screen, Kind::Freeze, &of, rest)?);
        Ok(Json(Begun { again: false, work }))
    };
    blocking(work).await?
}

/// 会話が終わるのを待ち、OSの設定を付ける。待つのには上限があり、終わらないものがあっても付けて、そのことを示す。
fn stop_and_ban(
    desk: &Desk,
    broker: &Broker<Talks>,
    repository: &str,
    mine: u64,
) -> Result<Value, String> {
    const STOPPED: &str = "サーバーが止まりかけている";
    let read =
        |runner: &acz_runner::Runner| runner.save(|writer| writer.repository_threads(repository));
    let threads = desk.talks.ask(read).and_then(Result::ok).ok_or(STOPPED)?;
    let threads = threads.map_err(|_| "会話を読めない")?;
    tell(desk, &threads);
    desk.works.step(mine, "stopping");
    let end = Instant::now() + desk.halting;
    let ask = |runner: &acz_runner::Runner| runner.halt_frozen(&threads);
    desk.talks.ask(ask).ok_or(STOPPED)?;
    let going = loop {
        // 少しずつ待つ。待つ間も、サーバーを止められるように
        let wait = Duration::from_millis(100);
        let left = desk.talks.ask(|runner| runner.still_going(&threads, wait));
        let left = left.ok_or(STOPPED)?;
        if left.is_empty() || Instant::now() >= end {
            break left;
        }
        // 後から解除された。続きは、その操作が決める
        if !desk.works.is_wanted(mine) {
            return Ok(Value::Null);
        }
    };
    // 持ち主が手を離しても、止められなかったプロセスが残ることがある
    let left = desk
        .talks
        .ask(|runner| runner.save(|writer| writer.processes()));
    let left = left.and_then(Result::ok).ok_or(STOPPED)?;
    let left = left.map_err(|_| "会話を読めない")?.into_iter();
    let left = left.map(|session| session.thread);
    let mut going: Vec<ThreadId> = left
        .filter(|who| threads.contains(who))
        .chain(going)
        .collect();
    going.sort();
    going.dedup();
    desk.works.step(mine, "banning");
    let done = broker.ban_frozen(repository)?;
    tell(desk, &threads);
    let mut shown = report(&done);
    shown["still_running"] = going.into_iter().map(thread).collect();
    Ok(shown)
}

/// 解除する。OSの設定を外してから、印と、会話を止めている理由を消す。
async fn thaw(
    screen: Screen,
    Path(repository): Path<String>,
    Body(ask): Body<Only>,
) -> Result<Json<Begun>, Refused> {
    let id = number(&ask.operation, "操作")?;
    let broker = broker(&screen).await?;
    let work = move || {
        let _order = screen.desk.works.in_order();
        let press = |operation: &Operation<'_>| broker.ask_thaw(operation, &repository);
        let asked = pressed(&screen, (id, "thaw"), &repository, press);
        let Some(thawing) = asked.ok_or_else(Refused::unavailable)?? else {
            return Ok(Json(Begun::again(&screen, &repository)));
        };
        let rest = move |desk: &Desk, _| {
            let (done, threads) = broker.thaw_asked(&thawing)?;
            tell(desk, &threads);
            Ok(report(&done))
        };
        let work = Some(started(&screen, Kind::Thaw, &repository, rest)?);
        Ok(Json(Begun { again: false, work }))
    };
    blocking(work).await?
}
