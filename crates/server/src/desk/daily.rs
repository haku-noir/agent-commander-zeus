//! 日ごとの控えと、その後の掃除（11章「控え、復元、書き出し」）。
//!
//! **その日の最初のTurnの前にすることは、[`Daily::before_turn`] だけ。** 3製品の組も、ここを広げる。
//! DBの鍵の中で行うのは、今日の分があるかを見て、写し始める時点を決めるまで。写すのも掃除も、別のスレッドで行う。
//! 鍵の中で決めるので、二つの会話が同時に始めても、控えは一つ。
//!
//! 裏のスレッドは `sky/lock` を持つので、同じプロセスで開き直す前に [`Daily::wait`] を呼ぶ。止めるときは待たない。
//! 書きかけは控えに数えず、次に開くときに消える。

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};

use acz_runner::Runner;
use acz_store::{
    Backup, BackupAsked, BackupInfo, BackupReason, Backups, DataRoot, Day, Notice, StoreError,
    TurnError, Ulid, Writer, backups, broken_dbs,
};
use serde::Serialize;
use serde_json::json;

use super::changes::{Change, Changes};
use super::http::Refused;
use super::talks::{Talks, Users, settled};

/// 記録にある時刻（UTC）を、PCの時刻の暦の日にする。試験では、決め方を渡す
pub type DayOf = Arc<dyn Fn(&str) -> Day + Send + Sync>;

/// `notifications.kind`
const FAILED: &str = "backup_failed";
const UNUSABLE: &str = "backup_unusable";
const BROKEN: &str = "backup_broken";

#[cfg(test)]
mod tests;

#[derive(Clone)]
pub struct Daily(Arc<Inner>);

struct Inner {
    day_of: DayOf,
    changes: Changes,
    /// 裏のスレッドから、知らせを書くための口。強く持つと、始め直せなくなる
    runner: OnceLock<Users>,
    state: Mutex<State>,
    idle: Condvar,
    /// 「今すぐ取る」は、一つずつ。同じ操作IDの送り直しが、写している間に二つ目を作らないように
    asking: Mutex<()>,
    #[cfg(test)]
    before_finish: Mutex<Option<BeforeFinish>>,
}

/// 試験で、写す前に挟むもの。止めたり、失敗させたりする
#[cfg(test)]
type BeforeFinish = Box<dyn Fn() -> Result<(), StoreError> + Send>;

#[derive(Default)]
struct State {
    /// この日の分は、もうある
    done: Option<Day>,
    /// 日ごとの控えを写している
    making: bool,
    /// 裏のスレッドの数
    threads: usize,
    /// 掃除が、ほかの操作と重なった。次の準備で行う
    tidy_due: bool,
    failed: Option<Failed>,
    /// 掃除が中身まで読んで見つけた、使えない控え
    unusable: BTreeSet<Ulid>,
    /// まだ書いていない知らせ
    notices: Vec<Notice>,
}

struct Failed {
    day: Day,
    /// この時（UTC）の間は、もう一度は試さない。空なら、次の準備で試す
    hour: String,
    why: &'static str,
}

/// 画面に返す、控えの様子
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Status {
    /// 最後に作れた控えの時刻（UTC）
    pub last: Option<String>,
    /// 今日の分が作れていないわけ。`no_space`、`cannot_read`、`cannot_write`、`damaged`、`busy`、`internal`
    pub failed: Option<&'static str>,
    /// 使えない控えの数
    pub unusable: usize,
    /// 壊れて移したDBの数
    pub broken: usize,
}

/// 裏のスレッドが動いている印
struct Running(Daily, bool);

impl Drop for Running {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.threads -= 1;
        state.making &= !self.1;
        self.0.0.idle.notify_all();
    }
}

impl Daily {
    pub fn new(changes: Changes, day_of: DayOf) -> Self {
        Self(Arc::new(Inner {
            day_of,
            changes,
            runner: OnceLock::new(),
            state: Mutex::default(),
            idle: Condvar::new(),
            asking: Mutex::default(),
            #[cfg(test)]
            before_finish: Mutex::default(),
        }))
    }

    pub fn attach(&self, runner: Users) {
        let _ = self.0.runner.set(runner);
    }

