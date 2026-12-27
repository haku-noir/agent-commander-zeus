//! 差分を調べる係。`git push` が待つ上限を過ぎても、同じ係が続ける。

use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use acz_guard::{Finder, Push, Scanned, scan};
use acz_rules::ThreadId;
use acz_store::{Found, NewPush, ToSend, Ulid, Unscanned};
use acz_workspace_git::{Destination, Oid, Outside, Reading};

use crate::meet::{Met, Pushing, Refused};
use crate::{Books, Inner, Registered};

/// 同時に調べる数を抑える。
pub(crate) struct Turnstile {
    free: Mutex<u64>,
    left: Condvar,
}

pub(crate) struct Pass<'a>(&'a Turnstile);

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Turnstile {
    pub fn new(at_once: u64) -> Self {
        Self {
            free: Mutex::new(at_once),
            left: Condvar::new(),
        }
    }

    fn enter(&self) -> Pass<'_> {
        let mut free = lock(&self.free);
        while *free == 0 {
            free = self.left.wait(free).unwrap_or_else(PoisonError::into_inner);
        }
        *free -= 1;
        Pass(self)
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        *lock(&self.0.free) += 1;
        self.0.left.notify_one();
    }
}

pub(crate) enum Reached {
    Scanned(Vec<Found>),
    /// 何も見つからず、まとめて許した範囲だった。「送信中」を保存してある。
    Sending(ToSend),
    StillScanning,
}

type Outcome = Result<Vec<Found>, Refused>;

/// 結果の行き先。待つ側が、待つのをやめるときに替える。
enum To {
    /// `git push` が待っている。
    Waiting(Sender<Outcome>),
    /// 「調べている」と登録した確認。
    Registered(Ulid),
    /// 受け取る人がいない。登録できなかった。
    Nobody,
}

/// 調べて、結果を登録する。上限まで待ち、過ぎたら「調べている」と登録して返る。
pub(crate) fn start<B: Books>(
    inner: &Arc<Inner<B>>,
    who: ThreadId,
    met: Met,
    push: Pushing,
    new: NewPush,
) -> Result<Reached, Refused> {
    let (tell, told) = channel();
    let to = Arc::new(Mutex::new(To::Waiting(tell)));
    let (mine, slot) = (inner.clone(), to.clone());
    spawn(inner, to.clone(), move || {
        let _pass = mine.turns.enter();
        #[cfg(test)]
        mine.stop.at("scanning");
        let done = inspect(
            &met.reading,
            &push.to_scan(),
            &push.known,
            &met.finder,
            &mine,
        );
        finish(&mine, &slot, done);
    })?;
    let register = |done: Vec<Found>| {
        #[cfg(test)]
        inner.stop.at("scanned");
        Ok(match inner.register(who, &new, Some(&done))? {
            Registered::Asked(_) => Reached::Scanned(done),
            Registered::Sending(to) => Reached::Sending(to),
        })
    };
    if let Some(done) = wait(&told, inner.limits.wait_scan)? {
        return register(done);
    }
    // 行き先を替える間、係は結果を渡せない。先に渡し終えていれば、それを使う。
    let mut slot = lock(&to);
    if let Ok(done) = told.try_recv() {
        drop(slot);
        return register(done?);
    }
    *slot = To::Nobody;
    // 裏に回った検査は、許しがあっても、1回ずつの確認にする。
    if let Registered::Asked(id) = inner.register(who, &new, None)? {
        *slot = To::Registered(id);
    }
    #[cfg(test)]
    inner.stop.at("registered");
    Ok(Reached::StillScanning)
}

fn wait(
    told: &Receiver<Outcome>,
    limit: std::time::Duration,
) -> Result<Option<Vec<Found>>, Refused> {
    match told.recv_timeout(limit) {
        Ok(done) => done.map(Some),
        Err(RecvTimeoutError::Timeout) => Ok(None),
        Err(RecvTimeoutError::Disconnected) => Err(Refused::Broken),
    }
}

/// 始め直した後に、もう一度調べる。
pub(crate) fn again<B: Books>(inner: &Arc<Inner<B>>, push: Unscanned) {
    let slot = Arc::new(Mutex::new(To::Registered(push.id)));
    let (mine, to) = (inner.clone(), slot.clone());
    let started = spawn(inner, slot.clone(), move || {
        let _pass = mine.turns.enter();
        #[cfg(test)]
        mine.stop.at("scanning");
        let done = reinspect(&mine, &push);
        finish(&mine, &to, done);
    });
    if let Err(why) = started {
        finish(inner, &slot, Err(why));
    }
}

