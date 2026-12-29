//! WMHとKBPの変化を読み、決まったことを、待っている会話に届ける（docs/DETAIL.md 11章「変化を入力にする」）。
//!
//! 製品ごとに一つのスレッドが、次の二つを行う。片方の製品が遅くても使えなくても、もう片方は進む。
//!
//! 1. 終わったTurnが、何を出したかを `links` で尋ね、待っている対象（`awaited`）に残す。分かるまで、その会話は催促されない。
//! 2. だれかが待っている間、`changes` を、省いた分がなくなるまで読む。対象の履歴を取り、規則（`to_deliver`）が選んだものを
//!    届ける。入力、届けた知らせの鍵、位置は、一度に保存する。取り直すものがあれば、位置は進めない。
//!
//! 合図は、きっかけにすぎない。何をするかは、毎回DBから決めるので、取りこぼしても、始め直しても、続きから行う。
//!
//! どこにも送れない対象の判断は、自動処理の読み方では、件数しか分からない。待っていることだけを利用者に示し、記録は残す。
//! また送れるようになったら、履歴を読み直して届ける。

mod record;
mod sent;
mod words;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use acz_rules::{
    About, Attachment, DeliveredKey, Delivery, History, Interest, Listeners, Look, OpId, Recipient,
    Subject, Target, ThreadId, Time, TurnNo, interest, to_deliver,
};
use acz_store::{
    AiValue, Arrival, Checked, Fed, FeedSave, Gone, Notice, Reader, TurnError, Ulid, Wait, Waiting,
    WaitsFound, known_actors, target_of, target_ref,
};
use serde_json::{Value, json};

use super::changes::{Change, thread};
use super::peers::{Call, Failed, Mark, Peers, Product, Reply};
use super::reopen::Reopener;
use super::reread::{is_refused, pages};
use super::talks::Talks;
use record::{Looked, Record, Versions, look};

/// 尋ね直すまでの間。2倍ずつ延ばす。
const FIRST: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(60);
/// 控えから戻した後に、読み終えられなかったとき、次に読むまで。会話が止まっているので、短くする。
const AGAIN: Duration = Duration::from_secs(5);
/// 1件だけ確かめ直せていないものを、また尋ねるまで。
const UNSURE: Duration = Duration::from_secs(20);
/// 一回の呼び出しで返させる件数と、続けて読むページの上限。
const PAGES: usize = 1000;
/// `show` に一度に渡せる参照の数。
const AT_ONCE: usize = 50;
/// 読む間に届け先が変わったとき、続けて読み直す回数。
const TRIES: usize = 3;
/// 変化を読む相手。自動処理の担当が使う。
const INDEX: &str = "index";

/// `changes` を読む間隔。
#[derive(Debug, Clone, Copy)]
pub struct Rhythm {
    /// 画面を表示している間
    pub viewing: Duration,
    /// 返事を待つ会話がある間
    pub waiting: Duration,
}

/// 読む係を起こす口。捨てると、今の呼び出しを終えてから終わる。
#[derive(Debug, Clone)]
pub struct Feeds(Vec<Sender<()>>);

/// 始める前の、読む係。
#[derive(Debug)]
pub struct Waking(Vec<Receiver<()>>);

impl Feeds {
    pub fn new() -> (Self, Waking) {
        let (wake, waking) = Product::ALL.map(|_| channel()).into_iter().unzip();
        (Self(wake), Waking(waking))
    }

    /// 何かが変わったかもしれない。
    pub fn wake(&self) {
        for wake in &self.0 {
            let _ = wake.send(());
        }
    }
}

impl Waking {
    /// `peers` がなければ、何もしない。
    pub fn start(
        self,
        peers: Option<&Peers>,
        talks: &Talks,
        reopener: &Reopener,
        rhythm: Rhythm,
        read: impl Fn() -> Result<Reader, String>,
    ) -> Result<(), String> {
        let Some(peers) = peers else {
            return Ok(());
        };
        for (product, waking) in Product::ALL.into_iter().zip(self.0) {
            let mut feed = Feed::new(
                product,
                peers.clone(),
                talks.clone(),
                reopener.clone(),
                read()?,
            );
            std::thread::Builder::new()
                .name(format!("acz-feed-{}", product.name()))
                .spawn(move || feed.run(rhythm, &waking))
                .map_err(|error| format!("変化を読む係を始められない: {error}"))?;
        }
        Ok(())
    }
}

