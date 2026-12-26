//! 控えの様子と、「今すぐ取る」（11章「控え、復元、書き出し」）。復元と書き出しは、端末でだけ行う。

use acz_runner::Runner;
use axum::Router;
use axum::routing::get;
use serde::Deserialize;

use super::number;
use crate::desk::Desk;
use crate::desk::daily::Status;
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/backups", get(state).post(take))
}

fn status(desk: &Desk) -> Result<Status, Refused> {
    let now = |runner: &Runner| runner.save(|writer| Ok::<_, Refused>(writer.stamp()));
    let now = settled(desk.talks.ask(now))?;
    let status = desk.daily.status(&desk.here.data, &now);
    status.map_err(|error| Refused::broken(&error.sort()))
}

async fn state(screen: Screen) -> Result<Json<Status>, Refused> {
    blocking(move || status(&screen.desk).map(Json)).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
}

/// 写し終えてから返す。返事がなければ、同じ操作IDで送り直す。控えは一つ
async fn take(screen: Screen, Body(ask): Body<Ask>) -> Result<Json<Status>, Refused> {
    let op = number(&ask.operation, "操作")?;
    let work = move || {
        screen.desk.daily.take(&screen.desk.talks, op)?;
        status(&screen.desk).map(Json)
    };
    blocking(work).await?
}
