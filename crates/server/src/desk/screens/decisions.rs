//! 利用者の判断を、WMHとKBPへ送る口（docs/DETAIL.md 11章「画面からの操作」、12章）。
//!
//! 画面から送れるのは、[`KINDS`] に書いた操作だけ。どれも、画面が見ていた更新番号を、そのまま相手に渡す。ここで読み直して
//! 入れ替えない。見た後に変わっていれば、相手が `conflict` で断り、利用者が決め直す。

use std::time::{Duration, Instant};

use acz_store::{DecideError, DecisionRow, NewDecision, Operation, Ulid};
use axum::Router;
use axum::routing::post;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{limit, number};
use crate::desk::Desk;
use crate::desk::changes::Change;
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::outside::{Pointed, pointed};
use crate::desk::peers::Product;

/// 結果を待つ時間。過ぎたら、待ちとして返し、裏で送り直す
const WAIT: Duration = Duration::from_secs(10);
/// 結果を見る間隔。
const LOOK: Duration = Duration::from_millis(30);

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/decisions", post(decide).get(list))
}

/// 送った判断と、まだ分からないわけ。
#[derive(Serialize)]
pub(super) struct Row {
    #[serde(flatten)]
    row: DecisionRow,
    trouble: Option<String>,
}

pub(super) fn shown(desk: &Desk, row: DecisionRow) -> Row {
    let op = row.op.parse::<Ulid>().ok();
    let trouble = op.and_then(|op| desk.decisions.trouble(op));
    let trouble = trouble.filter(|_| row.state == "pending");
    Row { row, trouble }
}

#[derive(Clone, Copy, PartialEq)]
enum Type {
    Text,
    Yes,
    /// 選択肢の番号
    No,
    /// 参照か番号の並び
    Texts,
}

/// 画面から送れる操作。
struct Kind {
    what: &'static str,
    product: Product,
    command: &'static str,
    /// 対象の種類。空なら、その製品のどれでも
    of: &'static [&'static str],
    needs: &'static [(&'static str, Type)],
    may: &'static [(&'static str, Type)],
}

use Type::{No, Text, Texts, Yes};

const KINDS: &[Kind] = &[
    Kind {
        what: "question.answer",
        product: Product::Wmh,
        command: "question answer",
        of: &["question"],
        needs: &[("kind", Text), ("text", Text)],
        may: &[("evidence", Texts)],
    },
    Kind {
        what: "question.conclude",
        product: Product::Wmh,
        command: "question conclude",
        of: &["question"],
        needs: &[],
        may: &[
            ("choice", No),
            ("text", Text),
            ("scope", Text),
            ("evidence", Texts),
            ("for_old_target", Yes),
        ],
    },
    Kind {
        what: "question.defer",
        product: Product::Wmh,
        command: "question defer",
        of: &["question"],
        needs: &[("condition", Text)],
        may: &[("reason", Text)],
    },
    Kind {
        what: "task.accept",
        product: Product::Wmh,
        command: "task accept",
        of: &["task"],
        needs: &[("report", Text)],
        may: &[("meets_current", Yes), ("note", Text)],
    },
    Kind {
        what: "task.return",
        product: Product::Wmh,
        command: "task return",
        of: &["task"],
        needs: &[("reason", Text)],
        may: &[],
    },
    Kind {
        what: "goal.achieve",
        product: Product::Wmh,
        command: "goal achieve",
        of: &["goal"],
        needs: &[],
        may: &[("note", Text)],
    },
    Kind {
        what: "proposal.accept",
        product: Product::Kbp,
        command: "proposal accept",
        of: &["proposal"],
        needs: &[],
        may: &[("note", Text)],
    },
    Kind {
        what: "proposal.return",
        product: Product::Kbp,
        command: "proposal return",
        of: &["proposal"],
        needs: &[("reason", Text)],
        may: &[],
    },
    Kind {
        what: "proposal.reject",
        product: Product::Kbp,
        command: "proposal reject",
        of: &["proposal"],
        needs: &[("reason", Text)],
        may: &[],
    },
];

fn right(kind: Type, value: &Value) -> bool {
    match kind {
        Text => value.as_str().is_some_and(|text| !text.trim().is_empty()),
        Yes => value.is_boolean(),
        No => value.as_u64().is_some_and(|no| no > 0),
        Texts => value
            .as_array()
            .is_some_and(|all| all.iter().all(|one| right(Text, one))),
    }
}