/// 一度読んだ結果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Round {
    /// 読み終え、位置を進めた
    Done,
    /// 取れなかったものがあり、位置を進めていない。届けられるものは届けた
    Again,
    /// つないでいないか、使えない。何もしていない
    Off,
    /// 実行係が終わった
    Over,
}

/// 一つの製品を読む係。
pub struct Feed {
    product: Product,
    peers: Peers,
    talks: Talks,
    reopener: Reopener,
    reader: Reader,
    /// 相手が控えから戻ったかもしれず、送った操作が残っているかを、まだ確かめていない
    sent_due: bool,
    /// 尋ねた回数と、次に尋ねる時刻
    tries: HashMap<(ThreadId, TurnNo), (u32, Instant)>,
    /// この実行ファイルは、`links` を扱えない。入れ替わるまで呼ばない。`changes` の分は、値の読み直しと一緒に覚える
    unable: BTreeMap<&'static str, Option<Mark>>,
}

/// 変化の一件のうち、使うもの。
struct Changed {
    target: Target,
    reference: String,
    op: Option<OpId>,
    origin: Option<ThreadId>,
    what: Interest,
}

/// 変化に出た対象。
#[derive(Default)]
struct Moved {
    /// 判断の操作。変化に出た順
    ops: Vec<OpId>,
    /// 履歴の全部を見直す
    reread: bool,
    versions: Versions,
    origin: Option<ThreadId>,
}

/// 読み直すわけ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Why {
    /// 変化に出たものだけ
    Changes,
    /// 相手が控えから戻った。待っている対象と、届けたことのある対象のすべて
    Resync,
}

fn now() -> Time {
    let now = SystemTime::now().duration_since(UNIX_EPOCH);
    Time(now.map_or(0, |now| i64::try_from(now.as_millis()).unwrap_or(i64::MAX)))
}

/// 相手の返した値。形が違うか、なければ、空のまま。空の値は、どこにも送れない。確かめ直せていない値は、確かめた時刻を
/// 付けずに使う
pub(super) fn value(ai: &Value, stale: bool) -> Checked {
    let read = ai.to_string().parse::<AiValue>().ok();
    match stale {
        true => Checked {
            source: None,
            enforced: read,
        },
        false => Checked {
            source: read.clone().map(|read| (read, now())),
            enforced: read,
        },
    }
}

fn hidden_notice(target: Option<Target>, who: ThreadId) -> Notice {
    let reference = target.map(target_ref);
    let of = reference.clone().unwrap_or_default();
    Notice {
        kind: "awaited_hidden".into(),
        thread: Some(who),
        body: json!({ "ref": reference }),
        once: Some(format!("awaited_hidden:{of}:{}", thread(who))),
    }
}

/// どこにも送れない対象について、判断があった。操作ごとに一度、利用者にだけ、参照だけを示す
fn ruling_hidden(target: Target, op: OpId, who: ThreadId) -> Notice {
    let op = Ulid::from_number(op.0);
    Notice {
        kind: "ruling_hidden".into(),
        thread: Some(who),
        body: json!({ "ref": target_ref(target) }),
        once: Some(format!("ruling_hidden:{op}:{}", target_ref(target))),
    }
}

impl Feed {
    pub fn new(
        product: Product,
        peers: Peers,
        talks: Talks,
        reopener: Reopener,
        reader: Reader,
    ) -> Self {
        Self {
            product,
            peers,
            talks,
            reopener,
            reader,
            tries: HashMap::new(),
            sent_due: true,
            unable: BTreeMap::new(),
        }
    }

