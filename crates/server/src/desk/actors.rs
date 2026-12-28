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

use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use acz_rules::ThreadId;
use acz_store::{ActorWish, Choosing, Reader, Registered, Registration, Ulid, Writer};

use super::http::Refused;
use super::repeat::{Errand, Repeater};
use super::screens::short;
use super::talks::{Talks, settled};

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

/// 登録する係。
#[derive(Default)]
pub struct Actors(Repeater);

impl Actors {
    pub fn start(registrar: Registrar, talks: Talks, reader: Reader) -> Result<Self, String> {
        let calls = Calls {
            registrar,
            talks,
            reader,
        };
        let started = Repeater::start("acz-actors", calls);
        let started = started.map_err(|error| format!("担当を登録する係を始められない: {error}"));
        started.map(Self)
    }

    /// 新しい登録があるかもしれない。
    pub fn wake(&self) {
        self.0.wake();
    }

    /// 最後に呼んだときに、答えが分からなかったわけ。
    pub fn trouble(&self, op: Ulid) -> Option<String> {
        self.0.trouble(op)
    }
}

struct Calls {
    registrar: Registrar,
    talks: Talks,
    reader: Reader,
}

impl Errand for Calls {
    type One = Registration;

    fn troubled(&self, op: Ulid) {
        if let Ok(Some(who)) = self.reader.registering_talk(op) {
            self.talks.changes.thread(who);
        }
    }

    fn waiting(&self) -> Vec<(Ulid, Registration)> {
        let all = self.reader.registrations().unwrap_or_default();
        all.into_iter().map(|one| (one.op, one)).collect()
    }

    fn call(&mut self, op: Ulid, one: &Registration) -> Option<Result<(), String>> {
        let answer = catch_unwind(AssertUnwindSafe(|| self.registrar.0.add(one)));
        let end = match answer {
            Ok(Answer::Made(actor)) if acz_store::is_actor(&actor) => Registered::Made(actor),
            Ok(Answer::Made(_)) => return Some(Err("WMHの返事を読めない".into())),
            Ok(Answer::Refused { code, message }) => Registered::Refused { code, message },
            Ok(Answer::Unknown(why)) => return Some(Err(why)),
            Err(_) => return Some(Err("呼び出しが、異常に終わった".into())),
        };
        let save = |writer: &mut Writer| writer.registered(op, &end);
        match self.talks.ask(|runner| runner.save(save)) {
            None | Some(Err(_)) => None,
            Some(Ok(Ok(changed))) => {
                if let Some(who) = changed {
                    self.talks.changes.thread(who);
                }
                Some(Ok(()))
            }
            Some(Ok(Err(_))) => Some(Err("答えを保存できない".into())),
        }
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
            revived: Default::default(),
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
