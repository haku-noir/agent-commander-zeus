//! 会話から利用者に尋ねる、知らせる口（5章）。`acz ask`、`acz notify`。
//!
//! 答えを受ける画面の口は、許可の横にある（`screens/permits.rs`）。

use acz_cli::ask::Told;
use acz_cli::asks::{ASK_PATH, NOTIFY_PATH, Notify, Question};
use acz_rules::ThreadId;
use acz_store::{Reader, TurnError};
use axum::Router;
use axum::routing::post;

use super::agents::{Agent, Asked, Done};
use super::changes::Change;
use super::http::{Body, Hub, Json, Refused};
use super::letters::{notice, written};

/// 尋ねる文の上限（バイト）
const QUESTION: usize = 4 * 1024;
/// 選べる答えの数と、一つの長さ
const CHOICES: usize = 8;
const CHOICE: usize = 200;
/// 知らせる文の上限（バイト）
const NOTICE: usize = 2 * 1024;

pub fn router() -> Router<Hub> {
    Router::new()
        .route(ASK_PATH, post(ask))
        .route(NOTIFY_PATH, post(notify))
}

/// 次の入力に、ACZから添える文。前の応答が途中で終わっていれば、取り下げた問いを伝える。
pub(super) fn added(reader: &Reader, who: ThreadId) -> Result<Option<String>, TurnError> {
    let cut = reader.cut_turn(who)?;
    let dropped = cut.map(|cut| reader.dropped_questions(who, cut.number));
    let dropped = dropped.transpose()?.unwrap_or_default();
    Ok((dropped > 0).then(|| {
        notice(&format!(
            "途中で終わった応答で `acz ask` で尋ねたことは、{dropped}件とも取り下げた。答えは来ない。\
             必要なら、もう一度尋ねる。"
        ))
    }))
}

fn short(body: &str, most: usize) -> Result<(), Refused> {
    written(body)?;
    match body.len() <= most {
        true => Ok(()),
        false => Err(Refused::invalid(format!("文は、{most}バイトまで"))),
    }
}

fn choices(all: &[String]) -> Result<(), Refused> {
    let one = |choice: &String| {
        let long = choice.chars().count() > CHOICE;
        !choice.trim().is_empty() && !long && !choice.chars().any(char::is_control)
    };
    let twice = all
        .iter()
        .enumerate()
        .any(|(at, one)| all[..at].contains(one));
    match all.len() <= CHOICES && all.iter().all(one) && !twice {
        true => Ok(()),
        false => Err(Refused::invalid(format!(
            "選べる答えは、{CHOICES}個まで。それぞれ、改行のない{CHOICE}文字までで、同じものは書かない"
        ))),
    }
}

fn plain(done: Done) -> Told {
    Told {
        items: done.items,
        again: done.again,
        warnings: vec![],
        seen: None,
    }
}

async fn ask(agent: Agent, Body(asked): Body<Asked<Question>>) -> Result<Json<Told>, Refused> {
    let done = agent.change("ask", asked, |acting, ask| {
        short(&ask.body, QUESTION)?;
        choices(&ask.choices)?;
        let save = acting.apply(|writer, operation| {
            writer.ask_question(operation, acting.me(), &ask.body, &ask.choices)
        });
        let done = save?;
        acting.tell(Change::Approvals);
        Ok(plain(done))
    });
    done.await.map(Json)
}

async fn notify(agent: Agent, Body(asked): Body<Asked<Notify>>) -> Result<Json<Told>, Refused> {
    let done = agent.change("notify", asked, |acting, ask| {
        short(&ask.body, NOTICE)?;
        let done = acting
            .apply(|writer, operation| writer.notify_user(operation, acting.me(), &ask.body))?;
        acting.tell(Change::Notices);
        Ok(plain(done))
    });
    done.await.map(Json)
}