    fn run(&mut self, rhythm: Rhythm, waking: &Receiver<()>) {
        let mut last: Option<Instant> = None;
        // 読み終えられない値を続けて読んだ回数と、次に読む時刻
        let mut late: Option<(u32, Instant)> = None;
        let behind = self.reopener.behind.clone();
        let behind = &behind[self.product as usize];
        loop {
            if self.ask_links() == Round::Over {
                return;
            }
            let every = self.every(rhythm);
            let due = every.is_some_and(|every| last.is_none_or(|last| last.elapsed() >= every));
            let unread = self.is_unread();
            let unsure = self.has_unsure() && last.is_none_or(|last| last.elapsed() >= UNSURE);
            // だれも待っていなくても、相手が戻って消えた判断は、頼っている会話に知らせる。始めたときに一度読むのは、
            // 気付いた後に落ちたときのため
            let noticed = self.reopener.restored.clone();
            let noticed = &noticed[self.product as usize];
            let restored = last.is_none_or(|last| {
                noticed.load(Ordering::Relaxed) && last.elapsed() >= AGAIN.min(rhythm.waiting)
                    || self.sent_due && last.elapsed() >= rhythm.waiting
            });
            let again = behind.load(Ordering::Relaxed)
                && late.is_none_or(|(_, next)| Instant::now() >= next);
            let all = due || unread || unsure || restored || self.has_no_position();
            if all {
                // 先に下ろす。読む間に気付いた分を、消さないように
                noticed.store(false, Ordering::Relaxed);
                let read = self.read();
                if restored && read == Round::Again {
                    noticed.store(true, Ordering::Relaxed);
                }
                if read == Round::Over || self.values() == Round::Over {
                    return;
                }
                last = Some(Instant::now());
                if self.sent_due {
                    match self.sent() {
                        Round::Over => return,
                        // まだつないでいなければ、つないだ後に、すぐ位置を取る
                        end => self.sent_due = end != Round::Done,
                    }
                }
            }
            // Turnの準備で間に合わなかった値は、だれも待っていなくても、終わるまで読む
            if again && !all && self.values() == Round::Over {
                return;
            }
            if !behind.load(Ordering::Relaxed) {
                late = None;
            } else if again || all {
                let count = late.map_or(0, |(count, _)| count + 1);
                let first = AGAIN.min(rhythm.waiting);
                let wait = first.saturating_mul(1 << count.min(6)).min(LONGEST);
                late = Some((count, Instant::now() + wait));
            }
            // 画面が開いたことの合図はない。開いた画面には、この間隔までに気付く
            let mut wait = rhythm.viewing.min(rhythm.waiting);
            let next = self.tries.values().map(|(_, at)| *at).min();
            if unread {
                wait = wait.min(AGAIN);
            } else if self.has_unsure() {
                wait = wait.min(UNSURE);
            }
            for next in next.into_iter().chain(late.map(|(_, next)| next)) {
                wait = wait.min(next.saturating_duration_since(Instant::now()));
            }
            match waking.recv_timeout(wait) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            while waking.try_recv().is_ok() {}
        }
    }

    /// 今、読みに行く間隔。だれも待っていなければ `None`
    fn every(&self, rhythm: Rhythm) -> Option<Duration> {
        if self.talks.changes.is_watched() {
            return Some(rhythm.viewing);
        }
        let waits = self.reader.is_waiting_outside(self.product.name());
        waits.unwrap_or(true).then_some(rhythm.waiting)
    }

    /// つないだ後に、まだ始めの位置を取っていない
    fn has_no_position(&self) -> bool {
        self.is_on("changes") && matches!(self.reader.feed_position(self.product.name()), Ok(None))
    }

    // ── 呼び出し ──

    fn is_on(&self, operation: &'static str) -> bool {
        if operation == "changes"
            && !self
                .reopener
                .can_hear(self.product, &self.peers.mark(self.product))
        {
            return false;
        }
        let unable = self.unable.get(operation);
        self.peers.connected().is_linked(self.product.name())
            && unable.is_none_or(|mark| *mark != self.peers.mark(self.product))
    }

    fn call(&self, words: &[&str], by: Option<&str>, reader: &str) -> Result<Reply, Failed> {
        self.peers.call(
            self.product,
            Call {
                words,
                by,
                reader: Some(reader),
                op: None,
                input: None,
                until: Instant::now() + LONGEST,
            },
        )
    }

    /// 扱えないと断られたら、実行ファイルが入れ替わるまで呼ばない
    fn note(&mut self, operation: &'static str, failed: &Failed) {
        if is_refused(failed, "unsupported") {
            let mark = self.peers.mark(self.product);
            match operation {
                "changes" => self.reopener.cannot_hear(self.product, mark),
                _ => drop(self.unable.insert(operation, mark)),
            }
        }
    }

    /// ACZ自身の名乗り。つなぐときに作る
    fn automation(&self) -> Option<String> {
        let by = self.reader.acting_automation(self.product.name());
        by.ok().flatten()
    }

    fn save<T>(
        &self,
        save: impl FnOnce(&mut acz_store::Writer) -> Result<T, TurnError>,
    ) -> Result<Option<T>, Round> {
        match self.talks.ask(|runner| runner.save(save)) {
            None | Some(Err(_)) => Err(Round::Over),
            Some(Ok(done)) => Ok(done.ok()),
        }
    }

