//! 秘密を消す、端末の口（11章「秘密を消す」）。利用者が `acz redact` で呼ぶ。答えは `acz-cli` の `redact` が作り、直に
//! 行うときと同じになる。
//!
//! 実行係が動いているので、**必ず `Runner` を通す。** `Writer` を直に使うと、応答中の会話がメモリに持つ分が、後から
//! 保存されて戻る。

use acz_cli::redact::{Ask, Eraser, Memory, REDACT_PATH, Reply, carry_out};
use acz_rules::ThreadId;
use acz_runner::{Memory as Held, Runner};
use acz_store::{Look, RedactError, Redacted, Secrets, StoreError, Ulid, Wish};
use axum::Router;
use axum::routing::post;

use super::http::{Hub, Json, Quiet, Refused, Terminal, blocking, record_internal};

pub fn router() -> Router<Hub> {
    Router::new().route(REDACT_PATH, post(redact))
}

pub(super) struct ByRunner<'a> {
    pub runner: &'a Runner,
    /// 途中で終えた。行われたか分からない。
    pub stopped: bool,
}

impl ByRunner<'_> {
    /// 終えたときの中身は使わない。`stopped` を見て、別に答える。
    fn stop(&mut self) -> RedactError {
        self.stopped = true;
        StoreError::Busy.into()
    }
}

fn named(memory: Held) -> Memory {
    let names = |all: Vec<ThreadId>| {
        let name = |who: ThreadId| format!("acz:thread/{}", Ulid::from_number(who.0));
        all.into_iter().map(name).collect()
    };
    Memory {
        silent: names(memory.silent),
        held: names(memory.held),
        answering: names(memory.answering),
    }
}

/// 保存の失敗は、呼んだ側に決まった文で返るので、記録にわけの種類を残す
fn record(error: &StoreError) {
    if error.code() == "internal" {
        record_internal(&error.sort());
    }
}

impl Eraser for ByRunner<'_> {
    fn look(&mut self, secrets: &Secrets) -> Result<(Look, Memory), RedactError> {
        let looked = self.runner.look_for(secrets).map_err(|_| self.stop())?;
        let (look, memory) = looked.inspect_err(record)?;
        Ok((look, named(memory)))
    }

    fn redact(&mut self, wish: Wish) -> Result<(Option<Redacted>, Memory), RedactError> {
        let cleared = self.runner.redact(wish).map_err(|_| self.stop())?;
        let cleared = cleared.inspect_err(|why| {
            if let RedactError::Store(error) = why {
                record(error);
            }
        })?;
        Ok((cleared.done, named(cleared.memory)))
    }
}

/// 終わるまで返さない。呼んだ側がいなくなっても、始めた消去は終わりまで行う。
async fn redact(Terminal(desk): Terminal, Quiet(ask): Quiet<Ask>) -> Result<Json<Reply>, Refused> {
    let work = move || {
        let user = desk.read_apart(|reader| reader.user_actor())?;
        let answer = desk.talks.ask(|runner| {
            let stopped = false;
            let mut eraser = ByRunner { runner, stopped };
            let reply = carry_out(ask, user.as_deref(), &mut eraser);
            (!eraser.stopped).then_some(reply)
        });
        answer.flatten().ok_or_else(Refused::unavailable)
    };
    blocking(work).await?.map(Json)
}
