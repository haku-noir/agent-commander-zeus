//! 答えが分かるまで、同じ操作IDで呼び直す係。担当の登録（[`super::actors`]）と、利用者の判断（[`super::decisions`]）が使う。
//!
//! 何を呼ぶかは、毎回DBから読むので、どこで落ちても、始め直した後に続ける。

use std::collections::{BTreeSet, HashMap};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use acz_store::Ulid;

/// 呼び直すまでの間。2倍ずつ延ばす。
const FIRST: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(60);

/// 呼ぶもの。
pub(super) trait Errand: Send + 'static {
    type One;

    /// 答えを待っているもの。頼んだ順。読めなければ、間を空けて、もう一度読む
    fn waiting(&self) -> Vec<(Ulid, Self::One)>;

    /// 一度呼んで、答えを保存する。分からなければ、わけ。実行係が終わっていれば `None`。答えは残せないが、次に始めたとき
    /// に、同じ操作IDで呼び直す
    fn call(&mut self, op: Ulid, one: &Self::One) -> Option<Result<(), String>>;
}

type Troubles = Arc<Mutex<HashMap<Ulid, String>>>;

/// 呼んでいる係。捨てると、今の呼び出しを終えてから終わる。
#[derive(Default)]
pub(super) struct Repeater {
    wake: Option<Sender<()>>,
    /// 操作IDと、最後に呼んだときに分からなかったわけ
    troubles: Troubles,
}

fn locked(of: &Troubles) -> MutexGuard<'_, HashMap<Ulid, String>> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Repeater {
    pub fn start(name: &str, errand: impl Errand) -> std::io::Result<Self> {
        let (wake, waking) = channel();
        let troubles = Troubles::default();
        let said = troubles.clone();
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || run(errand, &waking, &said))?;
        let wake = Some(wake);
        Ok(Self { wake, troubles })
    }

    /// 新しいものがあるかもしれない。
    pub fn wake(&self) {
        if let Some(wake) = &self.wake {
            let _ = wake.send(());
        }
    }

    /// 最後に呼んだときに、答えが分からなかったわけ。
    pub fn trouble(&self, op: Ulid) -> Option<String> {
        locked(&self.troubles).get(&op).cloned()
    }
}

fn run<E: Errand>(mut errand: E, waking: &Receiver<()>, troubles: &Troubles) {
    // 呼んだ回数と、次に呼ぶ時刻
    let mut tries: HashMap<Ulid, (u32, Instant)> = HashMap::new();
    loop {
        let waiting = errand.waiting();
        let known: BTreeSet<Ulid> = waiting.iter().map(|(op, _)| *op).collect();
        tries.retain(|op, _| known.contains(op));
        locked(troubles).retain(|op, _| known.contains(op));
        for (op, one) in &waiting {
            if tries.get(op).is_some_and(|(_, at)| *at > Instant::now()) {
                continue;
            }
            match errand.call(*op, one) {
                None => return,
                Some(Ok(())) => {
                    tries.remove(op);
                    locked(troubles).remove(op);
                }
                Some(Err(why)) => {
                    locked(troubles).insert(*op, why);
                    let count = tries.get(op).map_or(0, |(count, _)| *count);
                    let wait = FIRST.saturating_mul(1 << count.min(6)).min(LONGEST);
                    tries.insert(*op, (count + 1, Instant::now() + wait));
                }
            }
        }
        let next = tries.values().map(|(_, at)| *at).min();
        let wait = next.map_or(LONGEST, |at| at.saturating_duration_since(Instant::now()));
        match waking.recv_timeout(wait.min(LONGEST)) {
            Ok(()) | Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        while waking.try_recv().is_ok() {}
    }
}
