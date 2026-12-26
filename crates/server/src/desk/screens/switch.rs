//! 会話のプロバイダを替える口（9章「プロバイダを替えるとき」）。確かめてから、選んで替える。
//!
//! 最初の入力を送った会話のプロバイダは、この口でだけ替えられる。

use acz_rules::ThreadId;
use acz_store::{ChangeError, Operation, SwitchChoice, SwitchView};
use axum::Router;
use axum::extract::Path;
use axum::routing::get;
use serde::Deserialize;
use serde_json::json;

use super::{Done, number, provider};
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    let path = "/api/v1/threads/{thread}/switch";
    Router::new().route(path, get(check).post(switch))
}

fn talk(text: &str) -> Result<ThreadId, Refused> {
    number(text, "会話").map(|id| ThreadId(id.number()))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct To {
    provider: String,
}

/// 替えられるかを確かめる。何も変えない
async fn check(
    screen: Screen,
    Path(thread): Path<String>,
    Params(to): Params<To>,
) -> Result<Json<SwitchView>, Refused> {
    let (who, to) = (talk(&thread)?, provider(to.provider)?);
    let work = move || {
        let found = screen.desk.read(|reader| reader.switch_check(who, &to))?;
        let found = found.ok_or_else(|| Refused::not_found("その会話はない"))?;
        Ok(Json(found.view))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    provider: String,
    /// 確かめた結果の印
    check: String,
    /// `go`、`cut`（送れるところまでで続ける）、`stay`（やめる）
    answer: String,
}

async fn switch(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Ask>,
) -> Result<Json<Done>, Refused> {
    let (who, id) = (talk(&thread)?, number(&ask.operation, "操作")?);
    let to = provider(ask.provider)?;
    let choice = match ask.answer.as_str() {
        "go" => SwitchChoice::Go,
        "cut" => SwitchChoice::Cut,
        "stay" => SwitchChoice::Stay,
        _ => return Err(Refused::invalid("`answer` は、go、cut、stay のどれか")),
    };
    let input =
        json!({ "thread": thread, "provider": to, "check": ask.check, "answer": ask.answer });
    let caller = screen.caller();
    let work = move || {
        // 計算は、保存の外で行う。会話がなくなっていても、送り直しには前の結果を返すので、ここでは断らない
        let found = match choice {
            SwitchChoice::Stay => None,
            _ => screen.desk.read(|reader| reader.switch_check(who, &to))?,
        };
        let check = ask.check.clone();
        let save = move |writer: &mut acz_store::Writer| {
            let operation = Operation {
                id,
                name: "switch",
                caller: &caller,
                input: &input,
            };
            let done = writer.switch_provider(&operation, who, choice, &check, found.as_ref());
            let close =
                choice != SwitchChoice::Stay && matches!(done, Ok(acz_store::Applied::First(_)));
            (done, close)
        };
        let done =
            settled::<_, ChangeError, _>(screen.desk.talks.ask(|runner| runner.switch(who, save)))?;
        screen.desk.changes.thread(who);
        Ok::<_, Refused>(Json(Done::from(done)))
    };
    blocking(work).await?
}
