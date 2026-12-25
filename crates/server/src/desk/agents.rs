//! 会話からの操作の入口（7章、11章）。
//!
//! 順番：会話の鍵 → 名乗りの確かめ → 送り直しの照合 → 権限 → 保存。鍵と名乗りはここで、後の三つは `acz-store` の
//! 一つの保存の中で確かめる。名乗りを先に見るのは、別の相手を名乗った送り直しに、前の返事を渡さないため。
//!
//! 口を足すときは、本文を [`Asked`] で受け、[`Agent::change`] に渡す。保存できるのは [`Acting`] の操作だけで、どれも
//! 鍵の会話の操作として行う。画面のための口（`Desk` と `Writer`）は、ここから取り出せない。

use std::collections::BTreeSet;
use std::sync::Arc;

use acz_broker::Broker;
use acz_rules::{MessageId, MessageOp, Stopper, ThreadId};
use acz_runner::{Request, Runner};
use acz_store::{Fresh, NewThread, Once, Operation, Reader, TurnError, Ulid, With, Writer};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::time::Instant;

use super::Desk;
use super::changes::thread;
use super::http::{Hub, Refused, bearer, blocking, waiting};
use super::talks::{Talks, settled};

pub use super::screens::Done;

/// 会話の鍵を付けた呼び出し。どの会話かは、鍵だけから決める（ACZ-38）。
pub struct Agent {
    desk: Arc<Desk>,
    pub who: ThreadId,
    /// 答えを待たせてよい時刻。
    until: Instant,
}

impl FromRequestParts<Hub> for Agent {
    type Rejection = Refused;

    async fn from_request_parts(parts: &mut Parts, hub: &Hub) -> Result<Self, Refused> {
        let until = waiting();
        let key = bearer(&parts.headers).ok_or_else(Refused::unknown_caller)?;
        let desk = hub.desk(until).await?;
        let who = desk.keys.who(key).ok_or_else(Refused::unknown_caller)?;
        Ok(Self { desk, who, until })
    }
}

/// `acz` が、引数と環境変数で受け取った名乗り。使うのは鍵の会話だけで、ここでは、違っていないかだけを見る。
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default, deny_unknown_fields)]
pub struct Claims {
    /// `--as`。
    pub actor: Option<String>,
    /// `--for` か `ACZ_FOR`。`ai:<プロバイダ>`、または `ai`。
    pub reader: Option<String>,
}

/// 変える操作の本文。`ask` が、操作ごとの中身。
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Asked<T> {
    /// 操作ID。返事がなければ、同じもので送り直す。
    pub operation: String,
    #[serde(default)]
    pub claims: Claims,
    pub ask: T,
}

impl Agent {
    /// pushの仲介役。受けられなければ、そのわけ。
    pub(super) async fn broker(&self) -> Result<Broker<Talks>, String> {
        self.desk.pushes.taken(self.until).await
    }

    /// 変える操作を、一度だけ行う。`name` は操作の名前で、同じ操作IDをほかの操作に使えば断る。
    pub async fn change<T: Serialize + Send + 'static>(
        self,
        name: &'static str,
        asked: Asked<T>,
        act: impl FnOnce(&Acting<'_>, T) -> Result<Done, Refused> + Send + 'static,
    ) -> Result<Done, Refused> {
        let id: Ulid = asked
            .operation
            .parse()
            .map_err(|_| Refused::invalid("操作の番号が正しくない"))?;
        let input = serde_json::to_value(&asked.ask).map_err(|_| Refused::internal())?;
        blocking(move || {
            self.check(&asked.claims)?;
            let acting = Acting {
                desk: &self.desk,
                me: self.who,
                id,
                name,
                input,
            };
            act(&acting, asked.ask)
        })
        .await?
    }

    /// 読む操作。会話の中身を返すときは、送ってよいかも確かめる（9章）。
    pub async fn read<T: Send + 'static>(
        self,
        claims: Claims,
        read: impl FnOnce(&Reader, ThreadId) -> Result<T, TurnError> + Send + 'static,
    ) -> Result<T, Refused> {
        blocking(move || {
            self.check(&claims)?;
            Ok(self.desk.read(|reader| read(reader, self.who))?)
        })
        .await?
    }

    fn check(&self, claims: &Claims) -> Result<(), Refused> {
        let who = self.who;
        let (row, actor) = self
            .desk
            .read(|reader| Ok((reader.thread_row(who)?, reader.thread_actor(who)?)))?;
        let row = row.ok_or_else(Refused::unknown_caller)?;
        let own = format!("acz:thread/{}", thread(who));
        checked(claims, &actor.unwrap_or(own), row.provider.as_deref())
    }
}

