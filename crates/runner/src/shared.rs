//! スレッドの間で共に使うもの。
//!
//! 鍵は、`db` の中、`desk`、`troubles`、`linked`、`quotas`、`leaving` の六つだけ。同時には持たない。持ったまま、接続と、外から渡された口を呼ばない。
//! 例外は一つで、`db` の中から `desk` を見る（[`Runner::save_alone`](crate::Runner::save_alone)）。逆の順では、どこでも持たない。

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::Instant;

use acz_provider_traits::ProviderQuotaSnapshot;
use acz_provider_traits::link::{Connector, NewToken, Token};
use acz_rules::{Hold, Op, ThreadId};
use acz_store::{Notice, ResultStore, Source, SystemSource, TurnError, With};
use serde_json::json;

use crate::db::{Db, End, Fault};
use crate::limits::QuotaRead;
use crate::owner::{Msg, Owner};
use crate::quota::Quotas;
use crate::{Gate, LinkState, News, Scene, Waits};

/// 探す係への合図。取りこぼしても、次に探すときに見つかる。
pub(crate) enum Wake {
    Look,
    /// 利用枠を読み終えた。
    Quota {
        provider: String,
        read: QuotaRead,
    },
    Stop,
}

#[derive(Default)]
struct Troubles {
    /// 持ち主が異常に終わった。応答が一つ終われば消える。
    stumbles: u32,
    /// 1バイトも書けなかった。入力が受領されれば消える。
    unwritten: u32,
}

/// 動いている持ち主。
pub(crate) struct Seat {
    inbox: Sender<Msg>,
    pub thread: Option<JoinHandle<()>>,
    number: u64,
}

pub(crate) struct Shared {
    pub db: Db,
    pub results: ResultStore,
    pub connectors: HashMap<String, Arc<dyn Connector>>,
    pub scene: Arc<dyn Scene>,
    pub gate: Arc<dyn Gate>,
    pub news: Box<dyn Fn(News) + Send + Sync>,
    pub waits: Waits,
    pub new_token: NewToken,
    pub wake: Sender<Wake>,
    desk: Mutex<HashMap<ThreadId, Seat>>,
    /// 席が空いた。
    left: Condvar,
    /// 続けて起きたことの回数。持ち主は、接続が閉じると席を外すので、ここで覚える。
    troubles: Mutex<HashMap<ThreadId, Troubles>>,
    /// 接続の今の様子。持ち主が、変わるたびに書く。
    linked: Mutex<HashMap<ThreadId, LinkState>>,
    quotas: Mutex<Quotas>,
    /// 計画した停止の途中。新しいものを始めない。応答を待つのは、この時刻まで。
    leaving: Mutex<Option<Instant>>,
    counter: AtomicU64,
    /// 新しい持ち主を作らない。
    over: AtomicBool,
    fatal: OnceLock<String>,
}

/// 自分から始まった応答に付ける番号。接続の中で呼ばれるので、DBには触れない。
pub(crate) fn random_tokens() -> NewToken {
    Arc::new(|| {
        let mut source = SystemSource;
        let random = source.random().unwrap_or_default();
        let random = random.iter().fold(0, |n, b| n << 8 | u128::from(*b));
        Token(u128::from(source.now_ms()) << 80 | random)
    })
}

fn locked<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) struct Made {
    pub db: Db,
    pub results: ResultStore,
    pub connectors: HashMap<String, Arc<dyn Connector>>,
    pub scene: Arc<dyn Scene>,
    pub gate: Arc<dyn Gate>,
    pub news: Box<dyn Fn(News) + Send + Sync>,
    pub waits: Waits,
    pub wake: Sender<Wake>,
}

impl Shared {
    pub fn new(made: Made) -> Self {
        Self {
            db: made.db,
            results: made.results,
            connectors: made.connectors,
            scene: made.scene,
            gate: made.gate,
            news: made.news,
            waits: made.waits,
            new_token: random_tokens(),
            wake: made.wake,
            desk: Mutex::default(),
            left: Condvar::new(),
            troubles: Mutex::default(),
            linked: Mutex::default(),
            quotas: Mutex::default(),
            leaving: Mutex::default(),
            counter: AtomicU64::new(0),
            over: AtomicBool::new(false),
            fatal: OnceLock::new(),
        }
    }

    pub fn number(&self) -> u64 {
        self.counter.fetch_add(1, Ordering::Relaxed)
    }

    pub fn poke(&self) {
        let _ = self.wake.send(Wake::Look);
    }

    pub fn is_over(&self) -> bool {
        self.over.load(Ordering::SeqCst)
    }

