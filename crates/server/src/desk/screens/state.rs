//! サーバーの様子。

use axum::Router;
use axum::routing::get;
use serde::Serialize;

use crate::desk::PROVIDERS;
use crate::desk::env::{Withheld, pick};
use crate::desk::http::{Hub, Json, Refused, Screen, blocking};

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/state", get(state))
}

#[derive(Serialize)]
struct State {
    version: &'static str,
    /// 会話を作るときに選べる名前。CLIが入っているかは、確かめていない
    providers: [&'static str; 3],
    /// 決めていなければ `null`（初めの値で動く）
    approval_mode: Option<String>,
    auto_resume: bool,
    push: Push,
    /// エージェントに渡していない環境変数。値は出さない
    withheld: Vec<Hidden>,
}

#[derive(Serialize)]
struct Push {
    /// `git push` を、仲介役が受けられる
    broker: bool,
    /// `pushurl` のあるリポジトリからのpushも受けられる
    hook: bool,
}

#[derive(Serialize)]
struct Hidden {
    name: String,
    why: Withheld,
}

async fn state(screen: Screen) -> Result<Json<State>, Refused> {
    let work = move || {
        let desk = &screen.desk;
        let (approval_mode, auto_resume, names) = desk.read(|reader| {
            let mode = reader.approval_mode()?;
            Ok((mode, reader.auto_resume()?, reader.pass_names()?))
        })?;
        let withheld = pick(std::env::vars_os(), &names).withheld.into_iter();
        Ok(Json(State {
            version: env!("CARGO_PKG_VERSION"),
            providers: PROVIDERS,
            approval_mode,
            auto_resume,
            push: Push {
                broker: desk.here.push_broker,
                hook: desk.here.push_hook,
            },
            withheld: withheld.map(|(name, why)| Hidden { name, why }).collect(),
        }))
    };
    blocking(work).await?
}