    // ── 何を待っているか ──

    /// 終わったTurnが出したものを尋ねる。
    pub fn ask_links(&mut self) -> Round {
        if !self.is_on("links") {
            self.tries.clear();
            return Round::Off;
        }
        let Some(by) = self.automation() else {
            return Round::Off;
        };
        let all = self.reader.to_ask_outside(self.product.name());
        let all = all.unwrap_or_default();
        self.tries.retain(|one, _| all.contains(one));
        let mut end = Round::Done;
        for one in all {
            let due = self.tries.get(&one);
            if due.is_some_and(|(_, at)| *at > Instant::now()) {
                end = Round::Again;
                continue;
            }
            let found = match self.what_it_waits_for(&by, one) {
                Ok(found) => {
                    let product = self.product.name();
                    match self.save(|writer| writer.asked_outside(product, one.0, one.1, &found)) {
                        Err(over) => return over,
                        Ok(saved) => saved.is_some(),
                    }
                }
                Err(failed) => {
                    if let Some(failed) = failed {
                        self.note("links", &failed);
                    }
                    false
                }
            };
            if found {
                self.tries.remove(&one);
                continue;
            }
            end = Round::Again;
            let count = self.tries.get(&one).map_or(0, |(count, _)| *count);
            let wait = FIRST.saturating_mul(1 << count.min(6)).min(LONGEST);
            self.tries.insert(one, (count + 1, Instant::now() + wait));
        }
        end
    }

    /// 取れなければ `Err`。中身があれば、相手に断られたか、呼べなかった
    fn what_it_waits_for(
        &self,
        by: &str,
        (who, turn): (ThreadId, TurnNo),
    ) -> Result<WaitsFound, Option<Failed>> {
        let own = format!("acz:thread/{}", thread(who));
        let turn = format!("{own}#turn={}", turn.0);
        let mut found = WaitsFound::default();
        let mut targets = BTreeSet::new();
        let mut after: Option<String> = None;
        for page in 0.. {
            if page == PAGES {
                return Err(None);
            }
            let mut words = vec!["links", turn.as_str()];
            if self.product == Product::Wmh {
                words.extend(["--limit", self.product.page()]);
            }
            words.extend(after.iter().flat_map(|after| ["--after", after.as_str()]));
            let reply = self.call(&words, Some(by), INDEX).map_err(Some)?;
            // KBPは、渡した参照ごとに分けて返す
            let items = match self.product {
                Product::Wmh => &reply.data["items"],
                Product::Kbp => &reply.data["results"][0]["items"],
            };
            for item in items.as_array().ok_or(None)? {
                if item["role"] == "source" {
                    targets.extend(item["ref"].as_str().and_then(target_of));
                }
            }
            found.hidden |= reply.more["withheld"].as_u64() != Some(0);
            match reply.more["limited"].as_u64() {
                Some(0) => break,
                _ => after = Some(reply.more["next"].as_str().ok_or(None)?.to_owned()),
            }
        }
        let actor = self.reader.thread_actor(who).map_err(|_| None)?;
        let mut mine = |target: Target, record: &Record| {
            // 他人の問いに答えただけのものと、ほかの会話の報告を受け入れただけのものは、待っていない
            let is_mine = match target {
                Target::Goal(_) => {
                    let actor = actor.as_ref().map(|actor| json!(actor));
                    let actor = actor.as_ref().and_then(record::actor);
                    actor.is_some_and(|actor| record.actors.contains(&actor))
                }
                Target::Proposal(_) => {
                    let actor = actor.as_ref().map(|actor| json!(actor));
                    let actor = actor.as_ref().and_then(record::actor);
                    record.origin == Some(who)
                        || actor.is_some_and(|actor| record.actors.contains(&actor))
                }
                _ => record.origin == Some(who),
            };
            if is_mine {
                let mut threads = vec![who];
                if let Some(task) = &record.task {
                    threads.extend(self.reader.requesters(task).map_err(|_| None)?);
                }
                found.waits.push(Wait {
                    target,
                    threads,
                    now: match record.over {
                        true => Waiting::Unheard,
                        false => Waiting::Open,
                    },
                });
            }
            Ok::<_, Option<Failed>>(())
        };
        let targets: Vec<Target> = targets.into_iter().collect();
        let mut hidden = false;
        if self.product == Product::Wmh {
            for some in targets.chunks(AT_ONCE) {
                let references: Vec<String> = some.iter().map(|one| target_ref(*one)).collect();
                let mut words = vec!["show"];
                words.extend(references.iter().map(String::as_str));
                let reply = self.call(&words, Some(by), INDEX).map_err(Some)?;
                let items = reply.data["items"].as_array().ok_or(None)?;
                if items.len() != some.len() {
                    return Err(None);
                }
                for (target, item) in some.iter().zip(items) {
                    match item["status"].as_str() {
                        // 記録だけの報告は、だれも判断しない
                        Some("ok") if item["state"] == "recorded" => {}
                        Some("ok") => {
                            let record = record::of_item(*target, item).ok_or(None)?;
                            mine(*target, &record)?;
                        }
                        Some("withheld") => hidden = true,
                        Some("not_found" | "lost") => {}
                        _ => return Err(None),
                    }
                }
            }
        } else {
            for target in targets {
                let words = ["proposal", "show", &target_ref(target)];
                match self.call(&words, Some(by), INDEX) {
                    Ok(reply) => {
                        let record = record::of_proposal(&reply.data).ok_or(None)?;
                        mine(target, &record)?;
                    }
                    Err(Failed::Refused { code, .. }) if code == "withheld" => hidden = true,
                    Err(Failed::Refused { code, .. }) if code == "not_found" => {}
                    Err(failed) => return Err(Some(failed)),
                }
            }
        }
        found.hidden |= hidden;
        if found.hidden {
            found.notices.push(hidden_notice(None, who));
        }
        Ok(found)
    }

