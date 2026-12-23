//! 会話の持ち主。一つの会話のことを、届いた順に一つずつ扱う。
//!
//! 送信済みのTurnと差し込みを変えるのは、持ち主だけ。だから、読んでから書くまでの間に、ほかの所で
//! 変わっていることはない。

mod prepare;
mod signals;

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::Instant;

use acz_os_platform::stop_same_process;
use acz_provider_traits::link::{AskId, EnvVars, Link, Signal, Token, Verdict, Wrote};
use acz_rules::{Act, Cause, Hold, InputId, Op, Refusal, Sent, ThreadId, TurnNo, TurnSet};
use acz_store::{Answer, Event, Fresh, Handed, Notice, Records, SessionChange, Ulid, With};
use serde_json::json;

use crate::db::{End, Fault};
use crate::records::{Pending, said};
use crate::runner::Answered;
use crate::shared::Shared;
use crate::{News, OpenAs, PrepareError, Ready};
use prepare::Prep;

/// 番号とTurnの対応を覚えておく数。終わった後に届く出力を、元のTurnに付けるため。
const TURNS_KEPT: usize = 256;

pub(crate) type Opened = (Arc<dyn Link>, Receiver<Signal>);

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
    /// 文章と開き方の準備が終わった。
    Ready {
        prep: acz_rules::PrepId,
        result: Result<Box<Ready>, PrepareError>,
    },
    /// CLIが開いた。
    Opened {
        prep: acz_rules::PrepId,
        result: Result<Opened, String>,
    },
    /// `live` は、どの接続からの合図か。前の接続の分は読まない。
    Signal { live: u64, signal: Signal },
    /// 合図の列が閉じた。
    Over { live: u64 },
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
    model: Option<String>,
    /// プロバイダが応答している。DBのTurnが先に終わっていても（停止）、終わりの知らせまでは真。
    answering: bool,
    /// 止めた。この時刻までに終わりが届かなければ、こちらで決める。
    closing: Option<Instant>,
    /// 書けたか分からない入力があるなら、そのわけ。
    unsure: Option<String>,
}

/// 送信済みのTurn。DBから読んだ写し。
struct Now {
    no: TurnNo,
    tokens: Vec<Token>,
    /// 結果を待っている差し込み。
    saving: Vec<(Token, InputId)>,
    received: bool,
    /// 読まれなかった差し込みを引き継いだ。もう届いている。
    carried: bool,
    /// 何も出さずに終わって、一度戻した。
    returned: bool,
}

impl Now {
    fn has(&self, token: Token) -> bool {
        self.tokens.contains(&token) || self.saving.iter().any(|s| s.0 == token)
    }
}

