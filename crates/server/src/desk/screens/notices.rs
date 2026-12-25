//! 利用者への知らせの一覧と、読んだ印。

use acz_runner::Runner;
use acz_store::{NoticeRow, Ulid};
use axum::Router;
use axum::routing::{get, post};
use serde::{Deserialize, Serialize};

use super::{MOST, limit, number};
use crate::desk::changes::Change;
use crate::desk::http::{Body, Hub, Json, Params, Refused, Screen, blocking};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/notices", get(list))
        .route("/api/v1/notices/read", post(read))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    #[serde(default)]
    unread: bool,
    limit: Option<usize>,
}

#[derive(Serialize)]
struct All {
    notices: Vec<NoticeRow>,
    /// 読んでいない数。一覧に入らなかったものも数える
    unread: u64,
}

/// 新しい順。
async fn list(screen: Screen, Params(which): Params<Which>) -> Result<Json<All>, Refused> {
    let limit = limit(which.limit)?;
    let read = move || {
        screen
            .desk
            .read(|reader| reader.notices(which.unread, limit))
    };
    let (notices, unread) = blocking(read).await??;
    Ok(Json(All { notices, unread }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Seen {
    /// 画面に出したもの。「すべて」はない。出していないものまで、読んだことになるため。
    notices: Vec<String>,
}

#[derive(Serialize)]
struct Marked {
    /// 今、読んだことにした数。もう読んであったものは数えない
    read: usize,
}

/// 読んだことにする。何度行っても同じなので、操作IDは要らない。
async fn read(screen: Screen, Body(seen): Body<Seen>) -> Result<Json<Marked>, Refused> {
    if seen.notices.len() > MOST {
        return Err(Refused::invalid(format!("一度に{MOST}件まで")));
    }
    let seen = seen.notices.iter().map(|id| number(id, "知らせ"));
    let seen: Vec<Ulid> = seen.collect::<Result<_, _>>()?;
    let work = move || {
        let mark = |runner: &Runner| {
            runner.save(|writer| {
                let mut read = 0;
                for one in seen {
                    read += writer.read_notices(Some(one))?;
                }
                Ok::<_, acz_store::TurnError>(read)
            })
        };
        let read = settled(screen.desk.talks.ask(mark))?;
        if read > 0 {
            screen.desk.changes.tell(Change::Notices);
        }
        Ok(Json(Marked { read }))
    };
    blocking(work).await?
}
