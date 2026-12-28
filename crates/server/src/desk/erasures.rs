//! 同じ文字列を、WMH、KBP、ACZから消す、画面の仕事（docs/DETAIL.md 11章「秘密を消す」）。見る所と消す所は、端末と同じ部品
//! （`acz-cli` の `everywhere`）。ここは、見せたものを覚え、裏で消し始める。
//!
//! 見たときの文字列と同じかを、メモリだけにある、始めるたびに変わる鍵の照合値で確かめる。打ち間違いは、製品には「0件で
//! 終わった」に見えるので、呼ぶ前に断る。

use std::collections::hash_map::RandomState;
use std::collections::{BTreeSet, VecDeque};
use std::hash::BuildHasher;
use std::ops::Deref;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use acz_cli::everywhere::{Home, Job, Looked, ORDER, Shown, look_everywhere};
use acz_cli::redact::{Eraser, Memory, Reply, Word, erase_own};
use acz_store::{
    ErasingSide, Everywhere, Look, Notice, Reader, RedactError, Secrets, SideState, Source,
    SystemSource, TurnError, Ulid, Wish, pending_erasures,
};
use serde_json::{Value, json};

use super::Desk;
use super::changes::Change;
use super::http::Refused;
use super::peers::Peers;
use super::redact::ByRunner;

/// 見たものを覚えておく数。文字列は入らない
const KEPT: usize = 8;

/// 見せたもの。
#[derive(Clone)]
struct Seen {
    number: Ulid,
    same: u64,
    of: Option<Ulid>,
    shown: Shown,
}

#[derive(Default)]
pub struct Erasures {
    key: RandomState,
    seen: Mutex<VecDeque<Seen>>,
    /// 今、消している操作と製品。同時には一つだけ
    now: Mutex<Option<(Ulid, &'static str, Instant)>>,
}

fn locked<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Erasures {
    /// 今消している操作と製品と、その製品を始めてからの時間
    pub fn now(&self) -> Option<(Ulid, &'static str, Duration)> {
        locked(&self.now).map(|(op, product, since)| (op, product, since.elapsed()))
    }

    /// 消しているものがあれば偽
    fn begin(&self, op: Ulid) -> bool {
        let mut now = locked(&self.now);
        let free = now.is_none();
        if free {
            *now = Some((op, ORDER[0], Instant::now()));
        }
        free
    }
}

/// 消す頼み。
pub struct Start {
    pub op: Ulid,
    pub word: Word,
    pub seen: Ulid,
    /// 続きなら `None`。初めのものを使う
    pub reason: Option<String>,
    pub accept: BTreeSet<String>,
    pub attachments: Vec<Ulid>,
}

fn number() -> Result<Ulid, Refused> {
    let mut source = SystemSource;
    let random = source.random().map_err(|_| Refused::internal())?;
    let random = random.iter().fold(0, |n, byte| n << 8 | u128::from(*byte));
    Ok(Ulid::from_number(
        u128::from(source.now_ms()) << 80 | random,
    ))
}

impl Desk {
    /// 実行係に頼む。サーバーを終えていれば断る
    pub(super) fn by_runner<T>(
        &self,
        work: impl FnOnce(&mut ByRunner<'_>) -> T,
    ) -> Result<T, Refused> {
        let done = self.talks.ask(|runner| {
            let stopped = false;
            let mut eraser = ByRunner { runner, stopped };
            let done = work(&mut eraser);
            (!eraser.stopped).then_some(done)
        });
        done.flatten().ok_or_else(Refused::unavailable)
    }
}

impl Home for Desk {
    type Stop = Refused;

    fn broken() -> Refused {
        Refused::internal()
    }

    fn wrong(say: String) -> Refused {
        Refused::invalid(say)
    }

    fn peers(&self) -> Option<&Peers> {
        self.here.peers.as_ref()
    }

    fn is_linked(&self, product: &str) -> bool {
        self.is_connected(product)
    }

    fn user(&self, product: &str) -> Result<Option<String>, Refused> {
        Ok(match product {
            "acz" => self.read_apart(|reader| reader.user_actor())?,
            name => self.read_apart(|reader| reader.acting_user(name))?,
        })
    }

    fn look(&self, secrets: &Secrets) -> Result<Result<(Look, Memory), RedactError>, Refused> {
        self.by_runner(|eraser| eraser.look(secrets))
    }

