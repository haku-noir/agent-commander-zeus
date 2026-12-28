//! 担当の口（7章）。空いた担当を見る、担当なしの会話に付ける、担当を続ける、替える。WMHにつないでいなければ、どれも断る。
//!
//! 「担当なしで始める」は、止めている理由（`actor_pending`）を外す口で決める。

use acz_rules::{Chooser, ThreadId};
use acz_store::{ActorRow, Operation, Reader, Role, Succeeding, Ulid};
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::products::{choosing, name_actors, revived};
use super::{Done, number, provider, short};
use crate::desk::Desk;
use crate::desk::actors::wish;
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/actors", get(free))
        .route("/api/v1/threads/{thread}/actor", post(attach))
        .route("/api/v1/threads/{thread}/continue", post(keep))
        .route("/api/v1/threads/{thread}/replace", post(replace))
}

/// 会話の担当の欄。WMHにつないでいるときだけ返す。
#[derive(Serialize)]
pub(super) struct Seat {
    /// 今の担当。担当なしなら `null`
    actor: Option<ActorRow>,
    /// 登録の様子。待っていなければ `null`
    registering: Option<Registering>,
}

#[derive(Serialize)]
struct Registering {
    #[serde(flatten)]
    row: acz_store::RegisteringRow,
    /// 最後に呼んだときに、答えが分からなかったわけ
    trouble: Option<String>,
}

