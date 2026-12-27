//! pushの仲介（docs/DETAIL.md 10章）。`git-remote-acz` とフックから渡された内容を見分け、調べ、確認を登録する。
//!
//! 1. [`Broker::list`]：送り先の今の番号を返す。初めてのホストには、尋ねずに空を返す。
//! 2. [`Broker::offer`]：送るコミットを、名前から一度だけ番号に直す。拒否するものは断り、ほかは差分を調べて、
//!    `approvals` に登録してから断る。調べ終わるのを待つ上限を過ぎたら、「調べている」と登録して断り、裏で続ける。
//! 3. [`Broker::allow`]：許可と「送信中」を保存してから、登録したコミットを、裏で一度だけ送る。結果は会話に届く。
//! 4. [`Broker::recover`]：サーバーを始めたときに、調べ終えていない確認の検査をやり直し、送っている途中だったものを、
//!    送り先を見て決める。送り直すことはない。
//! 5. [`Broker::look_again`]：届いたか分からないものを、利用者がもう一度確かめる。
//!
//! 利用者がまとめて許した範囲なら、[`Broker::offer`] の中で送る。検査は毎回行う。範囲の中かは、「送信中」を
//! 保存する確定の中で、その時の設定から決める（ACZ-41）。
//!
//! `git push` への答えを成功にするのは、送り先に届いたと確かめたときだけ。届いたか分からなければ、成功とも
//! 「送っていない」とも言わない。
//!
//! エージェントが使うのは [`Broker::list`] と [`Broker::offer`] だけ。ほかは、利用者の画面のためにある。
//! エージェントへの文には、種類と場所だけを書き、見つけた値、探す語、送り先、まとめての許しの中身を入れない。

mod equip;
mod freeze;
mod meet;
mod scan;
mod send;
mod show;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use acz_cli::push::{
    ANSWER_WITHIN, PushAnswer, PushList, PushListed, PushOffer, RefAnswer, RemoteRef,
};
use acz_guard::Limits;
use acz_rules::{
    Checked, PushDenied, PushFacts, PushNeed, PushRuling, Repositories, RestartKind, ThreadId,
    decide_push,
};
use acz_store::{
    Allowing, Asked, ChangeError, DataRoot, Found, NewPush, Push, SendEnd, ToSend, Together,
    TurnError, Ulid, Writer, send_why_words,
};
use acz_workspace_git::UserConfig;

pub use equip::{Equipment, agent_environment, check_equipment};
pub use freeze::{BeforeFreeze, FreezeReport, PlaceBefore, Thawing};

use meet::Refused;

/// DBを使う口。`None` なら、もう使えない（サーバーが止まりかけている）。鍵は、`work` の間だけ持つ。
pub trait Books: Send + Sync + 'static {
    fn with<T>(&self, work: impl FnOnce(&mut Writer) -> T) -> Option<T>;
}

/// 外から渡すもの。
pub struct Parts<B> {
    pub books: B,
    pub data: DataRoot,
    /// 送り先に尋ねるときに読む、Gitの設定。
    pub config: UserConfig,
    pub limits: Push,
}

pub struct Broker<B>(Arc<Inner<B>>);

pub(crate) struct Inner<B> {
    books: B,
    /// 3製品のデータの根元。リンクをたどった後のもの。
    data: PathBuf,
    /// 読むための、空のリポジトリの置き場所。
    rooms: PathBuf,
    config: UserConfig,
    limits: Push,
    turns: scan::Turnstile,
    lately: meet::Lately,
    freezing: freeze::Freezing,
    #[cfg(test)]
    stop: tests::Stop,
}

impl<B> Clone for Broker<B> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<B: Books> Broker<B> {
    pub fn new(parts: Parts<B>) -> std::io::Result<Self> {
        Self::build(
            parts,
            #[cfg(test)]
            tests::Stop::default(),
        )
    }

    fn build(parts: Parts<B>, #[cfg(test)] stop: tests::Stop) -> std::io::Result<Self> {
        Ok(Self(Arc::new(Inner {
            data: std::fs::canonicalize(parts.data.path())?,
            rooms: parts.data.sky().join("push"),
            books: parts.books,
            config: parts.config,
            turns: scan::Turnstile::new(parts.limits.scans_at_once),
            limits: parts.limits,
            lately: meet::Lately::default(),
            freezing: freeze::Freezing::default(),
            #[cfg(test)]
            stop,
        })))
    }

