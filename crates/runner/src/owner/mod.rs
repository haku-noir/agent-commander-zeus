//! 会話の持ち主。一つの会話のことを、届いた順に一つずつ扱う。
//!
//! 送信済みのTurnと差し込みを変えるのは、持ち主だけ。だから、読んでから書くまでの間に、ほかの所で
//! 変わっていることはない。

mod leaving;
mod orders;
mod pour;
mod prepare;
mod remind;
mod signals;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Instant;

use acz_os_platform::stop_same_process;
use acz_provider_traits::ProviderError;
use acz_provider_traits::link::{
    AskId, EnvVars, Leftover, Link, Signal, Token, ToolAct, Verdict, Wrote,
};
use acz_rules::{
    Act, Cause, Hold, InputId, Op, Refusal, Sent, SteerFate, Stopper, ThreadId, TurnNo, TurnSet,
};
use acz_store::{
    Answer, Applied, Event, Fresh, Handed, Notice, Opens, Records, SessionChange, Standing,
    TurnError, Ulid, With,
};
use serde_json::{Value, json};

use crate::db::{End, Fault};
use crate::limits::not_resumed;
use crate::linked::Running;
use crate::records::{Pending, said};
use crate::runner::Answered;
use crate::shared::Shared;
use crate::{
    Heard, LinkState, Linked, News, NotClosed, OpenAs, PrepareError, Ready, Reminder, Request,
    Steered,
};
pub(crate) use orders::Steer;
pub(crate) use pour::Told;
use prepare::Prep;
pub(crate) use signals::LIMIT_MARGIN;

/// 番号とTurnの対応を覚えておく数。終わった後に届く出力を、元のTurnに付けるため。
const TURNS_KEPT: usize = 256;

/// DBの側で先に取り下げられた許可に、接続へ返すわけ。
const WITHDRAWN: &str = "もう答えを待っていないので、取り下げました";

/// 許されたが、読むものを記録に残せないときに、接続へ返すわけ。
const NOT_KEPT: &str = "ACZが記録を残せないので、動かせません";

pub(crate) type Opened = (Arc<dyn Link>, Receiver<Signal>);

pub(crate) type SwitchWork = Box<dyn FnOnce(&mut acz_store::Writer) -> bool + Send>;

pub(crate) enum Msg {
    /// 始めてよい。
    Start,
    /// 固まっていないかを見る。
    Check,
    Answer {
        approval: Ulid,
        allow: bool,
        text: Option<String>,
        reply: Sender<Answered>,
    },
    Stop {
        by: Stopper,
        request: Request,
        reply: Sender<Result<Applied, TurnError>>,
    },
    Steer {
        steer: Box<Steer>,
        request: Request,
        reply: Sender<Result<Steered, TurnError>>,
    },
    /// 止めた会話のCLIを、終わりしだい閉じる。
    LetGo,
    CloseLink {
        request: Request,
        reply: Sender<Result<Applied, NotClosed>>,
    },
    /// 会話のプロバイダを替える保存。返すのは、開いているCLIを閉じるか。
    Switch(SwitchWork),
    /// 文章と開き方の準備が終わった。
    Ready {
        prep: acz_rules::PrepId,
        result: Result<Box<Ready>, PrepareError>,
    },
    /// CLIが開いた。
    Opened {
        prep: acz_rules::PrepId,
        result: Result<Opened, ProviderError>,
    },
    /// `live` は、どの接続からの合図か。前の接続の分は読まない。
    Signal { live: u64, signal: Signal },
    /// 合図の列が閉じた。
    Over { live: u64 },
    /// 圧縮の後に差し込むものができた。`no` は、何度目に頼んだものか。
    Reminder {
        no: u64,
        result: Result<Box<Reminder>, String>,
    },
    /// 秘密を消すので、メモリに持っているものを書き出す。
    Pour {
        /// DBから、もう消した。前に読んだものを使わない。
        erased: bool,
        reply: Sender<(ThreadId, Told)>,
    },
    /// 計画した停止。待つ時刻は [`Shared::leaving`]。
    Leave,
    /// 閉じて終わる。
    Close,
}

/// 開いている接続。
struct Live {
    number: u64,
    link: Arc<dyn Link>,
    open: OpenAs,
    session: Ulid,
    /// プロバイダ側のID。
    name: Option<String>,
    needs_context: bool,
    /// 失われたものを渡し直した入力。読まれたら、`needs_context` を外す。
    given_by: Option<Token>,
    /// 圧縮した回数。
    squeezed: u64,
    /// 圧縮の後に差し込んだ番号。利用者の入力ではないので、規則は知らない。
    reinjected: Vec<Token>,
    /// これまでの会話を引き継いだ。最初に送るTurnに、わけを残す。
    why_new: Option<String>,
    /// 最後に渡した「守ること」の、Profileの版。自分から始まる応答にも、これを残す。
    profile: Option<(Ulid, i64)>,
    model: Option<String>,
    /// プロバイダが、まだ終えていないもの。DBのTurnが先に終わっていても（停止）、終わりの知らせまで残る。
    running: Running,
    /// 停止を求めた。この時刻までに応答が終わらなければ、CLIごと止める。
    stopping: Option<Instant>,
    /// CLIを止めた。この時刻までに終わりが届かなければ、こちらで決める。
    closing: Option<Instant>,
    /// 応答の外で残っているもの。知らされるまでは、分からない。
    left: Leftover,
    /// 最後に使った時刻。
    used: Instant,
    /// 最後の応答が終わった時刻。
    rested: Option<Instant>,
    /// 書けたか分からない入力があるなら、そのわけ。
    unsure: Option<String>,
    /// 会話の鍵など。接続と一緒に捨てる。
    _keep: prepare::Keep,
}