    // ── 変化 ──

    /// 変化を最後まで読み、届ける。
    pub fn read(&mut self) -> Round {
        if !self.is_on("changes") {
            return Round::Off;
        }
        let Some(by) = self.automation() else {
            return Round::Off;
        };
        let Ok(position) = self.reader.feed_position(self.product.name()) else {
            return Round::Again;
        };
        let mut why = Why::Changes;
        let mut read = self.changes(&by, position.as_deref());
        if matches!(&read, Err(Some(failed)) if is_refused(failed, "resync")) {
            why = Why::Resync;
            self.sent_due = true;
            // 位置を先に取る。読み直す間に決まったものは、次に変化で届く
            read = self.changes(&by, None).and_then(|(_, position)| {
                let all = self.to_reread(&by)?;
                Ok((all, position))
            });
        }
        let (all, position) = match read {
            Ok(read) => read,
            Err(failed) => {
                if let Some(failed) = failed {
                    self.note("changes", &failed);
                }
                return Round::Again;
            }
        };
        for _ in 0..TRIES {
            let (save, end) = match self.gather(&by, &all, &position, why) {
                Ok(gathered) => gathered,
                Err(_) => return Round::Again,
            };
            let told =
                !(save.notices.is_empty() && save.user_only.is_empty() && save.gone.is_empty());
            match self.save(|writer| writer.feed(&save)) {
                Err(over) => return over,
                Ok(None) => return Round::Again,
                Ok(Some(Fed::Stale)) => {}
                Ok(Some(Fed::Done(threads))) => {
                    for who in threads {
                        self.talks.changes.thread(who);
                    }
                    if told {
                        self.talks.changes.tell(Change::Notices);
                    }
                    if !all.is_empty() {
                        self.talks.changes.tell(Change::Outside);
                    }
                    return end;
                }
            }
        }
        Round::Again
    }

    /// 省いた分がなくなるまで読む。途中で届けると、取り下げと回答の順が逆になり得る。`after` がなければ、今の位置だけを取る
    fn changes(
        &self,
        by: &str,
        after: Option<&str>,
    ) -> Result<(Vec<Changed>, String), Option<Failed>> {
        let call = |words: &[&str]| {
            let reply = self.call(words, Some(by), INDEX)?;
            if words.contains(&"--after")
                && let Some(items) = reply.data["items"].as_array()
            {
                self.reopener
                    .receive_page(&self.reader, self.product, items, Some(by))
                    .map_err(|_| Failed::Unknown("変化を保存できません".into()))?;
            }
            Ok(reply)
        };
        let (all, position) = pages(self.product, &call, after, None)?;
        Ok((
            all.iter().filter_map(|one| self.changed(one)).collect(),
            position,
        ))
    }

    /// 値を読み直す。控えから戻した後は、だれも待っていなくても、終わるまで続ける
    fn values(&self) -> Round {
        let until = Instant::now() + LONGEST;
        match self.reopener.catch_up(&self.reader, self.product, until) {
            Ok(caught) if caught.done => Round::Done,
            Ok(_) => Round::Again,
            Err(_) if self.talks.ask(|_| ()).is_none() => Round::Over,
            Err(_) => Round::Again,
        }
    }