    /// 送り先の今の番号。使えない送り先は、ここで断る。先へ進めると、Gitが送り先を文に出すため。
    pub fn list(&self, ask: &PushList) -> PushListed {
        let listed = self.0.first_meet(&ask.at).map(|now| {
            let Some(now) = now else {
                let say = "初めて送るホストなので、利用者が確かめるまで、何も尋ねない。履歴の全部を調べて、確認を求める";
                return PushListed {
                    say: say.into(),
                    ..PushListed::default()
                };
            };
            let refs = now.into_iter().map(|(name, oid)| RemoteRef {
                oid: oid.to_string(),
                name,
            });
            PushListed {
                refs: refs.collect(),
                ..PushListed::default()
            }
        });
        listed.unwrap_or_else(|why| PushListed {
            refused: Some(why.to_string()),
            ..PushListed::default()
        })
    }

    /// 送ろうとしている内容を受ける。検査が終わるまで、決めた上限だけ待つ。
    pub fn offer(&self, who: ThreadId, offer: &PushOffer) -> PushAnswer {
        let names = offer.refs.iter().map(|r| r.to.clone());
        let done = match self.0.offer(who, offer) {
            Ok(done) => done,
            Err(why) => Told {
                why: why.to_string(),
                ..Told::default()
            },
        };
        let results = names.map(|to| {
            let nothing_wrong = done.why.is_empty() && (offer.dry_run || done.sent);
            let ok = done.up_to_date.contains(&to) || nothing_wrong;
            let why = if ok { String::new() } else { done.why.clone() };
            RefAnswer { to, ok, why }
        });
        PushAnswer {
            results: results.collect(),
            say: done.say,
            unsure: done.unsure.then_some(done.why),
        }
    }

    /// 利用者が許可した。保存したら返り、裏で送る。
    pub fn allow(&self, push: Ulid) -> Result<Allowed, String> {
        #[cfg(test)]
        self.0.stop.at("allowing");
        self.allowed(|w| w.allow_push(push))
    }

    /// 利用者が、このpushを許可し、同じリポジトリ、送り先、ブランチへのpushを、しばらくまとめて許した。
    pub fn allow_together(&self, push: Ulid, how: Together) -> Result<Allowed, String> {
        self.allowed(|w| w.allow_push_together(push, how))
    }

    fn allowed(
        &self,
        allow: impl FnOnce(&mut Writer) -> Result<Allowing, TurnError>,
    ) -> Result<Allowed, String> {
        let done = self.0.books(allow);
        Ok(match done.map_err(|why| why.to_string())? {
            Allowing::Sending(to) => {
                send::start(&self.0, to);
                Allowed::Sending
            }
            Allowing::Needs(needs) => Allowed::Needs(needs),
            Allowing::Scanning => Allowed::Scanning,
            Allowing::NotTogether => Allowed::NotTogether,
            Allowing::Refused(why) => Allowed::Refused(denied(why)),
            Allowing::NotWaiting => Allowed::NotWaiting,
        })
    }

    /// 見つけたものに、利用者が確かめた印を付ける。`which` は、並びの番号。もう待っていないか、まだ調べていれば偽。
    /// サーバーが止まりかけていれば `None`
    pub fn see(&self, push: Ulid, which: &[usize]) -> Option<Result<bool, ChangeError>> {
        self.0.books.with(|w| w.see_findings(push, which))
    }

    /// 利用者が断った。わけがあれば、会話に添える。もう待っていなければ偽。
    pub fn deny(&self, push: Ulid, answer: Option<&str>) -> Result<bool, String> {
        let done = self.0.books(|w| w.deny_push(push, answer));
        done.map_err(|why| why.to_string())
    }

    /// 届いたか分からないpushを、もう一度確かめる。送り先を見るだけで、送らない。分からないものでなければ `None`。
    ///
    /// 送り先の返事を待つので、時間がかかる。
    pub fn look_again(&self, push: Ulid) -> Result<Option<SendEnd>, String> {
        let all = self.0.books(|w| w.unsettled_pushes());
        let mut all = all.map_err(|why| why.to_string())?.into_iter();
        let found = all.find(|left| left.ids.contains(&push) && left.unknown);
        let end = found.map(|left| self.0.look_again(&left)).transpose();
        end.map_err(|why| why.to_string())
    }

