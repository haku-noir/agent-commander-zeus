//! 利用者の判断を、WMHとKBPへ送る口（docs/DETAIL.md 11章「画面からの操作」、12章）。
//!
//! 画面から送れるのは、[`KINDS`] に書いた操作だけ。どれも、画面が見ていた更新番号を、そのまま相手に渡す。ここで読み直して
//! 入れ替えない。見た後に変わっていれば、相手が `conflict` で断り、利用者が決め直す。見たときの相手の位置（`position`）も
//! 受け取り、その後に相手が控えから戻っていれば、送らない。

mod kinds;

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use acz_store::{AgainError, DecideError, DecisionRow, NewDecision, Operation, Ulid};
use axum::Router;
use axum::extract::Path;
use axum::routing::post;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use super::{limit, number};
use crate::desk::Desk;
use crate::desk::changes::Change;
use crate::desk::decisions::Watch;
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::outside::{Pointed, Reach, pointed};
use crate::desk::peers::Product;
use crate::desk::work::is_of;
use kinds::{KINDS, Type, checked, right};

/// 結果を待つ時間。過ぎたら、待ちとして返し、裏で送り直す
const WAIT: Duration = Duration::from_secs(10);
/// 結果を見る間隔。
const LOOK: Duration = Duration::from_millis(30);

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/decisions", post(decide).get(list))
        .route("/api/v1/decisions/try", post(rehearse))
        .route("/api/v1/decisions/{op}/resend", post(resend))
        .route("/api/v1/decisions/{op}/drop", post(give_up))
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

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    what: String,
    /// 新しく作るときは、書かない
    r#ref: Option<String>,
    /// 画面が見ていた更新番号（`rev`）
    expect: Option<i64>,
    /// 対象と一緒に受け取った、相手の位置。`null` も、そのまま返す
    position: Value,
    /// 公開範囲を緩めるときだけ。`try` で見た、変わるものの参照
    seen: Option<BTreeSet<String>>,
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
            Some(reason) if right(Type::Text, reason) => item["reason"] = reason.clone(),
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

/// 送る判断。
struct Read {
    one: Pointed,
    command: &'static str,
    input: Value,
}

/// 送る操作の名前と、対象と、中身。
fn read(ask: &Ask) -> Result<Read, Refused> {
    let kind = KINDS.iter().find(|kind| kind.what == ask.what);
    if let Some(kind) = kind.filter(|kind| kind.is_new) {
        // まだない対象には、参照も更新番号もない
        if ask.r#ref.is_some() || ask.expect.is_some() {
            let say = "新しく作るときは、`ref` と `expect` を書かない";
            return Err(Refused::invalid(say));
        }
        checked(kind, &ask.input)?;
        return Ok(Read {
            one: Pointed::unmade(kind.product, kind.of[0]),
            command: kind.command,
            input: Value::Object(ask.input.clone()),
        });
    }
    let one = ask.r#ref.as_deref();
    let one = pointed(one.ok_or_else(|| Refused::invalid("`ref` が要る"))?)?;
    if let Some(input) = review(ask) {
        return Ok(Read {
            one,
            command: "review",
            input: input?,
        });
    }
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
    Ok(Read {
        one,
        command: kind.command,
        input: Value::Object(ask.input.clone()),
    })
}

/// 見せたとおりのことが起きるか。更新番号だけでは分からないものを、送る前に確かめる
fn as_shown(desk: &Desk, ask: &Ask, read: &Read) -> Result<(), Refused> {
    let unread = |why| Refused::unavailable_because(why);
    match ask.what.as_str() {
        "visibility" => {
            let expect = ask.expect.unwrap_or_default();
            let shown = desk.preview(&read.one, "visibility", expect, &read.input)?;
            let shown = match shown {
                Reach::Read(shown) => shown,
                Reach::Unavailable(why) => return Err(unread(why)),
                Reach::Unlinked => return Ok(()),
            };
            // 断られるなら、送って、断られたことを残す
            if shown.refused.is_some() || !shown.loosens {
                return Ok(());
            }
            let now: BTreeSet<&str> = shown
                .items
                .iter()
                .filter_map(|one| one["ref"].as_str())
                .collect();
            let Some(seen) = &ask.seen else {
                let say = "公開範囲が緩む。何が送れるようになるかを見て、承知してから行う";
                return Err(Refused::needs(&["seen"], say).with(json!({ "items": shown.items })));
            };
            match now.iter().all(|one| seen.contains(*one)) {
                true => Ok(()),
                false => Err(Refused::conflict(
                    "見た後に、一緒に緩むものが増えた。もう一度見て決める",
                )),
            }
        }
        "grant.revoke" => {
            let all = match desk.grants(None)? {
                Reach::Read(all) => all,
                Reach::Unavailable(why) => return Err(unread(why)),
                Reach::Unlinked => return Ok(()),
            };
            let mine = all.iter().find(|one| one["id"] == read.input["grant"]);
            match mine {
                Some(mine) if is_of(mine, &read.one.text) => Ok(()),
                Some(_) => Err(Refused::invalid("その権利は、この対象のものではない")),
                None => Err(Refused::conflict(
                    "その権利は、もう取り消されている。読み直して決める",
                )),
            }
        }
        _ => Ok(()),
    }
}