impl Live {
    /// 読まれた入力の中に、失われたものを渡し直したものがあれば、印を外す。
    fn context_was_read(&mut self, read: &[Token]) -> Option<(Ulid, SessionChange)> {
        self.given_by.take_if(|token| read.contains(token))?;
        self.needs_context = false;
        Some((self.session, SessionChange::NeedsContext(false)))
    }

    /// 次に手を打つ時刻。
    fn until(&self) -> Option<Instant> {
        self.closing.or(self.stopping)
    }
}

/// 送信済みのTurn。DBから読んだ写し。
struct Now {
    no: TurnNo,
    tokens: Vec<Token>,
    /// 結果を待っている差し込み。
    saving: Vec<(Token, InputId)>,
    /// 結果の決まった差し込み。終わりの知らせは、この番号で届くこともある。
    steers: Vec<Token>,
    received: bool,
    /// 読まれなかった差し込みを引き継いだ。もう届いている。
    carried: bool,
    /// 何も出さずに終わって、一度戻した。
    returned: bool,
}

impl Now {
    fn has(&self, token: Token) -> bool {
        let mut all = self.tokens.iter().chain(&self.steers);
        all.any(|t| *t == token) || self.saving.iter().any(|s| s.0 == token)
    }
}

struct Asked {
    approval: Ulid,
    turn: TurnNo,
    /// 許したときに中を読む、送らない場所。
    opens: Opens,
}

/// 結果を待っている道具の呼び出し。
enum Call {
    /// 問い合わせが来た。読む場所は、答えるときに残す。
    Asked,
    /// まだ来ていない。来ないまま動くこともある。
    Seen(ToolAct, Value),
}

/// 規則の答え。
enum Done {
    /// 保存した。この会話で行うこと。
    Changed(Vec<Act>),
    /// 状態は変わらない。
    Recorded,
    Refused(Refusal),
}

enum Next {
    Msg(Box<Msg>),
    Time,
    /// 使っていないCLIを閉じる。
    Quiet,
    Leave,
}

/// プロセスの終わり方。
struct Gone {
    /// 自分から、何も出さずに終わった入力。
    silent: Option<Token>,
    note: Option<String>,
    /// 止められたか分からず、残っているかもしれない。
    remains: bool,
}

pub(crate) struct Owner {
    who: ThreadId,
    shared: Arc<Shared>,
    me: Sender<Msg>,
    inbox: Receiver<Msg>,
    live: Option<Live>,
    prep: Option<Prep>,
    now: Option<Now>,
    /// 「停止した」で止まっていれば、止めた人。
    stopped: Option<Stopper>,
    /// 作業場所が凍結されている。応答をやめさせ、CLIも閉じる。
    frozen: bool,
    /// 最後に応答したTurn。
    last: Option<TurnNo>,
    turns: VecDeque<(Token, TurnNo)>,
    asks: HashMap<AskId, Asked>,
    calls: HashMap<String, Call>,
    pending: Pending,
    /// 最後に開いた接続に渡した環境変数。鍵を伏せるために使う。
    env: EnvVars,
    /// 利用者が、CLIを閉じるよう頼んだか、作業場所を凍結した。閉じ終わるまで、次を始めない。
    letting_go: bool,
    /// 計画した停止で、応答を待つ時刻。
    leaving: Option<Instant>,
    /// 切替で会話から抜いてあるTurn。自分から始まる応答にも同じものを使う。
    left_out: TurnSet,
    /// 圧縮の後に差し込むものを、作っている途中。
    reminding: remind::Reminding,
}

impl Owner {
    pub fn new(who: ThreadId, shared: Arc<Shared>, me: Sender<Msg>, inbox: Receiver<Msg>) -> Self {
        Self {
            who,
            shared,
            me,
            inbox,
            live: None,
            prep: None,
            now: None,
            stopped: None,
            frozen: false,
            last: None,
            turns: VecDeque::new(),
            asks: HashMap::new(),
            calls: HashMap::new(),
            pending: Pending::default(),
            env: EnvVars::default(),
            letting_go: false,
            leaving: None,
            left_out: TurnSet::default(),
            reminding: remind::Reminding::default(),
        }
    }