    pub fn fatal_reason(&self) -> Option<&str> {
        self.fatal.get().map(String::as_str)
    }

    /// 持ち主に渡す。いなければ作る。実行係を止めた後なら偽。
    pub fn tell(self: &Arc<Self>, who: ThreadId, msg: Msg) -> bool {
        let mut desk = locked(&self.desk);
        if self.is_over() {
            return false;
        }
        let seat = desk.entry(who).or_insert_with(|| {
            let (inbox, received) = channel();
            let (shared, me) = (self.clone(), inbox.clone());
            let number = self.number();
            let thread = std::thread::Builder::new()
                .name("acz-talk".into())
                .spawn(move || shared.host(who, number, |s| Owner::new(who, s, me, received)))
                .ok();
            Seat {
                inbox,
                thread,
                number,
            }
        });
        let sent = seat.thread.is_some() && seat.inbox.send(msg).is_ok();
        if seat.thread.is_none() {
            // スレッドを作れなかった。次に探すときに、もう一度試す
            desk.remove(&who);
        }
        sent
    }

    /// 何も持っていない持ち主が、受け箱も空なら席を外す。渡す側と同じ鍵の中で確かめるので、
    /// 渡されたものを読まずに終わることはない。
    pub fn leave(&self, who: ThreadId, empty: impl FnOnce() -> bool) -> bool {
        let mut desk = locked(&self.desk);
        // 止める途中なら、席は止める側が持っている
        if self.is_over() || !empty() {
            return false;
        }
        desk.remove(&who);
        self.left.notify_all();
        true
    }

    /// 持ち主のスレッドの本体。続けられずに終わったら、その会話だけの後始末（T10）をしてから席を空ける。
    fn host(self: Arc<Self>, who: ThreadId, number: u64, make: impl FnOnce(Arc<Self>) -> Owner) {
        let owner = make(self.clone());
        // 持ち主が持っていた接続は、抜けるときに閉じる
        let run = std::panic::AssertUnwindSafe(move || owner.run());
        let ended = std::panic::catch_unwind(run);
        // 自分から席を外したときは、もう消してある。ここで消すと、次の持ち主が書いたものを消し得る
        if !matches!(ended, Ok(Ok(()))) || self.is_over() {
            self.show_link(who, None);
        }
        let what = match ended {
            Ok(Ok(())) => return,
            Ok(Err(End::Fatal(why))) => return self.stop_all(why),
            Ok(Err(End::Odd(what))) => what,
            Ok(Err(End::Broken(found))) => format!("DBの中身が食い違っている: {found:?}"),
            Err(panic) => {
                let text = panic.downcast_ref::<String>().map(String::as_str);
                let text = text.or(panic.downcast_ref::<&str>().copied());
                format!("異常に終わった: {}", text.unwrap_or("わけは分からない"))
            }
        };
        if let Err(why) = self.settle(who, &what) {
            return self.stop_all(why);
        }
        let mut desk = locked(&self.desk);
        if desk.get(&who).is_some_and(|seat| seat.number == number) {
            desk.remove(&who);
            self.left.notify_all();
        }
        drop(desk);
        (self.news)(News::OwnerFailed { thread: who, what });
        self.poke();
    }

    /// 接続の様子を、画面が読める所に置く。
    pub fn show_link(&self, thread: ThreadId, now: Option<LinkState>) {
        let mut linked = locked(&self.linked);
        let before = match now {
            Some(now) => linked.insert(thread, now),
            None => linked.remove(&thread),
        };
        drop(linked);
        if before != now {
            (self.news)(News::Linked { thread, now });
        }
    }

    pub fn links(&self) -> HashMap<ThreadId, LinkState> {
        locked(&self.linked).clone()
    }

    /// 席のある会話。
    pub fn seated(&self) -> Vec<ThreadId> {
        locked(&self.desk).keys().copied().collect()
    }

    pub fn learn_quota(&self, provider: &str, told: &ProviderQuotaSnapshot, fresh: &[String]) {
        locked(&self.quotas).learn(provider, told, fresh);
    }

    pub fn quotas(&self) -> Quotas {
        locked(&self.quotas).clone()
    }

    /// 計画した停止なら、応答を待つ時刻。
    pub fn leaving(&self) -> Option<Instant> {
        *locked(&self.leaving)
    }

    /// 計画した停止を始め、いる持ち主に伝える。後から席に着く持ち主は、始めに自分で見る。もう始めていれば、
    /// 早い方の時刻にする。
    pub fn leave_all(&self, until: Instant) {
        {
            let mut leaving = locked(&self.leaving);
            *leaving = Some(leaving.map_or(until, |before| before.min(until)));
        }
        for seat in locked(&self.desk).values() {
            let _ = seat.inbox.send(Msg::Leave);
        }
    }

