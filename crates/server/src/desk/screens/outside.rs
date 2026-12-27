//! WMHとKBPの「あなたの番」と、その対象を見る口（docs/DETAIL.md 11章、12章「あなたの番」）。
//!
//! どの返事も、製品ごとの `state` で、読めた（`read`）、取得できない（`unavailable`）、つないでいない（`unlinked`）を分ける。
//! 読めなかったときは、中身を空ではなく `null` にする。`position` は、読む前の相手の位置。判断と一緒に、そのまま返してもらう。

use std::collections::BTreeSet;

use acz_rules::{ThreadId, TurnNo};
use acz_store::{Statement, Ulid};
use axum::Router;
use axum::extract::Path;
use axum::routing::get;
use serde::Deserialize;
use serde_json::{Value, json};

use super::decisions::{Row, shown};
use super::number;
use super::threads::{row, talk};
use crate::desk::Desk;
use crate::desk::http::{Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::outside::pointed;
use crate::desk::peers::Product;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/inbox", get(inbox))
        .route("/api/v1/outside", get(outside))
        .route("/api/v1/outside/said", get(said))
        .route("/api/v1/threads/{thread}/wrote", get(wrote))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    product: Option<String>,
}

async fn inbox(screen: Screen, Params(which): Params<Which>) -> Result<Json<Value>, Refused> {
    let one = which.product.as_deref().map(|name| {
        Product::named(name).ok_or_else(|| Refused::invalid("`product` は、`wmh` か `kbp`"))
    });
    let one = one.transpose()?;
    let work = move || {
        let desk = &*screen.desk;
        // 先に読む。後に読むと、読む間に済んだ判断の対象が、まだ番として出ているのに、送ったことが見えない
        let sending = desk.read(|reader| reader.decisions(true, super::MOST))?;
        let all = Product::ALL.into_iter();
        let all: Vec<Product> = all
            .filter(|this| one.is_none_or(|one| one == *this))
            .collect();
        // 応答のない一つが、もう一つを待たせない
        let read = std::thread::scope(|scope| {
            let read = all
                .iter()
                .map(|one| scope.spawn(|| desk.read_at(*one, || desk.inbox(*one))));
            let read: Vec<_> = read.collect();
            let read = read.into_iter().map(|one| one.join());
            read.collect::<Result<Vec<_>, _>>()
        });
        let read = read.map_err(|_| Refused::internal())?;
        let products = all.iter().zip(read).map(|(product, read)| {
            let (read, position) = read?;
            let mut told = read.told("items");
            told["position"] = position.into();
            // 取得できなければ、最後に読めたものと、その時刻も
            told["last"] = match told["state"] == "unavailable" {
                true => desk.last_turns.of(*product),
                false => Value::Null,
            };
            let mine = sending.iter().filter(|row| row.product == product.name());
            let mine: Vec<Row> = mine.map(|row| shown(desk, row.clone())).collect();
            told["product"] = product.name().into();
            told["sending"] = json!(mine);
            Ok::<_, Refused>(told)
        });
        let products = products.collect::<Result<Vec<_>, _>>()?;
        Ok(Json(json!({ "products": products })))
    };
    blocking(work).await?
}

/// 会話がWMHとKBPに書いたもの。製品ごとの `state`、対象の数の `count`、結び方ごとの `items`
pub(super) fn all_wrote(
    desk: &Desk,
    who: ThreadId,
    from: Option<u64>,
) -> Result<Vec<Value>, Refused> {
    let read = std::thread::scope(|scope| {
        let read = Product::ALL.map(|one| scope.spawn(move || desk.wrote(one, who, from)));
        read.map(|one| one.join())
    });
    let all = Product::ALL.into_iter().zip(read).map(|(product, read)| {
        let mut told = read.map_err(|_| Refused::internal())??.told("items");
        let refs = told["items"].as_array().map(|items| {
            let refs = items.iter().filter_map(|one| one["ref"].as_str());
            refs.collect::<BTreeSet<_>>().len()
        });
        told["count"] = refs.into();
        told["product"] = product.name().into();
        Ok(told)
    });
    all.collect()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Since {
    from: Option<u64>,
}

async fn wrote(
    screen: Screen,
    Path(thread): Path<String>,
    Params(since): Params<Since>,
) -> Result<Json<Value>, Refused> {
    let who = talk(&thread)?;
    if since.from == Some(0) {
        return Err(Refused::invalid("`from` は、1からの番号で書く"));
    }
    let work = move || {
        row(&screen, who)?;
        let all = all_wrote(&screen.desk, who, since.from)?;
        Ok(Json(json!({ "products": all })))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Point {
    r#ref: String,
    /// 代理の記録。「あなたの番」の `record`
    record: Option<String>,
}

async fn outside(screen: Screen, Params(point): Params<Point>) -> Result<Json<Value>, Refused> {
    let one = pointed(&point.r#ref)?;
    let record = point.record.as_deref();
    let record = record.map(|record| Ok::<_, Refused>(number(record, "記録")?.to_string()));
    let record = record.transpose()?;
    let work = move || {
        let desk = &*screen.desk;
        let (mut told, position) = match &record {
            None => {
                let (read, position) = desk.read_at(one.product, || desk.look_at(&one))?;
                (read.told("item"), position)
            }
            Some(record) => {
                let read = || desk.record(&one, record);
                let (read, position) = desk.read_at(one.product, read)?;
                (read.told("record"), position)
            }
        };
        told["position"] = position.into();
        Ok(Json(told))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct From {
    source: String,
}

/// `acz:thread/<ID>#turn=<番号>`
fn turn_of(source: &str) -> Option<(ThreadId, TurnNo)> {
    let (id, turn) = source.strip_prefix("acz:thread/")?.split_once("#turn=")?;
    let id = id.parse::<Ulid>().ok()?;
    let plain = !turn.starts_with(['0', '+']);
    let turn = turn.parse::<u32>().ok().filter(|_| plain)?;
    Some((ThreadId(id.number()), TurnNo(turn.into())))
}

/// 代理の記録の、元の発言。
async fn said(screen: Screen, Params(from): Params<From>) -> Result<Json<Statement>, Refused> {
    let (who, turn) = turn_of(&from.source)
        .ok_or_else(|| Refused::invalid("`source` は、`acz:thread/<ID>#turn=<番号>` で書く"))?;
    let work = move || {
        Ok(Json(
            screen.desk.read(|reader| reader.statement(who, turn))?,
        ))
    };
    blocking(work).await?
}