    pub fn run(mut self) -> Result<(), End> {
        self.refresh()?;
        if let Some(until) = self.shared.leaving() {
            self.on_leave(until)?;
        }
        loop {
            self.show_link();
            let msg = match self.next() {
                Next::Msg(msg) => *msg,
                Next::Time => {
                    self.on_time()?;
                    continue;
                }
                Next::Quiet => {
                    self.on_quiet()?;
                    continue;
                }
                Next::Leave => return Ok(()),
            };
            match msg {
                Msg::Start => self.start()?,
                Msg::Check => self.check()?,
                Msg::Answer {
                    approval,
                    allow,
                    text,
                    reply,
                } => {
                    let answered = self.answer(approval, allow, text)?;
                    let _ = reply.send(answered);
                }
                Msg::Stop { by, request, reply } => self.on_stop(by, &request, &reply)?,
                Msg::Steer {
                    steer,
                    request,
                    reply,
                } => {
                    let steered = self.on_steer(*steer, &request)?;
                    let _ = reply.send(steered);
                }
                Msg::Switch(work) => self.on_switch(work)?,
                Msg::CloseLink { request, reply } => {
                    let closed = self.on_close_link(&request)?;
                    let _ = reply.send(closed);
                }
                Msg::LetGo => self.on_let_go(),
                Msg::Ready { prep, result } => self.on_ready(prep, result)?,
                Msg::Opened { prep, result } => self.on_opened(prep, result)?,
                Msg::Signal { live, signal } if self.is_live(live) => self.on_signal(signal)?,
                Msg::Over { live } if self.is_live(live) => self.force_exit()?,
                Msg::Signal { .. } | Msg::Over { .. } => {}
                Msg::Reminder { no, result } => self.on_reminder(no, result)?,
                Msg::Pour { erased, reply } => {
                    let told = self.on_pour(erased)?;
                    let _ = reply.send((self.who, told));
                }
                Msg::Leave => {
                    if let Some(until) = self.shared.leaving() {
                        self.on_leave(until)?;
                    }
                }
                Msg::Close => return self.close(),
            }
        }
    }

    /// 接続の様子を、画面が読める所に置く。
    fn show_link(&self) {
        let now = self.live.as_ref().map(|live| LinkState {
            now: match live {
                _ if live.closing.is_some() => Linked::Closing,
                _ if self.letting_go && live.running.is_empty() => Linked::Closing,
                _ if live.stopping.is_some() => Linked::Stopping,
                _ if live.running.is_empty() => Linked::Idle,
                _ => Linked::Answering,
            },
            left: live.left,
        });
        self.shared.show_link(self.who, now);
    }

    fn is_live(&self, number: u64) -> bool {
        self.live.as_ref().is_some_and(|live| live.number == number)
    }

    // ── 待つ ──

    fn next(&mut self) -> Next {
        let until = self.deadline();
        // 合図が続いていても、期限を先に見る
        if until.is_some_and(|until| until <= Instant::now()) {
            return Next::Time;
        }
        if let Ok(msg) = self.inbox.try_recv() {
            return Next::Msg(Box::new(msg));
        }
        if self.live.is_none() && self.prep.is_none() && self.pending.since().is_none() {
            let mut late = None;
            let left = self.shared.leave(self.who, || {
                late = self.inbox.try_recv().ok();
                late.is_none()
            });
            match late {
                Some(msg) => return Next::Msg(Box::new(msg)),
                None if left => return Next::Leave,
                None => {}
            }
        }
        // 届いているものを、先にすべて扱ってから閉じる
        let quiet = self.quiet_until();
        if quiet.is_some_and(|quiet| quiet <= Instant::now()) {
            return Next::Quiet;
        }
        let until = until.into_iter().chain(quiet).min();
        // `me` を自分で持っているので、口が閉じることはない
        let got = match until {
            Some(until) => {
                let wait = until.saturating_duration_since(Instant::now());
                self.inbox.recv_timeout(wait)
            }
            None => self
                .inbox
                .recv()
                .map_err(|_| RecvTimeoutError::Disconnected),
        };
        got.map_or(Next::Time, |msg| Next::Msg(Box::new(msg)))
    }

    fn deadline(&self) -> Option<Instant> {
        let flush = self.pending.since().map(|at| at + self.shared.waits.flush);
        let exit = self.live.as_ref().and_then(Live::until);
        let prep = self.prep.as_ref().and_then(Prep::until);
        [flush, exit, prep, self.leave_until()]
            .into_iter()
            .flatten()
            .min()
    }

    /// 計画した停止で、応答をやめさせる時刻。
    fn leave_until(&self) -> Option<Instant> {
        let going = |live: &Live| !live.running.is_empty() && live.until().is_none();
        self.leaving
            .filter(|_| self.live.as_ref().is_some_and(going))
    }