    /// 復元や変更の後に、確かめ直せていない参照が残っている
    fn has_unsure(&self) -> bool {
        let unsure = self.reader.unsure_refs(self.product.name());
        self.peers.connected().is_linked(self.product.name())
            && unsure.is_ok_and(|unsure| !unsure.is_empty())
    }

    fn is_unread(&self) -> bool {
        let unread = self.reopener.unread(&self.reader);
        unread.is_ok_and(|unread| unread.contains(&self.product))
    }

    fn changed(&self, item: &Value) -> Option<Changed> {
        let reference = item["ref"].as_str()?;
        let target = target_of(reference)?;
        let kind = reference.split_once(':')?.1.split_once('/')?.0;
        let product = match self.product {
            Product::Wmh => acz_rules::Product::Wmh,
            Product::Kbp => acz_rules::Product::Kbp,
        };
        let what = interest(product, kind, item["type"].as_str().unwrap_or_default());
        let op = item["op"].as_str().and_then(|op| op.parse::<Ulid>().ok());
        Some(Changed {
            target,
            reference: reference.into(),
            op: op.map(|op| OpId(op.number())),
            origin: record::thread(&item["source"]),
            what,
        })
    }

    /// 相手が控えから戻ったときに、読み直す対象。終わっていない依頼のTaskは、今の報告をたどる
    fn to_reread(&self, by: &str) -> Result<Vec<Changed>, Option<Failed>> {
        let found = self.reader.to_reread(self.product.name());
        let mut found = found.map_err(|_| None)?;
        let tasks: Vec<&str> = found.tasks.iter().map(String::as_str).collect();
        for some in tasks.chunks(AT_ONCE) {
            let words: Vec<&str> = ["show"].iter().chain(some).copied().collect();
            let reply = self.call(&words, Some(by), INDEX).map_err(Some)?;
            let items = reply.data["items"].as_array().ok_or(None)?;
            if items.len() != some.len() {
                return Err(None);
            }
            for item in items {
                let detail = &item["detail"];
                match item["status"].as_str() {
                    Some("ok") => {
                        let all = [&detail["report_in_review"], &detail["acceptance"]["report"]];
                        let all = all.into_iter().filter_map(Value::as_str);
                        found.targets.extend(all.filter_map(target_of));
                    }
                    // なくなったTaskは、値の読み直しで分かる
                    Some("withheld" | "not_found" | "lost") => {}
                    _ => return Err(None),
                }
            }
        }
        let changed = |target| Changed {
            target,
            reference: target_ref(target),
            op: None,
            origin: None,
            what: Interest::Reread,
        };
        Ok(found.targets.into_iter().map(changed).collect())
    }

