//! 覚えたブラウザの一覧と削除、別の端末を足す番号（11章）。エージェントは、この口を呼べない（ACZ-53）。

use std::time::Instant;

use acz_store::{BrowserRow, Operation};
use axum::Router;
use axum::extract::Path;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Done, number};
use crate::desk::changes::Change;
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::open::{Numbered, Numbers};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/browsers", get(list))
        .route("/api/v1/browsers/{browser}/remove", post(remove))
        .route("/api/v1/browser-numbers", post(issue))
}

#[derive(Serialize)]
struct All {
    browsers: Vec<One>,
    /// このブラウザが出した番号の様子。
    number: Option<Numbered>,
}

#[derive(Serialize)]
struct One {
    #[serde(flatten)]
    row: BrowserRow,
    /// 呼んでいるブラウザ。
    me: bool,
}

async fn list(screen: Screen) -> Result<Json<All>, Refused> {
    let work = move || {
        let desk = &screen.desk;
        let me = screen.browser.to_string();
        let rows = desk.read(|reader| Ok(reader.browsers()?))?;
        let browsers = rows.into_iter().map(|row| One {
            me: row.id == me,
            row,
        });
        Ok(Json(All {
            browsers: browsers.collect(),
            number: desk.numbers.of(screen.browser, Instant::now()),
        }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Serialize)]
struct Issued {
    /// この返事でだけ渡す。サーバーには、照合値しか残らない。
    number: String,
    seconds: u64,
    /// 新しい端末で開く場所。
    url: String,
}

/// 別の端末を足す番号を出す。前の番号は、使えなくなる。
async fn issue(screen: Screen, Body(_): Body<Nothing>) -> Result<Json<Issued>, Refused> {
    let Some(url) = screen.desk.here.remote.clone() else {
        return Err(Refused::blocked(
            "Tailscaleの口がないので、別の端末からは届かない",
        ));
    };
    let number = screen.desk.numbers.issue(screen.browser, Instant::now());
    let number = number.map_err(|_| Refused::internal())?;
    screen.desk.changes.tell(Change::Browsers);
    Ok(Json(Issued {
        number,
        seconds: Numbers::seconds(),
        url,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Only {
    operation: String,
}

/// 一覧から外す。接続はすぐ切り、札と、出した番号も使えなくする。
async fn remove(
    screen: Screen,
    Path(browser): Path<String>,
    Body(ask): Body<Only>,
) -> Result<Json<Done>, Refused> {
    let (id, gone) = (
        number(&ask.operation, "操作")?,
        number(&browser, "ブラウザ")?,
    );
    let work = move || {
        let input = json!({ "browser": browser });
        let caller = screen.caller();
        let operation = Operation {
            id,
            name: "browser_remove",
            caller: &caller,
            input: &input,
        };
        let save = |runner: &acz_runner::Runner| {
            runner.save(|writer| writer.remove_browser(&operation, gone))
        };
        let done = settled(screen.desk.talks.ask(save))?;
        let desk = &screen.desk;
        desk.changes.cut(gone);
        desk.tickets.revoke(gone);
        desk.numbers.forget(gone);
        desk.changes.tell(Change::Browsers);
        Ok(Json(done.into()))
    };
    blocking(work).await?
}