    /// Turnを準備する前に呼ぶ。DBの鍵の中なので、写し終えるのは待たない。作れなくても、Turnは進む
    pub fn before_turn(&self, writer: &mut Writer) {
        let at = writer.stamp();
        // 控えのための異常で、Turnと実行係を止めない
        match catch_unwind(AssertUnwindSafe(|| self.look(writer, &at))) {
            Ok(Ok(())) => {}
            Ok(Err(error)) => self.fail(&at, &error),
            Err(_) => self.fail_for(&at, "internal"),
        }
        self.write_notices(writer);
    }

    fn look(&self, writer: &mut Writer, at: &str) -> Result<(), StoreError> {
        let today = (self.0.day_of)(at);
        {
            let state = self.state();
            let tried = state.failed.as_ref();
            let tried = tried.is_some_and(|one| one.day == today && one.hour == hour(at));
            let done = state.done == Some(today) && !(state.tidy_due && state.threads == 0);
            if state.making || tried || done {
                return Ok(());
            }
        }
        let backup = match writer.daily_due(|at| (self.0.day_of)(at))? {
            true => {
                // 作り手は、ACZの自動処理の担当。つないでいなければ、なし
                let by = writer.automation_actor().ok().flatten();
                match writer.start_backup(by.as_deref(), BackupReason::Daily) {
                    // 消去か掃除の間。知らせずに、次の準備で作る
                    Err(StoreError::BackupRunning) => {
                        self.state().failed = Some(Failed {
                            day: today,
                            hour: String::new(),
                            why: "busy",
                        });
                        return Ok(());
                    }
                    started => Some(started?),
                }
            }
            false => None,
        };
        self.spawn(today, at.to_owned(), backup, writer.backups())
    }

    /// 写して、掃除する。`backup` がなければ、掃除だけ
    fn spawn(
        &self,
        today: Day,
        at: String,
        backup: Option<Backup>,
        sweep: Backups,
    ) -> Result<(), StoreError> {
        let making = backup.is_some();
        {
            let mut state = self.state();
            state.threads += 1;
            state.making |= making;
            state.tidy_due = false;
            if !making {
                state.done = Some(today);
            }
        }
        let running = Running(self.clone(), making);
        let daily = self.clone();
        let run = move || {
            // 捨てる順：仕事（鍵を持つものも）が先、印が後
            let _running = running;
            daily.work(today, &at, backup, sweep);
            if let Some(runner) = daily.0.runner.get() {
                runner.ask(|runner| runner.save(|writer| daily.write_notices(writer)));
            }
        };
        let thread = std::thread::Builder::new().name("acz-backup".into());
        thread.spawn(run)?;
        Ok(())
    }

    fn work(&self, today: Day, at: &str, backup: Option<Backup>, sweep: Backups) {
        let done = catch_unwind(AssertUnwindSafe(|| {
            if let Some(backup) = backup {
                if let Err(error) = self.finish(backup) {
                    return self.fail(at, &error);
                }
                self.made(today);
            }
            self.tidy(today, &sweep);
        }));
        if done.is_err() {
            self.fail_for(at, "internal");
        }
    }

    fn finish(&self, backup: Backup) -> Result<BackupInfo, StoreError> {
        #[cfg(test)]
        if let Some(before) = lock(&self.0.before_finish).as_ref() {
            before()?;
        }
        backup.finish()
    }

    fn made(&self, today: Day) {
        let mut state = self.state();
        state.done = Some(today);
        state.failed = None;
    }

    /// 期限の過ぎた控えを消し、使えないものを知らせる
    fn tidy(&self, today: Day, sweep: &Backups) {
        let tidied = match sweep.tidy(today, |at| (self.0.day_of)(at)) {
            Ok(tidied) => tidied,
            // 書き出し、消去、控えを作る間。次の準備で行う
            Err(StoreError::BackupRunning) => return self.state().tidy_due = true,
            Err(error) => return eprintln!("控えを掃除できない: {}", error.sort()),
        };
        let mut state = self.state();
        state.unusable = tidied.unusable.iter().map(|(id, _)| *id).collect();
        let unusable = state.unusable.iter().map(|id| (UNUSABLE, id.to_string()));
        let broken = tidied.broken.iter().map(|one| (BROKEN, one.id.clone()));
        let found: Vec<_> = unusable.chain(broken).collect();
        for (kind, id) in found {
            state.notices.push(Notice {
                kind: kind.into(),
                thread: None,
                body: json!({ "id": id }),
                once: Some(format!("{kind}:{id}")),
            });
        }
    }

