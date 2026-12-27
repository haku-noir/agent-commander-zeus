//! WMHとKBPの「あなたの番」と、その対象を見る口（docs/DETAIL.md 11章、12章「あなたの番」）。
//!
//! どの返事も、製品ごとの `state` で、読めた（`read`）、取得できない（`unavailable`）、つないでいない（`unlinked`）を分ける。
//! 読めなかったときは、中身を空ではなく `null` にする。

use acz_rules::{ThreadId, TurnNo};
use acz_store::{Statement, Ulid};
use axum::Router;
use axum::routing::get;
use serde::Deserialize;
use serde_json::{Value, json};

use super::number;
use crate::desk::http::{Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::outside::pointed;
use crate::desk::peers::Product;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/inbox", get(inbox))
        .route("/api/v1/outside", get(outside))
        .route("/api/v1/outside/said", get(said))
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
        let all = Product::ALL.into_iter();
        let all: Vec<Product> = all
            .filter(|this| one.is_none_or(|one| one == *this))
            .collect();
        // 応答のない一つが、もう一つを待たせない
        let read = std::thread::scope(|scope| {
            let read = all.iter().map(|one| scope.spawn(|| desk.inbox(*one)));
            let read: Vec<_> = read.collect();
            let read = read.into_iter().map(|one| one.join());
            read.collect::<Result<Vec<_>, _>>()
        });
        let read = read.map_err(|_| Refused::internal())?;
        let products = all.iter().zip(read).map(|(product, read)| {
            let mut told = read?.told("items");
            // 取得できなければ、最後に読めたものと、その時刻も
            told["last"] = match told["state"] == "unavailable" {
                true => desk.last_turns.of(*product),
                false => Value::Null,
            };
            told["product"] = product.name().into();
            Ok::<_, Refused>(told)
        });
        let products = products.collect::<Result<Vec<_>, _>>()?;
        Ok(Json(json!({ "products": products })))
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
        Ok(Json(match &record {
            None => desk.look_at(&one)?.told("item"),
            Some(record) => desk.record(&one, record)?.told("record"),
        }))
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