struct Asked {
    approval: Ulid,
    turn: TurnNo,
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
    /// 最後に応答したTurn。
    last: Option<TurnNo>,
    turns: VecDeque<(Token, TurnNo)>,
    asks: HashMap<AskId, Asked>,
    pending: Pending,
    /// 最後に開いた接続に渡した環境変数。鍵を伏せるために使う。
    env: EnvVars,
    /// 切替で会話から抜いてあるTurn。自分から始まる応答にも同じものを使う。
    left_out: TurnSet,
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
            last: None,
            turns: VecDeque::new(),
            asks: HashMap::new(),
            pending: Pending::default(),
            env: EnvVars::default(),
            left_out: TurnSet::default(),
        }
    }

    pub fn run(mut self) -> Result<(), End> {
        self.refresh()?;
        loop {
            let msg = match self.next() {
                Next::Msg(msg) => *msg,
                Next::Time => {
                    self.on_time()?;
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
                Msg::Ready { prep, result } => self.on_ready(prep, result)?,
                Msg::Opened { prep, result } => self.on_opened(prep, result)?,
                Msg::Signal { live, signal } if self.is_live(live) => self.on_signal(signal)?,
                Msg::Over { live } if self.is_live(live) => self.force_exit()?,
                Msg::Signal { .. } | Msg::Over { .. } => {}
                Msg::Close => return self.close(),
            }
        }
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
        let exit = self.live.as_ref().and_then(|live| live.closing);
        let prep = self.prep.as_ref().and_then(Prep::until);
        [flush, exit, prep].into_iter().flatten().min()
    }

    fn on_time(&mut self) -> Result<(), End> {
        let now = Instant::now();
        let over = |at: Option<Instant>| at.is_some_and(|at| at <= now);
        if over(self.pending.since().map(|at| at + self.shared.waits.flush)) {
            self.flush(false)?;
        }
        if over(self.live.as_ref().and_then(|live| live.closing)) {
            self.force_exit()?;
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
        self.now = thread.as_ref().and_then(|t| t.sent()).map(|(no, sent)| {
            let mut now = Now {
                no,
                tokens: sent.tokens().as_slice().to_vec(),
                saving: vec![],
                received: false,
                carried: false,
                returned: false,
            };
            match sent {
                Sent::Received { saving, .. } => {
                    now.received = true;
                    now.saving = saving.iter().map(|s| (s.token, s.input.id)).collect();
                }
                Sent::Unreceived {
                    returned, carried, ..
                } => (now.returned, now.carried) = (*returned, *carried),
            }
            now
        });
        let turns = thread.iter().flat_map(|t| t.turns());
        let sent = turns.filter_map(|t| Some((t.sending.as_ref()?.order, t.no)));
        self.last = sent.max().map(|(_, no)| no);
        if let Some(now) = &self.now {
            let saving = now.saving.iter().map(|s| s.0);
            let tokens: Vec<_> = now.tokens.iter().copied().chain(saving).collect();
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
        let (items, then) = match self.shared.db.ask(|writer| writer.turn(who, op, with)) {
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

    /// ためた出力を保存する。**状態を変えるか、利用者に見せる保存の前に、必ず呼ぶ。**
    fn flush(&mut self, all: bool) -> Result<(), End> {
        let Some((turn, records, shown)) = self.pending.take(all, &self.env) else {
            return Ok(());
        };
        self.show(turn, shown);
        self.record(turn, &records)
    }

    fn record(&self, turn: TurnNo, records: &Records) -> Result<(), End> {
        let nothing =
            records.events.is_empty() && records.usage.is_empty() && records.actual_model.is_none();
        if nothing {
            return Ok(());
        }
        let save = |writer: &mut acz_store::Writer| writer.record(self.who, turn, records);
        self.shared.db.with(save).map(|_| ())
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
        let why = self.env.redact(why);
        let why = &why[..why.floor_char_boundary(2048)];
        Notice {
            kind: "cannot_start".into(),
            thread: Some(self.who),
            body: json!({ "why": why }),
            once: None,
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
        let mut with = With {
            sessions,
            ..With::default()
        };
        let ours = self.now.as_ref().filter(|now| now.has(token));
        let ours = ours.map(|now| (now.no, now.received || now.carried));
        if let Some((no, read)) = ours {
            let state = match cause == Cause::Unsure && !read {
                true => "unknown",
                false => "interrupted",
            };
            with.notices.push(Notice::turn_ended(self.who, no, state));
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
            let Some(asked) = self.asks.remove(&id) else {
                continue;
            };
            if let Some(live) = &self.live {
                let reason = "応答が途中で終わったので、取り下げました".into();
                // もう待っていなければ、それでよい
                let _ = live.link.answer(&id, Verdict::Deny { reason });
            }
            self.ask_gone(asked.approval);
        }
    }

    fn ask_gone(&self, approval: Ulid) {
        let thread = self.who;
        (self.shared.news)(News::AskGone { thread, approval });
    }

    /// プロセスを止める。決めるのは、残った合図をすべて読み、終わりが届いてから。
    fn start_closing(&mut self) {
        if let Some(live) = &mut self.live {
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
        self.flush(true)?;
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
                    let save = |w: &mut acz_store::Writer| w.change_session(*session, change);
                    self.shared.db.with(save)?;
                }
            }
            (Some((token, _)), _, Some(why)) => {
                let event = said("write_unclear", Some(why.clone()), None);
                self.note(Some(token), event)?;
                self.interrupt(token, Cause::Unsure, Some(why.clone()), stopped)?;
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
            (Some((token, _)), None, None) => {
                self.interrupt(token, Cause::ProcessExit, gone.note, stopped)?;
            }
        }
        // 接続が取り消しを知らせないまま終わった分。完了したTurnの、裏の処理の許可もある
        for (_, asked) in std::mem::take(&mut self.asks) {
            let id = asked.approval;
            self.shared.db.with(|writer| writer.withdraw_approval(id))?;
            self.ask_gone(id);
        }
        if gone.remains {
            self.cannot_start("前のプロセスを止められませんでした")?;
        }
        drop(live);
        self.after_exit()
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
                let stopped = SessionChange::Stopped;
                let save = |w: &mut acz_store::Writer| w.change_session(live.session, &stopped);
                self.shared.db.with(save)?;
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
        self.asks.remove(&id);
        // 保存してから返す。逆だと、道具が動いたのに、許した記録がないことがある
        let save = |w: &mut acz_store::Writer| w.answer_approval(approval, allow, text.as_deref());
        if !self.shared.db.with(save)? {
            return Ok(Answered::NotWaiting);
        }
        let verdict = match allow {
            true => Verdict::Allow,
            false => Verdict::Deny {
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
        let save = |w: &mut acz_store::Writer| w.hand_over(approval, handed);
        self.shared.db.with(save)?;
        self.ask_gone(approval);
        self.shared.poke();
        Ok(Answered::Saved(handed))
    }

    // ── 見張り ──

    /// DBでは進んでいるはずなのに、受け持つものがない所を片付ける。持ち主が自分で、ほかの仕事の合間に見るので、
    /// 流れの途中を取り違えない。普段は、何も見つからない。
    fn check(&mut self) -> Result<(), End> {
        self.refresh()?;
        if let Some(now) = self.now.as_ref().filter(|_| self.live.is_none()) {
            let (token, no) = (now.tokens[0], now.no);
            self.rescued(&format!("送信済みのTurn {} に、接続がない", no.0))?;
            // 書いたかどうかも分からない
            self.interrupt(token, Cause::Unsure, None, vec![])?;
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