    /// 応答していないCLIを閉じる時刻。閉じてはいけなければ `None`。
    fn quiet_until(&self) -> Option<Instant> {
        let live = self.live.as_ref()?;
        if live.closing.is_some() || !live.running.is_empty() {
            return None;
        }
        // 応答の直後は閉じない。最後の発言を、CLIがまだ保存していないことがある
        let rested = live
            .rested
            .map_or(live.used, |at| at + self.shared.waits.keep);
        let reopening = self.prep.as_ref().is_some_and(Prep::is_reopening);
        if reopening || self.leaving.is_some() || self.letting_go {
            return Some(rested);
        }
        if self.prep.is_some() || !self.asks.is_empty() {
            return None;
        }
        // 残っていると分かっているものは、期限では閉じない。分からないものは、残っているとみなして長く待つ
        let unused = match live.left {
            Leftover { booked: true, .. } => return None,
            Leftover {
                running: Some(0), ..
            } => self.shared.waits.unused,
            Leftover { running: None, .. } => self.shared.waits.vague,
            Leftover { .. } => return None,
        };
        Some((live.used + unused).max(rested))
    }

    fn on_quiet(&mut self) -> Result<(), End> {
        if self.prep.as_ref().is_some_and(Prep::is_reopening) && !self.still_wanted()? {
            return self.forget_prep();
        }
        self.start_closing();
        Ok(())
    }

    /// 開き直すのを待っている準備を捨てる。もう閉じ始めていれば、終わりが届いてから捨てる。
    fn drop_reopening(&mut self) {
        let waits = self
            .live
            .as_ref()
            .is_some_and(|live| live.closing.is_none());
        if waits {
            self.prep.take_if(|prep| prep.is_reopening());
        }
    }

    fn on_time(&mut self) -> Result<(), End> {
        let now = Instant::now();
        let over = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        if over(self.pending.since().map(|at| at + self.shared.waits.flush)) {
            self.flush(false)?;
        }
        if over(self.live.as_ref().and_then(Live::until)) {
            match self
                .live
                .as_ref()
                .is_some_and(|live| live.closing.is_some())
            {
                true => self.force_exit()?,
                // 停止に応じない
                false => self.start_closing(),
            }
        }
        if over(self.leave_until()) {
            self.leave_now()?;
        }
        if over(self.prep.as_ref().and_then(Prep::until)) {
            self.prepare_too_long()?;
        }
        Ok(())
    }

    // ── 保存 ──

    /// 送信済みのTurnを読み直す。
    fn refresh(&mut self) -> Result<(), End> {
        let thread = self.shared.db.with(|writer| writer.thread(self.who))?;
        let mut holds = thread.iter().flat_map(|t| t.holds().as_slice());
        self.frozen = holds.clone().any(|hold| *hold == Hold::Frozen);
        self.stopped = holds.find_map(|hold| match hold {
            Hold::Stopped(by) => Some(*by),
            _ => None,
        });
        let sent_before = self.now.as_ref().map(|now| now.no);
        self.now = thread.as_ref().and_then(|t| t.sent()).map(|(no, sent)| {
            let mut now = Now {
                no,
                tokens: sent.tokens().as_slice().to_vec(),
                saving: vec![],
                steers: vec![],
                received: false,
                carried: false,
                returned: false,
            };
            match sent {
                Sent::Received { body, saving, .. } => {
                    now.received = true;
                    // 送り直すと決めたものの番号は、もう数えない
                    let steers = body.steers.iter();
                    let steers = steers.filter(|s| s.fate != SteerFate::Resent);
                    now.steers = steers.map(|s| s.token).collect();
                    now.saving = saving.iter().map(|s| (s.token, s.input.id)).collect();
                }
                Sent::Unreceived {
                    returned, carried, ..
                } => (now.returned, now.carried) = (*returned, *carried),
            }
            now
        });
        if let Some(ended) = sent_before
            && self.now.as_ref().map(|now| now.no) != Some(ended)
        {
            self.note_changed_files(ended);
        }
        let turns = thread.iter().flat_map(|t| t.turns());
        let sent = turns.filter_map(|t| Some((t.sending.as_ref()?.order, t.no)));
        self.last = sent.max().map(|(_, no)| no);
        if let Some(now) = &self.now {
            let steers = now.saving.iter().map(|s| s.0).chain(now.steers.clone());
            let tokens: Vec<_> = now.tokens.iter().copied().chain(steers).collect();
            let no = now.no;
            tokens
                .into_iter()
                .for_each(|token| self.remember(token, no));
        }
        Ok(())
    }

    fn remember(&mut self, token: Token, turn: TurnNo) {
        self.turns.retain(|(t, _)| *t != token);
        self.turns.push_back((token, turn));
        let extra = self.turns.len().saturating_sub(TURNS_KEPT);
        self.turns.drain(..extra);
    }

    /// 規則に聞いて保存する。
    fn op(&mut self, op: impl FnOnce(&mut Fresh<'_, '_>) -> Op, with: &With) -> Result<Done, End> {
        let who = self.who;
        self.saved(|writer| writer.turn(who, op, with))
    }

