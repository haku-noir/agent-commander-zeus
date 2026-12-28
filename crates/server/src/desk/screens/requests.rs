//! 担当と依頼の画面が読む口（docs/DETAIL.md 12章「担当と依頼」）。
//!
//! 依頼と返信は、ACZのDBだけから出すので、WMHにつないでいなくても読める。実行中のまま残る試行だけを、WMHから読む。
//! 試行を「不明」にするのは、判断の口（`decisions`）で行う。

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use acz_store::LetterRow;
use axum::Router;
use axum::routing::get;
use serde::Serialize;
use serde_json::{Value, json};

use crate::desk::Desk;
use crate::desk::http::{Hub, Json, Refused, Screen, blocking};
use crate::desk::outside::Reach;
use crate::desk::peers::Product;

/// 一回の `show` で尋ねる数
const SHOWN: usize = 50;
/// 試行を始めたのが、ACZの会話のときの、発端の書き出し
const OURS: &str = "acz:thread/";

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/requests", get(requests))
        .route("/api/v1/requests/stuck", get(stuck))
}

#[derive(Serialize)]
struct Requests {
    letters: Vec<LetterRow>,
    /// 待ちの輪。輪を作る依頼と質問のID
    cycles: Vec<Vec<String>>,
}

fn now() -> i64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    let ms = since.unwrap_or_default().as_millis();
    i64::try_from(ms).unwrap_or(i64::MAX)
}

async fn requests(screen: Screen) -> Result<Json<Requests>, Refused> {
    let work = move || {
        let (letters, waits) = screen.desk.read(|reader| {
            let waits = reader.waits(now(), &[])?;
            Ok::<_, acz_store::TurnError>((reader.open_letters()?, waits))
        })?;
        Ok::<_, Refused>(Json(Requests {
            letters,
            cycles: waits.cycles,
        }))
    };
    blocking(work).await?
}

/// WMHで実行中の試行の全体と、一覧に続きがあったか
struct Running {
    items: Vec<Value>,
    more: bool,
}

fn running(desk: &Desk) -> Result<Reach<Running>, Refused> {
    let odd = || Reach::Unavailable("WMHの返事を読めない".into());
    let words = ["--state", "running", "--limit", Product::Wmh.page()];
    let page = match desk.listed("run", &words)? {
        Reach::Read(page) => page,
        Reach::Unavailable(why) => return Ok(Reach::Unavailable(why)),
        Reach::Unlinked => return Ok(Reach::Unlinked),
    };
    let Some(listed) = page["items"].as_array() else {
        return Ok(odd());
    };
    let more = page["limited"].as_u64() != Some(0) || !page["next"].is_null();
    let refs: Vec<&str> = listed
        .iter()
        .filter_map(|one| one["ref"].as_str())
        .collect();
    let mut items = vec![];
    for some in refs.chunks(SHOWN) {
        let words = [&["show"], some].concat();
        let reply = match desk.as_human(Product::Wmh, &words)? {
            Reach::Read(Some(reply)) => reply,
            Reach::Read(None) => return Ok(odd()),
            Reach::Unavailable(why) => return Ok(Reach::Unavailable(why)),
            Reach::Unlinked => return Ok(Reach::Unlinked),
        };
        let Some(shown) = reply.data["items"].as_array() else {
            return Ok(odd());
        };
        // 読めなかったものがあれば、少なく見せない
        if shown.iter().any(|one| one["status"] != "ok") {
            return Ok(odd());
        }
        items.extend(
            shown
                .iter()
                .filter(|one| one["state"] == "running")
                .cloned(),
        );
    }
    Ok(Reach::Read(Running { items, more }))
}

/// ACZの会話が始めて、その担当の会話が自分からは動き出さないのに、実行中のままの試行。
fn resting(desk: &Desk, items: Vec<Value>) -> Result<Vec<Value>, Refused> {
    let (seated, waits) = desk.read(|reader| {
        let seated: BTreeMap<String, String> = reader
            .seated_actors()?
            .into_iter()
            .map(|(thread, row)| (row.actor, thread))
            .collect();
        let asked: Vec<String> = seated.values().cloned().collect();
        let waits = reader.waits(now(), &asked)?;
        Ok::<_, acz_store::TurnError>((seated, waits))
    })?;
    let left = items.into_iter().filter_map(|one| {
        let detail = &one["detail"];
        let from = detail["source"].as_str()?.strip_prefix(OURS)?;
        let from = from.split('#').next()?;
        let executor = detail["executor"].as_str()?;
        let thread = seated.get(executor);
        if thread.is_some_and(|thread| !waits.resting.contains(thread)) {
            return None;
        }
        Some(json!({
            "ref": one["ref"], "rev": one["rev"], "title": one["title"], "task": detail["task"],
            "started_at": detail["started_at"], "executor": executor, "thread": thread, "from": from,
        }))
    });
    Ok(left.collect())
}

async fn stuck(screen: Screen) -> Result<Json<Value>, Refused> {
    let work = move || {
        let desk = &*screen.desk;
        let (read, position) = desk.read_at(Product::Wmh, || running(desk))?;
        let mut more = false;
        let read = match read {
            Reach::Read(found) => {
                more = found.more;
                Reach::Read(Value::from(resting(desk, found.items)?))
            }
            Reach::Unavailable(why) => Reach::Unavailable(why),
            Reach::Unlinked => Reach::Unlinked,
        };
        let mut told = read.told("runs");
        told["position"] = position.into();
        told["more"] = more.into();
        Ok::<_, Refused>(Json(told))
    };
    blocking(work).await?
}
