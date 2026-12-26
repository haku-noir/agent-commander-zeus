//! 会話から、ほかの会話を起動する、止める、様子を見る口（5章）。`acz thread start`、`stop`、`status`。
//!
//! 権限は、ここでは確かめない（`agents.rs`）。

use acz_cli::ask::{Look, Told};
use acz_cli::threads::{START_PATH, STATUS_PATH, STOP_PATH, Shown, Start, Status, Stop};
use acz_rules::{Provider, Reader as For, ThreadId};
use acz_store::{NewThread, Reading, StatusRow, Ulid};
use axum::Router;
use axum::routing::post;
use serde_json::{Value, json};

use super::agents::{Agent, Asked, Done};
use super::changes::thread;
use super::http::{Body, Hub, Json, Refused};
use super::letters::{held_words, number, written};
use super::screens::{provider, short, title_of};

/// 一覧に一度に返す数。
const MOST: u64 = 200;

pub fn router() -> Router<Hub> {
    Router::new()
        .route(START_PATH, post(start))
        .route(STOP_PATH, post(stop))
        .route(STATUS_PATH, post(status))
}

fn plain(done: Done) -> Told {
    Told {
        items: done.items,
        again: done.again,
        warnings: vec![],
        seen: None,
        place: None,
    }
}

fn talk(text: &str) -> Result<ThreadId, Refused> {
    Ok(ThreadId(number(text, "会話")?.number()))
}

async fn start(agent: Agent, Body(asked): Body<Asked<Start>>) -> Result<Json<Told>, Refused> {
    let done = agent.change("start", asked, |acting, ask| {
        written(&ask.body)?;
        let workspace = ask.workspace.as_deref();
        let workspace = workspace.map(|one| number(one, "作業場所")).transpose()?;
        let workspace = match workspace {
            Some(workspace) => workspace,
            None => acting.workspace()?,
        };
        let title = short(ask.title.as_deref(), "題")?.or_else(|| title_of(&ask.body));
        let new = NewThread {
            title,
            workspace,
            profile: None,
            provider: ask.provider.map(provider).transpose()?,
            model: None,
            effort: None,
        };
        acting
            .start(&new, ask.profile.trim(), ask.confirm, &ask.body)
            .map(plain)
    });
    done.await.map(Json)
}

async fn stop(agent: Agent, Body(asked): Body<Asked<Stop>>) -> Result<Json<Told>, Refused> {
    let done = agent.change("stop", asked, |acting, ask| {
        acting.stop(talk(&ask.thread)?).map(plain)
    });
    done.await.map(Json)
}

/// ほかの会話の様子。今のプロバイダに送れるものだけを返す（ACZ-23）。
async fn status(agent: Agent, Body(look): Body<Look<Status>>) -> Result<Json<Shown>, Refused> {
    let Look { claims, ask } = look;
    if !(1..=MOST).contains(&ask.limit) {
        return Err(Refused::invalid(format!("`limit` は、1から{MOST}まで")));
    }
    let one = ask.thread.as_deref().map(talk).transpose()?;
    let after = ask.after.as_deref().map(talk).transpose()?;
    let ulid = |who: ThreadId| Ulid::from_number(who.0);
    let narrow = claims.reader.as_deref() == Some("ai");
    let shown = agent.read(claims, move |reader, me, provider| {
        let reading = Reading {
            reader: match provider.filter(|_| !narrow) {
                Some(provider) => For::Ai(Provider(provider)),
                None => For::AnyAi,
            },
            untold: ask.untold,
        };
        if let Some(one) = one {
            let row = reader.status(me, ulid(one), &reading)?;
            return Ok(Shown {
                data: json!({ "items": [item(&row, me)], "restricted": [] }),
                withheld: Some(0),
                limited: 0,
                next: None,
                shown: vec![value(&row)],
            });
        }
        let limit = usize::try_from(ask.limit).unwrap_or(usize::MAX);
        let found = reader.statuses(me, limit, after.map(ulid), &reading)?;
        let items: Vec<Value> = found.rows.iter().map(|row| item(row, me)).collect();
        let restricted = found.restricted.iter().map(|id| reference(id));
        let restricted: Vec<String> = restricted.collect();
        Ok(Shown {
            data: json!({ "items": items, "restricted": restricted }),
            withheld: Some(found.withheld),
            limited: found.limited,
            next: found.next.as_deref().map(reference),
            shown: found.rows.iter().map(value).collect(),
        })
    });
    shown.await.map(Json)
}

fn reference(id: &str) -> String {
    format!("acz:thread/{id}")
}

fn value(row: &StatusRow) -> (String, String) {
    (reference(&row.id), row.ai.to_string())
}

fn item(row: &StatusRow, me: ThreadId) -> Value {
    let held = held_words(&row.holds, row.unknown, &thread(me));
    let now = match (row.answering, &held, row.waiting) {
        (true, _, _) => "answering",
        (false, Some(_), _) => "held",
        (false, None, true) => "waiting",
        (false, None, false) => "idle",
    };
    json!({
        "ref": reference(&row.id), "title": row.title, "provider": row.provider,
        "workspace": row.workspace, "relations": row.relations,
        "state": if row.archived { "archived" } else { "active" },
        "now": now, "held": held, "updated_at": row.at,
    })
}
