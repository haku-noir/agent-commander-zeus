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
use acz_rules::{Chooser, MessageId, MessageOp, Provider, Reader as For, Stopper, ThreadId};
use acz_runner::{Request, Runner};
use acz_store::{
    ActorWish, Applied, Fresh, GivenItem, LetterTask, NewThread, OpenError, Operation, Reader,
    Succeeding, TurnError, Ulid, Writer,
};
use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use serde::Serialize;
use serde_json::Value;
use tokio::time::Instant;

use super::Desk;
use super::changes::{Change, thread};
use super::http::{Hub, Refused, bearer, blocking, waiting};
use super::materials::{self, SeenTask};
use super::notes;
use super::succeed::Succeeded;
use super::talks::{Talks, settled};

pub use super::screens::Done;
pub use acz_cli::ask::{Asked, Claims};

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

impl Agent {
    /// pushの仲介役。受けられなければ、そのわけ。
    pub(super) async fn broker(&self) -> Result<Broker<Talks>, String> {
        self.desk.pushes.taken(self.until).await
    }

    /// 変える操作を、一度だけ行う。`name` は操作の名前で、同じ操作IDをほかの操作に使えば断る。
    pub async fn change<T: Serialize + Send + 'static, R: Send + 'static>(
        self,
        name: &'static str,
        asked: Asked<T>,
        act: impl FnOnce(&Acting<'_>, T) -> Result<R, Refused> + Send + 'static,
    ) -> Result<R, Refused> {
        let id: Ulid = asked
            .operation
            .parse()
            .map_err(|_| Refused::invalid("操作の番号が正しくない"))?;
        let input = serde_json::to_value(&asked.ask).map_err(|_| Refused::internal())?;
        blocking(move || {
            let provider = self.check(&asked.claims)?;
            let acting = Acting {
                desk: &self.desk,
                me: self.who,
                provider,
                id,
                name,
                input,
            };
            act(&acting, asked.ask)
        })
        .await?
    }

    /// 読む操作。会話の中身を返すときは、送ってよいかも確かめる（9章）。
    ///
    /// `read` に渡るのは、読む口、鍵の会話、そのプロバイダ。長くかかってもよい。
    pub async fn read<T: Send + 'static>(
        self,
        claims: Claims,
        read: impl FnOnce(&Reader, ThreadId, Option<String>) -> Result<T, OpenError> + Send + 'static,
    ) -> Result<T, Refused> {
        blocking(move || {
            let provider = self.check(&claims)?;
            let read = |reader: &Reader| read(reader, self.who, provider);
            Ok(self.desk.read_apart(read)?)
        })
        .await?
    }

    /// 自分の会話の材料を開く。`read` は、返すものと、渡したものの一覧に残す行を返す。返す前に残し、残せなければ
    /// 返さない（ACZ-24）。
    pub(super) async fn open<T: Send + 'static>(
        self,
        claims: Claims,
        read: impl FnOnce(&Desk, ThreadId, &str) -> Result<(T, Vec<GivenItem>), Refused>
        + Send
        + 'static,
    ) -> Result<T, Refused> {
        blocking(move || {
            let provider = self.check(&claims)?.ok_or_else(Refused::unknown_caller)?;
            let (answer, given) = read(&self.desk, self.who, &provider)?;
            let save = |writer: &mut Writer| writer.opened(self.who, given);
            match settled(self.desk.talks.ask(|runner| runner.save(save)))? {
                true => Ok(answer),
                false => Err(Refused::blocked("応答していない会話では使えない")),
            }
        })
        .await?
    }

    /// 名乗りを確かめ、鍵の会話のプロバイダを返す。
    fn check(&self, claims: &Claims) -> Result<Option<String>, Refused> {
        let who = self.who;
        let (row, actor) = self
            .desk
            .read(|reader| Ok((reader.thread_row(who)?, reader.thread_actor(who)?)))?;
        let row = row.ok_or_else(Refused::unknown_caller)?;
        let own = format!("acz:thread/{}", thread(who));
        checked(claims, &actor.unwrap_or(own), row.provider.as_deref())?;
        Ok(row.provider)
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
    provider: Option<String>,
    id: Ulid,
    name: &'static str,
    input: Value,
}