/// 画面が対象を読んだときの、相手の位置。`null` を受けるのは、製品が変化を扱えない版のときだけ
fn seen_at(desk: &Desk, product: Product, seen: &Value) -> Result<Option<String>, Refused> {
    let fits = |text: &&str| {
        let short = (1..=200).contains(&text.len()) && !text.starts_with('-');
        short && !text.contains(|one: char| one.is_whitespace() || one.is_control())
    };
    match seen {
        Value::String(text) if fits(&text.as_str()) => Ok(Some(text.clone())),
        Value::Null => match desk.position(product)? {
            Reach::Read(None) => Ok(None),
            Reach::Read(Some(_)) => Err(Refused::invalid(NO_POSITION)),
            Reach::Unavailable(why) => Err(Refused::unavailable_because(why)),
            Reach::Unlinked => Err(Refused::blocked(format!(
                "{}につないでいない",
                product.shown()
            ))),
        },
        _ => Err(Refused::invalid(NO_POSITION)),
    }
}

const NO_POSITION: &str = "`position` に、対象と一緒に受け取った、相手の位置が要る";

/// 送る係を起こし、結果を待つ。保存した後に呼ぶ
fn settled(
    desk: &Desk,
    product: Product,
    id: Ulid,
    watch: Watch<'_>,
) -> Result<Json<Row>, Refused> {
    desk.changes.tell(Change::Decisions);
    desk.decisions.wake(product);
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
}

