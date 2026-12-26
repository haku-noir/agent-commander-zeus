//! 応答一つの中身を読む口。渡したもの、変わったファイル、使った量。
//!
//! 画面だけの口。見るのは利用者なので、題と参照と文は、そのまま返す。鍵の形のものは、保存のときに伏せてある。

use acz_rules::ThreadId;
use acz_store::TurnDetail;
use axum::Router;
use axum::extract::Path;
use axum::routing::get;

use super::number;
use crate::desk::http::{Hub, Json, Refused, Screen, blocking};

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/threads/{thread}/turns/{turn}/given", get(given))
}

async fn given(
    screen: Screen,
    Path((thread, turn)): Path<(String, String)>,
) -> Result<Json<TurnDetail>, Refused> {
    let who = ThreadId(number(&thread, "会話")?.number());
    let turn: u64 = turn
        .parse()
        .map_err(|_| Refused::invalid("応答の番号が正しくない"))?;
    let work = move || {
        let found = screen.desk.read(|reader| reader.turn_detail(who, turn))?;
        let found = found.ok_or_else(|| Refused::not_found("その応答はない"))?;
        Ok(Json(found))
    };
    blocking(work).await?
}