    fn fail(&self, at: &str, error: &StoreError) {
        eprintln!("控えを作れない: {}", error.sort());
        let why = match error {
            error if error.is_out_of_space() => "no_space",
            StoreError::CannotRead(_) => "cannot_read",
            StoreError::Io(_) => "cannot_write",
            StoreError::Damaged | StoreError::BackupUnusable(_) => "damaged",
            _ => "internal",
        };
        self.fail_for(at, why);
    }

    fn fail_for(&self, at: &str, why: &'static str) {
        let day = (self.0.day_of)(at);
        let mut state = self.state();
        let hour = hour(at).to_owned();
        state.failed = Some(Failed { day, hour, why });
        // 一日に一度だけ
        state.notices.push(Notice {
            kind: FAILED.into(),
            thread: None,
            body: json!({ "why": why }),
            once: Some(format!("{FAILED}:{day}")),
        });
    }

    fn write_notices(&self, writer: &mut Writer) {
        let notices = std::mem::take(&mut self.state().notices);
        let mut told = false;
        for notice in &notices {
            match writer.tell_once(notice) {
                Ok(new) => told |= new,
                Err(error) => eprintln!("控えの知らせを残せない: {}", error.sort()),
            }
        }
        if told {
            self.0.changes.tell(Change::Notices);
        }
    }

    /// 画面の「今すぐ取る」。写し終えるまで返らない。実行係の鍵は、写し始める時点を決める間だけ持つ
    pub fn take(&self, talks: &Talks, op: Ulid) -> Result<(), Refused> {
        let _one = lock(&self.0.asking);
        let ask = |runner: &Runner| {
            runner.save(|writer| {
                let by = writer.automation_actor().ok().flatten();
                let at = writer.stamp();
                let asked = writer.backup_asked(op, by.as_deref());
                Ok::<_, TurnError>((at, asked, writer.backups()))
            })
        };
        let (at, asked, sweep) = settled(talks.ask(ask))?;
        let made = match asked {
            Ok(BackupAsked::New(backup)) => self.finish(*backup),
            Ok(BackupAsked::Before(_)) => return Ok(()),
            Err(error) => Err(error),
        };
        match made {
            Ok(info) => {
                let today = (self.0.day_of)(&info.at);
                self.made(today);
                // 掃除の失敗は、作れたことと分ける
                if let Err(error) = self.spawn(today, at, None, sweep) {
                    eprintln!("控えを掃除できない: {}", error.sort());
                }
                Ok(())
            }
            Err(error @ StoreError::BackupRunning) => Err(Refused::blocked(error.to_string())),
            Err(error @ StoreError::OpMismatch) => Err(TurnError::Store(error).into()),
            Err(error) => {
                self.fail(&at, &error);
                Err(TurnError::Store(error).into())
            }
        }
    }

    /// 画面に返す様子。`now` は今の時刻
    pub fn status(&self, data: &DataRoot, now: &str) -> Result<Status, StoreError> {
        let today = (self.0.day_of)(now);
        let listed = backups(data)?;
        let good = || listed.iter().filter_map(|one| one.info.as_ref().ok());
        let made_today = good().any(|one| {
            matches!(one.reason, BackupReason::Daily | BackupReason::Asked)
                && (self.0.day_of)(&one.at) == today
        });
        let broken = broken_dbs(data)?.len();
        let state = self.state();
        let failed = state.failed.as_ref();
        let failed = failed.filter(|one| one.day == today && !made_today);
        let unusable = listed
            .iter()
            .filter(|one| one.info.is_err() || state.unusable.contains(&one.id));
        Ok(Status {
            last: good().map(|one| one.at.clone()).max(),
            failed: failed.map(|one| one.why),
            unusable: unusable.count(),
            broken,
        })
    }

    /// 裏のスレッドが、全部終わるのを待つ
    pub fn wait(&self) {
        let mut state = self.state();
        while state.threads > 0 {
            let waited = self.0.idle.wait(state);
            state = waited.unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        lock(&self.0.state)
    }
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 記録と同じ形の時刻の、時まで
fn hour(at: &str) -> &str {
    at.get(..13).unwrap_or(at)
}
