//! 担当の登録（7章「担当（Actor）との結び付け」）。`wmh actor add` を呼ぶ口の約束と、答えが分かるまで呼び直す係。
//!
//! 何を登録するかは、会話を作る保存で、操作IDと一緒にDBに残してある。ここは、それを読んで呼ぶだけなので、どこで
//! 落ちても、始め直した後に、同じ操作IDで続ける。
//!
//! ## 作る側（[`Registry`]）の約束
//!
//! - **渡された操作IDを、そのまま `--op` に使う。** 替えると、同じ担当を二人登録する。
//! - 登録されたと言い切れるときだけ [`Answer::Made`]、断られたと言い切れるときだけ [`Answer::Refused`]。届かない、
//!   返事がない、返事を読めない、後でなら通る（`busy`、`unavailable`）、は [`Answer::Unknown`]。
//! - 対応しない版（`unsupported`）は、`Refused`。呼び直しても通らない。
//! - 呼び出しは、決まった時間（11章の10秒）で打ち切る。

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use acz_rules::ThreadId;
use acz_store::{ActorWish, Choosing, Reader, Registered, Registration, Ulid, Writer};

use super::http::Refused;
use super::screens::short;
use super::talks::{Talks, settled};

/// 呼び直すまでの間。2倍ずつ延ばす。
const FIRST: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(60);

/// `wmh actor add` の答え。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    /// 登録した。`wmh:actor/<ID>`
    Made(String),
    /// 断られた。約束の記号と、わけ
    Refused { code: String, message: String },
    /// 登録されたか分からない。わけは、利用者に見せる
    Unknown(String),
}

pub trait Registry: Send + Sync {
    fn add(&self, ask: &Registration) -> Answer;
}

struct Nobody;

impl Registry for Nobody {
    fn add(&self, _: &Registration) -> Answer {
        Answer::Unknown("WMHにつないでいない".into())
    }
}

/// つないだ口。
#[derive(Clone)]
pub struct Registrar(Arc<dyn Registry>);

impl Registrar {
    pub fn new(registry: impl Registry + 'static) -> Self {
        Self(Arc::new(registry))
    }
}

impl Default for Registrar {
    fn default() -> Self {
        Self::new(Nobody)
    }
}

impl fmt::Debug for Registrar {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Registrar")
    }
}

/// 呼んでいる係。捨てると、今の呼び出しを終えてから終わる。
#[derive(Default)]
pub struct Actors {
    /// つないでいなければ `None`
    wake: Option<Sender<()>>,
    /// 登録の番号と、最後に呼んだときに分からなかったわけ
    troubles: Troubles,
}

type Troubles = Arc<Mutex<HashMap<Ulid, String>>>;

impl Actors {
    pub fn start(registrar: Registrar, talks: Talks, reader: Reader) -> Result<Self, String> {
        let (wake, waking) = channel();
        let troubles = Troubles::default();
        let mut calls = Calls {
            registrar,
            talks,
            reader,
            troubles: troubles.clone(),
            tries: HashMap::new(),
        };
        std::thread::Builder::new()
            .name("acz-actors".into())
            .spawn(move || calls.run(&waking))
            .map_err(|error| format!("担当を登録する係を始められない: {error}"))?;
        let wake = Some(wake);
        Ok(Self { wake, troubles })
    }

    /// 新しい登録があるかもしれない。
    pub fn wake(&self) {
        if let Some(wake) = &self.wake {
            let _ = wake.send(());
        }
    }

    /// 最後に呼んだときに、答えが分からなかったわけ。
    pub fn trouble(&self, op: Ulid) -> Option<String> {
        let troubles = self.troubles.lock().unwrap_or_else(PoisonError::into_inner);
        troubles.get(&op).cloned()
    }
}

struct Calls {
    registrar: Registrar,
    talks: Talks,
    reader: Reader,
    troubles: Troubles,
    /// 呼んだ回数と、次に呼ぶ時刻
    tries: HashMap<Ulid, (u32, Instant)>,
}

