//! 会話から、ほかの会話を起動する、止める、様子を見る口（5章）。`acz thread start`、`stop`、`status`。
//!
//! 権限は、ここでは確かめない（`agents.rs`）。

use acz_cli::ask::{Look, Told, Warning};
use acz_cli::threads::{
    START_PATH, STATUS_PATH, STOP_PATH, Shown, Start, Status, Stop, WITHOUT_PATH, Without,
};
use acz_rules::{Chooser, Provider, Reader as For, ThreadId};
use acz_store::{
    Choosing, NewThread, Reader, Reading, RegisteringRow, Role, StatusRow, Succeeding, Ulid,
};
use axum::Router;
use axum::routing::post;
use serde_json::{Value, json};

use super::actors::wish;
use super::agents::{Acting, Agent, Asked, Done};
use super::changes::thread;
use super::http::{Body, Hub, Json, Refused};
use super::letters::{held_words, number, written};
use super::screens::{provider, short, title_of};
use super::succeed::left_words;

/// 一覧に一度に返す数。
const MOST: u64 = 200;

pub fn router() -> Router<Hub> {
    Router::new()
        .route(START_PATH, post(start))
        .route(WITHOUT_PATH, post(without))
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
        if ask.continues.is_some() || ask.replaces.is_some() {
            return take_over(acting, &ask);
        }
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
        let actor = wish(ask.actor.as_deref(), ask.actor_name.as_deref())?;
        let profile = ask.profile.as_deref().map(str::trim);
        let done = acting.start(
            &new,
            profile.unwrap_or_default(),
            actor,
            ask.confirm,
            &ask.body,
        )?;
        let mut told = plain(done);
        let new = told.items.iter().find_map(|item| {
            let id = item.reference.strip_prefix("acz:thread/")?;
            id.parse::<Ulid>().ok()
        });
        let new = new.map(|id| ThreadId(id.number()));
        told.warnings
            .extend(new.and_then(|new| pending(acting, new)));
        Ok(told)
    });
    done.await.map(Json)
}

/// 起動した会話の担当を続けるか、替えて、最初の依頼を送る。
fn take_over(acting: &Acting<'_>, ask: &Start) -> Result<Told, Refused> {
    let wish = wish(ask.actor.as_deref(), ask.actor_name.as_deref())?;
    let (from, keep) = match (&ask.continues, &ask.replaces) {
        (Some(from), None) => (from, true),
        (None, Some(from)) => (from, false),
        _ => return Err(Refused::invalid("続けるか、替えるかは、どちらか一つ")),
    };
    if keep && wish.is_some() {
        return Err(Refused::invalid(
            "続けるときは、担当を選べない。前の会話の担当が続ける",
        ));
    }
    let workspace = ask.workspace.as_deref();
    let succeeding = Succeeding {
        from: talk(from)?,
        keep,
        // 名乗りは、鍵の会話から決まる
        by: Chooser::Agent(acting.me()),
        choosing: Choosing {
            connected: false,
            wish,
            revived: Default::default(),
        },
        title: short(ask.title.as_deref(), "題")?.or_else(|| title_of(&ask.body)),
        workspace: workspace.map(|one| number(one, "作業場所")).transpose()?,
        profile: ask.profile.as_deref().map(|name| Role::Name(name.trim())),
        provider: ask.provider.clone().map(provider).transpose()?,
        model: None,
        effort: None,
        request: Some((&ask.body, ask.confirm)),
    };
    let done = acting.succeed(&succeeding, ask.accept)?;
    let mut told = plain(done.done);
    told.warnings
        .extend(left_words(done.inputs).map(|say| Warning {
            code: "inputs_left".into(),
            message: say,
            reference: Some(reference(&thread(succeeding.from))),
        }));
    told.warnings.extend(pending(acting, done.new));
    Ok(told)
}

/// 起動した会話が、担当の登録を待っていること。もう保存したので、読めなくても、断ったことにはしない。
fn pending(acting: &Acting<'_>, new: ThreadId) -> Option<Warning> {
    let row = acting.read(|reader| reader.registering(new)).ok()??;
    Some(Warning {
        code: "actor_pending".into(),
        message: pending_words(&row, &thread(new)),
        reference: Some(reference(&thread(new))),
    })
}

/// 担当の登録を待たずに、担当なしで始める。
async fn without(agent: Agent, Body(asked): Body<Asked<Without>>) -> Result<Json<Told>, Refused> {
    let done = agent.change("start-without-actor", asked, |acting, ask| {
        acting.start_without_actor(talk(&ask.thread)?).map(plain)
    });
    done.await.map(Json)
}

/// 起動した相手が、担当の登録を待っていることと、選べること。
fn pending_words(row: &RegisteringRow, thread: &str) -> String {
    let choice = format!("待たずに担当なしで始めるなら `acz thread start-without-actor {thread}`");
    match (row.state.as_str(), &row.code) {
        ("pending", _) => format!("担当の登録を待っている。{choice}"),
        (_, code) => {
            let code = code.as_ref().map(|code| format!("（{code}）"));
            let code = code.unwrap_or_default();
            format!(
                "担当の登録を断られた{code}ので、始めていない。{choice}。もう一度登録するか、別の担当を選ぶのは、\
                 利用者が画面で行う"
            )
        }
    }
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
                data: json!({ "items": [item(reader, &row, me)], "restricted": [] }),
                withheld: Some(0),
                limited: 0,
                next: None,
                shown: vec![value(&row)],
            });
        }
        let limit = usize::try_from(ask.limit).unwrap_or(usize::MAX);
        let found = reader.statuses(me, limit, after.map(ulid), &reading)?;
        let items: Vec<Value> = found.rows.iter().map(|row| item(reader, row, me)).collect();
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

/// 止めているわけ。自分が起動した会話が、担当の登録を待っていれば、選べることも添える。
fn held(reader: &Reader, row: &StatusRow, me: ThreadId) -> Option<String> {
    let who = row.id.parse::<Ulid>().ok();
    let who = who.filter(|_| row.relations.contains(&"started"));
    let waiting = who.and_then(|id| reader.registering(ThreadId(id.number())).ok()?);
    let Some(waiting) = waiting else {
        return held_words(&row.holds, row.unknown, &thread(me));
    };
    let mut holds = row.holds.clone();
    holds.retain(|hold| hold.reason != "actor_pending");
    let rest = held_words(&holds, row.unknown, &thread(me));
    let all = [Some(pending_words(&waiting, &row.id)), rest];
    Some(all.into_iter().flatten().collect::<Vec<_>>().join("、"))
}

fn item(reader: &Reader, row: &StatusRow, me: ThreadId) -> Value {
    let held = held(reader, row, me);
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
