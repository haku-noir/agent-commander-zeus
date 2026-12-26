//! 利用上限の解除の時刻が来たTurnを、続けるか、待ち直すか、利用者に任せる。探す係だけが使う。
//!
//! 枠が空いているか分からなければ、一度だけ、プロバイダに読みに行く。読むのは専用のスレッドで、DBの鍵も
//! `Shared` も持たない。結果は探す係に届き、**その時のDBから、初めから決め直す**ので、読んでいる間に、止める
//! 理由、設定、会話が変わっていても、古い状態では動かない。
//!
//! 解除を待つ間は、Profileの代わりの候補を順に確かめ、送れないものが一つもない候補があれば、そちらで続ける。
//! 元の上限が解けても、自動では戻さない。

use std::collections::{BTreeSet, HashMap, HashSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::time::{Duration, Instant};

use acz_provider_traits::ProviderQuotaSnapshot;
use acz_rules::{
    AfterLimit, NoResume, Op, ThreadId, Time, TurnNo, after_limit_is_lifted, may_switch, used_up,
};
use acz_store::{Limited, Notice, Startable, TurnError, With, Writer};
use serde_json::json;

use crate::News;
use crate::db::Fault;
use crate::owner::{LIMIT_MARGIN, Msg};
use crate::quota::{self, Quotas};
use crate::shared::{Shared, Wake};

/// 同じプロバイダに、もう一度読みに行くまでの最短。
const READ_AGAIN: Duration = Duration::from_secs(5 * 60);

/// 読んだ結果。`None` なら、読む手段がない。
pub(crate) type QuotaRead = Option<Result<ProviderQuotaSnapshot, String>>;

type Limit = (ThreadId, TurnNo);

enum Reading {
    Going,
    Done(Instant),
    /// 読む手段がない。
    NoMeans,
}

#[derive(Default)]
pub(crate) struct Limits {
    /// 自動では続けないと、もう知らせた。
    told: HashSet<(Limit, &'static str)>,
    reads: HashMap<String, Reading>,
    /// 最後に読めなかったわけ。
    failed: HashMap<String, String>,
    /// 読んだ結果を待っている。
    waiting: HashSet<Limit>,
    /// これから読みに行く。
    wanted: BTreeSet<String>,
    /// 代わりの候補を、もう確かめた上限。
    tried: HashSet<Limit>,
    /// これから確かめる候補。
    switches: Vec<(Limit, Vec<String>)>,
}

enum Unsure {
    /// 読んでいる。
    Reading,
    /// 前に読んだばかりなので、間を空ける。
    Later,
    /// 読んでも分からない。
    Tell,
}

impl Limits {
    /// DBの鍵の中で呼ぶ。上限の続きを作ってから、始めてよい会話を返す。
    pub fn go_on(
        &mut self,
        writer: &mut Writer,
        quotas: &Quotas,
    ) -> Result<Vec<Limited>, TurnError> {
        // 設定も、同じ鍵の中で読む。先に読むと、切った後に続けることがある
        let limited = match writer.auto_resume()? {
            true => writer.limited()?,
            false => vec![],
        };
        let still: HashSet<Limit> = limited.iter().map(|one| (one.thread, one.turn)).collect();
        self.waiting.retain(|limit| still.contains(limit));
        self.tried.retain(|limit| still.contains(limit));
        for one in &limited {
            self.look_for_another(writer, one, quotas)?;
            self.decide(writer, one, quotas)?;
        }
        Ok(limited)
    }

    /// 解除を待つ間だけ、代わりの候補を選ぶ。使い切っている候補は外し、続けて上限になっていれば替えない。
    fn look_for_another(
        &mut self,
        writer: &mut Writer,
        one: &Limited,
        quotas: &Quotas,
    ) -> Result<(), TurnError> {
        let (limit, now) = ((one.thread, one.turn), writer.now()?);
        if !may_switch(one.until, one.in_a_row, now) || self.tried.contains(&limit) {
            return Ok(());
        }
        let mut others = writer.fallbacks(one.thread)?;
        others.retain(|to| !used_up(&quota::merged(None, quotas.of(to)), now));
        // 今はどれも使えなければ、次に探すときにもう一度見る
        if !others.is_empty() {
            self.tried.insert(limit);
            self.switches.push((limit, others));
        }
        Ok(())
    }

    /// 選んだ候補を確かめて、替える。値の計算は長いので、DBの鍵を放してから呼ぶ。
    pub fn switch_wanted(&mut self, shared: &Arc<Shared>) -> Result<(), Fault> {
        for (limit, others) in std::mem::take(&mut self.switches) {
            let (who, turn) = limit;
            let mut unsendable = false;
            for to in others
                .iter()
                .filter(|to| shared.connectors.contains_key(*to))
            {
                let Some(found) = shared.scene.switch_check(who, to) else {
                    continue;
                };
                if !found.goes() {
                    unsendable = true;
                    continue;
                }
                if !shared
                    .db
                    .ask(|writer| writer.switch_for_limit(who, turn, &found))?
                {
                    // 確かめる間に変わった。次に探すときに、もう一度
                    self.tried.remove(&limit);
                } else if shared.seated().contains(&who) {
                    // 前のプロバイダのCLIを閉じる。次を始める合図より先に届く
                    shared.tell(who, Msg::Switch(Box::new(|_| true)));
                }
                unsendable = false;
                break;
            }
            if unsendable {
                let notice = not_switched(who, turn);
                shared.db.ask(|writer| writer.tell_user(&notice))?;
            }
        }
        Ok(())
    }

    /// 時刻は、毎回、今の時計と比べる。PCが眠っていても、起きて次に探すときに動く。続きを作ると止める理由が
    /// 外れるので、時計が戻っても、二度は作らない。
    fn decide(
        &mut self,
        writer: &mut Writer,
        one: &Limited,
        quotas: &Quotas,
    ) -> Result<(), TurnError> {
        let now = writer.now()?;
        if now < one.until {
            return Ok(());
        }
        let limit = (one.thread, one.turn);
        let provider = one.provider.as_deref().unwrap_or_default();
        let windows = quota::merged(one.quota.as_ref(), quotas.of(provider));
        let op = match after_limit_is_lifted(&windows, one.limited_at, one.in_a_row, now) {
            AfterLimit::Resume => Op::Resume { switched: false },
            AfterLimit::Wait(until) => Op::MoveLimit {
                until: Some(Time(until.0.saturating_add(LIMIT_MARGIN))),
            },
            AfterLimit::Stop(NoResume::InARow) => {
                return self.tell(writer, limit, "in_a_row", None);
            }
            AfterLimit::Stop(NoResume::Unknown) => {
                return match self.unsure(limit, provider) {
                    Unsure::Reading | Unsure::Later => Ok(()),
                    Unsure::Tell => {
                        let failed = self.failed.get(provider).cloned();
                        self.tell(writer, limit, "unknown", failed)
                    }
                };
            }
        };
        self.waiting.remove(&limit);
        match writer.turn(one.thread, |_| op, &With::default()) {
            // 読んでから、ほかの操作で変わった。次に探すときに見直す
            Ok(_) | Err(TurnError::Refused(..)) => Ok(()),
            // この会話だけの食い違い。操作したときに分かる
            Err(TurnError::Mismatch(_)) => Ok(()),
            Err(error) => Err(error),
        }
    }

    fn unsure(&mut self, limit: Limit, provider: &str) -> Unsure {
        if self.told.contains(&(limit, "unknown")) {
            return Unsure::Tell;
        }
        match self.reads.get(provider) {
            Some(Reading::NoMeans) => {
                self.waiting.remove(&limit);
                return Unsure::Tell;
            }
            Some(Reading::Going) => {
                self.waiting.insert(limit);
                return Unsure::Reading;
            }
            // この上限のために読んだのに、まだ分からない
            Some(Reading::Done(_)) if self.waiting.remove(&limit) => return Unsure::Tell,
            Some(Reading::Done(at)) if at.elapsed() < READ_AGAIN => return Unsure::Later,
            Some(Reading::Done(_)) | None => {}
        }
        self.reads.insert(provider.to_string(), Reading::Going);
        self.wanted.insert(provider.to_string());
        self.waiting.insert(limit);
        Unsure::Reading
    }

    fn tell(
        &mut self,
        writer: &mut Writer,
        limit: Limit,
        why: &'static str,
        failed: Option<String>,
    ) -> Result<(), TurnError> {
        if self.told.insert((limit, why)) {
            let mut notice = not_resumed(limit.0, limit.1, why);
            if let Some(failed) = failed {
                notice.body["failed"] = json!(failed);
            }
            writer.tell_user(&notice)?;
        }
        Ok(())
    }

    /// 枠を読んでいる間は、その会話を始めない。待っている入力が先に送られると、続きを作れなくなる。
    pub fn hold_back(&self, found: &mut Startable) {
        found.ready.retain(|(who, _)| {
            let mut waiting = self.waiting.iter();
            !waiting.any(|(thread, _)| thread == who)
        });
    }

    /// 読みに行く。DBの鍵を放してから呼ぶ。
    pub fn read_wanted(&mut self, shared: &Shared) {
        for provider in std::mem::take(&mut self.wanted) {
            let connector = shared.connectors.get(&provider).cloned();
            let scene = shared.scene.clone();
            let (wake, name) = (shared.wake.clone(), provider.clone());
            // `Shared` を持たせない。止めた後も、読み終わるまでDBをつかんだままになる
            let read = move || {
                let read = || {
                    let aside = scene.aside(&name)?;
                    let read = connector?.read_quota(&aside)?;
                    Some(read.map_err(|error| aside.env.redact(&error.to_string())))
                };
                let read = catch_unwind(AssertUnwindSafe(read))
                    .unwrap_or_else(|_| Some(Err("枠を読む間に、異常に終わりました".into())));
                let _ = wake.send(Wake::Quota {
                    provider: name,
                    read,
                });
            };
            let made = std::thread::Builder::new()
                .name("acz-quota".into())
                .spawn(read);
            if let Err(error) = made {
                self.failed.insert(provider.clone(), error.to_string());
                self.reads.insert(provider, Reading::Done(Instant::now()));
                shared.poke();
            }
        }
    }

    pub fn heard(&mut self, shared: &Arc<Shared>, provider: String, read: QuotaRead) {
        self.failed.remove(&provider);
        let state = match read {
            None => Reading::NoMeans,
            Some(Ok(snapshot)) => {
                // 読んだ枠は、どれも今の値
                let all: Vec<String> = snapshot.windows.iter().map(|w| w.label.clone()).collect();
                shared.learn_quota(&provider, &snapshot, &all);
                (shared.news)(News::Quota { snapshot });
                Reading::Done(Instant::now())
            }
            Some(Err(why)) => {
                let why = why[..why.floor_char_boundary(2048)].to_string();
                self.failed.insert(provider.clone(), why);
                Reading::Done(Instant::now())
            }
        };
        self.reads.insert(provider, state);
    }
}

/// 代わりの候補に、送れないものがあるので替えない知らせ。一つの上限では一度だけ。
fn not_switched(who: ThreadId, turn: TurnNo) -> Notice {
    Notice {
        kind: "provider_not_switched".into(),
        thread: Some(who),
        body: json!({ "turn": turn.0, "why": "unsendable" }),
        once: Some(format!("provider_not_switched:{:032x}/{}", who.0, turn.0)),
    }
}

/// 上限の後に、自動では続けない知らせ。同じわけでは一度だけ。
pub(crate) fn not_resumed(who: ThreadId, turn: TurnNo, why: &str) -> Notice {
    Notice {
        kind: "limit_not_resumed".into(),
        thread: Some(who),
        body: json!({ "turn": turn.0, "why": why }),
        once: Some(format!("limit_not_resumed:{:032x}/{}:{why}", who.0, turn.0)),
    }
}