impl Acting<'_> {
    /// 操作する会話。
    pub fn me(&self) -> ThreadId {
        self.me
    }

    /// 済ませた後の様子を読む。会話の中身を返すときは、送ってよいかも確かめる（9章）。
    pub fn read<T>(
        &self,
        read: impl FnOnce(&Reader) -> Result<T, TurnError>,
    ) -> Result<T, TurnError> {
        self.desk.read(read)
    }

    /// 送る、返信する、取り下げる（M1、M2、M6）。`op` に渡るのは、新しい番号と、操作する会話。渡すのは本文だけで、
    /// 書いたTurnと、それまでに読んだ数は、保存の中で決まる。
    pub fn message(
        &self,
        op: impl FnOnce(MessageId, ThreadId) -> MessageOp,
        body: &str,
        task: Option<&LetterTask>,
    ) -> Result<Done, Refused> {
        let mut to = None;
        let done = self.once(|writer, operation| {
            let op = |new: &mut Fresh<'_, '_>| {
                let op = op(new.message(), self.me);
                if let MessageOp::Send { to: peer, .. } = op {
                    to = Some(peer);
                }
                op
            };
            writer.message_about(operation, self.me, op, body, task)
        });
        done.map_err(|why| match to {
            Some(to) => self.unseen(to, why),
            None => why,
        })
    }

    /// 前に受けた操作の送り直しか。相手の製品に尋ねる前に見る。前の結果は、相手が動いていなくても返す
    pub(super) fn is_again(&self) -> Result<bool, Refused> {
        Ok(self.desk.read(|reader| reader.knows_operation(self.id))?)
    }

    /// 操作する会話の担当として、そのプロバイダで読めるTaskを見る
    pub(super) fn look_at_task(&self, reference: &str) -> Result<SeenTask, Refused> {
        let actor = self.desk.read(|reader| reader.thread_actor(self.me))?;
        let provider = self.provider.as_deref();
        let peers = self.desk.here.peers.as_ref();
        materials::look_at_task(peers, reference, actor.as_deref(), provider)
    }

    pub(super) fn is_connected(&self, product: &str) -> bool {
        self.desk.is_connected(product)
    }

    /// 起動して、最初の依頼を送る。`profile` は、Profileの名前。`actor` は、付ける担当で、書かなければ初めの値。
    pub fn start(
        &self,
        new: &NewThread,
        profile: &str,
        actor: Option<ActorWish>,
        confirm: bool,
        request: &str,
    ) -> Result<Done, Refused> {
        let choosing = self.desk.choosing(actor);
        let done = self.once(|writer, operation| {
            writer.start_thread(
                operation, self.me, new, profile, &choosing, confirm, request,
            )
        });
        self.desk.actors.wake();
        done
    }

    /// 起動した相手を、担当の登録を待たずに、担当なしで始める（7章）。
    pub fn start_without_actor(&self, to: ThreadId) -> Result<Done, Refused> {
        let done =
            self.once(|writer, operation| writer.start_without_actor(operation, self.me, to));
        done.map_err(|why| self.unseen(to, why))
    }

    /// 起動した相手の担当を続けるか、替える（7章）。相手は止まり、続きは、新しい会話が行う。
    pub(super) fn succeed(&self, ask: &Succeeding<'_>, accept: bool) -> Result<Succeeded, Refused> {
        let caller = self.caller();
        let operation = Operation {
            id: self.id,
            name: self.name,
            caller: &caller,
            input: &self.input,
        };
        let ask = Succeeding {
            by: Chooser::Agent(self.me),
            choosing: self.desk.choosing(ask.choosing.wish.clone()),
            ..ask.clone()
        };
        let done = self.desk.succeed(&operation, &ask, accept);
        done.map_err(|why| self.unseen(ask.from, why))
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
        match settled(self.desk.talks.ask(stop)) {
            Ok(done) => Ok(self.told(done.into())),
            Err(why) => Err(self.unseen(to, why)),
        }
    }

    /// 操作する会話の、作業場所。
    pub fn workspace(&self) -> Result<Ulid, Refused> {
        let row = self.desk.read(|reader| reader.thread_row(self.me))?;
        let place = row.and_then(|row| row.workspace.parse().ok());
        place.ok_or_else(Refused::unknown_caller)
    }

    /// 何もできない相手への操作を、断った後の答え。
    ///
    /// 保存の中では、いつも「ない」と断る。`acz thread status` と `thread read` で読める会話なら、「ない」では
    /// 食い違うので、「権限がない」に替える。読めない会話は、ない会話と、文字まで同じ答えのままにする。
    /// もう断った後なので、読む時がずれても、許すことにはならない。値の計算は長いので、保存を待たせない所で行う。
    fn unseen(&self, to: ThreadId, why: Refused) -> Refused {
        let Some(provider) = self.provider.clone().filter(|_| why.is_not_found()) else {
            return why;
        };
        let reader = For::Ai(Provider(provider));
        // 確かめられなければ、「ない」のまま
        let seen = self.desk.read_apart(|open| open.is_readable(to, &reader));
        match seen.unwrap_or(false) {
            true => why.without_permission(),
            false => why,
        }
    }

    /// 送り直しと見分けるための、操作した会話。
    fn caller(&self) -> String {
        format!("acz:thread/{}", thread(self.me))
    }

    /// 相手のない操作。中で使うのは、[`Acting::me`] だけ
    pub fn apply<E: Into<Refused>>(
        &self,
        save: impl FnOnce(&mut Writer, &Operation<'_>) -> Result<Applied, E>,
    ) -> Result<Done, Refused> {
        self.once(save)
    }

    /// この操作を、画面の操作と共に使う手順に渡す
    pub(super) fn operation<T>(&self, run: impl FnOnce(&Desk, &Operation<'_>) -> T) -> T {
        let caller = self.caller();
        let operation = Operation {
            id: self.id,
            name: self.name,
            caller: &caller,
            input: &self.input,
        };
        run(self.desk, &operation)
    }

    /// 何度かに分けて保存する操作の、一回分。最後の一回を [`Acting::apply`] で行うまで、操作IDは残らない。
    pub(super) fn save<T, E: Into<Refused>>(
        &self,
        save: impl FnOnce(&mut Writer, &Operation<'_>) -> Result<T, E>,
    ) -> Result<T, Refused> {
        let caller = self.caller();
        let operation = Operation {
            id: self.id,
            name: self.name,
            caller: &caller,
            input: &self.input,
        };
        let save = |writer: &mut Writer| save(writer, &operation);
        settled(self.desk.talks.ask(|runner| runner.save(save)))
    }

    /// このプロバイダが、今の現在地を読めるか。
    pub fn reads_note(&self) -> Result<bool, Refused> {
        let Some(provider) = &self.provider else {
            return Ok(false);
        };
        Ok(notes::readable(self.desk, self.me, provider, false)?.is_some())
    }

    /// 会話の行のほかに変わったものを、画面に知らせる。
    pub fn tell(&self, change: Change) {
        self.desk.changes.tell(change);
    }

    fn once<R: Into<Done>, E: Into<Refused>>(
        &self,
        save: impl FnOnce(&mut Writer, &Operation<'_>) -> Result<R, E>,
    ) -> Result<Done, Refused> {
        let done = self.save(save)?;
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
