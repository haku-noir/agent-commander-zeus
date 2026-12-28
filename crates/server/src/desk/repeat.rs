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

    /// あるものの、分からないわけが変わった。画面への返事の後に分かることがあるので、知らせたい係が使う
    fn troubled(&self, _op: Ulid) {}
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
                    let before = locked(troubles).insert(*op, why.clone());
                    if before.as_ref() != Some(&why) {
                        errand.troubled(*op);
                    }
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

#[cfg(test)]
mod tests {
    use super::*;

    struct Failing(Vec<&'static str>, Sender<usize>, std::cell::Cell<usize>);

    impl Errand for Failing {
        type One = ();

        fn waiting(&self) -> Vec<(Ulid, ())> {
            vec![(Ulid::from_number(1), ())]
        }

        fn call(&mut self, _: Ulid, _: &()) -> Option<Result<(), String>> {
            let why = self.0.pop()?;
            Some(Err(why.into()))
        }

        fn troubled(&self, _: Ulid) {
            self.2.set(self.2.get() + 1);
            self.1.send(self.2.get()).unwrap();
        }
    }

    #[test]
    fn a_new_reason_is_told_once() {
        let (told, telling) = channel();
        let (wake, waking) = channel();
        // 後ろから使う。同じわけが2回、違うわけが1回で、終わる
        let errand = Failing(vec!["別のわけ", "わけ", "わけ"], told, Default::default());
        let troubles = Troubles::default();
        let said = troubles.clone();
        let running = std::thread::spawn(move || run(errand, &waking, &said));
        running.join().unwrap();
        drop(wake);
        assert_eq!(telling.iter().collect::<Vec<_>>(), [1, 2]);
    }
}