/// `threads` の、担当の欄。つないでいなければ、どれも `None`
pub(super) fn seats(desk: &Desk, threads: &[(String, bool)]) -> Vec<Option<Seat>> {
    if !desk.is_connected("wmh") {
        return threads.iter().map(|_| None).collect();
    }
    let read = |reader: &Reader| {
        let mut seated = reader.seated_actors()?;
        let seats = threads.iter().map(|(thread, pending)| {
            let who = thread.parse::<Ulid>().ok();
            let who = who.filter(|_| *pending).map(|id| ThreadId(id.number()));
            let row = who.map(|who| reader.registering(who)).transpose()?;
            Ok(Seat {
                actor: seated.remove(thread),
                registering: row.flatten().map(|row| Registering {
                    trouble: desk.actors.trouble(row.op),
                    row,
                }),
            })
        });
        seats.collect::<Result<Vec<_>, acz_store::TurnError>>()
    };
    // 読めなければ、担当なしとは言わず、欄を返さない
    match desk.read(read) {
        Ok(seats) => seats.into_iter().map(Some).collect(),
        Err(_) => threads.iter().map(|_| None).collect(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    /// 名前の初めの値を決める。書かなければ、会話を作るときに使うもの。
    profile: Option<String>,
}

#[derive(Serialize)]
struct Free {
    /// 今は使われていない担当。最後に使ったものが先
    actors: Vec<ActorRow>,
    /// 新しい担当に付ける、初めの名前
    name: Option<String>,
}

async fn free(screen: Screen, Params(which): Params<Which>) -> Result<Json<Free>, Refused> {
    let profile = which.profile.as_deref().map(|id| number(id, "Profile"));
    let profile = profile.transpose()?;
    let work = move || {
        if !screen.desk.is_connected("wmh") {
            return Err(Refused::from(acz_store::ActorRefusal::NotConnected));
        }
        let revived = revived(&screen.desk);
        let read = |reader: &Reader| {
            Ok(Free {
                actors: reader.free_actors_with(&revived)?,
                name: reader.next_actor_name(profile)?,
            })
        };
        let mut found = screen.desk.read(read)?;
        name_actors(&screen.desk, &mut found.actors);
        Ok(Json(found))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Attach {
    operation: String,
    /// `new` か、`wmh:actor/<ID>`。書かなければ、新しい担当。
    actor: Option<String>,
    /// 新しい担当の名前。
    actor_name: Option<String>,
}

/// 担当なしの会話に、後から付ける。登録を断られた会話で、選び直すときにも使う。
async fn attach(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Attach>,
) -> Result<Json<Done>, Refused> {
    let who = ThreadId(number(&thread, "会話")?.number());
    let id = number(&ask.operation, "操作")?;
    let wish = wish(ask.actor.as_deref(), ask.actor_name.as_deref())?;
    let work = move || {
        let caller = screen.caller();
        let operation = Operation {
            id,
            name: "actor",
            caller: &caller,
            input: &json!({ "thread": thread, "actor": ask.actor, "actor_name": ask.actor_name }),
        };
        let choosing = choosing(&screen.desk, wish);
        let done = screen
            .desk
            .save(|writer| writer.attach_actor(&operation, who, &choosing))?;
        screen.desk.chosen(who);
        Ok(Json(done.into()))
    };
    blocking(work).await?
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Next {
    #[serde(skip_serializing)]
    operation: String,
    /// 替えるときの、新しい会話の担当。`new` か、`wmh:actor/<ID>`。書かなければ、新しい担当。
    actor: Option<String>,
    actor_name: Option<String>,
    title: Option<String>,
    /// 書かなければ、どれも、前の会話と同じ。
    workspace: Option<String>,
    profile: Option<String>,
    provider: Option<String>,
    model: Option<String>,
    effort: Option<String>,
    /// 失われるものと残るもの（断る答えの `detail`）を、承知した。
    #[serde(default)]
    accept: bool,
}

#[derive(Serialize)]
struct Followed {
    #[serde(flatten)]
    done: Done,
    /// 前の会話に残した、まだ送っていない利用者の入力の数
    inputs_left: u64,
}

async fn keep(
    screen: Screen,
    Path(thread): Path<String>,
    Body(next): Body<Next>,
) -> Result<Json<Followed>, Refused> {
    if next.actor.is_some() || next.actor_name.is_some() {
        let say = "続けるときは、担当を選べない。前の会話の担当が続ける";
        return Err(Refused::invalid(say));
    }
    follow(screen, thread, next, true).await
}

async fn replace(
    screen: Screen,
    Path(thread): Path<String>,
    Body(next): Body<Next>,
) -> Result<Json<Followed>, Refused> {
    follow(screen, thread, next, false).await
}

/// 前の会話を止め、CLIが終わるのを待って、新しい会話へ移す。長ければ25秒ほど返らない。
async fn follow(
    screen: Screen,
    thread: String,
    next: Next,
    keep: bool,
) -> Result<Json<Followed>, Refused> {
    let from = ThreadId(number(&thread, "会話")?.number());
    let id = number(&next.operation, "操作")?;
    let wish = wish(next.actor.as_deref(), next.actor_name.as_deref())?;
    let one = |text: &Option<String>, what| {
        let id = text.as_deref().map(|id| number(id, what));
        id.transpose()
    };
    let mut ask = Succeeding {
        from,
        keep,
        by: Chooser::User,
        choosing: Default::default(),
        title: short(next.title.as_deref(), "題")?,
        workspace: one(&next.workspace, "作業場所")?,
        profile: one(&next.profile, "Profile")?.map(Role::Id),
        provider: next.provider.clone().map(provider).transpose()?,
        model: short(next.model.as_deref(), "モデル")?,
        effort: short(next.effort.as_deref(), "努力度")?,
        request: None,
    };
    let accept = next.accept;
    // 承知したかは、操作の中身ではない。断られた後に、同じ操作IDで付けられる
    let mut input = serde_json::to_value(&next).map_err(|_| Refused::internal())?;
    input["thread"] = json!(thread);
    if let Some(all) = input.as_object_mut() {
        all.remove("accept");
    }
    let work = move || {
        let caller = screen.caller();
        let operation = Operation {
            id,
            name: if keep { "continue" } else { "replace" },
            caller: &caller,
            input: &input,
        };
        // 製品に尋ねることがあるので、ここで決める
        ask.choosing = choosing(&screen.desk, wish);
        let done = screen.desk.succeed(&operation, &ask, accept)?;
        Ok(Json(Followed {
            done: done.done,
            inputs_left: done.inputs,
        }))
    };
    blocking(work).await?
}
