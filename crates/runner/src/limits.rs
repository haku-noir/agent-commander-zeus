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
    /// 最後に探した時刻。
    looked: Option<Time>,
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
    /// DBの鍵の中で呼ぶ。催促し、上限の続きを作ってから、始めてよい会話を返す。
    ///
    /// 時計は、一度だけ読む。続きを作るかと、始めてよいかを、別の時刻で決めると、その間に解除の時刻が来たとき、
    /// 待っていた入力だけが先に送られ、続きを作れなくなる。
    pub fn look(&mut self, writer: &mut Writer, quotas: &Quotas) -> Result<Startable, TurnError> {
        while writer.tend()? {}
        let now = writer.now()?;
        self.go_on(writer, quotas, now)?;
        self.looked = Some(now);
        writer.startable_at(now)
    }

    fn go_on(&mut self, writer: &mut Writer, quotas: &Quotas, now: Time) -> Result<(), TurnError> {
        // 設定も、同じ鍵の中で読む。先に読むと、切った後に続けることがある
        let limited = match writer.auto_resume()? {
            true => writer.limited()?,
            false => vec![],
        };
        let still: HashSet<Limit> = limited.iter().map(|one| (one.thread, one.turn)).collect();
        self.waiting.retain(|limit| still.contains(limit));
        self.tried.retain(|limit| still.contains(limit));
        for one in &limited {
            self.look_for_another(writer, one, quotas, now)?;
            self.decide(writer, one, quotas, now)?;
        }
        Ok(())
    }

    /// 解除を待つ間だけ、代わりの候補を選ぶ。使い切っている候補は外し、続けて上限になっていれば替えない。
    fn look_for_another(
        &mut self,
        writer: &mut Writer,
        one: &Limited,
        quotas: &Quotas,
        now: Time,
    ) -> Result<(), TurnError> {
        let limit = (one.thread, one.turn);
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

    /// 選んだ候補を確かめて、替える。値の計算は長いので、DBの鍵を放してから呼ぶ。替えた会話があれば、始めてよい
    /// 会話を見直すための時刻（[`Limits::look`] で使ったもの）を返す。
    pub fn switch_wanted(&mut self, shared: &Arc<Shared>) -> Result<Option<Time>, Fault> {
        let mut switched = None;
        for (limit, others) in std::mem::take(&mut self.switches) {
            let (who, turn) = limit;
            // 替えられなかったわけ。確かめ直せれば替えられる候補があれば、そちらを知らせる
            let mut why = None;
            for to in others
                .iter()
                .filter(|to| shared.connectors.contains_key(*to))
            {
                let Some(found) = shared.scene.switch_check(who, to) else {
                    continue;
                };
                if !found.goes() {
                    why = match found.is_only_unconfirmed() {
                        true => Some("unconfirmed"),
                        false => why.or(Some("unsendable")),
                    };
                    continue;
                }
                if !shared
                    .db
                    .ask(|writer| writer.switch_for_limit(who, turn, &found))?
                {
                    // 確かめる間に変わった。次に探すときに、もう一度
                    self.tried.remove(&limit);
                } else {
                    switched = self.looked;
                    // 前のプロバイダのCLIを閉じる。次を始める合図より先に届く
                    if shared.seated().contains(&who) {
                        shared.tell(who, Msg::Switch(Box::new(|_| true)));
                    }
                }
                why = None;
                break;
            }
            if let Some(why) = why {
                let notice = not_switched(who, turn, why);
                shared.db.ask(|writer| writer.tell_user(&notice))?;
            }
        }
        Ok(switched)
    }

    /// 時刻は、毎回、今の時計と比べる。PCが眠っていても、起きて次に探すときに動く。続きを作ると止める理由が
    /// 外れるので、時計が戻っても、二度は作らない。
    fn decide(
        &mut self,
        writer: &mut Writer,
        one: &Limited,
        quotas: &Quotas,
        now: Time,
    ) -> Result<(), TurnError> {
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
fn not_switched(who: ThreadId, turn: TurnNo, why: &str) -> Notice {
    Notice {
        kind: "provider_not_switched".into(),
        thread: Some(who),
        body: json!({ "turn": turn.0, "why": why }),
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use acz_provider_traits::{QuotaStatus, QuotaWindow};
    use acz_rules::{Act, Cause, Source as From, TurnSet};
    use acz_store::{Answer, Content, DataRoot, Fresh, IdError, Source, SystemSource};

    use super::*;

    const A: ThreadId = ThreadId(1);
    const UNTIL: u64 = 1_900_000_000_000;

    /// あと何回か読まれるまでは、解除の直前。その後は、解除の時刻。`None` なら、ずっと前。
    #[derive(Clone, Default)]
    struct Clock(Arc<Mutex<Option<u32>>>);

    impl Source for Clock {
        fn now_ms(&mut self) -> u64 {
            match &mut *self.0.lock().unwrap() {
                None => UNTIL - 3_600_000,
                Some(0) => UNTIL,
                Some(left) => {
                    *left -= 1;
                    UNTIL - 1
                }
            }
        }

        fn random(&mut self) -> Result<[u8; 10], IdError> {
            SystemSource.random()
        }
    }

    fn say(writer: &mut Writer, words: &str) {
        let content = Content {
            body: Some(words.into()),
            ..Content::default()
        };
        let with = With {
            input: Some(content),
            ..With::default()
        };
        let arrive = |new: &mut Fresh<'_, '_>| Op::Arrive {
            input: new.input(From::User),
            duplicate: false,
        };
        writer.turn(A, arrive, &with).unwrap();
    }

    fn act(writer: &mut Writer, op: impl FnOnce(&mut Fresh<'_, '_>) -> Op) -> Act {
        match writer.turn(A, op, &With::default()) {
            Ok(Answer::Changed { mut then, .. }) => then.remove(0).1,
            other => panic!("{other:?}"),
        }
    }

    /// 探している途中で解除の時刻が来ても、待っていた入力だけを始めてよいとは答えない。時計を読む所の間を、
    /// もれなく試す
    #[test]
    fn the_time_may_come_while_it_is_being_looked_for() {
        for reads in 0..12 {
            let name = format!("acz-limits-{}-{reads}", std::process::id());
            let dir = std::env::temp_dir().join(name);
            let root = DataRoot::new(dir.join("cosmos")).unwrap();
            let clock = Clock::default();
            let mut writer = Writer::create(&root, clock.clone()).unwrap();
            let conn = rusqlite::Connection::open(root.sky().join("acz.sqlite3")).unwrap();
            conn.execute_batch(
                "INSERT INTO workspaces (id, name, kind, path, path_key, created_at)
                     VALUES (printf('%026d', 1), '写真', 'folder', '<場所>', '<場所>', 'x');
                 INSERT INTO profiles (id, name, created_at) VALUES (printf('%026d', 1), 'リード', 'x');
                 INSERT INTO threads (id, workspace_id, profile_id, provider, ai, created_at)
                     VALUES (printf('%026d', 1), printf('%026d', 1), printf('%026d', 1), 'puppet',
                         '{\"all\":\"allow\"}', 'x');",
            )
            .unwrap();
            say(&mut writer, "一");
            let Act::Prepare { prep, .. } =
                act(&mut writer, |new| Op::Prepare { prep: new.prep() })
            else {
                panic!("準備しない")
            };
            let commit = |new: &mut Fresh<'_, '_>| Op::Commit {
                prep,
                token: new.token(),
                left_out: TurnSet::default(),
            };
            let Act::Write(permit) = act(&mut writer, commit) else {
                panic!("書く権利が出ない")
            };
            let token = permit.token();
            let until = Some(Time(UNTIL.cast_signed()));
            let cause = Cause::UsageLimit { until };
            let none = With::default();
            writer.turn(A, |_| Op::Ack { token }, &none).unwrap();
            let cut = |_: &mut Fresh<'_, '_>| Op::Interrupt { token, cause };
            writer.turn(A, cut, &none).unwrap();
            say(&mut writer, "追加");

            let (mut limits, mut quotas) = (Limits::default(), Quotas::default());
            let week = QuotaWindow {
                status: QuotaStatus::Ok,
                ..QuotaWindow::unknown("weekly", None)
            };
            let snapshot = ProviderQuotaSnapshot {
                provider: String::new(),
                windows: vec![week],
                observed_at_ms: UNTIL.cast_signed(),
                source: "x".into(),
            };
            quotas.learn("", &snapshot, &["weekly".into()]);
            *clock.0.lock().unwrap() = Some(reads);
            let mut found = Startable::default();
            while found.ready.is_empty() {
                found = limits.look(&mut writer, &quotas).unwrap();
            }
            let sql =
                "SELECT group_concat(kind, ' ' ORDER BY kind) FROM turn_inputs WHERE turn = 2";
            let kinds: String = conn.query_row(sql, [], |row| row.get(0)).unwrap();
            assert_eq!(kinds, "resume user", "{reads}回読んだ後");
            drop((writer, conn));
            std::fs::remove_dir_all(dir).unwrap();
        }
    }
}