    /// 今いる持ち主のすべてに渡す。返すのは、渡した相手。新しい持ち主は作らない。
    pub fn tell_seated(&self, msg: impl Fn() -> Msg) -> Vec<ThreadId> {
        let desk = locked(&self.desk);
        let told = desk.iter().filter(|(_, seat)| {
            // 送れなければ、もう終わっている。持っていたものは、残っていない
            seat.inbox.send(msg()).is_ok()
        });
        told.map(|(who, _)| *who).collect()
    }

    /// 席がすべて空くのを待つ。返すのは、`until` を過ぎても残った数。
    pub fn wait_empty(&self, until: Instant) -> usize {
        self.wait_seats(until, |desk| desk.keys().copied().collect())
            .len()
    }

    /// `who` の席が空くのを待つ。返すのは、`until` を過ぎても残ったもの。
    pub fn wait_gone(&self, who: &[ThreadId], until: Instant) -> Vec<ThreadId> {
        self.wait_seats(until, |desk| {
            let left = who.iter().filter(|who| desk.contains_key(who));
            left.copied().collect()
        })
    }

    fn wait_seats(
        &self,
        until: Instant,
        left: impl Fn(&HashMap<ThreadId, Seat>) -> Vec<ThreadId>,
    ) -> Vec<ThreadId> {
        let mut desk = locked(&self.desk);
        loop {
            let wait = until.saturating_duration_since(Instant::now());
            let left = left(&desk);
            if left.is_empty() || wait.is_zero() || self.is_over() {
                return left;
            }
            let waited = self.left.wait_timeout(desk, wait);
            desk = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }

    fn settle(&self, who: ThreadId, what: &str) -> Result<(), String> {
        let again = {
            let mut troubles = locked(&self.troubles);
            let mine = troubles.entry(who).or_default();
            mine.stumbles += 1;
            mine.stumbles > 1
        };
        let notice = Notice {
            kind: "owner_failed".into(),
            thread: Some(who),
            body: json!({ "what": what, "stopped": again }),
            once: None,
        };
        let done = self.db.ask(|writer| {
            writer.restart_thread(who)?;
            if !again {
                return writer.tell_user(&notice).map(|_| ());
            }
            let with = With {
                notices: vec![notice.clone()],
                ..With::default()
            };
            match writer.turn(who, |_| Op::Hold(Hold::CannotStart), &with) {
                // 判断に要る所まで食い違っていれば、`restart_thread` が止めてある
                Err(TurnError::Mismatch(_)) => writer.tell_user(&notice).map(|_| ()),
                done => done.map(|_| ()),
            }
        });
        match done {
            Ok(()) | Err(Fault::Refused(..)) => Ok(()),
            Err(Fault::End(end)) => Err(format!("{end:?}")),
        }
    }

    /// 応答が一つ終わった。続けて異常に終わったとは、もう数えない。
    pub fn went_well(&self, who: ThreadId) {
        locked(&self.troubles).remove(&who);
    }

    /// 続けて書けなかった回数を増やして返す。
    pub fn not_written(&self, who: ThreadId) -> u32 {
        let mut troubles = locked(&self.troubles);
        let mine = troubles.entry(who).or_default();
        mine.unwritten += 1;
        mine.unwritten
    }

    pub fn was_read(&self, who: ThreadId) {
        if let Some(mine) = locked(&self.troubles).get_mut(&who) {
            mine.unwritten = 0;
        }
    }

    /// 保存できないときなど、全部を止める。DBは触らない。起動し直した後の後始末（T10）で決まる。
    pub fn stop_all(&self, why: String) {
        if self.fatal.set(why.clone()).is_err() {
            return;
        }
        self.close_desk(false);
        let _ = self.wake.send(Wake::Stop);
        (self.news)(News::Fatal { why });
    }

    /// 新しい持ち主を作らないようにし、いる持ち主に、閉じて終わるよう伝える。`take` なら、席を引き取る。
    pub fn close_desk(&self, take: bool) -> Vec<Seat> {
        let mut desk = locked(&self.desk);
        self.over.store(true, Ordering::SeqCst);
        self.left.notify_all();
        for seat in desk.values() {
            let _ = seat.inbox.send(Msg::Close);
        }
        match take {
            true => desk.drain().map(|(_, seat)| seat).collect(),
            false => vec![],
        }
    }
}
