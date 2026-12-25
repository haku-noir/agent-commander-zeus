//! 許可したpushを、一度だけ送る（docs/DETAIL.md 10章、ACZ-31）。
//!
//! 「送信中」は、もう保存してある。途中で落ちたら、始め直した後に、送り先を見て決める。送るのは
//! [`start`] だけで、ほかは見るだけ。

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use acz_rules::{Arrival, RefNow, SendWhy, arrival, check_before_send};
use acz_store::{SendEnd, ToSend, Ulid, UnsettledPush};
use acz_workspace_git::{Destination, Oid, Outside, Pushed, Reading, RemoteError, SendRef};

use crate::meet::{Refused, lease};
use crate::{Books, Inner, within};

/// 結果を聞けなかったとき、送り先がまだ受け取りの途中かもしれないので、もう一度見るまで待つ時間。
#[cfg(not(test))]
const SETTLE: Duration = Duration::from_secs(10);
#[cfg(test)]
const SETTLE: Duration = Duration::from_millis(200);

/// 送る。返事は待たせない。
pub(crate) fn start<B: Books>(inner: &Arc<Inner<B>>, to: ToSend) {
    in_background(inner, to.ids.clone(), move |inner| inner.begin(&to, None));
}

/// 送って、`until` まで結果を待つ。待ち切れなければ `None` を返し、裏で続けて、結果を会話に知らせる。
/// 保存できなかったときも `None` で、始め直した後に決まる。
///
/// `reading` は、今調べ終えた、送る元を読む口。番号で送るので、開き直しても、送るものは変わらない。
pub(crate) fn wait<B: Books>(
    inner: &Arc<Inner<B>>,
    to: ToSend,
    reading: Reading,
    until: Instant,
) -> Option<SendEnd> {
    let (tell, told) = channel();
    let waiting = Arc::new(Mutex::new(true));
    let (mine, here) = (inner.clone(), waiting.clone());
    let named = std::thread::Builder::new().name("acz-send".into());
    let ids = to.ids.clone();
    let started = named.spawn(move || {
        // 待つ側が、待つのをやめたかを決めてから保存し、保存し終えるまで、やめさせない。`git push` の答えと
        // 会話のどちらか一方だけに、必ず届くように。
        let end = mine.decide(|inner| inner.begin(&to, Some(reading)));
        let waiting = here.lock().unwrap_or_else(PoisonError::into_inner);
        if let Ok(end) = mine.save(&to.ids, end, *waiting) {
            let _ = tell.send(end);
        }
    });
    if started.is_err() {
        let end = SendEnd::Unknown(None);
        return inner.save(&ids, end, true).ok();
    }
    let left = until.saturating_duration_since(Instant::now());
    if let Ok(end) = told.recv_timeout(left) {
        return Some(end);
    }
    let mut waiting = waiting.lock().unwrap_or_else(PoisonError::into_inner);
    *waiting = false;
    told.try_recv().ok()
}

/// 落ちる前に送っていたものを、送り先を見て決める。返事は待たせない。
pub(crate) fn recover<B: Books>(inner: &Arc<Inner<B>>, left: UnsettledPush) {
    in_background(inner, left.ids.clone(), move |inner| inner.look_at(&left));
}

fn in_background<B: Books>(
    inner: &Arc<Inner<B>>,
    pushes: Vec<Ulid>,
    work: impl FnOnce(&Inner<B>) -> SendEnd + Send + 'static,
) {
    let (mine, ids) = (inner.clone(), pushes.clone());
    let named = std::thread::Builder::new().name("acz-send".into());
    // 保存できなければ「送信中」のまま残り、始め直した後に、送り先を見て決める。
    let started = named.spawn(move || drop(mine.save(&ids, mine.decide(work), false)));
    if started.is_err() {
        let _ = inner.save(&pushes, SendEnd::Unknown(None), false);
    }
}

/// 送る直前に、確かめ直したもの。
struct Ready {
    reading: Reading,
    outside: Outside,
    to: Destination,
    refs: Vec<SendRef>,
}

