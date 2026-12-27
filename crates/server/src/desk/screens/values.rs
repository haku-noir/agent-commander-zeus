//! 会話を、どのプロバイダに送ってよいかの口。緩められるのは、ここだけ（12章「人だけの操作を行う場所」）。

use acz_rules::ThreadId;
use acz_store::{AiValue, Operation, ThreadValue, Writer};
use axum::Router;
use axum::extract::Path;
use axum::routing::get;
use serde::Deserialize;
use serde_json::json;

use super::{Done, number};
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/threads/{thread}/value", get(show).put(set))
}

async fn show(screen: Screen, Path(thread): Path<String>) -> Result<Json<ThreadValue>, Refused> {
    let who = ThreadId(number(&thread, "会話")?.number());
    let work = move || {
        let found = screen.desk.read_apart(|reader| reader.thread_value(who))?;
        let found = found.ok_or_else(|| Refused::not_found("その会話はない"))?;
        Ok(Json(found))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    ai: AiValue,
    /// 画面が見ていた、利用者の値。今の値と違えば `conflict`
    seen: AiValue,
}

async fn set(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Ask>,
) -> Result<Json<Done>, Refused> {
    let who = ThreadId(number(&thread, "会話")?.number());
    let id = number(&ask.operation, "操作")?;
    let caller = screen.caller();
    let work = move || {
        let input =
            json!({ "thread": thread, "ai": ask.ai.to_string(), "seen": ask.seen.to_string() });
        let operation = Operation {
            id,
            name: "value",
            caller: &caller,
            input: &input,
        };
        let set = |writer: &mut Writer| {
            writer.set_thread_value(&operation, who, &ask.ai, Some(&ask.seen))
        };
        let done = settled(screen.desk.talks.ask(|runner| runner.save(set)))?;
        screen.desk.changes.thread(who);
        Ok(Json(done.into()))
    };
    blocking(work).await?
}
