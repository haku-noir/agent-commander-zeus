//! 今の仕事を取り直す口。`acz now`（5章、8章「場面」）。圧縮の後に渡すものと同じ、Taskと現在地と知識を返す。
//!
//! 返す前に、送ってよいかを確かめ、今のTurnの「渡したもの」に残す。残せなければ、返さない（ACZ-24）。

use std::time::Instant;

use acz_cli::ask::{Claims, Look};
use acz_cli::now::{NOW_PATH, Now, Shown};
use acz_rules::{Materials, ThreadId, TurnNo, Wants, compose};
use acz_store::{Again, AiValue, GivenItem, How, NoteToGive, Reader, TurnError, Ulid};
use axum::Router;
use axum::routing::post;
use serde_json::json;

use super::Desk;
use super::agents::Agent;
use super::handover::{Work, limits, too_large};
use super::http::{Body, Hub, Json, Refused};
use super::sources::{Ask, LIMIT};

pub fn router() -> Router<Hub> {
    Router::new().route(NOW_PATH, post(now))
}

async fn now(agent: Agent, Body(look): Body<Look<Now>>) -> Result<Json<Shown>, Refused> {
    let Look { claims, ask } = look;
    let narrow = ask.untold || is_narrow(&claims);
    let given = agent.open(claims, move |desk, me, provider| {
        work(desk, me, provider, narrow)
    });
    given.await.map(Json)
}

/// この会話のエージェントに返してよい値か。`narrow` は、どのプロバイダにも送れるものだけ。
pub(super) fn may(value: &AiValue, provider: &str, narrow: bool) -> bool {
    value.allows(provider) && (!narrow || value.is_open())
}

/// `before_sending` の返した現在地を、エージェントに返してよいか。
///
/// このプロバイダに渡せるかは、引き継ぎと同じ答えを使う。版の値は、利用者の許しを数えないので、重ねて確かめると、
/// 許したTurnの内容が、その会話の中で読めない（9章）。`narrow` なら、版の値も見る。
pub(super) fn note_may(note: &NoteToGive, narrow: bool) -> bool {
    !narrow || note.value.as_ref().is_some_and(AiValue::is_open)
}

/// どのプロバイダにも送れるものだけを求めている。
pub(super) fn is_narrow(claims: &Claims) -> bool {
    claims.reader.as_deref() == Some("ai")
}

fn work(
    desk: &Desk,
    me: ThreadId,
    provider: &str,
    narrow: bool,
) -> Result<(Shown, Vec<GivenItem>), Refused> {
    let may = |value: &AiValue| may(value, provider, narrow);
    // 値の計算は長いので、ほかの読む口を待たせない
    let found = desk.read_apart(|reader: &Reader| {
        let row = reader.thread_row(me)?;
        let profile = row.and_then(|row| row.profile.parse::<Ulid>().ok());
        let profile = profile.map(|id| reader.profile(id)).transpose()?.flatten();
        // 入力の確かめではないので、どのTurnでもない番号を渡す
        let before = reader.before_sending(me, TurnNo(0), provider, Again::Note, None)?;
        Ok::<_, TurnError>((profile, before, reader.value_now(me)?))
    });
    let (profile, mut before, own) = found?;
    let context = profile.ok_or_else(Refused::unknown_caller)?.content.context;
    if before
        .note
        .as_ref()
        .is_some_and(|note| !note_may(note, narrow))
    {
        (before.note, before.note_withheld) = (None, true);
    }
    let ask = Ask {
        thread: me,
        provider,
        wants: Wants::All,
        session: None,
        until: Instant::now() + LIMIT,
        task: None,
    };
    let both = desk
        .here
        .sources
        .read(&ask, context.knowledge != Some(false));
    let work = Work::of(both, &own, &may);
    let mut from = Materials {
        note: before.note.as_ref().map(|n| (n.note.clone(), n.version)),
        note_withheld: before.note_withheld,
        again: true,
        ..Materials::default()
    };
    work.put(&mut from);
    let made = compose(&from, &limits(&context));
    let made = made.map_err(|over| Refused::blocked(too_large(&over)))?;
    let text = made
        .text
        .trim_end_matches("## 今回の依頼（指示）\n")
        .trim_end();
    let text = match text {
        "" => "今の仕事として書かれているものは、まだない。",
        text => text,
    };
    let mut given = work.given(&made);
    let mut shown = Vec::new();
    let mut version = None;
    if let Some(note) = &before.note {
        let own = format!("acz:thread/{}", Ulid::from_number(me.0));
        shown.extend(note.value.as_ref().map(|value| (own, value.to_string())));
        given.push(note.given(me));
        version = Some(note.version);
    }
    for item in &mut given {
        if item.how == How::Given {
            item.how = How::Opened;
            let value = item.value.enforced.as_ref();
            // 現在地の値は、上で足してある
            if let (Some(own), Some(value)) = (&item.reference, value) {
                shown.push((own.clone(), value.to_string()));
            }
        }
    }
    let data = json!({ "text": text, "note": version });
    Ok((Shown { data, shown }, given))
}