    fn saved(
        &mut self,
        save: impl FnOnce(&mut acz_store::Writer) -> Result<Answer, TurnError>,
    ) -> Result<Done, End> {
        let who = self.who;
        let (items, then) = match self.shared.db.ask(save) {
            Ok(Answer::Changed { items, then }) => (items, then),
            Ok(Answer::Recorded(_)) => return Ok(Done::Recorded),
            Err(Fault::Refused(_, why)) => return Ok(Done::Refused(why)),
            Err(Fault::End(end)) => return Err(end),
        };
        self.refresh()?;
        (self.shared.news)(News::Changed { thread: who, items });
        self.shared.poke();
        let mine = then.into_iter().filter(|(to, _)| *to == who);
        Ok(Done::Changed(mine.map(|(_, act)| act).collect()))
    }

    /// 終わったTurnで変わったファイルを、別のスレッドで調べて残す。次のTurnを待たせない
    fn note_changed_files(&self, turn: TurnNo) {
        let (shared, who, env) = (self.shared.clone(), self.who, self.env.clone());
        let look = move || {
            let found = shared.scene.changed(who, turn);
            if found.is_empty() {
                return;
            }
            let files = found.iter().map(|path| env.redact(path)).collect();
            let records = Records {
                files,
                ..Records::default()
            };
            // 会話を消した後などで残せなければ、そのまま
            let _ = shared.db.raw(|writer| writer.record(who, turn, &records));
        };
        let made = std::thread::Builder::new()
            .name("acz-files".into())
            .spawn(look);
        drop(made);
    }

    /// ためた出力を保存する。**状態を変えるか、利用者に見せる保存の前に、必ず呼ぶ。**
    fn flush(&mut self, all: bool) -> Result<(), End> {
        self.take_in(false)?;
        let Some((turn, records, shown)) = self.pending.take(all, &self.env) else {
            return Ok(());
        };
        self.show(turn, shown);
        self.record(turn, &records)
    }

    /// エージェントが開いたものを、会話の値のファイルから読んで残す。出力より後に残すと、その間に落ちたときと、ほかの
    /// 会話が読んだときに、読んで書いた文章が、読む前の値に見える（9章）。
    fn take_in(&self, last: bool) -> Result<(), End> {
        self.shared.db.with(|writer| writer.take_in(self.who, last))
    }

    /// 道具が中を読む、送らない場所を残す。**許すと答える前に呼ぶ。** 結果を待つと、読んだものを同じコマンドで送った
    /// ときに、送ったものの値が緩いままになる。残せなければ偽で、許してはならない（9章）。
    fn keep_opens(&self, opens: &Opens) -> Result<bool, End> {
        if *opens == Opens::default() {
            return Ok(true);
        }
        self.shared.db.with(|w| w.open_places(self.who, opens))
    }

    /// 会話の値のファイルを、今の最後のTurnのものに作り直す。準備を通らずにTurnが替わったときに使う。
    ///
    /// 作れなくても続ける。前のファイルは残るので、読んだものは失われない。
    fn renew_values(&self) -> Result<(), End> {
        self.shared.db.with(|writer| {
            let _ = writer.begin_values(self.who, Some(&self.left_out))?;
            // 発端も、今のTurnに替える。値のファイルを作り直せなくても行う
            let _ = writer.tell_given(self.who)?;
            Ok(())
        })
    }

    fn record(&self, turn: TurnNo, records: &Records) -> Result<(), End> {
        let nothing = records.events.is_empty()
            && records.given.is_empty()
            && records.usage.is_empty()
            && records.actual_model.is_none()
            && records.files.is_empty();
        if nothing {
            return Ok(());
        }
        let save = |writer: &mut acz_store::Writer| writer.record(self.who, turn, records);
        self.shared.db.with(save).map(|_| ())
    }

    fn standing(&self) -> Result<Standing, End> {
        self.shared.db.with(|writer| writer.standing(self.who))
    }

    /// 消した会話のSessionは、もう終わらせてあり、変えられない。
    fn change_session(&self, session: Ulid, change: &SessionChange) -> Result<(), End> {
        self.shared.db.with(|w| match w.standing(self.who)? {
            Standing::Erased => Ok(()),
            Standing::Open | Standing::Archived => w.change_session(session, change),
        })
    }

    fn show(&self, turn: TurnNo, text: String) {
        if !text.is_empty() {
            let thread = self.who;
            (self.shared.news)(News::Text { thread, turn, text });
        }
    }

    /// どのTurnのものか。知らない番号なら、送信済みのTurn、なければ最後に応答したTurn。
    fn turn_of(&self, token: Option<Token>) -> Option<TurnNo> {
        let known = token.and_then(|token| self.turns.iter().find(|(t, _)| *t == token));
        known
            .map(|(_, turn)| *turn)
            .or(self.now.as_ref().map(|now| now.no))
            .or(self.last)
    }

    /// 応答の中身ではない出来事を、会話の記録に足す。
    fn note(&mut self, token: Option<Token>, event: Event) -> Result<(), End> {
        let preparing = self.prep.as_ref().map(|prep| prep.turn);
        let Some(turn) = self.turn_of(token).or(preparing) else {
            let thread = self.who;
            let text = match event {
                Event::Said { text, data, .. } => {
                    text.or(data.map(|d| d.to_string())).unwrap_or_default()
                }
                Event::ToolResult { data, .. } => data.to_string(),
            };
            (self.shared.news)(News::Loose { thread, text });
            return Ok(());
        };
        if self.pending.is_for_another(turn) {
            self.flush(true)?;
        }
        let shown = self.pending.push(turn, event, &self.env);
        self.show(turn, shown);
        Ok(())
    }