    /// サーバーを始めたとき、ほかのpushと許可を受ける前に呼ぶ。始めた後では、送っているものと見分けられない。
    ///
    /// 送っている途中だったものは、裏で送り先を見て決める。控えから戻したときは、分からないものも見る。
    /// 控えの後に届いたかもしれないため。調べ終えていない確認は、裏で検査をやり直す。続けて落ちているなら、
    /// 検査が原因かもしれないので、やり直さずに取り下げて知らせる。扱った数を返す。
    pub fn recover(&self, kind: RestartKind) -> Result<usize, String> {
        let sent = self.0.books(|w| w.unsettled_pushes());
        let mut sent = sent.map_err(|why| why.to_string())?;
        sent.retain(|left| !left.unknown || kind == RestartKind::Restored);
        let left = self.0.books(|w| w.unscanned_pushes());
        let left = left.map_err(|why| why.to_string())?;
        let count = sent.len() + left.len();
        for push in sent {
            send::recover(&self.0, push);
        }
        for push in left {
            if kind == RestartKind::CrashedTwice {
                let why = "調べている間に、サーバーが続けて落ちた";
                self.0
                    .books(|w| w.give_up_push(push.id, why))
                    .map_err(|why| why.to_string())?;
                continue;
            }
            scan::again(&self.0, push);
        }
        Ok(count)
    }
}

/// 許可したときの答え。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Allowed {
    /// 送り始めた。
    Sending,
    /// 先に、利用者がすることがある。
    Needs(Vec<PushNeed>),
    /// まだ調べている。
    Scanning,
    /// まとめて許せないpushか、長さが範囲の外。まだ待っている。
    NotTogether,
    /// 待つ間に設定が変わったので、取り下げた。
    Refused(&'static str),
    NotWaiting,
}

/// エージェントへの答え。`why` が空でないものは、送れたと言えない。
#[derive(Default)]
struct Told {
    why: String,
    say: String,
    /// 送り先がもう同じ番号のもの。送るものがない。
    up_to_date: Vec<String>,
    /// まとめての許しで送り、全部が届いた。
    sent: bool,
    /// 送り始めたが、届いたか分からない。
    unsure: bool,
}

enum Registered {
    Asked(Ulid),
    Sending(ToSend),
}

const ASKED: &str = "確認を求めた。許可されると、ACZが送る";
const SCANNING: &str = "調べている。終わると、利用者に確認を求める";
const SENT: &str = "検査で何も見つからなかったので、ACZが送り、届いた";
const NOT_SENT: &str = "ACZが送ろうとしたが、送らなかった";
const STILL_SENDING: &str = "ACZが、まだ送っている";
const NOT_KNOWN: &str = "送り先に届いたかを、確かめられなかった";
const NO_NEED: &str = "結果は、この会話に届く。同じpushを繰り返さず、ほかの作業を続けてよい";

impl<B: Books> Inner<B> {
    /// DBの読み書き。誤りの中身は、エージェントに出さない。
    fn books<T>(
        &self,
        work: impl FnOnce(&mut Writer) -> Result<T, TurnError>,
    ) -> Result<T, Refused> {
        match self.books.with(work) {
            Some(Ok(done)) => Ok(done),
            Some(Err(_)) | None => Err(Refused::Books),
        }
    }

    fn scan_limits(&self) -> Limits {
        Limits {
            file: self.limits.file_mb << 20,
            total: self.limits.total_mb << 20,
            read: self.limits.read_mb << 20,
            ..Limits::default()
        }
    }

    fn offer(self: &Arc<Self>, who: ThreadId, offer: &PushOffer) -> Result<Told, Refused> {
        let begun = Instant::now();
        let met = self.meet_again(offer)?;
        let push = met.push(self, offer)?;
        let mut told = Told {
            up_to_date: push.up_to_date.clone(),
            ..Told::default()
        };
        if push.refs.is_empty() && !told.up_to_date.is_empty() {
            return Ok(told);
        }
        let mut facts = PushFacts {
            repositories: push.repositories.clone(),
            mixed: push.mixed,
            by_hook: offer.by_hook,
            first_host: !met.may_ask,
            refs: push.refs.iter().map(|r| r.rule()).collect(),
            checked: Checked::NotYet,
        };
        if let PushRuling::Deny(why) = decide_push(&facts) {
            return Err(Refused::Rule(why));
        }
        if offer.dry_run {
            told.say = "試しなので、調べず、確認も求めない".into();
            return Ok(told);
        }
        let new = NewPush {
            from: push.from.clone(),
            remote: met.to.url().into(),
            subject: push.subject(offer, &met),
            commits: push.commits(),
            deletes: push.refs.iter().any(|r| r.after.is_none()),
        };
        // もう調べているなら、二つ目は始めない。
        let same = self.books(|w| w.push_being_scanned(who, &new.remote, &new.subject))?;
        if same.is_some() {
            told.why = SCANNING.into();
            told.say = format!("{SCANNING}。{NO_NEED}");
            return Ok(told);
        }
        let reading = met.reading.clone();
        let done = scan::start(self, who, met, push, new);
        match done? {
            scan::Reached::Scanned(found) => {
                facts.checked = match found.is_empty() {
                    true => Checked::Clean,
                    false => Checked::Found { seen: false },
                };
                debug_assert!(!matches!(decide_push(&facts), PushRuling::Inspect));
                told.why = ASKED.into();
                told.say = format!("{ASKED}。{NO_NEED}\n{}", shown(&found));
            }
            scan::Reached::Sending(to) => {
                let until = (Instant::now() + self.limits.wait_send).min(begun + ANSWER_WITHIN);
                self.answer(&mut told, send::wait(self, to, reading, until));
            }
            scan::Reached::StillScanning => {
                told.why = SCANNING.into();
                told.say = format!("{SCANNING}。{NO_NEED}");
            }
        }
        Ok(told)
    }