/// 係を始める。途中で異常に終わっても、待ちを残さない。
fn spawn<B: Books>(
    inner: &Arc<Inner<B>>,
    slot: Arc<Mutex<To>>,
    work: impl FnOnce() + Send + 'static,
) -> Result<(), Refused> {
    let inner = inner.clone();
    let named = std::thread::Builder::new().name("acz-push".into());
    let started = named.spawn(move || {
        let work = std::panic::AssertUnwindSafe(work);
        if std::panic::catch_unwind(work).is_err() {
            finish(&inner, &slot, Err(Refused::Broken));
        }
    });
    started.map(drop).map_err(|_| Refused::Broken)
}

fn finish<B: Books>(inner: &Inner<B>, slot: &Mutex<To>, done: Outcome) {
    let mut to = lock(slot);
    let id = match &*to {
        // 鍵を持ったまま渡す。待つ側が行き先を替えた後に渡すと、結果が失われる。
        To::Waiting(tell) => {
            let _ = tell.send(done);
            return;
        }
        To::Registered(id) => *id,
        To::Nobody => return,
    };
    *to = To::Nobody;
    drop(to);
    // 保存できなければ、待ちのまま残る。DBを使えないのでサーバーも止まり、始め直した後にやり直す。
    let _ = match done {
        Ok(found) => inner.books(|w| w.finish_push_scan(id, &found)),
        Err(why) => inner.books(|w| w.give_up_push(id, &why.to_string())),
    };
}

fn inspect<B: Books>(
    reading: &Reading,
    refs: &[(String, Oid)],
    known: &[Oid],
    finder: &Finder,
    inner: &Inner<B>,
) -> Outcome {
    let push = Push { refs, known };
    let scanned = scan(reading, push, finder, inner.scan_limits())?;
    Ok(listed(&scanned))
}

/// 保存した確認の内容から、調べて送るものを読み戻す。
pub(crate) struct Asked {
    pub place: String,
    pub refs: Vec<(String, Oid)>,
    /// 確認を求めたときに、送り先が持っていた番号。
    pub before: Vec<Oid>,
}

pub(crate) fn asked(subject: &serde_json::Value) -> Result<Asked, Refused> {
    let text = |value: &serde_json::Value| value.as_str().map(str::to_string);
    let place = text(&subject["place"]).ok_or(Refused::Broken)?;
    let (mut refs, mut before) = (vec![], vec![]);
    for one in subject["refs"].as_array().into_iter().flatten() {
        let name = text(&one["name"]).ok_or(Refused::Broken)?;
        before.extend(text(&one["before"]).and_then(|oid| Oid::new(&oid)));
        // 削除には、送るものがない。
        if let Some(after) = text(&one["after"]) {
            refs.push((name, Oid::new(&after).ok_or(Refused::Broken)?));
        }
    }
    Ok(Asked {
        place,
        refs,
        before,
    })
}

fn reinspect<B: Books>(inner: &Inner<B>, push: &Unscanned) -> Outcome {
    let Asked { place, refs, .. } = asked(&push.subject)?;
    let reading = Reading::open(&inner.rooms, Path::new(&place))?;
    let to = Destination::read(&push.remote, Path::new("")).map_err(Refused::Destination)?;
    let outside = Outside::new(&reading, inner.config.clone());
    let known = inner.known(&outside, &to)?;
    inspect(&reading, &refs, &known, &inner.finder()?, inner)
}

/// 保存する形。値は、もう入っていない。
fn listed(scanned: &Scanned) -> Vec<Found> {
    let place = |place: &acz_guard::Place, at: &Option<Oid>| match at {
        Some(at) => format!("{place}（{}）", at.short()),
        None => place.to_string(),
    };
    let found = |kind: &str, place: String| Found {
        kind: kind.into(),
        place,
        seen: false,
    };
    let mut all: Vec<Found> = scanned
        .findings
        .iter()
        .map(|f| found(f.kind.as_str(), place(&f.place, &f.at)))
        .collect();
    all.extend(scanned.unscanned.iter().map(|u| {
        let mut place = place(&u.place, &u.at);
        if let acz_guard::Why::OverTotal { files } = u.why {
            place += &format!("、{files}ファイル");
        }
        if let Some(size) = u.size {
            place += &format!("、{size}バイト");
        }
        found(u.why.as_str(), place)
    }));
    // 一覧に入り切らなかった分も、確かめる対象に残す。
    for (kind, more) in [
        ("more_findings", scanned.more_findings),
        ("more_unscanned", scanned.more_unscanned),
    ] {
        if more > 0 {
            all.push(found(kind, format!("ほかに{more}件")));
        }
    }
    all
}
