//! 利用者が画面で下した判断を、WMHとKBPへ送る係（docs/DETAIL.md 11章「画面からの操作」）。
//!
//! 製品ごとに一つ。片方が遅くても、もう片方は送る。送るのは、DBに残した判断だけで、中身も、見ていた更新番号も替えない。
//!
//! 行われたか分からない答え（時間切れ、読めない、版が合わない、後でなら通る）では、待ちのまま、同じ操作IDで送り直す。
//! 版が合わないときも、前の呼び出しが届いていたかもしれないので、行われなかったとは言わない。
//!
//! 送り直す前には、相手が控えから戻っていないかを確かめる。戻っていれば、もう送らずに、利用者に返す。

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use acz_store::{Decided, Reader, ToDecide, Ulid};
use serde_json::{Value, json};

use super::changes::Change;
use super::outside::HUMAN;
use super::peers::{Call, Failed, Peers, Product};
use super::reopen::INDEX;
use super::repeat::{Errand, Repeater};
use super::reread::is_refused;
use super::talks::Talks;

/// 一回の呼び出しの上限より、短くはしない。上限そのものは、呼ぶ部品が持つ。
const LONG: Duration = Duration::from_secs(3600);

/// 画面が、答えを待っている判断。見ている人がいるので、行われなくても、知らせは出さない
type Watched = Arc<Mutex<HashSet<Ulid>>>;

#[derive(Default)]
pub struct Decisions {
    all: [Repeater; 2],
    watched: Watched,
}

/// 捨てると、待つのをやめる。
pub(super) struct Watch<'a>(&'a Watched, Ulid);

impl Drop for Watch<'_> {
    fn drop(&mut self) {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        all.remove(&self.1);
    }
}

impl Decisions {
    pub fn start(
        peers: Option<&Peers>,
        talks: &Talks,
        read: impl Fn() -> Result<Reader, String>,
    ) -> Result<Self, String> {
        let mut made = Self::default();
        let Some(peers) = peers else {
            return Ok(made);
        };
        for product in Product::ALL {
            let calls = Calls {
                product,
                peers: peers.clone(),
                talks: talks.clone(),
                reader: read()?,
                watched: made.watched.clone(),
                tried: HashSet::new(),
            };
            let started = Repeater::start(&format!("acz-decide-{}", product.name()), calls);
            let failed = |error| format!("判断を送る係を始められない: {error}");
            made.all[product as usize] = started.map_err(failed)?;
        }
        Ok(made)
    }

    pub fn wake(&self, product: Product) {
        self.all[product as usize].wake();
    }

    /// 最後に送ったときに、答えが分からなかったわけ。
    pub fn trouble(&self, op: Ulid) -> Option<String> {
        self.all.iter().find_map(|one| one.trouble(op))
    }

    /// 画面が、この判断の答えを待つ。保存する前に呼ぶ
    pub(super) fn watch(&self, op: Ulid) -> Watch<'_> {
        let mut all = self.watched.lock().unwrap_or_else(PoisonError::into_inner);
        all.insert(op);
        Watch(&self.watched, op)
    }
}

struct Calls {
    product: Product,
    peers: Peers,
    talks: Talks,
    reader: Reader,
    watched: Watched,
    /// 一度は送ったもの
    tried: HashSet<Ulid>,
}

/// 変わった対象のうち、画面が使うもの。題と本文は入れない
fn items(data: &Value) -> Value {
    let all = data["items"].as_array().into_iter().flatten();
    let one = |one: &Value| json!({ "ref": one["ref"], "state": one["state"], "rev": one["rev"] });
    all.map(one).collect()
}