fn unsettled(desk: &Desk, op: Ulid) -> Result<Refused, Refused> {
    // 先のものを示す。結果しだいで、次の判断の意味が変わる
    let first = desk.read(|reader| reader.decision(op))?;
    let first = first.map(|row| shown(desk, row));
    let say = "この対象への、前の判断の結果が、まだ分からない";
    Ok(Refused::blocked(say).with(json!({ "pending": first })))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rehearse {
    what: String,
    r#ref: String,
    expect: i64,
    input: Map<String, Value>,
}

/// 送る前に、何が変わり、何が緩むかを見る。何も保存しない
async fn rehearse(screen: Screen, Body(ask): Body<Rehearse>) -> Result<Json<Value>, Refused> {
    if !["visibility", "grant.give"].contains(&ask.what.as_str()) {
        let say = "先に見られるのは、`visibility` と `grant.give` だけ";
        return Err(Refused::invalid(say));
    }
    let whole = Ask {
        operation: String::new(),
        what: ask.what,
        r#ref: Some(ask.r#ref),
        expect: Some(ask.expect),
        position: Value::Null,
        seen: None,
        input: ask.input,
    };
    let decision = read(&whole)?;
    let work = move || {
        let desk = &*screen.desk;
        let (one, command) = (&decision.one, decision.command);
        let look = || desk.preview(one, command, ask.expect, &decision.input);
        let (shown, position) = desk.read_at(one.product, look)?;
        let mut told = shown.map(|shown| json!(shown)).told("changes");
        told["position"] = position.into();
        Ok(Json(told))
    };
    blocking(work).await?
}

async fn decide(screen: Screen, Body(ask): Body<Ask>) -> Result<Json<Row>, Refused> {
    let id = number(&ask.operation, "操作")?;
    let decision = read(&ask)?;
    let caller = screen.caller();
    let work = move || {
        let desk = &*screen.desk;
        let one = &decision.one;
        if !desk.is_connected(one.product.name()) {
            let say = format!("{}につないでいない", one.product.shown());
            return Err(Refused::blocked(say));
        }
        let whole = json!({ "what": ask.what, "ref": ask.r#ref, "expect": ask.expect, "position": ask.position, "seen": ask.seen, "input": ask.input });
        let operation = Operation {
            id,
            name: "decide",
            caller: &caller,
            input: &whole,
        };
        // 送り直しなら、もう確かめてある。済んだ後の様子は、見せたときと違う
        let is_new = desk.read(|reader| reader.decision(id))?.is_none();
        let mut position = ask.position.as_str().map(str::to_owned);
        if is_new {
            position = seen_at(desk, one.product, &ask.position)?;
            as_shown(desk, &ask, &decision)?;
        }
        let new = NewDecision {
            product: one.product.name(),
            command: decision.command,
            what: &ask.what,
            reference: &one.text,
            expect: ask.expect,
            input: &decision.input,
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
            return Err(unsettled(desk, op)?);
        }
        settled(desk, one.product, id, watch)
    };
    blocking(work).await?
}

// ── 相手が控えから戻って、消えた判断 ──

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Again {
    operation: String,
    /// 今、画面が見ている更新番号。更新番号を渡さない判断では、書かない
    expect: Option<i64>,
    /// 今の様子と一緒に受け取った、相手の位置
    position: Value,
}

fn again(desk: &Desk, why: AgainError) -> Refused {
    match why {
        AgainError::Changed => Refused::conflict(why.to_string()),
        AgainError::NotMissing => Refused::blocked(why.to_string()),
        AgainError::Decide(DecideError::Unsettled(op)) => {
            unsettled(desk, op).unwrap_or_else(|why| why)
        }
        AgainError::Decide(DecideError::Turn(why)) => why.into(),
        AgainError::Decide(why) => Refused::blocked(why.to_string()),
    }
}

/// 同じ操作IDで送り直す。今の様子を見た利用者だけが決める。自動では送り直さない
async fn resend(
    screen: Screen,
    Path(op): Path<String>,
    Body(ask): Body<Again>,
) -> Result<Json<Row>, Refused> {
    let (op, id) = (number(&op, "操作")?, number(&ask.operation, "操作")?);
    let caller = screen.caller();
    let work = move || {
        let desk = &*screen.desk;
        let row = desk.read(|reader| reader.decision(op))?;
        let row = row.ok_or_else(|| Refused::not_found("その判断はない"))?;
        let product = Product::named(&row.product).ok_or_else(Refused::internal)?;
        if !desk.is_connected(product.name()) {
            let say = format!("{}につないでいない", product.shown());
            return Err(Refused::blocked(say));
        }
        let input =
            json!({ "resend": op.to_string(), "expect": ask.expect, "position": ask.position });
        let operation = Operation {
            id,
            name: "decide_again",
            caller: &caller,
            input: &input,
        };
        let position = seen_at(desk, product, &ask.position)?;
        let watch = desk.decisions.watch(op);
        desk.save(|writer| {
            let saved = writer.decide_again(&operation, op, ask.expect, position.as_deref());
            Ok::<_, Refused>(saved)
        })?
        .map_err(|why| again(desk, why))?;
        settled(desk, product, op, watch)
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GiveUp {
    operation: String,
}

/// もう送らないと決める。
async fn give_up(
    screen: Screen,
    Path(op): Path<String>,
    Body(ask): Body<GiveUp>,
) -> Result<Json<Row>, Refused> {
    let (op, id) = (number(&op, "操作")?, number(&ask.operation, "操作")?);
    let caller = screen.caller();
    let work = move || {
        let desk = &*screen.desk;
        let input = json!({ "drop": op.to_string() });
        let operation = Operation {
            id,
            name: "drop_decision",
            caller: &caller,
            input: &input,
        };
        desk.save(|writer| Ok::<_, Refused>(writer.drop_decision(&operation, op)))?
            .map_err(|why| again(desk, why))?;
        desk.changes.tell(Change::Decisions);
        let row = desk.read(|reader| reader.decision(op))?;
        Ok(Json(shown(desk, row.ok_or_else(Refused::internal)?)))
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