    /// 「起動できない」で止め、わけを利用者に知らせる。
    fn cannot_start(&mut self, why: &str) -> Result<(), End> {
        let with = With {
            notices: vec![self.cannot_start_notice(why)],
            ..With::default()
        };
        self.op(|_| Op::Hold(Hold::CannotStart), &with).map(|_| ())
    }

    fn cannot_start_notice(&self, why: &str) -> Notice {
        self.why_notice("cannot_start", why)
    }

    fn why_notice(&self, kind: &str, why: &str) -> Notice {
        let why = self.env.redact(why);
        let why = &why[..why.floor_char_boundary(2048)];
        Notice {
            kind: kind.into(),
            thread: Some(self.who),
            body: json!({ "why": why }),
            once: None,
        }
    }

    /// 利用者が止めを外しても、送れないままなら、また止まる。同じ入力のことは、一度だけ知らせる。
    fn confirm_send_notice(&self, why: &str, inputs: &[InputId], known: bool) -> Notice {
        let inputs = inputs.iter().map(|id| Ulid::from_number(id.0).to_string());
        let inputs: Vec<_> = inputs.collect();
        Notice {
            kind: "confirm_send".into(),
            thread: Some(self.who),
            once: inputs.last().map(|last| format!("confirm_send:{last}")),
            body: json!({ "why": why, "inputs": inputs, "known": known }),
        }
    }

    // ── 終わり ──

    /// 送信済みのTurnを、途中で終わらせる。待っている許可は同じ保存で取り下げられるので、接続にも拒否を返す。
    fn interrupt(
        &mut self,
        token: Token,
        cause: Cause,
        note: Option<String>,
        sessions: Vec<(Ulid, SessionChange)>,
    ) -> Result<(), End> {
        self.flush(true)?;
        self.take_in(true)?;
        let mut with = With {
            sessions,
            ..With::default()
        };
        let ours = self.now.as_ref().filter(|now| now.has(token));
        let ours = ours.map(|now| (now.no, now.received || now.carried));
        if let Some((no, read)) = ours {
            let state = match cause == Cause::ProcessExit && !read {
                true => "unknown",
                false => "interrupted",
            };
            // 計画した停止は、起動した後に続けるので、知らせない
            if cause != Cause::PlannedStop {
                with.notices.push(Notice::turn_ended(self.who, no, state));
            }
            if cause == (Cause::UsageLimit { until: None }) {
                // いつ続けられるか分からない。利用者に任せる
                with.notices.push(not_resumed(self.who, no, "no_time"));
            }
            with.end_note = note;
        }
        self.op(|_| Op::Interrupt { token, cause }, &with)?;
        if let Some((no, _)) = ours {
            self.refuse_rest(no);
        }
        Ok(())
    }

