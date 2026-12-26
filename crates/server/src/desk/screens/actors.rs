//! 担当の口（7章）。空いた担当を見る、担当なしの会話に付ける。WMHにつないでいなければ、どれも断る。
//!
//! 「担当なしで始める」は、止めている理由（`actor_pending`）を外す口で決める。

use acz_rules::ThreadId;
use acz_store::{ActorRow, Operation, Reader, Ulid};
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Done, number};
use crate::desk::Desk;
use crate::desk::actors::wish;
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/actors", get(free))
        .route("/api/v1/threads/{thread}/actor", post(attach))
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
        let read = |reader: &Reader| {
            Ok(Free {
                actors: reader.free_actors()?,
                name: reader.next_actor_name(profile)?,
            })
        };
        Ok(Json(screen.desk.read(read)?))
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
        let choosing = screen.desk.choosing(wish);
        let done = screen
            .desk
            .save(|writer| writer.attach_actor(&operation, who, &choosing))?;
        screen.desk.chosen(who);
        Ok(Json(done.into()))
    };
    blocking(work).await?
}
