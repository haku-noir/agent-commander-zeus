//! 担当を移した後、前の会話に残った利用者の入力を、続きの会話へ送る口（7章）。

use acz_rules::{InputId, ThreadId};
use acz_store::{Operation, Ulid, Writer};
use axum::Router;
use axum::extract::Path;
use axum::routing::post;
use serde::Deserialize;
use serde_json::json;

use super::threads::talk;
use super::{Done, number};
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/threads/{thread}/carry", post(carry))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    /// 前の会話に残る入力のうち、送るもの
    inputs: Vec<String>,
}

async fn carry(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Ask>,
) -> Result<Json<Done>, Refused> {
    let (who, id) = (talk(&thread)?, number(&ask.operation, "操作")?);
    let inputs = ask.inputs.iter();
    let inputs = inputs.map(|one| number(one, "入力").map(|id| InputId(id.number())));
    let inputs = inputs.collect::<Result<Vec<_>, _>>()?;
    let caller = screen.caller();
    let work = move || {
        let input = json!({ "thread": thread, "inputs": ask.inputs });
        let operation = Operation {
            id,
            name: "carry",
            caller: &caller,
            input: &input,
        };
        let save = |writer: &mut Writer| writer.carry(&operation, who, &inputs);
        let done = Done::from(settled(screen.desk.talks.ask(|runner| runner.save(save)))?);
        // 送った先は、続きをたどった今の会話
        let to = done.items.first();
        let to = to.and_then(|item| item.reference.strip_prefix("acz:thread/"));
        if let Some(to) = to.and_then(|id| id.parse::<Ulid>().ok()) {
            screen.desk.changes.thread(ThreadId(to.number()));
        }
        screen.desk.changes.thread(who);
        Ok::<_, Refused>(Json(done))
    };
    blocking(work).await?
}