    /// 取り下げた許可を、接続にも拒否で返す。返さないと、裏のエージェントが、上限の時間まで待ち続ける。
    fn refuse_rest(&mut self, turn: TurnNo) {
        let gone: Vec<AskId> = self
            .asks
            .iter()
            .filter(|(_, asked)| asked.turn == turn)
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.deny(&id, "応答が途中で終わったので、取り下げました");
        }
    }

    fn ask_gone(&self, approval: Ulid) {
        let thread = self.who;
        (self.shared.news)(News::AskGone { thread, approval });
    }

    /// プロセスを止める。決めるのは、残った合図をすべて読み、終わりが届いてから。もう止めていれば、何もしない。
    fn start_closing(&mut self) {
        if let Some(live) = self.live.as_mut().filter(|live| live.closing.is_none()) {
            live.closing = Some(Instant::now() + self.shared.waits.exit);
            live.link.close();
        }
    }

    /// 止めたのに、終わりが届かない。番号と開始時刻で確かめて止め、こちらで決める。
    fn force_exit(&mut self) -> Result<(), End> {
        let Some(live) = &self.live else {
            return Ok(());
        };
        let remains = stop_same_process(live.link.process()).is_err();
        self.on_gone(Gone {
            silent: None,
            note: Some("プロセスの終わりが確かめられませんでした".into()),
            remains,
        })
    }

    /// プロセスが終わった。送信済みのTurnが残っていれば、その行き先を決める。
    fn on_gone(&mut self, gone: Gone) -> Result<(), End> {
        self.settle_calls()?;
        self.flush(true)?;
        self.take_in(true)?;
        if let Some(live) = self.live.as_ref().filter(|live| live.stopping.is_some()) {
            let words = "停止の後、応答の終わりを聞かないまま、プロセスが終わりました。\
                         最後の文章が失われていることがあります";
            let token = live.running.first();
            self.note(token, said("stop_forced", Some(words.into()), None))?;
            self.flush(true)?;
        }
        self.tell_lost()?;
        self.letting_go = false;
        let Some(live) = self.live.take() else {
            return Ok(());
        };
        let stopped = match gone.remains {
            true => vec![],
            false => vec![(live.session, SessionChange::Stopped)],
        };
        let sent = self.now.as_ref().map(|now| (now.tokens[0], now.returned));
        let silent = gone.silent.filter(|token| {
            let mut tokens = self.now.iter().flat_map(|now| &now.tokens);
            tokens.any(|t| t == token)
        });
        match (sent, silent, &live.unsure) {
            (None, ..) => {
                for (session, change) in &stopped {
                    self.change_session(*session, change)?;
                }
            }
            (Some((token, _)), _, Some(why)) => {
                let event = said("write_unclear", Some(why.clone()), None);
                self.note(Some(token), event)?;
                let read = self.now.as_ref().is_some_and(|now| now.received);
                let cause = match self.leaving.is_some() && read {
                    // 閉じる間に、受領が届いた。起動した後に続けられる
                    true => Cause::PlannedStop,
                    false => Cause::ProcessExit,
                };
                self.interrupt(token, cause, Some(why.clone()), stopped)?;
            }
            (Some((_, returned)), Some(token), None) => {
                let mut with = With {
                    sessions: stopped,
                    ..With::default()
                };
                // 二度目は、戻さずに中断になる
                if let Some(now) = self.now.as_ref().filter(|_| returned) {
                    let ended = Notice::turn_ended(self.who, now.no, "interrupted");
                    with.notices.push(ended);
                    with.end_note = gone.note;
                }
                let proof = acz_rules::ReturnProof::SilentExit(token);
                self.op(|_| Op::Return(proof), &with)?;
            }
            // 書き込めていても、受領の前なら、読まれたかは分からない。不明になる
            (Some((token, _)), None, None) => {
                let doubt = |now: &Now| !(now.received || now.carried);
                if self.now.as_ref().is_some_and(doubt) {
                    // 不明のTurnには、わけを添えられない。利用者が決められるように、会話の記録に残す
                    let event = said("exit_unclear", gone.note.clone(), None);
                    self.note(Some(token), event)?;
                }
                self.interrupt(token, Cause::ProcessExit, gone.note, stopped)?;
            }
        }
        // 接続が取り消しを知らせないまま終わった分。完了したTurnの、裏の処理の許可もある
        for (_, asked) in std::mem::take(&mut self.asks) {
            let id = asked.approval;
            self.shared.db.with(|writer| writer.withdraw_approval(id))?;
            self.ask_gone(id);
        }
        const REMAINS: &str = "前のプロセスを止められませんでした";
        match gone.remains.then(|| self.standing()).transpose()? {
            None => {}
            // 消した会話には、止める理由も知らせも残せない
            Some(Standing::Erased) => {
                let (thread, text) = (self.who, REMAINS.into());
                (self.shared.news)(News::Loose { thread, text });
            }
            Some(Standing::Open | Standing::Archived) => self.cannot_start(REMAINS)?,
        }
        if !gone.remains {
            self.shared.db.with(|writer| writer.end_values(self.who))?;
        }
        drop(live);
        self.shared.gate.hear(self.who, Heard::Closed);
        self.after_exit()
    }

    /// 応答の外で残っていたものが、プロセスと一緒に失われた。
    fn tell_lost(&mut self) -> Result<(), End> {
        let Some(live) = &self.live else {
            return Ok(());
        };
        let Leftover { running, booked } = live.left;
        let words = match running {
            Some(0) if !booked => return Ok(()),
            // 自分から終わったのなら、こちらが失わせたのではない
            None if live.closing.is_none() && !booked => return Ok(()),
            None => "裏で動いていた処理があれば、プロセスと一緒に終わりました",
            Some(_) => "裏で動いていた処理か、後で始める予約が、プロセスと一緒に終わりました",
        };
        let data = json!({ "running": running, "booked": booked });
        self.note(
            None,
            said("left_behind", Some(words.into()), Some(data.clone())),
        )?;
        self.flush(true)?;
        if running.is_some() || booked {
            let notice = Notice {
                kind: "left_behind".into(),
                thread: Some(self.who),
                body: data,
                once: None,
            };
            self.shared.db.with(|writer| writer.tell_user(&notice))?;
        }
        Ok(())
    }

    /// 待たずに止める。送信済みのTurnは、次に始めるときの後始末（T10）で決まる。
    fn close(mut self) -> Result<(), End> {
        // 保存できないので止めるときは、もうDBに触らない
        let usable = self.shared.fatal_reason().is_none();
        if usable {
            self.flush(true)?;
        }
        if let Some(live) = self.live.take() {
            live.link.close();
            if usable && self.now.is_none() {
                self.change_session(live.session, &SessionChange::Stopped)?;
            }
        }
        // 開いている途中のCLIを、残さない
        let until = Instant::now() + self.shared.waits.exit;
        while self.prep.as_ref().is_some_and(Prep::is_away) {
            let wait = until.saturating_duration_since(Instant::now());
            match self.inbox.recv_timeout(wait) {
                Ok(Msg::Opened { result, .. }) => {
                    if let Ok((link, _)) = result {
                        link.close();
                    }
                    break;
                }
                Ok(Msg::Ready { .. }) | Err(_) => break,
                Ok(_) => {}
            }
        }
        Ok(())
    }

    // ── 許可の答え ──

    fn answer(
        &mut self,
        approval: Ulid,
        allow: bool,
        text: Option<String>,
    ) -> Result<Answered, End> {
        let found = self.asks.iter().find(|(_, a)| a.approval == approval);
        let Some(id) = found.map(|(id, _)| id.clone()) else {
            return Ok(Answered::NotWaiting);
        };
        // 保存してから返す。逆だと、道具が動いたのに、許した記録がないことがある
        let save = |w: &mut acz_store::Writer| w.answer_approval(approval, allow, text.as_deref());
        if !self.shared.db.with(save)? {
            // 会話の片付けなどで、先に取り下げられていた
            self.deny(&id, WITHDRAWN);
            return Ok(Answered::NotWaiting);
        }
        let asked = self.asks.remove(&id);
        // 中を読んだことを残せなければ、許されていても動かさない
        let kept = match asked.filter(|_| allow) {
            Some(asked) => self.keep_opens(&asked.opens)?,
            None => true,
        };
        let verdict = match (allow, kept) {
            (true, true) => Verdict::Allow,
            (true, false) => Verdict::Deny {
                reason: NOT_KEPT.into(),
            },
            (false, _) => Verdict::Deny {
                reason: text.unwrap_or_else(|| "利用者が断りました".into()),
            },
        };
        let wrote = self
            .live
            .as_ref()
            .map(|live| live.link.answer(&id, verdict));
        let handed = match wrote {
            Some(Wrote::Written) => Handed::Yes,
            Some(Wrote::NotWritten(_)) | None => Handed::No,
            Some(Wrote::Unclear(_)) => Handed::Unknown,
        };
        self.shared.db.with(|w| match w.standing(self.who)? {
            // 答えの行も、消えている
            Standing::Erased => Ok(()),
            Standing::Open | Standing::Archived => w.hand_over(approval, handed),
        })?;
        if let Some(live) = &mut self.live {
            live.used = Instant::now();
        }
        self.ask_gone(approval);
        self.shared.poke();
        Ok(Answered::Saved(handed))
    }

    // ── 見張り ──

    /// DBでは進んでいるはずなのに、受け持つものがない所を片付ける。持ち主が自分で、ほかの仕事の合間に見るので、
    /// 流れの途中を取り違えない。普段は、何も見つからない。
    fn check(&mut self) -> Result<(), End> {
        self.refresh()?;
        if self.standing()? != Standing::Open {
            // 使うことは、もうない。裏の処理が残っていても止める
            self.start_closing();
        }
        if self.frozen {
            self.halt()?;
        }
        if let Some(now) = self.now.as_ref().filter(|_| self.live.is_none()) {
            let (token, no) = (now.tokens[0], now.no);
            self.rescued(&format!("送信済みのTurn {} に、接続がない", no.0))?;
            // 書いたかどうかも分からない
            self.interrupt(token, Cause::ProcessExit, None, vec![])?;
        }
        let thread = self.shared.db.with(|writer| writer.thread(self.who))?;
        let preparing = thread.and_then(|t| t.preparing());
        if let Some((no, prep)) = preparing
            && self.prep.as_ref().is_none_or(|mine| mine.id != prep)
        {
            self.rescued(&format!("準備中のTurn {} に、準備する係がいない", no.0))?;
            self.op(|_| Op::AbandonPrep { prep, hold: None }, &With::default())?;
        }
        let waiting = self.shared.db.with(|writer| writer.waiting_approvals())?;
        // 会話の片付けなどで、先に取り下げられたもの。普段の流れなので、`rescued` には数えない
        let kept: Vec<Ulid> = waiting.iter().map(|one| one.id).collect();
        let gone = self
            .asks
            .iter()
            .filter(|(_, a)| !kept.contains(&a.approval));
        let gone: Vec<AskId> = gone.map(|(id, _)| id.clone()).collect();
        gone.iter().for_each(|id| self.deny(id, WITHDRAWN));
        for one in waiting.into_iter().filter(|a| a.thread == self.who) {
            if self.asks.values().all(|asked| asked.approval != one.id) {
                self.rescued("接続が待っていない許可が、答えを待っている")?;
                let withdraw = |w: &mut acz_store::Writer| w.withdraw_approval(one.id);
                self.shared.db.with(withdraw)?;
                self.ask_gone(one.id);
            }
        }
        Ok(())
    }

    fn rescued(&self, what: &str) -> Result<(), End> {
        let thread = self.who;
        let notice = Notice {
            kind: "rescued".into(),
            thread: Some(thread),
            body: json!({ "what": what }),
            once: None,
        };
        self.shared.db.with(|writer| writer.tell_user(&notice))?;
        let what = what.to_string();
        (self.shared.news)(News::Rescued { thread, what });
        Ok(())
    }
}