/// 名乗りは、渡したものと同じでなければならない。読む相手だけは、`ai` に狭められる。
fn checked(claims: &Claims, actor: &str, provider: Option<&str>) -> Result<(), Refused> {
    if claims.actor.as_ref().is_some_and(|named| named != actor) {
        let say = "ほかの担当を名乗ることはできない。`--as` を外す";
        return Err(Refused::not_permitted(say));
    }
    let given = provider.map(|provider| format!("ai:{provider}"));
    let other = |named: &&String| *named != "ai" && Some(*named) != given.as_ref();
    if claims.reader.as_ref().filter(other).is_some() {
        let say = "渡された読む相手を、ほかの相手に替えることはできない。`--for` を外す";
        return Err(Refused::not_permitted(say));
    }
    Ok(())
}

/// 名乗りを確かめ終えた、一回の操作。送り直しの照合と権限は、保存の中で確かめる。
pub struct Acting<'a> {
    desk: &'a Desk,
    me: ThreadId,
    id: Ulid,
    name: &'static str,
    input: Value,
}

impl Acting<'_> {
    /// 送る、返信する、取り下げる（M1、M2、M6）。`op` に渡るのは、新しい番号と、操作する会話。
    pub fn message(
        &self,
        op: impl FnOnce(MessageId, ThreadId) -> MessageOp,
        with: &With,
    ) -> Result<Done, Refused> {
        self.once(|writer, operation| {
            let op = |new: &mut Fresh<'_, '_>| op(new.message(), self.me);
            writer.message_by(operation, self.me, op, with)
        })
    }

    /// 起動して、最初の依頼を送る。
    pub fn start(&self, new: &NewThread, confirm: bool, request: &With) -> Result<Done, Refused> {
        self.once(|writer, operation| {
            writer.start_thread(operation, self.me, new, confirm, request)
        })
    }

    /// 相手を止める（T12、T7）。応答の終わりは待たない。
    pub fn stop(&self, to: ThreadId) -> Result<Done, Refused> {
        let request = Request {
            id: self.id,
            name: self.name.into(),
            caller: self.caller(),
            input: self.input.clone(),
        };
        let stop = |runner: &Runner| runner.stop(to, Stopper::Thread(self.me), request);
        Ok(self.told(settled(self.desk.talks.ask(stop))?.into()))
    }

    /// 送り直しと見分けるための、操作した会話。
    fn caller(&self) -> String {
        format!("acz:thread/{}", thread(self.me))
    }

    fn once<E: Into<Refused>>(
        &self,
        save: impl FnOnce(&mut Writer, &Operation<'_>) -> Result<Once, E>,
    ) -> Result<Done, Refused> {
        let caller = self.caller();
        let operation = Operation {
            id: self.id,
            name: self.name,
            caller: &caller,
            input: &self.input,
        };
        let save = |writer: &mut Writer| save(writer, &operation);
        let done = settled(self.desk.talks.ask(|runner| runner.save(save)))?;
        Ok(self.told(done.into()))
    }

    /// 変わった会話を、画面に知らせる。
    fn told(&self, done: Done) -> Done {
        let threads = done.items.iter().filter_map(|item| {
            let id = item.reference.strip_prefix("acz:thread/")?;
            id.split('#').next()?.parse::<Ulid>().ok()
        });
        let threads: BTreeSet<Ulid> = threads.collect();
        for one in threads {
            self.desk.changes.thread(ThreadId(one.number()));
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn acz_28_a_claim_must_be_what_was_given() {
        let claim = |actor: Option<&str>, reader: Option<&str>| {
            let claims = Claims {
                actor: actor.map(Into::into),
                reader: reader.map(Into::into),
            };
            checked(&claims, "wmh:actor/1", Some("codex")).is_ok()
        };
        assert!(claim(None, None));
        assert!(claim(Some("wmh:actor/1"), Some("ai:codex")));
        assert!(claim(None, Some("ai")), "狭めるのはよい");
        for (actor, reader) in [
            (Some("wmh:actor/2"), None),
            (Some(""), None),
            (None, Some("ai:claude")),
            (None, Some("human")),
            (None, Some("index")),
            (None, Some("")),
        ] {
            assert!(!claim(actor, reader), "{actor:?} {reader:?}");
        }
    }
}
