//! 会話を分岐する口（T16）。利用者が画面から行う。エージェントの口はない。元の会話は、何も変えない。
//! 先に、写さないものを見せる。

use acz_rules::{ThreadId, TurnNo};
use acz_store::{ForkLeft, Operation, SystemSource};
use axum::Router;
use axum::extract::Path;
use axum::routing::get;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::threads::{row, talk};
use super::{Done, number};
use crate::desk::actors::wish;
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/threads/{thread}/fork", get(show).post(fork))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    /// 分岐点の応答。省くと、最後に応答したもの
    at: Option<u64>,
    /// `new`、`none`。書かなければ、WMHにつないでいるときは新しい担当
    actor: Option<String>,
    /// 新しい担当の名前。書かなければ、Profileの名前に番号を付ける
    actor_name: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct At {
    at: Option<u64>,
}

/// 行う前に見るもの
#[derive(Serialize)]
struct Shown {
    /// 分岐点の応答
    at: u64,
    /// 写す応答の数
    turns: u64,
    workspace: String,
    left: ForkLeft,
    products: Vec<&'static str>,
}

async fn show(
    screen: Screen,
    Path(thread): Path<String>,
    Params(At { at }): Params<At>,
) -> Result<Json<Shown>, Refused> {
    let who = talk(&thread)?;
    let work = move || {
        let workspace = row(&screen, who)?.workspace;
        let at = at.map(TurnNo);
        let (at, turns) = screen.desk.save(|writer| writer.preview_fork(who, at))?;
        Ok::<_, Refused>(Json(Shown {
            at: at.0,
            turns,
            workspace,
            left: left(&screen, who)?,
            products: connected(&screen),
        }))
    };
    blocking(work).await?
}

fn left(screen: &Screen, who: ThreadId) -> Result<ForkLeft, Refused> {
    let now = SystemSource.now();
    Ok(screen.desk.read(|reader| reader.fork_left(who, &now))?)
}

fn connected(screen: &Screen) -> Vec<&'static str> {
    let products = ["wmh", "kbp"].into_iter();
    let products = products.filter(|name| screen.desk.is_connected(name));
    products.collect()
}

#[derive(Serialize)]
struct Forked {
    #[serde(flatten)]
    done: Done,
    /// 新しい会話
    thread: String,
    /// 元と同じ作業場所。作業フォルダは分かれない
    workspace: String,
    /// 分岐先に写さなかった、元の会話のもの
    left: ForkLeft,
    /// つないでいる製品。元の会話がそこに書いたものは、分かれない
    products: Vec<&'static str>,
}

async fn fork(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Ask>,
) -> Result<Json<Forked>, Refused> {
    let (who, id) = (talk(&thread)?, number(&ask.operation, "操作")?);
    let wish = wish(ask.actor.as_deref(), ask.actor_name.as_deref())?;
    let caller = screen.caller();
    let work = move || {
        let input = json!({ "thread": thread, "at": ask.at,
                            "actor": ask.actor, "actor_name": ask.actor_name });
        let operation = Operation {
            id,
            name: "fork",
            caller: &caller,
            input: &input,
        };
        let at = ask.at.map(TurnNo);
        let choosing = super::products::choosing(&screen.desk, wish);
        let done: Done = screen
            .desk
            .save(|writer| writer.fork_with(&operation, who, at, &choosing))?
            .into();
        let made = done.items.first().and_then(|item| {
            let id = item.reference.strip_prefix("acz:thread/")?;
            talk(id).ok().map(|who| (who, id.to_owned()))
        });
        let (new, thread) = made.ok_or_else(Refused::internal)?;
        screen.desk.chosen(new);
        let workspace = row(&screen, new)?.workspace;
        Ok::<_, Refused>(Json(Forked {
            done,
            thread,
            workspace,
            left: left(&screen, who)?,
            products: connected(&screen),
        }))
    };
    blocking(work).await?
}
