//! 初めの設定の様子。データができた後は、場所を示すだけ（準備の状態の口は `desk::setup`）。

use axum::Router;
use axum::routing::get;
use serde_json::{Value, json};

use crate::desk::http::{Hub, Json, Screen};

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/setup", get(show))
}

async fn show(screen: Screen) -> Json<Value> {
    let path = screen.desk.here.data.path().to_string_lossy();
    Json(json!({ "data": { "ready": true, "path": path } }))
}
