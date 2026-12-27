//! 送らない場所の口。足す、直す、外すは、画面からだけ（12章）。エージェントは、どれも呼べない。

use std::path::Path;

use acz_store::{AiValue, NearPlace, Operation, PathRule, Writer};
use axum::Router;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{Done, number};
use crate::desk::Desk;
use crate::desk::changes::Change;
use crate::desk::folders::{Followed, follow};
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/path-rules", get(list).put(set))
        .route("/api/v1/path-rules/near", get(near))
        .route("/api/v1/path-rules/remove", post(remove))
}

#[derive(Serialize)]
struct All {
    rules: Vec<PathRule>,
}

async fn list(screen: Screen) -> Result<Json<All>, Refused> {
    let read = move || screen.desk.read(|reader| Ok(reader.path_rules()?));
    let rules = blocking(read).await??;
    Ok(Json(All { rules }))
}

/// 登録してある場所は、そのまま（フォルダがもうなくても、直せて外せる）。初めての場所は、リンクを解く。別の書き方で、
/// 同じ場所を二つに分けないため。ネットワークの場所は、開かずに断る
fn place(desk: &Desk, path: &str) -> Result<String, Refused> {
    let found = desk.read(|reader| Ok(reader.near_place(path)?))?;
    if let Some(rule) = found.rule {
        return Ok(rule.path);
    }
    let path = Path::new(path);
    if !path.is_absolute() {
        return Err(Refused::invalid("場所は、絶対の場所で書く"));
    }
    match follow(path) {
        Followed::At(real) => Ok(real.to_string_lossy().into_owned()),
        Followed::Network => Err(Refused::invalid("ネットワークの場所は、登録できない")),
        Followed::Unreadable | Followed::Missing => {
            Err(Refused::invalid("その場所がないか、開けない"))
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    path: String,
}

#[derive(Serialize)]
struct Around {
    /// 登録する形の場所
    path: String,
    #[serde(flatten)]
    near: NearPlace,
}

async fn near(screen: Screen, Params(which): Params<Which>) -> Result<Json<Around>, Refused> {
    let work = move || {
        let path = place(&screen.desk, &which.path)?;
        let near = screen.desk.read(|reader| Ok(reader.near_place(&path)?))?;
        Ok::<_, Refused>(Json(Around { path, near }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Set {
    operation: String,
    path: String,
    ai: AiValue,
    /// 見ていた値。まだない場所なら `null`。項目そのものは省けない
    #[serde(deserialize_with = "Option::deserialize")]
    seen: Option<AiValue>,
}

async fn set(screen: Screen, Body(ask): Body<Set>) -> Result<Json<Done>, Refused> {
    let id = number(&ask.operation, "操作")?;
    if !ask.ai.denies() {
        return Err(Refused::invalid("送らないプロバイダを、1つは選ぶ"));
    }
    let caller = screen.caller();
    let work = move || {
        let seen = ask.seen.as_ref().map(ToString::to_string);
        let input = json!({ "path": ask.path, "ai": ask.ai.to_string(), "seen": seen });
        let path = place(&screen.desk, &ask.path)?;
        let operation = Operation {
            id,
            name: "path_rule",
            caller: &caller,
            input: &input,
        };
        let save = |writer: &mut Writer| {
            writer.set_path_rule(&operation, &path, &ask.ai, ask.seen.as_ref())
        };
        let done = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        screen.desk.changes.tell(Change::Settings);
        Ok::<_, Refused>(Json(done.into()))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Remove {
    operation: String,
    path: String,
    seen: AiValue,
}

async fn remove(screen: Screen, Body(ask): Body<Remove>) -> Result<Json<Done>, Refused> {
    let id = number(&ask.operation, "操作")?;
    let caller = screen.caller();
    let work = move || {
        let input = json!({ "path": ask.path, "seen": ask.seen.to_string() });
        let operation = Operation {
            id,
            name: "remove_path_rule",
            caller: &caller,
            input: &input,
        };
        let save = |writer: &mut Writer| writer.remove_path_rule(&operation, &ask.path, &ask.seen);
        let done = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        screen.desk.changes.tell(Change::Settings);
        Ok::<_, Refused>(Json(done.into()))
    };
    blocking(work).await?
}