impl Calls {
    /// 相手が控えから戻ったか。変化を読む係が、まだ気付いていないこともある
    fn is_restored(&self) -> Result<bool, String> {
        let failed = |_| "DBを読めない".to_owned();
        let position = self.reader.feed_position(self.product.name());
        let Some(position) = position.map_err(failed)? else {
            return Ok(false);
        };
        let by = self.reader.automation_actor().map_err(failed)?;
        let call = Call {
            words: &["changes", "--after", &position, "--limit", "1"],
            by: by.as_deref(),
            reader: Some(INDEX),
            op: None,
            input: None,
            until: Instant::now() + LONG,
        };
        match self.peers.call(self.product, call) {
            Ok(_) => Ok(false),
            Err(failed) if is_refused(&failed, "resync") => Ok(true),
            // 変化を扱えない版では、確かめられない
            Err(failed) if is_refused(&failed, "unsupported") => Ok(false),
            Err(failed) => Err(failed.why().into()),
        }
    }

    fn send(&self, op: Ulid, one: &ToDecide) -> Result<Decided, String> {
        if !self.peers.connected().is_linked(self.product.name()) {
            return Err(format!("{}につないでいない", self.product.shown()));
        }
        let expect = one.expect.map(|expect| expect.to_string());
        let mut words: Vec<&str> = one.command.split(' ').collect();
        // `review` は、対象ではなく、記録の番号で指す
        if one.command != "review" {
            words.push(&one.reference);
        }
        words.extend(expect.iter().flat_map(|expect| ["--expect", expect]));
        words.extend(["--channel", "screen"]);
        let call = Call {
            words: &words,
            by: Some(&one.by),
            reader: Some(HUMAN),
            op: Some(op),
            input: Some(&one.input),
            until: Instant::now() + LONG,
        };
        match self.peers.call(self.product, call) {
            Ok(reply) => Ok(Decided::Done(items(&reply.data))),
            Err(Failed::Refused { code, message }) if code == "conflict" => {
                Ok(Decided::Conflict { code, message })
            }
            Err(failed) if failed.is_for_now() => Err(failed.why().into()),
            Err(Failed::Refused { code, message }) => Ok(Decided::Refused { code, message }),
            Err(failed) => Err(failed.why().into()),
        }
    }
}

impl Errand for Calls {
    type One = ToDecide;

    fn waiting(&self) -> Vec<(Ulid, ToDecide)> {
        let all = self.reader.to_decide(self.product.name());
        let all = all.unwrap_or_default().into_iter();
        all.map(|one| (one.op, one)).collect()
    }

    fn call(&mut self, op: Ulid, one: &ToDecide) -> Option<Result<(), String>> {
        let watched = self.watched.lock().unwrap_or_else(PoisonError::into_inner);
        let is_first = watched.contains(&op) && !self.tried.contains(&op);
        drop(watched);
        // 画面が見て、すぐに送る初めの一回のほかは、間が空いている
        if !is_first && self.peers.connected().is_linked(self.product.name()) {
            match self.is_restored() {
                Ok(false) => {}
                Ok(true) => {
                    let product = self.product.name();
                    let saved = self
                        .talks
                        .ask(|runner| runner.save(|writer| writer.decisions_restored(product)));
                    return match saved {
                        None | Some(Err(_)) => None,
                        Some(Ok(Ok(_))) => {
                            self.talks.changes.tell(Change::Decisions);
                            self.talks.changes.tell(Change::Notices);
                            Some(Ok(()))
                        }
                        Some(Ok(Err(_))) => Some(Err("答えを保存できない".into())),
                    };
                }
                Err(why) => return Some(Err(why)),
            }
        }
        self.tried.insert(op);
        let answer = match self.send(op, one) {
            Ok(answer) => answer,
            Err(why) => return Some(Err(why)),
        };
        // 待つのをやめた画面が、答えを見落とさないように、保存し終えるまで鍵を持つ
        let watched = self.watched.lock().unwrap_or_else(PoisonError::into_inner);
        let tell = !watched.contains(&op);
        let saved = self
            .talks
            .ask(|runner| runner.save(|writer| writer.decided(op, &answer, tell)));
        drop(watched);
        match saved {
            None | Some(Err(_)) => None,
            Some(Ok(Ok(_))) => {
                self.talks.changes.tell(Change::Decisions);
                if tell && !matches!(answer, Decided::Done(_)) {
                    self.talks.changes.tell(Change::Notices);
                }
                Some(Ok(()))
            }
            Some(Ok(Err(_))) => Some(Err("答えを保存できない".into())),
        }
    }
}
