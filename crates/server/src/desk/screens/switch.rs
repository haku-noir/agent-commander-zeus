//! 会話のプロバイダを替える口（9章「プロバイダを替えるとき」）。確かめてから、選んで替える。
//!
//! 最初の入力を送った会話のプロバイダは、この口でだけ替えられる。

use std::time::{Duration, Instant};

use acz_rules::ThreadId;
use acz_store::{ChangeError, Operation, SwitchChoice, SwitchView, Switching, TurnError};
use axum::Router;
use axum::extract::Path;
use axum::routing::get;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Done, number, provider};
use crate::desk::Desk;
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
    /// 利用者が見て渡してよいと選んだTurnの番号。`,` で区切る
    allow: Option<String>,
    /// 製品を呼ばず、覚えている値で答える。会話を開くたびの表示に使う
    #[serde(default)]
    remembered: bool,
}

/// 覚えている値で答えたときの、ほかの製品の元の古さ
#[derive(Serialize)]
struct Remembered {
    /// 元の数
    count: usize,
    /// いちばん古い確かめの時刻。覚えていなければ `None`
    oldest: Option<String>,
}

#[derive(Serialize)]
struct Checked {
    #[serde(flatten)]
    view: SwitchView,
    #[serde(skip_serializing_if = "Option::is_none")]
    remembered: Option<Remembered>,
}

/// 一度に選べるTurnの数
const ALLOW: usize = 10_000;

fn allowed(text: Option<&str>) -> Result<Vec<u64>, Refused> {
    let wrong = || Refused::invalid("`allow` は、Turnの番号を `,` で区切る");
    let Some(text) = text.filter(|text| !text.is_empty()) else {
        return Ok(vec![]);
    };
    let turns: Vec<u64> = text
        .split(',')
        .map(|one| one.parse().map_err(|_| wrong()))
        .collect::<Result<_, _>>()?;
    match turns.len() <= ALLOW {
        true => Ok(turns),
        false => Err(wrong()),
    }
}

/// 元の値を開き直すのを待つ上限。
const WAIT: Duration = Duration::from_millis(9500);

/// 元の値を開き直してから、替えられるかを確かめる。会話は変えない。元が厳しくなっていれば、その値だけを保存する
fn look(desk: &Desk, who: ThreadId, to: &str, allow: &[u64]) -> Result<Option<Switching>, Refused> {
    let until = Instant::now() + WAIT;
    let reopened = desk.reopener.reopen(&desk.here.data, who, until)?;
    Ok(desk.read_apart(|reader| reader.switch_check(who, to, allow, reopened.unconfirmed))?)
}

/// どの製品にも尋ねずに確かめる。値が古いことがあるので、替えるときは [`look`] で開き直す
fn recall(
    desk: &Desk,
    who: ThreadId,
    to: &str,
    allow: &[u64],
) -> Result<Option<(Switching, Remembered)>, Refused> {
    let found = desk.read_apart(|reader| {
        desk.reopener.follow_places(reader)?;
        let all = reader.origins(who)?;
        let remembered = Remembered {
            count: all.len(),
            oldest: all.into_iter().filter_map(|one| one.checked_at).min(),
        };
        let found = reader.switch_check(who, to, allow, vec![])?;
        Ok::<_, TurnError>(found.map(|found| (found, remembered)))
    })?;
    Ok(found)
}

/// 替えられるかを確かめる
async fn check(
    screen: Screen,
    Path(thread): Path<String>,
    Params(to): Params<To>,
) -> Result<Json<Checked>, Refused> {
    let allow = allowed(to.allow.as_deref())?;
    let as_kept = to.remembered;
    let (who, to) = (talk(&thread)?, provider(to.provider)?);
    let work = move || {
        let found = match as_kept {
            true => recall(&screen.desk, who, &to, &allow)?
                .map(|(found, remembered)| (found, Some(remembered))),
            false => look(&screen.desk, who, &to, &allow)?.map(|found| (found, None)),
        };
        let (found, remembered) = found.ok_or_else(|| Refused::not_found("その会話はない"))?;
        Ok(Json(Checked {
            view: found.view,
            remembered,
        }))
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
    /// 確かめたときと同じ、許すTurnの番号
    #[serde(default)]
    allow: Vec<u64>,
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
    let allow = ask.allow;
    if allow.len() > ALLOW {
        return Err(Refused::invalid("`allow` が多すぎる"));
    }
    let input = json!({ "thread": thread, "provider": to, "check": ask.check,
                        "answer": ask.answer, "allow": allow });
    let caller = screen.caller();
    let work = move || {
        // 計算は、保存の外で行う。会話がなくなっていても、送り直しには前の結果を返すので、ここでは断らない
        let found = match choice {
            SwitchChoice::Stay => None,
            // 見せた後に、厳しくなっているかもしれない
            _ => look(&screen.desk, who, &to, &allow)?,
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