    /// 履歴を取り、届けるものを決め、文を作る。
    fn gather(
        &self,
        by: &str,
        all: &[Changed],
        position: &str,
        why: Why,
    ) -> Result<(FeedSave, Round), TurnError> {
        let targets: BTreeSet<Target> = all.iter().map(|one| one.target).collect();
        let listening = self.reader.listening(&targets)?;
        let waited = |target: &Target| listening.waiting.get(target).map_or(&[][..], Vec::as_slice);
        // 変化に出た順
        let mut order: Vec<Target> = vec![];
        let mut moved: BTreeMap<Target, Moved> = BTreeMap::new();
        for one in all {
            let reread = match one.what {
                Interest::Ruling => false,
                // 送れるようになったか、知らない種類。待っている会話があるときだけ、読み直す
                Interest::Value | Interest::Reread => true,
                Interest::Redacted | Interest::Lost | Interest::Nothing => continue,
            };
            if reread && why == Why::Changes && waited(&one.target).is_empty() {
                continue;
            }
            let into = moved.entry(one.target).or_insert_with(|| {
                order.push(one.target);
                Moved::default()
            });
            into.reread |= reread;
            match (&mut into.versions, why) {
                (Versions::These(some), Why::Changes) => drop(some.insert(one.reference.clone())),
                (all, _) => *all = Versions::Every,
            }
            into.origin = into.origin.or(one.origin);
            if let (false, Some(op)) = (reread, one.op) {
                into.ops.push(op);
            }
        }

        let mut save = FeedSave {
            product: self.product.name().into(),
            seats: listening.seats.clone(),
            ..FeedSave::default()
        };
        let mut subjects = vec![];
        let mut records: BTreeMap<Target, Record> = BTreeMap::new();
        let mut looks: Vec<(Target, OpId)> = vec![];
        let mut gone: Vec<(Target, ThreadId)> = vec![];
        for target in &order {
            let moved = &moved[target];
            let ops: BTreeSet<OpId> = moved.ops.iter().copied().collect();
            let ask = |words: &[&str]| self.call(words, Some(by), INDEX);
            let looked = look(*target, &ops, &moved.versions, &ask);
            let (history, record) = match looked {
                Looked::Seen(record) => {
                    let rulings = record.rulings();
                    if moved.reread {
                        looks.extend(rulings.iter().map(|one| (*target, one.op)));
                    }
                    (History::Read(rulings), Some(*record))
                }
                Looked::Gone => {
                    // ふだんの変化では、消えたとは言わない
                    if why == Why::Resync {
                        let open = waited(target).iter().filter(|(_, open)| *open);
                        gone.extend(open.map(|(who, _)| (*target, *who)));
                    }
                    (History::Gone, None)
                }
                Looked::Unavailable => (History::Unavailable, None),
                Looked::Hidden => {
                    // 何が決まったかは分からない。記録は残し、また送れるようになったら届ける
                    let waits = waited(target);
                    let here =
                        |who: &ThreadId| listening.seats.iter().any(|one| one.thread == *who);
                    let from = moved.origin.filter(here);
                    let first = waits.first().map(|(who, _)| *who).or(from);
                    if let (false, Some(who)) = (ops.is_empty(), first) {
                        let all = ops.iter().map(|op| ruling_hidden(*target, *op, who));
                        save.notices.extend(all);
                        continue;
                    }
                    let open = waits.iter().filter(|(_, open)| *open);
                    let notices = open.map(|(who, _)| hidden_notice(Some(*target), *who));
                    save.notices.extend(notices);
                    continue;
                }
            };
            looks.extend(moved.ops.iter().map(|op| (*target, *op)));
            let mut threads: Vec<ThreadId> = waited(target).iter().map(|(who, _)| *who).collect();
            // 記録がなくても、発端の会話が出したものなら、その会話が待っている
            let origin = record.as_ref().and_then(|record| record.origin);
            let origin = origin.or(moved.origin).filter(|who| {
                let known = listening.seats.iter().any(|seat| seat.thread == *who);
                known && !threads.contains(who)
            });
            threads.extend(origin);
            if let Some(task) = record.as_ref().and_then(|record| record.task.as_ref()) {
                for who in self.reader.requesters(task)? {
                    if !threads.contains(&who) {
                        threads.push(who);
                    }
                }
            }
            let actors = record.as_ref().map_or(&[][..], |record| &record.actors);
            subjects.push(Subject {
                target: *target,
                listeners: match threads.is_empty() {
                    true => Listeners::Actors(known_actors(&listening.seats, actors)),
                    false => Listeners::Awaited(threads.clone()),
                },
                history,
            });
            if let Some(record) = record {
                save.waits.push(Wait {
                    target: *target,
                    threads,
                    now: match record.over {
                        true => Waiting::Over,
                        false => Waiting::Open,
                    },
                });
                records.insert(*target, record);
            }
        }
        let feed = to_deliver(
            &subjects,
            match why {
                Why::Changes => Look::Changes(&looks),
                Why::Resync => Look::Resync,
            },
            &listening.seats,
            &listening.delivered,
        );
        let mut again: BTreeSet<Target> = feed.retry.iter().copied().collect();
        for one in &feed.deliver {
            if let (About::Vanished, Recipient::Thread(to)) = (one.key.about, one.key.to) {
                // 待っていた対象ごとなくなったのなら、そのことも、この知らせで足りる
                let ai = records.get(&one.key.target).map(|record| &record.ai);
                let body = words::vanished(one.key.target);
                let notice = self.vanished(one.key, Some(to));
                match self.may_name(one.key.target, to, ai)? {
                    Some(value) => {
                        let key = one.key;
                        save.notices.push(notice);
                        save.arrivals.push(Arrival {
                            key,
                            to,
                            body,
                            read_at: None,
                            value,
                        });
                    }
                    None => save.user_only.push((one.key, notice)),
                }
                continue;
            }
            match self.arrival(one, &moved)? {
                Some(arrival) => save.arrivals.push(arrival),
                None => {
                    again.insert(one.key.target);
                }
            }
        }
        for (target, who) in gone {
            let known = |key: &DeliveredKey| {
                (key.target, key.to, key.about) == (target, Recipient::Thread(who), About::Vanished)
            };
            let told = feed.deliver.iter().any(|one| known(&one.key));
            let is_here = |one: &&Attachment| one.thread == who && !one.gone;
            let say = match listening.seats.iter().any(|one| is_here(&one)) && !told {
                true => self.may_name(target, who, None)?,
                false => None,
            };
            save.gone.push(Gone {
                target,
                who,
                say: say.map(|value| (words::gone(target), value)),
                notice: Notice {
                    kind: "awaited_lost".into(),
                    thread: Some(who),
                    body: json!({ "ref": target_ref(target) }),
                    once: None,
                },
            });
        }
        for one in feed.user_only {
            if one.key.about == About::Vanished {
                let notice = self.vanished(one.key, None);
                save.user_only.push((one.key, notice));
                continue;
            }
            let title = records.get(&one.key.target);
            let title = title.and_then(|record| record.title.clone());
            save.user_only.push((
                one.key,
                Notice {
                    kind: "ruling_without_talk".into(),
                    thread: None,
                    body: json!({ "ref": target_ref(one.key.target), "title": title }),
                    once: None,
                },
            ));
        }
        // 届け終えていないものの記録は、変えない
        save.waits.retain(|wait| !again.contains(&wait.target));
        let end = match again.is_empty() {
            true => {
                save.position = Some(position.into());
                Round::Done
            }
            false => Round::Again,
        };
        Ok((save, end))
    }