    /// まとめての許しで送った結果を、`git push` の答えにする。
    fn answer(&self, told: &mut Told, end: Option<SendEnd>) {
        match end {
            Some(SendEnd::Sent) => {
                told.sent = true;
                told.say = SENT.into();
            }
            Some(SendEnd::Failed(why)) => {
                told.why = NOT_SENT.into();
                told.say = send_why_words(why).into();
            }
            Some(SendEnd::Unknown(why)) => {
                told.unsure = true;
                told.why = NOT_KNOWN.into();
                let why = why.map_or("", send_why_words);
                told.say =
                    format!("{why}利用者に知らせた。利用者が確かめるまで、もう一度pushしない");
            }
            None => {
                told.unsure = true;
                told.why = STILL_SENDING.into();
                told.say = NO_NEED.into();
            }
        }
    }

    /// 登録する。会話が片付いていれば断る。
    fn register(
        &self,
        who: ThreadId,
        new: &NewPush,
        found: Option<&[Found]>,
    ) -> Result<Registered, Refused> {
        match self.books(|w| w.ask_push(who, new, found))? {
            Asked::New(id) | Asked::Same(id) => Ok(Registered::Asked(id)),
            Asked::Sending(to) => Ok(Registered::Sending(to)),
            Asked::Denied(why) => Err(Refused::Rule(why)),
            Asked::NoThread => Err(Refused::NoThread),
        }
    }
}

/// 見つけたものの、種類と場所。直して、送り直せるように。
fn shown(found: &[Found]) -> String {
    const MOST: usize = 10;
    if found.is_empty() {
        return String::new();
    }
    let mut lines = vec![format!(
        "検査で、見つけたものか、調べていない部分が{}件ある（種類と場所だけを示す）",
        found.len()
    )];
    let each = found.iter().take(MOST);
    lines.extend(each.map(|f| format!("  {}：{}", f.kind, f.place)));
    if found.len() > MOST {
        lines.push("  ほかは、確認の画面で分かる".into());
    }
    lines.join("\n")
}

fn denied(why: PushDenied) -> &'static str {
    match why {
        PushDenied::Unreadable => "リポジトリの設定を読めないので、pushできない",
        PushDenied::Unidentified => {
            "履歴が途中までしかなく、どのリポジトリか分からない。`git fetch --unshallow` で全部を取ってから、もう一度行う"
        }
        PushDenied::Frozen => "凍結したリポジトリなので、pushできない。解除は、利用者が画面で行う",
        PushDenied::Forbidden => {
            "外へ出さないと決めたリポジトリなので、pushできない。変えるのは、利用者が画面で行う"
        }
        PushDenied::NotListed { .. } => {
            "このリポジトリでは、利用者が決めたブランチとタグだけをpushできる"
        }
        PushDenied::NotForward { .. } => {
            "送り先にある内容を置き換える。先に取り込むか、置き換えてよければ、強制と書く"
        }
        PushDenied::Nothing => "送るものがない",
    }
}

fn repositories_of(cut_off: bool, found: &[acz_store::KnownRepository]) -> Repositories {
    // 途中までの履歴では、見えない所に、禁止したリポジトリの根があるかもしれない。
    if cut_off && !found.iter().any(|r| r.by_place) {
        return Repositories::Unidentified;
    }
    Repositories::Found(found.iter().map(|r| r.rule.clone()).collect())
}

fn within(place: &Path, root: &Path) -> bool {
    place.starts_with(root)
}

#[cfg(test)]
mod tests;
