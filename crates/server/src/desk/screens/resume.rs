//! 中断した会話の、一括の再開の口。見る口が返した会話のうち、利用者が選んだものだけを再開する。

use std::collections::BTreeSet;

use acz_rules::ThreadId;
use acz_store::{Applied, Operation, Ulid, Writer};
use axum::Router;
use axum::routing::get;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::{MOST, number};
use crate::desk::http::{Body, Hub, Json, Refused, Screen, blocking};
use crate::desk::talks::settled;

pub(super) fn router() -> Router<Hub> {
    Router::new().route("/api/v1/resume", get(list).post(resume))
}

fn text(who: ThreadId) -> String {
    Ulid::from_number(who.0).to_string()
}

#[derive(Serialize)]
struct Cut {
    thread: String,
    turn: u64,
    why: String,
    at: String,
}

#[derive(Serialize)]
struct Targets {
    threads: Vec<Cut>,
}

/// 受領の後に中断して、ほかに止めている理由のない会話。
async fn list(screen: Screen) -> Result<Json<Targets>, Refused> {
    let work = move || {
        let found = screen.desk.read(|reader| reader.resumable())?;
        let threads = found.into_iter().map(|cut| Cut {
            thread: text(cut.thread),
            turn: cut.turn.0,
            why: cut.why,
            at: cut.ended_at,
        });
        let threads = threads.collect();
        Ok::<_, Refused>(Json(Targets { threads }))
    };
    blocking(work).await?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    operation: String,
    /// 画面が見ていた会話。ここにない会話は、再開しない
    threads: Vec<String>,
}

#[derive(Serialize)]
struct One {
    thread: String,
    /// 偽なら、もう対象でなくなっていた
    resumed: bool,
}

#[derive(Serialize)]
struct Resumed {
    threads: Vec<One>,
    /// 前に受けた操作の送り直し。何も変えていない
    again: bool,
}

async fn resume(screen: Screen, Body(ask): Body<Ask>) -> Result<Json<Resumed>, Refused> {
    let id = number(&ask.operation, "操作")?;
    if ask.threads.is_empty() || ask.threads.len() > MOST {
        let say = format!("会話は、1件から{MOST}件まで");
        return Err(Refused::invalid(say));
    }
    let asked = ask.threads.iter().map(|text| number(text, "会話"));
    let asked: Vec<ThreadId> = asked
        .map(|id| id.map(|id| ThreadId(id.number())))
        .collect::<Result<_, _>>()?;
    let caller = screen.caller();
    let work = move || {
        let input = json!({ "threads": ask.threads });
        let operation = Operation {
            id,
            name: "resume",
            caller: &caller,
            input: &input,
        };
        let save = |writer: &mut Writer| writer.resume_cut(&operation, &asked);
        let applied = settled(screen.desk.talks.ask(|runner| runner.save(save)))?;
        let (items, again) = match applied {
            Applied::First(items) => (items, false),
            Applied::Again(items) => (items, true),
        };
        let resumed: BTreeSet<String> = items.into_iter().map(|item| item.reference).collect();
        let threads = asked.into_iter().map(|who| {
            let thread = text(who);
            let resumed = resumed.contains(&format!("acz:thread/{thread}"));
            if resumed {
                screen.desk.changes.thread(who);
            }
            One { thread, resumed }
        });
        let threads = threads.collect();
        Ok::<_, Refused>(Json(Resumed { threads, again }))
    };
    blocking(work).await?
}
