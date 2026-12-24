//! 許可したpushを、一度だけ送る（docs/DETAIL.md 10章、ACZ-31）。
//!
//! 「送信中」は、もう保存してある。途中で落ちると「送信中」のまま残り、二度は送らない。

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use acz_rules::{Arrival, RefNow, SendWhy, arrival, check_before_send};
use acz_store::{SendEnd, ToSend};
use acz_workspace_git::{Destination, Oid, Outside, Pushed, Reading, RemoteError, SendRef};

use crate::meet::lease;
use crate::{Books, Inner, within};

/// 結果を聞けなかったとき、送り先がまだ受け取りの途中かもしれないので、もう一度見るまで待つ時間。
#[cfg(not(test))]
const SETTLE: Duration = Duration::from_secs(10);
#[cfg(test)]
const SETTLE: Duration = Duration::from_millis(200);

/// 送る。返事は待たせない。
pub(crate) fn start<B: Books>(inner: &Arc<Inner<B>>, to: ToSend) {
    in_background(inner, to, |inner, to| {
        #[cfg(test)]
        inner.stop.at("allowed");
        inner.send(to)
    });
}

fn in_background<B: Books>(
    inner: &Arc<Inner<B>>,
    to: ToSend,
    work: impl FnOnce(&Inner<B>, &ToSend) -> SendEnd + Send + 'static,
) {
    let mine = inner.clone();
    let id = to.id;
    let named = std::thread::Builder::new().name("acz-send".into());
    let started = named.spawn(move || {
        let end = catch_unwind(AssertUnwindSafe(|| work(&mine, &to)));
        // 途中で異常に終わったら、どこまで進んだか分からない。
        let end = end.unwrap_or(SendEnd::Unknown(None));
        #[cfg(test)]
        mine.stop.at("ended");
        // 保存できなければ「送信中」のまま残り、始め直した後に、送り先を見て決める。
        let _ = mine.books(|w| w.end_push(to.id, end));
    });
    if started.is_err() {
        let _ = inner.books(|w| w.end_push(id, SendEnd::Unknown(None)));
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
    fn send(&self, to: &ToSend) -> SendEnd {
        let ready = match self.ready(to) {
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
    fn reopen(&self, to: &ToSend) -> Result<(Reading, Outside, Destination), SendWhy> {
        let reading =
            Reading::open(&self.rooms, Path::new(&to.place)).map_err(|_| SendWhy::Gone)?;
        let outside = Outside::new(&reading, self.config.clone());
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
        Ok((reading, outside, found))
    }

    fn ready(&self, to: &ToSend) -> Result<Ready, SendWhy> {
        let (reading, outside, found) = self.reopen(to)?;
        let mut objects = reading.objects().map_err(|_| SendWhy::Gone)?;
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
            if let Some(after) = &after
                && !matches!(objects.info(after), Ok(Some(_)))
            {
                return Err(SendWhy::Gone);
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
    fn look(&self, to: &ToSend, tried: Option<&[SendRef]>, why: Option<SendWhy>) -> SendEnd {
        for last in [false, true] {
            let now = self.reopen(to).and_then(|(_, outside, found)| {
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
                Arrival::NotArrived => std::thread::sleep(SETTLE),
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