    fn vanished(&self, key: DeliveredKey, thread: Option<ThreadId>) -> Notice {
        Notice {
            kind: "ruling_vanished".into(),
            thread,
            body: json!({ "product": self.product.name(), "ref": target_ref(key.target) }),
            once: None,
        }
    }

    /// 参照だけの文を、会話の今のプロバイダに渡せるなら、その値。`ai` は、今の値。なければ、最後に確かめた値を使う。
    /// 一度も確かめていないものは、渡せない
    fn may_name(
        &self,
        target: Target,
        who: ThreadId,
        ai: Option<&Value>,
    ) -> Result<Option<Checked>, TurnError> {
        let known = match ai {
            Some(ai) => value(ai, true).enforced,
            None => self.reader.last_value(target)?,
        };
        let provider = self.reader.provider_of(who)?;
        let allowed = |known: &AiValue| provider.is_some_and(|provider| known.allows(&provider));
        Ok(known.filter(allowed).map(|known| Checked {
            source: None,
            enforced: Some(known),
        }))
    }

    /// 届け先の担当とプロバイダで読み直して、文を作る。取れなければ `None`
    fn arrival(
        &self,
        one: &Delivery,
        moved: &BTreeMap<Target, Moved>,
    ) -> Result<Option<Arrival>, TurnError> {
        let (key, Recipient::Thread(to), Some(what)) = (one.key, one.key.to, one.what) else {
            return Ok(None);
        };
        debug_assert_eq!(key.about, About::Ruling);
        let read_at = Some(acz_store::time_text(now().0));
        let arrival = |body, value| {
            Some(Arrival {
                key,
                to,
                body,
                read_at: read_at.clone(),
                value,
            })
        };
        let bare = || arrival(words::bare(key.target), Checked::default());
        // まだプロバイダが決まっていない会話には、送れるかも決められない
        let Some(provider) = self.reader.provider_of(to)? else {
            return Ok(bare());
        };
        let actor = self.reader.thread_actor(to)?;
        let own = format!("acz:thread/{}", thread(to));
        let by = match self.product {
            Product::Wmh => actor.as_deref(),
            Product::Kbp => Some(actor.as_deref().unwrap_or(&own)),
        };
        let reader = format!("ai:{provider}");
        let ask = |words: &[&str]| self.call(words, by, &reader);
        let versions = &moved[&key.target].versions;
        let looked = look(key.target, &BTreeSet::from([key.op]), versions, &ask);
        Ok(match looked {
            Looked::Seen(record) => {
                let said = record.said.iter().find(|said| said.ruling.op == key.op);
                let title = record.title.as_deref();
                let body = words::body(key.target, title, what, said);
                arrival(body, value(&record.ai, record.stale))
            }
            Looked::Hidden => bare(),
            Looked::Gone | Looked::Unavailable => None,
        })
    }
}