impl<B: Books> Inner<B> {
    /// 途中で異常に終わったら、どこまで進んだか分からない。
    fn decide(&self, work: impl FnOnce(&Self) -> SendEnd) -> SendEnd {
        let end = catch_unwind(AssertUnwindSafe(|| work(self)));
        let end = end.unwrap_or(SendEnd::Unknown(None));
        #[cfg(test)]
        self.stop.at("ended");
        end
    }

    /// 結果を保存し、知らせる。`answered` なら、`git push` の答えで伝えるので、会話には知らせない。
    fn save(&self, pushes: &[Ulid], end: SendEnd, answered: bool) -> Result<SendEnd, Refused> {
        self.books(|w| w.end_push(pushes, end, answered))?;
        #[cfg(test)]
        self.stop.at("saved");
        Ok(end)
    }

    /// 送れたか分からないものを、もう一度見て決める。
    pub(crate) fn look_again(&self, left: &UnsettledPush) -> Result<SendEnd, Refused> {
        self.save(&left.ids, self.decide(|inner| inner.look_at(left)), false)
    }

    fn look_at(&self, left: &UnsettledPush) -> SendEnd {
        #[cfg(test)]
        self.stop.at("looking");
        match &left.to {
            Some(to) => self.look(to, None, None),
            None => SendEnd::Unknown(None),
        }
    }

    fn begin(&self, to: &ToSend, reading: Option<Reading>) -> SendEnd {
        #[cfg(test)]
        self.stop.at("allowed");
        self.send(to, reading)
    }

    fn send(&self, to: &ToSend, reading: Option<Reading>) -> SendEnd {
        let ready = match self.ready(to, reading) {
            Ok(ready) => ready,
            Err(why) => return SendEnd::Failed(why),
        };
        if ready.refs.is_empty() {
            // ほかの人が、同じものを先に送っていた。
            return SendEnd::Sent;
        }
        #[cfg(test)]
        self.stop.at("checked");
        let limit = self.limits.send_limit;
        let sent = ready
            .outside
            .send(&ready.reading, &ready.to, &ready.refs, limit);
        #[cfg(test)]
        self.stop.at("sent");
        match sent {
            Pushed::Arrived => SendEnd::Sent,
            Pushed::Rejected => {
                // 送り先の文は受け取らないので、確かめてから送るまでに動いたかは、番号で見分ける。
                // 尋ねられなければ、動いたとは言わない。
                let now = ready.outside.refs(&ready.to, self.limits.ask_remote);
                let moved = now.is_ok_and(|now| {
                    let now: HashMap<_, _> = now.into_iter().collect();
                    let mut refs = ready.refs.iter();
                    refs.any(|r| now.get(&r.name) != r.before.as_ref())
                });
                SendEnd::Failed(if moved {
                    SendWhy::Moved
                } else {
                    SendWhy::Refused
                })
            }
            Pushed::NotStarted(why) => SendEnd::Failed(why_not(why)),
            Pushed::Unclear(why) => self.look(to, Some(&ready.refs), Some(why_not(why))),
        }
    }

    /// 送り先を開き直す。登録した後に、別の所へ替わっていれば断る。
    fn reopen(&self, outside: &Outside, to: &ToSend) -> Result<Destination, SendWhy> {
        let found = Destination::read(&to.remote, Path::new("")).map_err(|_| SendWhy::Replaced)?;
        if found.url() != to.remote {
            return Err(SendWhy::Replaced);
        }
        if found.host().is_none() {
            let places = outside.places(&found).map_err(|_| SendWhy::Replaced)?;
            let same = places
                .iter()
                .map(|place| place.to_string_lossy().into_owned())
                .eq(to.places.iter().cloned());
            if !same || places.iter().any(|place| within(place, &self.data)) {
                return Err(SendWhy::Replaced);
            }
        }
        Ok(found)
    }