    fn erase(&self, wish: Wish) -> Result<Reply, Refused> {
        self.by_runner(|eraser| erase_own(wish, eraser))
    }

    fn has_redacted(&self, op: Ulid) -> Result<bool, Refused> {
        Ok(self.read(|reader| reader.has_redacted(op))?)
    }

    fn stopped(&self) -> Result<Vec<Ulid>, Refused> {
        let all = pending_erasures(&self.here.data).map_err(TurnError::from)?;
        let all = all.into_iter().filter(|one| one.waits_for.is_empty());
        Ok(all.filter_map(|one| one.op?.parse().ok()).collect())
    }

    fn before(&self, op: Ulid) -> Result<Option<Everywhere>, Refused> {
        Ok(self.read(|reader| reader.everywhere_of(op))?)
    }

    fn begin(
        &self,
        op: Ulid,
        reason: &str,
        sides: &[(&'static str, Option<u64>)],
    ) -> Result<(), Refused> {
        self.save(|writer| {
            let begun = writer.begin_everywhere(op, reason, sides);
            begun.map(|_| ()).map_err(TurnError::from)
        })
    }

    fn note(
        &self,
        op: Ulid,
        product: &str,
        state: SideState,
        result: Option<&Value>,
    ) -> Result<(), Refused> {
        self.save(|writer| {
            let noted = writer.note_side(op, product, state, result);
            noted.map_err(TurnError::from)
        })?;
        self.changes.tell(Change::Erasures);
        Ok(())
    }

    fn alone<T>(&self, op: Ulid, work: impl FnOnce() -> T) -> Result<T, Refused> {
        if !self.erasures.begin(op) {
            return Err(busy());
        }
        let running = Running(self);
        let done = work();
        drop(running);
        self.tell_unfinished_erasures();
        Ok(done)
    }

    fn now(&self, op: Ulid, product: &'static str) {
        *locked(&self.erasures.now) = Some((op, product, Instant::now()));
        self.changes.tell(Change::Erasures);
    }
}

impl Desk {
    /// 3製品を、同時に見る。何も変えず、何も残さない
    pub(super) fn look_everywhere(&self, word: &Word) -> Result<Looked, Refused> {
        look_everywhere(self, word)
    }

    /// 見たものを覚え、消すときに渡してもらう番号を返す
    pub(super) fn keep_seen(
        &self,
        looked: &Looked,
        word: &Word,
        of: Option<Ulid>,
    ) -> Result<Ulid, Refused> {
        let number = number()?;
        let mut all = locked(&self.erasures.seen);
        all.truncate(KEPT - 1);
        all.push_front(Seen {
            number,
            same: self.erasures.key.hash_one(word.text()),
            of,
            shown: looked.into(),
        });
        Ok(number)
    }

    /// 消し始める。終わりを待たない。返すのは、製品ごとの様子
    pub(super) fn erase_everywhere(self: &Arc<Self>, ask: Start) -> Result<Everywhere, Refused> {
        let before = self.before(ask.op)?;
        let resumed = ask.reason.is_none();
        if self.erasures.now().is_some_and(|(op, ..)| op == ask.op) || before.is_some() && !resumed
        {
            // 送り直し
            return before.ok_or_else(Refused::internal);
        }
        if resumed && before.is_none() {
            return Err(Refused::not_found("その消去はない"));
        }
        let secrets = ask.word.secrets().map_err(Refused::invalid)?;
        let seen = locked(&self.erasures.seen)
            .iter()
            .find(|one| one.number == ask.seen)
            .cloned();
        let seen = seen.filter(|seen| seen.of == before.as_ref().map(|_| ask.op));
        let seen =
            seen.ok_or_else(|| Refused::conflict("見てから時間がたっている。もう一度見て決める"))?;
        if seen.same != self.erasures.key.hash_one(ask.word.text()) {
            return Err(Refused::conflict(
                "見たときと違う文字列が渡された。まだ何も消していない",
            ));
        }
        if ask
            .reason
            .as_ref()
            .is_some_and(|reason| secrets.touches(reason))
        {
            return Err(Refused::invalid(
                "わけに、消す文字列か、その一部が入っている。わけは、ほかの製品にも渡して残す",
            ));
        }
        let (reason, names): (String, Vec<&'static str>) = match (&before, ask.reason) {
            (Some(before), _) => {
                let left = before.products.iter().filter(|one| !one.is_done());
                let left: BTreeSet<&str> = left.map(|one| one.product.as_str()).collect();
                let names = ORDER
                    .into_iter()
                    .filter(|name| left.contains(name))
                    .collect();
                (before.reason.clone(), names)
            }
            (None, Some(reason)) => (
                reason,
                ORDER
                    .into_iter()
                    .filter(|name| seen.shown.sides.contains_key(name))
                    .collect(),
            ),
            (None, None) => return Err(Refused::not_found("その消去はない")),
        };
        if names.is_empty() {
            return before.ok_or_else(Refused::internal);
        }
        if seen.shown.is_blind(&names) {
            return Err(Refused::blocked(
                "ACZのデータを、終わりまで読めない。まだ何も消していない",
            ));
        }
        let needs = seen.shown.needs(&names, &ask.accept);
        if !needs.is_empty() {
            let say = "消し切れない所がある。見直すか、残ることを承知して、ほかを先に消す";
            return Err(Refused::needs(&needs, say));
        }
        if !self.erasures.begin(ask.op) {
            return Err(busy());
        }
        // ここから先は、どう終わっても、次を始められるようにする
        let running = Running(self.clone());
        if before.is_none() {
            let sides = seen.shown.counts(&names);
            self.begin(ask.op, &reason, &sides)?;
        }
        let told = self.before(ask.op)?.ok_or_else(Refused::internal)?;
        let job = Job {
            op: ask.op,
            word: ask.word,
            seen: seen.shown,
            reason,
            accept_unreachable: ask.accept.contains(acz_cli::everywhere::UNREACHABLE),
            attachments: ask.attachments,
            before: before.unwrap_or_else(|| told.clone()),
            resumed,
        };
        let work = move || {
            let running = running;
            // 残せないのは、サーバーが終わるとき
            if job.run(&*running.0, &names) {
                running.0.tell_unfinished_erasures();
            }
        };
        let made = std::thread::Builder::new()
            .name("acz-erase".into())
            .spawn(work);
        made.map_err(|_| Refused::internal())?;
        Ok(told)
    }

    /// 終わらない消去を閉じる。残っているかもしれないと知った利用者だけが呼ぶ。消している間は断る
    pub(super) fn close_erasure(&self, op: Ulid) -> Result<Everywhere, Refused> {
        let row = || {
            let row = self.read(|reader| reader.everywhere_of(op))?;
            row.ok_or_else(|| Refused::not_found("その消去はない"))
        };
        // 書き終えるまで、続きを始めさせない
        let now = locked(&self.erasures.now);
        if now.is_some_and(|(running, ..)| running == op) {
            return Err(Refused::blocked("消している間は、閉じられない"));
        }
        let before = row()?;
        self.save(|writer| writer.close_everywhere(&before).map_err(TurnError::from))?;
        drop(now);
        self.changes.tell(Change::Erasures);
        row()
    }

    /// 終わっていない消去を、利用者に知らせる。同じ様子のうちは、一度だけ
    pub(super) fn tell_unfinished_erasures(&self) {
        let all = self.read(Reader::everywhere).unwrap_or_default();
        for one in &all {
            let open = |one: &&ErasingSide| !one.is_done() && !one.is_closed();
            let left: Vec<_> = one.products.iter().filter(open).collect();
            let Some(at) = left.iter().map(|one| &one.updated_at).max() else {
                continue;
            };
            let names: Vec<_> = left
                .iter()
                .map(|one| json!({ "product": one.product, "state": one.state }))
                .collect();
            let notice = Notice {
                kind: "erasure_unfinished".into(),
                thread: None,
                body: json!({ "op": one.op, "products": names }),
                once: Some(format!("erasure_unfinished:{}:{at}", one.op)),
            };
            // 知らせを残せなくても、様子は一覧に残っている
            if matches!(self.save(|writer| writer.tell_user(&notice)), Ok(true)) {
                self.changes.tell(Change::Notices);
            }
        }
    }
}

/// 消している印。落とすと、次を始められる。
struct Running<D: Deref<Target = Desk>>(D);

fn busy() -> Refused {
    Refused::blocked("ほかの消去が進んでいる。終わってから行う")
}

impl<D: Deref<Target = Desk>> Drop for Running<D> {
    fn drop(&mut self) {
        *locked(&self.0.erasures.now) = None;
        self.0.changes.tell(Change::Erasures);
    }
}