impl Calls {
    fn run(&mut self, waking: &Receiver<()>) {
        loop {
            // 読めなければ、間を空けて、もう一度読む
            let waiting = self.reader.registrations().unwrap_or_default();
            let known: BTreeSet<Ulid> = waiting.iter().map(|one| one.op).collect();
            self.tries.retain(|op, _| known.contains(op));
            self.said().retain(|op, _| known.contains(op));
            for one in &waiting {
                let due = self
                    .tries
                    .get(&one.op)
                    .is_none_or(|(_, at)| *at <= Instant::now());
                if due && !self.call(one) {
                    return;
                }
            }
            let next = self.tries.values().map(|(_, at)| *at).min();
            let wait = next.map_or(LONGEST, |at| at.saturating_duration_since(Instant::now()));
            match waking.recv_timeout(wait.min(LONGEST)) {
                Ok(()) | Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            while waking.try_recv().is_ok() {}
        }
    }

    fn said(&self) -> std::sync::MutexGuard<'_, HashMap<Ulid, String>> {
        self.troubles.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// 一度呼ぶ。実行係が終わっていれば偽。答えは残せないが、次に始めたときに、同じ操作IDで呼び直す
    fn call(&mut self, one: &Registration) -> bool {
        let answer = catch_unwind(AssertUnwindSafe(|| self.registrar.0.add(one)));
        let end = match answer {
            Ok(Answer::Made(actor)) if acz_store::is_actor(&actor) => Ok(Registered::Made(actor)),
            Ok(Answer::Made(_)) => Err("WMHの返事を読めない".into()),
            Ok(Answer::Refused { code, message }) => Ok(Registered::Refused { code, message }),
            Ok(Answer::Unknown(why)) => Err(why),
            Err(_) => Err("呼び出しが、異常に終わった".into()),
        };
        let why = match end {
            Ok(end) => {
                let save = |writer: &mut Writer| writer.registered(one.op, &end);
                match self.talks.ask(|runner| runner.save(save)) {
                    None | Some(Err(_)) => return false,
                    Some(Ok(Ok(changed))) => {
                        if let Some(who) = changed {
                            self.talks.changes.thread(who);
                        }
                        self.tries.remove(&one.op);
                        self.said().remove(&one.op);
                        return true;
                    }
                    Some(Ok(Err(_))) => "答えを保存できない".into(),
                }
            }
            Err(why) => why,
        };
        self.said().insert(one.op, why);
        let count = self.tries.get(&one.op).map_or(0, |(count, _)| *count);
        let wait = FIRST.saturating_mul(1 << count.min(6)).min(LONGEST);
        self.tries
            .insert(one.op, (count + 1, Instant::now() + wait));
        true
    }
}

// ── 選び方を読む ──

/// 担当に付ける名前。空なら `None`。
pub(super) fn name(text: Option<&str>) -> Result<Option<String>, Refused> {
    let name = short(text, "担当の名前")?;
    match &name {
        Some(name) if name.chars().count() > acz_store::ACTOR_NAME => {
            let most = acz_store::ACTOR_NAME;
            Err(Refused::invalid(format!("担当の名前は、{most}文字まで")))
        }
        _ => Ok(name),
    }
}

/// `new`、`none`、`wmh:actor/<ID>`。書かなければ、初めの値。
pub(super) fn wish(actor: Option<&str>, named: Option<&str>) -> Result<Option<ActorWish>, Refused> {
    let name = name(named)?;
    Ok(match (actor, name) {
        (None, None) => None,
        (None | Some("new"), name) => Some(ActorWish::New { name }),
        (Some(_), Some(_)) => {
            let say = "名前を付けられるのは、新しい担当だけ";
            return Err(Refused::invalid(say));
        }
        (Some("none"), None) => Some(ActorWish::Without),
        (Some(actor), None) if acz_store::is_actor(actor) => {
            Some(ActorWish::Existing(actor.into()))
        }
        (Some(_), None) => {
            let say = "担当は、`new`、`none`、`wmh:actor/<ID>` のどれかで書く";
            return Err(Refused::invalid(say));
        }
    })
}

impl super::Desk {
    /// 利用者がつないだか。今は使えないこともある
    pub(super) fn is_connected(&self, product: &str) -> bool {
        self.here.connected.is_linked(product)
    }

    pub(super) fn choosing(&self, wish: Option<ActorWish>) -> Choosing {
        Choosing {
            connected: self.is_connected("wmh"),
            wish,
        }
    }

    /// 起動した側が、登録を待たずに始めると決める。変わった会話を、係と画面に知らせるのは、呼ぶ側
    pub(super) fn save<T, E: Into<Refused>>(
        &self,
        save: impl FnOnce(&mut Writer) -> Result<T, E>,
    ) -> Result<T, Refused> {
        settled(self.talks.ask(|runner| runner.save(save)))
    }

    /// 担当の決まった会話を、画面に知らせ、登録する係を起こす。
    pub(super) fn chosen(&self, who: ThreadId) {
        self.changes.thread(who);
        self.actors.wake();
    }
}
