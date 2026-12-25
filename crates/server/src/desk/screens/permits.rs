//! 許可の一覧と、答え。pushの確認は、見せるだけ。答えるのは `pushes`。

use acz_rules::ThreadId;
use acz_runner::{Answered, Runner};
use acz_store::{ApprovalRow, Replied, Writer};
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use super::{limit, number};
use crate::desk::changes::Change;
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/approvals", get(list))
        .route("/api/v1/approvals/{approval}", get(one))
        .route("/api/v1/approvals/{approval}/answer", post(answer))
        .route("/api/v1/approvals/{approval}/reply", post(reply))
        .route("/api/v1/approvals/{approval}/dismiss", post(dismiss))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    /// 答えを待っているものだけ。
    #[serde(default)]
    waiting: bool,
    limit: Option<usize>,
}

#[derive(Serialize)]
struct All {
    approvals: Vec<ApprovalRow>,
}

/// 新しい順。
async fn list(screen: Screen, Params(which): Params<Which>) -> Result<Json<All>, Refused> {
    let limit = limit(which.limit)?;
    let read = move || {
        screen
            .desk
            .read(|reader| reader.approvals(which.waiting, limit))
    };
    let approvals = blocking(read).await??;
    Ok(Json(All { approvals }))
}

pub(super) fn find(screen: &Screen, approval: &str) -> Result<ApprovalRow, Refused> {
    let id = number(approval, "許可")?;
    let found = screen.desk.read(|reader| reader.approval(id))?;
    found.ok_or_else(|| Refused::not_found("その許可はない"))
}

async fn one(screen: Screen, Path(approval): Path<String>) -> Result<Json<ApprovalRow>, Refused> {
    blocking(move || find(&screen, &approval)).await?.map(Json)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reply {
    allow: bool,
    /// エージェントに伝える言葉。
    text: Option<String>,
}

#[derive(Serialize)]
pub(super) struct Told {
    approval: ApprovalRow,
    /// もう同じ答えになっていた。何も変えていない
    again: bool,
}

impl Told {
    pub fn new(approval: ApprovalRow, again: bool) -> Self {
        Self { approval, again }
    }
}

/// 答える。許可は一度だけ決まるので、操作IDの代わりに、許可の番号で送り直せる。
async fn answer(
    screen: Screen,
    Path(approval): Path<String>,
    Body(reply): Body<Reply>,
) -> Result<Json<Told>, Refused> {
    let work = move || {
        let asked = find(&screen, &approval)?;
        if asked.push.is_some() {
            return Err(Refused::blocked("pushの確認には、この口では答えられない"));
        }
        if asked.kind == "ask" {
            return Err(Refused::blocked("問いには、この口では答えられない"));
        }
        let text = reply.text.filter(|text| !text.trim().is_empty());
        let (who, id) = (number(&asked.thread, "会話")?, number(&asked.id, "許可")?);
        let answer =
            |runner: &Runner| runner.answer(ThreadId(who.number()), id, reply.allow, text.clone());
        let answered = screen.desk.talks.ask(answer);
        let answered = answered.and_then(Result::ok);
        let again = match answered.ok_or_else(Refused::unavailable)? {
            Answered::Saved(_) => false,
            Answered::NotWaiting => true,
        };
        let approval = find(&screen, &approval)?;
        let same = approval.state == if reply.allow { "allowed" } else { "denied" };
        if again && !(same && approval.answer == text) {
            return Err(Refused::blocked("この許可は、もう答えを待っていない"));
        }
        Ok(Json(Told { approval, again }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Words {
    text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

/// `acz ask` の問いに答える。答えは、利用者の発言として、尋ねた会話の次の入力になる。
async fn reply(
    screen: Screen,
    Path(approval): Path<String>,
    Body(words): Body<Words>,
) -> Result<Json<Told>, Refused> {
    if words.text.trim().is_empty() {
        return Err(Refused::invalid("答えが空"));
    }
    settle_question(screen, approval, Some(words.text)).await
}

/// 答えずに閉じる。会話には、何も届けない。
async fn dismiss(
    screen: Screen,
    Path(approval): Path<String>,
    Body(Nothing {}): Body<Nothing>,
) -> Result<Json<Told>, Refused> {
    settle_question(screen, approval, None).await
}

async fn settle_question(
    screen: Screen,
    approval: String,
    text: Option<String>,
) -> Result<Json<Told>, Refused> {
    let work = move || {
        let asked = find(&screen, &approval)?;
        if asked.kind != "ask" {
            return Err(Refused::blocked("問いではない"));
        }
        let (who, id) = (number(&asked.thread, "会話")?, number(&asked.id, "許可")?);
        let save = |writer: &mut Writer| writer.reply_question(id, text.as_deref());
        let replied = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        let again = match replied {
            Replied::Saved => false,
            Replied::Again => true,
            Replied::Gone => {
                return Err(Refused::blocked("この問いは、もう答えを待っていない"));
            }
        };
        screen.desk.changes.thread(ThreadId(who.number()));
        screen.desk.changes.tell(Change::Approvals);
        let approval = find(&screen, &approval)?;
        Ok(Json(Told { approval, again }))
    };
    blocking(work).await?
}
