//! 利用者が画面で下した判断を、WMHとKBPへ送る係（docs/DETAIL.md 11章「画面からの操作」）。
//!
//! 製品ごとに一つ。片方が遅くても、もう片方は送る。送るのは、DBに残した判断だけで、中身も、見ていた更新番号も替えない。
//!
//! 行われたか分からない答え（時間切れ、読めない、版が合わない、後でなら通る）では、待ちのまま、同じ操作IDで送り直す。
//! 版が合わないときも、前の呼び出しが届いていたかもしれないので、行われなかったとは言わない。
//!
//! 送る前には、画面が対象を読んだ後に、相手が控えから戻っていないかを確かめる。戻っていれば、同じ更新番号が別の中身を指し
//! 得るので、送らずに、利用者に返す。

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use acz_store::{Decided, Reader, ToDecide, TurnError, Ulid};
use serde_json::{Value, json};

use super::Desk;
use super::changes::Change;
use super::http::Refused;
use super::outside::{HUMAN, Reach};
use super::peers::{Call, Failed, Peers, Product, Reply};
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
    /// 一度は送ったか、送ろうとしたもの
    tried: HashSet<Ulid>,
}

/// 変わった対象のうち、画面が使うもの。題と本文は入れない
fn items(data: &Value) -> Value {
    let all = data["items"].as_array().into_iter().flatten();
    let one = |one: &Value| json!({ "ref": one["ref"], "state": one["state"], "rev": one["rev"] });
    all.map(one).collect()
}

/// 相手の注意のうち、画面が見せるもの。戻せなかったものと、直す操作
fn warnings(all: &Value) -> Vec<Value> {
    let all = all.as_array().into_iter().flatten();
    let one = |one: &Value| {
        let said = one["message"].as_str().unwrap_or_default();
        let said: String = said.chars().take(500).collect();
        json!({ "code": one["code"], "message": said, "ref": one["ref"], "next": one["next"] })
    };
    all.take(50).map(one).collect()
}

/// 変化を尋ねる。自動処理の担当として読む
fn changes(
    peers: &Peers,
    by: Option<&str>,
    product: Product,
    words: &[&str],
) -> Result<Reply, Failed> {
    let call = Call {
        words,
        by,
        reader: Some(INDEX),
        op: None,
        input: None,
        until: Instant::now() + LONG,
    };
    peers.call(product, call)
}

impl Desk {
    /// 対象を読む。`read` の前に取った、相手の変化の位置も返す。後に取ると、間に相手が戻ったことに気付けない。変化を扱えない
    /// 版なら、位置は `None`
    pub(super) fn read_at<T>(
        &self,
        product: Product,
        read: impl FnOnce() -> Result<Reach<T>, Refused>,
    ) -> Result<(Reach<T>, Option<String>), Refused> {
        match self.position(product)? {
            Reach::Read(position) => Ok((read()?, position)),
            Reach::Unavailable(why) => Ok((Reach::Unavailable(why), None)),
            Reach::Unlinked => Ok((Reach::Unlinked, None)),
        }
    }

    /// 今の、相手の変化の位置。
    pub(super) fn position(&self, product: Product) -> Result<Reach<Option<String>>, Refused> {
        let linked = |peers: &&Peers| peers.connected().is_linked(product.name());
        let Some(peers) = self.here.peers.as_ref().filter(linked) else {
            return Ok(Reach::Unlinked);
        };
        let by = self.read_apart(|reader| reader.acting_automation(product.name()))?;
        Ok(match changes(peers, by.as_deref(), product, &["changes"]) {
            Ok(now) => match now.data["position"].as_str() {
                Some(position) => Reach::Read(Some(position.to_owned())),
                None => Reach::Unavailable(format!("{}の返事を読めない", product.shown())),
            },
            Err(failed) if is_refused(&failed, "unsupported") => Reach::Read(None),
            Err(failed) => Reach::Unavailable(failed.why().into()),
        })
    }

    /// 今の、相手の変化の位置。届かなければ、前に読み終えた位置
    pub(super) fn position_now(&self, product: Product) -> Result<Option<String>, TurnError> {
        let by = self.read(|reader| reader.acting_automation(product.name()))?;
        let peers = self.here.peers.as_ref();
        let now = peers.and_then(|peers| {
            let now = changes(peers, by.as_deref(), product, &["changes"]).ok()?;
            now.data["position"].as_str().map(str::to_owned)
        });
        match now {
            Some(now) => Ok(Some(now)),
            None => self.read(|reader| reader.feed_position(product.name())),
        }
    }
}

fn is_watched(watched: &Watched, op: Ulid) -> bool {
    let all = watched.lock().unwrap_or_else(PoisonError::into_inner);
    all.contains(&op)
}

impl Calls {
    fn by(&self) -> Option<String> {
        let by = self.reader.acting_automation(self.product.name());
        by.ok().flatten()
    }

    /// 判断を下した後に、相手が控えから戻ったか。`position` は、下したときの位置
    fn is_restored(&self, position: &str) -> Result<bool, String> {
        let words = ["changes", "--after", position, "--limit", "1"];
        match changes(&self.peers, self.by().as_deref(), self.product, &words) {
            Ok(_) => Ok(false),
            Err(failed) if is_refused(&failed, "resync") => Ok(true),
            // 変化を扱えない版では、確かめられない
            Err(failed) if is_refused(&failed, "unsupported") => Ok(false),
            Err(failed) => Err(failed.why().into()),
        }
    }

    fn send(&self, op: Ulid, one: &ToDecide) -> Result<Decided, String> {
        let expect = one.expect.map(|expect| expect.to_string());
        let mut words: Vec<&str> = one.command.split(' ').collect();
        // この二つは、記録か権利の番号で指す。これから作るものは、まだ番号がない
        let by_number = ["review", "grant revoke"].contains(&one.command.as_str());
        if !by_number && one.reference.contains('/') {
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
            Ok(reply) => Ok(Decided::Done {
                items: items(&reply.data),
                warnings: warnings(&reply.warnings),
            }),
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

    fn troubled(&self, _: Ulid) {
        self.talks.changes.tell(Change::Decisions);
    }

    fn waiting(&self) -> Vec<(Ulid, ToDecide)> {
        let all = self.reader.to_decide(self.product.name());
        let all = all.unwrap_or_default().into_iter();
        all.map(|one| (one.op, one)).collect()
    }

    fn call(&mut self, op: Ulid, one: &ToDecide) -> Option<Result<(), String>> {
        // まだ一度も送っていないと言い切れるのは、画面が待っている、初めの一回だけ
        let is_first = is_watched(&self.watched, op) && self.tried.insert(op);
        if !self.peers.connected().is_linked(self.product.name()) {
            return Some(Err(format!("{}につないでいない", self.product.shown())));
        }
        let restored = one.position.as_deref();
        let restored = restored.map_or(Ok(false), |position| self.is_restored(position));
        let answer = restored.and_then(|restored| match restored {
            true if is_first => Ok(Decided::Conflict {
                code: "resync".into(),
                message: format!(
                    "見た後に、{}が控えから戻った。まだ送っていない。読み直して、決め直す",
                    self.product.shown()
                ),
            }),
            true => Ok(Decided::Restored),
            false => self.send(op, one),
        });
        let answer = match answer {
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
                if tell && !matches!(answer, Decided::Done { .. }) {
                    self.talks.changes.tell(Change::Notices);
                }
                Some(Ok(()))
            }
            Some(Ok(Err(_))) => Some(Err("答えを保存できない".into())),
        }
    }
}
