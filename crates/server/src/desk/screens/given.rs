//! 応答一つを読む口。文章と記録、それに、渡したもの、変わったファイル、使った量。
//!
//! 画面だけの口。見るのは利用者なので、題と参照と文は、そのまま返す。鍵の形のものは、保存のときに伏せてある。

use acz_rules::ThreadId;
use acz_store::{TurnDetail, WholeTurn};
use axum::Router;
use axum::extract::Path;
use axum::routing::get;
use serde::Deserialize;

use super::number;
use crate::desk::http::{Hub, Json, Params, Refused, Screen, blocking};

pub(super) fn router() -> Router<Hub> {
    let one = "/api/v1/threads/{thread}/turns/{turn}";
    Router::new()
        .route(one, get(whole))
        .route(&format!("{one}/given"), get(given))
}

/// 一度に返す記録の数
const EVENTS: usize = 500;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct After {
    /// この番号より後の記録を返す
    after: Option<i64>,
}

fn turn_of(thread: &str, turn: &str) -> Result<(ThreadId, u64), Refused> {
    let who = ThreadId(number(thread, "会話")?.number());
    let turn = turn
        .parse()
        .map_err(|_| Refused::invalid("応答の番号が正しくない"))?;
    Ok((who, turn))
}

async fn whole(
    screen: Screen,
    Path((thread, turn)): Path<(String, String)>,
    Params(from): Params<After>,
) -> Result<Json<WholeTurn>, Refused> {
    let (who, turn) = turn_of(&thread, &turn)?;
    let after = from.after.unwrap_or(0);
    let work = move || {
        let read = |reader: &acz_store::Reader| reader.whole_turn(who, turn, after, EVENTS);
        let found = screen.desk.read(read)?;
        let found = found.ok_or_else(|| Refused::not_found("その応答はない"))?;
        Ok(Json(found))
    };
    blocking(work).await?
}

async fn given(
    screen: Screen,
    Path((thread, turn)): Path<(String, String)>,
) -> Result<Json<TurnDetail>, Refused> {
    let (who, turn) = turn_of(&thread, &turn)?;
    let work = move || {
        let found = screen.desk.read(|reader| reader.turn_detail(who, turn))?;
        let found = found.ok_or_else(|| Refused::not_found("その応答はない"))?;
        Ok(Json(found))
    };
    blocking(work).await?
}