    /// 送り先については、場所も番号も、必ずここで読み直す。
    fn ready(&self, to: &ToSend, reading: Option<Reading>) -> Result<Ready, SendWhy> {
        let open = || Reading::open(&self.rooms, Path::new(&to.place));
        let reading = reading.map_or_else(open, Ok);
        let reading = reading.map_err(|_| SendWhy::Gone)?;
        let outside = Outside::new(&reading, self.config.clone());
        let found = self.reopen(&outside, to)?;
        let now = outside
            .refs(&found, self.limits.ask_remote)
            .map_err(why_not)?;
        let now: HashMap<String, Oid> = now.into_iter().collect();
        for text in &to.leases {
            let (name, wanted) = lease(text).ok_or(SendWhy::Moved)?;
            if now.get(name).map(Oid::as_str) != wanted {
                return Err(SendWhy::Moved);
            }
        }
        let mut refs = vec![];
        for one in &to.refs {
            let after = one
                .after
                .as_deref()
                .map(|oid| Oid::new(oid).ok_or(SendWhy::Gone));
            let after = after.transpose()?;
            if let Some(after) = &after {
                let here = reading.objects().and_then(|mut all| all.info(after));
                if !matches!(here, Ok(Some(_))) {
                    return Err(SendWhy::Gone);
                }
            }
            let now = now.get(&one.name);
            let forward = match (now, &after) {
                (Some(now), Some(after)) => {
                    reading.is_forward(now, after).map_err(|_| SendWhy::Gone)?
                }
                _ => None,
            };
            let at = RefNow {
                registered: (!to.first_host).then_some(one.before.as_deref()),
                after: after.as_ref().map(Oid::as_str),
                now: now.map(Oid::as_str),
            };
            if check_before_send(one.step, one.name.starts_with("refs/tags/"), at, forward)? {
                refs.push(SendRef {
                    name: one.name.clone(),
                    before: now.cloned(),
                    after,
                });
            }
        }
        Ok(Ready {
            reading,
            outside,
            to: found,
            refs,
        })
    }

    /// 送れたか分からないとき、送り先を見て決める。`tried` は、送ろうとしたもの。落ちた後なら、登録した内容で見る。
    /// 送る元は使わないので、なくなっていても決められる。
    fn look(&self, to: &ToSend, tried: Option<&[SendRef]>, why: Option<SendWhy>) -> SendEnd {
        let mut oids = to.refs.iter().flat_map(|r| [&r.after, &r.before]);
        let known = oids.find_map(|oid| Oid::new(oid.as_deref()?));
        let Ok(outside) = Outside::to_look(&self.rooms, known.as_ref(), self.config.clone()) else {
            return SendEnd::Unknown(why);
        };
        for last in [false, true] {
            let now = self.reopen(&outside, to).and_then(|found| {
                outside
                    .refs(&found, self.limits.ask_remote)
                    .map_err(why_not)
            });
            let now: HashMap<String, Oid> = match now {
                Ok(now) => now.into_iter().collect(),
                Err(unseen) => return SendEnd::Unknown(why.or(Some(unseen))),
            };
            let now = |name: &str| now.get(name).map(Oid::as_str);
            let refs: Vec<RefNow<&str>> = match tried {
                Some(tried) => {
                    let each = tried.iter().map(|r| RefNow {
                        registered: Some(r.before.as_ref().map(Oid::as_str)),
                        after: r.after.as_ref().map(Oid::as_str),
                        now: now(&r.name),
                    });
                    each.collect()
                }
                None => {
                    let each = to.refs.iter().map(|r| RefNow {
                        registered: (!to.first_host).then_some(r.before.as_deref()),
                        after: r.after.as_deref(),
                        now: now(&r.name),
                    });
                    each.collect()
                }
            };
            match arrival(&refs) {
                Arrival::Arrived => return SendEnd::Sent,
                Arrival::Unclear => return SendEnd::Unknown(why),
                Arrival::NotArrived if last => {
                    return SendEnd::Failed(why.unwrap_or(SendWhy::NotArrived));
                }
                Arrival::NotArrived => {
                    #[cfg(test)]
                    self.stop.at("settling");
                    std::thread::sleep(SETTLE);
                }
            }
        }
        SendEnd::Unknown(why)
    }
}

fn why_not(error: RemoteError) -> SendWhy {
    match error {
        RemoteError::Rewritten | RemoteError::NotRepository => SendWhy::Replaced,
        RemoteError::TooLong => SendWhy::TooLong,
        RemoteError::Spawn | RemoteError::Unreachable | RemoteError::Unreadable => {
            SendWhy::Unreachable
        }
    }
}