/// 渡す中身を確かめる。知らない項目は、黙って落とさずに断る
fn checked(kind: &Kind, input: &Map<String, Value>) -> Result<(), Refused> {
    let known = || kind.needs.iter().chain(kind.may);
    for (name, value) in input {
        let fits = known().any(|(one, of)| one == name && right(*of, value));
        if !fits {
            return Err(Refused::invalid(format!(
                "`input` の `{name}` は、`{}` では使えないか、書き方が違う",
                kind.what
            )));
        }
    }
    let missing = kind
        .needs
        .iter()
        .find(|(name, _)| !input.contains_key(*name));
    if let Some((name, _)) = missing {
        return Err(Refused::invalid(format!("`input` に `{name}` が要る")));
    }
    if kind.what == "question.conclude"
        && !["choice", "text"]
            .iter()
            .any(|one| input.contains_key(*one))
    {
        return Err(Refused::invalid("`input` に `choice` か `text` が要る"));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    what: String,
    r#ref: String,
    /// 画面が見ていた更新番号（`rev`）
    expect: Option<i64>,
    #[serde(default)]
    input: Map<String, Value>,
}

/// 代理の記録を、認めるか、取り消す。記録の番号が、判断そのものを指すので、更新番号は渡さない
fn review(ask: &Ask) -> Option<Result<Value, Refused>> {
    let action = ask.what.strip_prefix("review.")?;
    let needs_reason = match action {
        "confirm" => false,
        "cancel" => true,
        _ => return None,
    };
    let make = || {
        let record = ask.input.get("record").and_then(Value::as_str);
        let record = record.ok_or_else(|| Refused::invalid("`input` に `record` が要る"))?;
        let record = number(record, "記録")?.to_string();
        let mut item = json!({ "record": record, "action": action });
        match ask.input.get("reason") {
            Some(reason) if right(Text, reason) => item["reason"] = reason.clone(),
            None if !needs_reason => {}
            _ => return Err(Refused::invalid("`input` に `reason` が要る")),
        }
        let odd = |name: &String| !["record", "reason"].contains(&name.as_str());
        if ask.expect.is_some() || ask.input.keys().any(odd) {
            let say = "代理の記録を確かめるときに渡せるのは、`record` と `reason` だけ";
            return Err(Refused::invalid(say));
        }
        Ok(json!({ "items": [item] }))
    };
    Some(make())
}

/// 送る操作の名前と、中身。
fn read(ask: &Ask, one: &Pointed) -> Result<(&'static str, Value), Refused> {
    if let Some(input) = review(ask) {
        return Ok(("review", input?));
    }
    let kind = KINDS.iter().find(|kind| kind.what == ask.what);
    let kind = kind.ok_or_else(|| Refused::invalid("その判断は、ここからは送れない"))?;
    if kind.product != one.product || !kind.of.contains(&one.kind.as_str()) {
        return Err(Refused::invalid("その対象には、この判断はできない"));
    }
    if one.product == Product::Kbp && !one.has_version {
        return Err(Refused::invalid("変更案は、見ていた版を付けて指す"));
    }
    if ask.expect.is_none_or(|expect| expect < 1) {
        return Err(Refused::invalid("`expect` に、見ていた更新番号が要る"));
    }
    checked(kind, &ask.input)?;
    Ok((kind.command, Value::Object(ask.input.clone())))
}

async fn decide(screen: Screen, Body(ask): Body<Ask>) -> Result<Json<Row>, Refused> {
    let id = number(&ask.operation, "操作")?;
    let one = pointed(&ask.r#ref)?;
    let (command, input) = read(&ask, &one)?;
    let caller = screen.caller();
    let work = move || {
        let desk = &*screen.desk;
        if !desk.is_connected(one.product.name()) {
            let say = format!("{}につないでいない", one.product.shown());
            return Err(Refused::blocked(say));
        }
        let whole =
            json!({ "what": ask.what, "ref": ask.r#ref, "expect": ask.expect, "input": ask.input });
        let operation = Operation {
            id,
            name: "decide",
            caller: &caller,
            input: &whole,
        };
        let position = desk.position_now(one.product)?;
        let new = NewDecision {
            product: one.product.name(),
            command,
            what: &ask.what,
            reference: &ask.r#ref,
            expect: ask.expect,
            input: &input,
            position: position.as_deref(),
        };
        let watch = desk.decisions.watch(id);
        let saved = desk.save(|writer| {
            let decided = writer.decide(&operation, &new);
            Ok::<_, Refused>(match decided {
                Err(DecideError::Unsettled(op)) => Err(op),
                Ok(_) => Ok(()),
                Err(DecideError::Turn(why)) => return Err(why.into()),
                Err(why) => return Err(Refused::blocked(why.to_string())),
            })
        })?;
        if let Err(op) = saved {
            // 先のものを示す。結果しだいで、次の判断の意味が変わる
            let first = desk.read(|reader| reader.decision(op))?;
            let first = first.map(|row| shown(desk, row));
            let say = "この対象への、前の判断の結果が、まだ分からない";
            return Err(Refused::blocked(say).with(json!({ "pending": first })));
        }
        desk.changes.tell(Change::Decisions);
        desk.decisions.wake(one.product);
        let read = || {
            let row = desk.read(|reader| reader.decision(id))?;
            row.ok_or_else(Refused::internal)
        };
        let end = Instant::now() + WAIT;
        while read()?.state == "pending" && Instant::now() < end {
            std::thread::sleep(LOOK);
        }
        // 待つのをやめてから読む。間に届いた答えは、ここで読めるか、知らせになる
        drop(watch);
        Ok(Json(shown(desk, read()?)))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Listed {
    #[serde(default)]
    open: bool,
    limit: Option<usize>,
}

/// 新しい順。
async fn list(screen: Screen, Params(which): Params<Listed>) -> Result<Json<Value>, Refused> {
    let limit = limit(which.limit)?;
    let work = move || {
        let desk = &*screen.desk;
        let all = desk.read(|reader| reader.decisions(which.open, limit))?;
        let all: Vec<Row> = all.into_iter().map(|row| shown(desk, row)).collect();
        Ok(Json(json!({ "decisions": all })))
    };
    blocking(work).await?
}
