//! 会話を巻き戻す口。先に、もう一度届くもの、取り下げるもの、戻らないものを見せる。

use std::collections::{BTreeMap, HashMap};

use acz_rules::TurnNo;
use acz_store::{Moved, Operation, RewindPreview, RewindSeen};
use axum::Router;
use axum::extract::Path;
use axum::routing::get;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::threads::talk;
use super::{Done, number};
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::succeed::background_words;

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/threads/{thread}/rewind", get(show).post(rewind))
}

/// 見たもの。そのまま、行う口に渡す
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    rev: i64,
    generation: String,
    turns: Vec<u64>,
    again: Vec<String>,
    withdrawn: Vec<String>,
}

#[derive(Serialize)]
struct One {
    id: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    peer: Option<String>,
    /// 本文の初め。入力に本文があるときだけ
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

#[derive(Serialize)]
struct Note {
    version: i64,
    items: usize,
}

#[derive(Serialize)]
struct Push {
    id: String,
    remote: String,
    state: String,
}

#[derive(Serialize)]
struct Received {
    thread: String,
    count: u64,
}

/// 戻らないもの
#[derive(Serialize)]
struct Kept {
    /// 取り消すTurnで変わった、作業フォルダのファイル
    files: Vec<String>,
    /// つないでいる製品。そこに書いたものは戻らない
    products: Vec<&'static str>,
    pushes: Vec<Push>,
    /// 起動した会話
    started: Vec<String>,
    received: Vec<Received>,
}

#[derive(Serialize)]
struct Shown {
    seen: Seen,
    again: Vec<One>,
    withdrawn: Vec<One>,
    called_off: Vec<One>,
    /// 取り下げる許可と問いの、種類ごとの数
    approvals: BTreeMap<String, u64>,
    /// 取り消すTurnで頼んだことへの返事のうち、待ちに残る数。待ちの入力なので、取り下げられる
    replies_waiting: u64,
    note: Note,
    note_after: Note,
    /// 答えを待っているWMHとKBPの対象の数。答えは、戻した後も届く
    awaited: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    background: Option<String>,
    kept: Kept,
}

/// 本文の初めを見せる文字の数
const HEAD: u32 = 200;

fn listed(moved: Vec<Moved>, heads: &HashMap<String, String>) -> Vec<One> {
    let one = |one: Moved| One {
        text: heads.get(&one.id).cloned(),
        id: one.id,
        kind: one.kind,
        peer: one.peer,
    };
    moved.into_iter().map(one).collect()
}

fn shown(
    found: RewindPreview,
    heads: &HashMap<String, String>,
    products: Vec<&'static str>,
    background: Option<String>,
) -> Shown {
    let note = |(version, items)| Note { version, items };
    let pushes = found.pushes.into_iter().map(|one| Push {
        id: one.id,
        remote: one.remote,
        state: one.state,
    });
    let received = found.received.into_iter();
    Shown {
        seen: Seen {
            rev: found.seen.rev,
            generation: found.seen.generation.to_string(),
            turns: found.seen.turns,
            again: found.seen.again,
            withdrawn: found.seen.withdrawn,
        },
        again: listed(found.again, heads),
        withdrawn: listed(found.withdrawn, heads),
        called_off: listed(found.called_off, heads),
        approvals: found.approvals.into_iter().collect(),
        replies_waiting: found.replies_waiting,
        note: note(found.note),
        note_after: note(found.note_after),
        awaited: found.awaited,
        background,
        kept: Kept {
            files: found.files,
            products,
            pushes: pushes.collect(),
            started: found.started,
            received: received
                .map(|(thread, count)| Received { thread, count })
                .collect(),
        },
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct To {
    to: u64,
}

async fn show(
    screen: Screen,
    Path(thread): Path<String>,
    Params(To { to }): Params<To>,
) -> Result<Json<Shown>, Refused> {
    let who = talk(&thread)?;
    let work = move || {
        let found = screen
            .desk
            .save(|writer| writer.preview_rewind(who, TurnNo(to)))?;
        let products = ["wmh", "kbp"].into_iter();
        let products = products.filter(|name| screen.desk.is_connected(name));
        let links = screen.desk.talks.ask(acz_runner::Runner::links);
        let kept = links.and_then(|links| links.get(&who).and_then(|link| link.kept()));
        let products = products.collect();
        let moved = found.again.iter().chain(&found.withdrawn);
        let ids: Vec<String> = moved.map(|one| one.id.clone()).collect();
        let heads = screen.desk.read(|reader| reader.input_heads(&ids, HEAD))?;
        let background = background_words(kept);
        Ok::<_, Refused>(Json(shown(found, &heads, products, background)))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    to: u64,
    /// 見る口が返したもの
    seen: Seen,
}

async fn rewind(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Ask>,
) -> Result<Json<Done>, Refused> {
    let (who, id) = (talk(&thread)?, number(&ask.operation, "操作")?);
    let generation = number(&ask.seen.generation, "世代")?;
    let caller = screen.caller();
    let work = move || {
        let input = json!({ "thread": thread, "to": ask.to, "seen": ask.seen });
        let operation = Operation {
            id,
            name: "rewind",
            caller: &caller,
            input: &input,
        };
        let seen = RewindSeen {
            rev: ask.seen.rev,
            generation,
            turns: ask.seen.turns,
            again: ask.seen.again,
            withdrawn: ask.seen.withdrawn,
        };
        let done = screen.desk.rewind(&operation, who, TurnNo(ask.to), &seen)?;
        Ok::<_, Refused>(Json(done))
    };
    blocking(work).await?
}
