//! 会話を保管する口。先に、終わりになるものと失うものを見せる。保管から戻す操作はない。

use acz_rules::ThreadId;
use acz_store::{ArchiveError, ChangeError, OpenLetter, Operation, Seen, Writer};
use axum::Router;
use axum::extract::Path;
use axum::routing::get;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::threads::{row, talk};
use super::{Done, number};
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/threads/{thread}/archive", get(show).post(archive))
}

impl From<ArchiveError> for Refused {
    fn from(error: ArchiveError) -> Self {
        match error {
            ArchiveError::Grown => ChangeError::Stale.into(),
            ArchiveError::Turn(error) => error.into(),
        }
    }
}

#[derive(Serialize)]
pub(super) struct Letter {
    id: String,
    kind: String,
    mine: bool,
    peer: String,
}

impl From<OpenLetter> for Letter {
    fn from(one: OpenLetter) -> Self {
        Self {
            id: one.id,
            kind: one.kind,
            mine: one.mine,
            peer: one.peer,
        }
    }
}

#[derive(Serialize)]
struct Leaving {
    /// 応答中なら、保管できない。先に止める
    answering: bool,
    letters: Vec<Letter>,
    unrecorded: usize,
    inputs: Vec<String>,
    /// 担当。WMHにつないでいなければ、欄ごと返さない
    #[serde(flatten)]
    seat: Option<super::actors::Seat>,
}

/// まだ保管していない会話。
fn open(screen: &Screen, who: ThreadId) -> Result<(), Refused> {
    match row(screen, who)?.archived_at {
        None => Ok(()),
        Some(_) => Err(Refused::blocked("もう保管してある")),
    }
}

async fn show(screen: Screen, Path(thread): Path<String>) -> Result<Json<Leaving>, Refused> {
    let who = talk(&thread)?;
    let work = move || {
        open(&screen, who)?;
        let found = screen.desk.read(|reader| reader.leaving(who))?;
        let mut seats = super::actors::seats(&screen.desk, &[(thread, false)]);
        let letters = found.letters.into_iter().map(Letter::from);
        Ok::<_, Refused>(Json(Leaving {
            answering: found.answering,
            letters: letters.collect(),
            unrecorded: found.unrecorded,
            inputs: found.inputs,
            seat: seats.pop().flatten(),
        }))
    };
    blocking(work).await?
}

/// 見る口が返したものを、そのまま渡す。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    letters: Vec<String>,
    inputs: Vec<String>,
    unrecorded: usize,
}

async fn archive(
    screen: Screen,
    Path(thread): Path<String>,
    Body(ask): Body<Ask>,
) -> Result<Json<Done>, Refused> {
    let (who, id) = (talk(&thread)?, number(&ask.operation, "操作")?);
    let caller = screen.caller();
    let work = move || {
        let input = json!({ "thread": thread, "letters": ask.letters, "inputs": ask.inputs,
                            "unrecorded": ask.unrecorded });
        let operation = Operation {
            id,
            name: "archive",
            caller: &caller,
            input: &input,
        };
        let seen = Seen {
            letters: ask.letters.into_iter().collect(),
            inputs: ask.inputs.into_iter().collect(),
            unrecorded: ask.unrecorded,
        };
        let save = |writer: &mut Writer| writer.archive(&operation, who, &seen);
        let (applied, peers) = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        // 応答はしていないので、開いたままのCLIを閉じる。裏の処理と予約は失われる
        let _ = screen.desk.talks.ask(|runner| runner.let_go(who));
        for one in peers.into_iter().chain([who]) {
            screen.desk.changes.thread(one);
        }
        Ok::<_, Refused>(Json(Done::from(applied)))
    };
    blocking(work).await?
}
