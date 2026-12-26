//! 配送の操作（M1、M2、M5、M6、M8）と、往復の上限。

use alloc::vec::Vec;

use crate::board::{
    Board, BoardChange, BoardSave, Ending, Marks, Message, MessageKind, Nudge, Pair,
    ROUND_TRIP_LIMIT, Seat, Stage, UserNotice,
};
use crate::change::{Change, Decision, Refusal, Rule, Save};
use crate::input::{Input, InputId, Mail, MessageId, Own, Source, ThreadId};
use crate::transition::{Op, ReleasedBy, Withdrawer, decide, unresumed};
use crate::turn::{Hold, Thread, Time, TurnNo, TurnState, Why};

/// メッセージへの操作。権限と、同じ操作IDの再送は、呼ぶ側が先に確かめる。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageOp {
    /// M1
    Send {
        id: MessageId,
        kind: MessageKind,
        from: ThreadId,
        to: ThreadId,
    },
    /// M2。返された質問に答えるのも、これで行う。
    ///
    /// `lacking` は、依頼に付いた今のTaskに、足りない項目があるか。Taskのない依頼では偽。
    Reply {
        id: MessageId,
        by: ThreadId,
        answer: ReplyAs,
        lacking: bool,
    },
    /// M6
    Withdraw { id: MessageId, by: ThreadId },
    /// M8。会話を消すか、保管する。
    Remove { thread: ThreadId },
    /// 値の確認で、利用者が、待っている入力を送らないと決めた。確認待ちの止めも外す。
    ///
    /// 依頼か質問なら、断りとして送り手に知らせる。返信なら、届けられなかったことだけを代わりに届ける。
    Withhold { thread: ThreadId, input: InputId },
    /// 二つのThreadの間のTaskが進んだ。往復の数を0に戻す。
    TaskProgress { pair: Pair },
}

impl MessageOp {
    /// この操作をする会話。利用者とACZの操作なら `None`。
    pub fn by(&self) -> Option<ThreadId> {
        match self {
            MessageOp::Send { from: by, .. }
            | MessageOp::Reply { by, .. }
            | MessageOp::Withdraw { by, .. } => Some(*by),
            MessageOp::Remove { .. }
            | MessageOp::Withhold { .. }
            | MessageOp::TaskProgress { .. } => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplyAs {
    /// 引き受ける。`text` は、文章を添えたか。添えなければ、相手を起こさない。
    Accept {
        text: bool,
    },
    Question,
    Answer,
    Decline,
    Result,
}

type Refused = (Rule, Refusal);

/// 手元の写しを変えながら、保存することを集める。
///
/// 一つの操作で同じThreadに二つ入れるとき、二つ目は、一つ目を入れた後の形から入れる先を決める。
pub(crate) struct Draft<'a> {
    pub board: Board,
    pub change: BoardChange,
    now: Time,
    ids: &'a mut dyn FnMut() -> InputId,
}

impl<'a> Draft<'a> {
    pub fn new(board: &Board, now: Time, ids: &'a mut dyn FnMut() -> InputId) -> Self {
        Self {
            board: board.clone(),
            change: BoardChange::default(),
            now,
            ids,
        }
    }

    fn seat(&mut self, who: ThreadId, rule: Rule) -> Result<&mut Seat, Refused> {
        let mut seats = self.board.seats.iter_mut();
        let seat = seats.find(|s| s.thread.id() == who);
        seat.ok_or((rule, Refusal::NoSuchThread))
    }

    /// `who` への変更を、手元の写しと、保存することの一覧に加える。
    fn adopt(&mut self, who: ThreadId, change: Change) {
        let mut seats = self.board.seats.iter_mut();
        if let Some(seat) = seats.find(|s| s.thread.id() == who) {
            change.save.iter().for_each(|s| seat.thread.note(s));
        }
        let saves = change.save.into_iter().map(|s| BoardSave::Thread(who, s));
        self.change.save.extend(saves);
        let acts = change.then.into_iter().map(|a| (who, a));
        self.change.then.extend(acts);
    }

    /// 入れる、取り下げる、止めるのどれかを、`who` に行う。
    fn run(&mut self, who: ThreadId, op: Op, rule: Rule) -> Result<(), Refused> {
        let seat = self.board.seat(who).ok_or((rule, Refusal::NoSuchThread))?;
        match decide(&seat.thread, op, self.now, self.ids) {
            Decision::Change(change) => {
                self.adopt(who, change);
                Ok(())
            }
            Decision::RecordOnly(_) => Ok(()),
            Decision::Refuse(rule, why) => Err((rule, why)),
        }
    }

    /// `to` の待ちに入れる（T1）。
    pub fn arrive(&mut self, to: ThreadId, source: Source, rule: Rule) -> Result<(), Refused> {
        let id = (self.ids)();
        let input = Input::new(id, source);
        let duplicate = false;
        self.run(to, Op::Arrive { input, duplicate }, rule)
    }

    pub fn put(&mut self, message: Message) {
        let mut old = self.board.messages.iter_mut();
        match old.find(|m| m.id == message.id) {
            Some(m) => *m = message,
            None => self.board.messages.push(message),
        }
        self.change.save.push(BoardSave::Message(message));
    }

    fn finish(&mut self, message: Message, end: Ending) {
        let stage = Stage::Done(end);
        self.put(Message { stage, ..message });
    }

    fn set_count(&mut self, pair: Pair, count: u32) {
        if self.board.count(pair) != count {
            self.board.counts.retain(|(p, _)| *p != pair);
            self.board.counts.push((pair, count));
            self.change.save.push(BoardSave::Count(pair, count));
        }
    }

    /// `from` から `to` への1通を数える。上限を超えたら、`to` を止めて利用者に知らせる。
    fn count(&mut self, from: ThreadId, to: ThreadId, rule: Rule) -> Result<(), Refused> {
        let pair = Pair::new(from, to);
        let count = self.board.count(pair);
        if count < ROUND_TRIP_LIMIT {
            self.set_count(pair, count + 1);
            return Ok(());
        }
        let hold = Hold::RoundTrip { peer: from };
        if !self.seat(to, rule)?.thread.holds().contains(hold) {
            self.run(to, Op::Hold(hold), rule)?;
            let notice = UserNotice::RoundTrip { from, stopped: to };
            self.change.save.push(BoardSave::TellUser(notice));
        }
        Ok(())
    }

    /// 送り手の都合で終わらせる。待ちの入力があれば外す。
    /// 受け取った後か、送り直しを待つ間で元が読まれたかもしれなければ、知らせる。
    fn call_off(&mut self, m: Message, source: Source, rule: Rule) -> Result<(), Refused> {
        let mut read = true;
        if let Some(input) = self.board.unread(&m) {
            read = input.resent_from.is_some();
            // 入力に残っているのは、書いた人。送った側の担当が移った後も変わらない
            let by = Withdrawer::Thread(m.from);
            let input = input.id;
            self.run(m.to, Op::Withdraw { input, by }, rule)?;
        }
        if read {
            self.arrive(m.to, source, rule)?;
        }
        Ok(())
    }

    /// 利用者が待ちから外した依頼か質問を、断りとして終わらせる（M8）。
    /// 送り直しだったなら、元を読んだかもしれない受け手にも、終わったことを知らせる。
    fn decline(&mut self, id: MessageId, resent: bool) -> Result<(), Refused> {
        match self.board.message(id).copied() {
            Some(m) if matches!(m.stage, Stage::Receiver { .. }) => {
                self.finish(m, Ending::UserDropped);
                let closed = Source::Acz(Own::Closed(id));
                if resent {
                    self.arrive(m.to, closed, Rule::M8)?;
                }
                self.arrive(m.reply_to, closed, Rule::M8)
            }
            _ => Ok(()),
        }
    }

    /// 待ちに戻った依頼と質問のうち、もう終わっているものを外す。残りがなければ、Turnも終わる。
    ///
    /// `never_read` は、戻した分が読まれていないと分かっているか。前にも読まれた見込みがなければ、
    /// 取り下げた知らせも要らないので外す。
    fn drop_ended(&mut self, who: ThreadId, never_read: bool) -> Result<(), Refused> {
        let open = |id| {
            let mut messages = self.board.messages.iter();
            messages.any(|m| m.id == id && m.open().is_some())
        };
        let ended: Vec<(Input, MessageId)> = self
            .waiting(who)
            .into_iter()
            .filter_map(|i| Some((i, i.source.opens()?)))
            .filter(|(_, id)| !open(*id))
            .collect();
        let by = Withdrawer::User;
        for (input, id) in ended {
            let op = Op::Withdraw {
                input: input.id,
                by,
            };
            self.run(who, op, Rule::T8)?;
            // 送り直したものなら、元が読まれたかもしれない
            if !never_read || input.resent_from.is_some() {
                continue;
            }
            for i in self.waiting(who) {
                let notice = match i.source {
                    Source::Thread(_, Mail::Withdrawn(m)) | Source::Acz(Own::Closed(m)) => m == id,
                    _ => false,
                };
                if notice {
                    self.run(who, Op::Withdraw { input: i.id, by }, Rule::T8)?;
                }
            }
        }
        Ok(())
    }

    fn waiting(&self, who: ThreadId) -> Vec<Input> {
        let seat = self.board.seat(who);
        let turns = seat.into_iter().flat_map(|s| s.thread.waiting());
        turns.flat_map(|(_, i, _)| i.as_slice()).copied().collect()
    }

    /// 番を持つ側のTurnが途中で止まったことを、待つ側に知らせる（M5）。
    fn tell_halted(&mut self, who: ThreadId, turn: TurnNo) -> Result<(), Refused> {
        let held: Vec<_> = self
            .board
            .held_by(who)
            .map(|(m, waiter, marks)| (*m, waiter, marks))
            .collect();
        for (mut m, waiter, marks) in held {
            m.set_marks(Marks {
                halted: true,
                ..marks
            });
            self.put(m);
            self.arrive(waiter, Source::Acz(Own::Halted(m.id, turn)), Rule::M5)?;
        }
        Ok(())
    }
}

fn answer(draft: Draft, result: Result<(), Refused>) -> Decision<BoardChange> {
    match result {
        Ok(()) => Decision::Change(draft.change),
        Err((rule, why)) => Decision::Refuse(rule, why),
    }
}

/// 一つのThreadの状態を変え、ほかのThreadへの知らせを同じ変更に入れる。
///
/// - 送ったTurnが途中で止まったら、待つ側に知らせる（M5）。計画した停止は除く。
/// - 利用者が、届いた依頼か質問の入力を取り下げたら、断りとして送り手に知らせる（M8）。
/// - 待ちに戻す依頼と質問のうち、もう終わっているものを外す（T8、T11、T12、T13）。
/// - 起動し直したとき、計画した停止で止めたTurnがあれば、「再開」の入力を一度だけ作る（T10）。
/// - 利用者の入力と、往復の上限の解除で、往復の数を0に戻す。
///
/// `ids` は、作る入力のIDを一つずつ返す。
pub fn decide_in(
    board: &Board,
    who: ThreadId,
    op: Op,
    now: Time,
    ids: &mut dyn FnMut() -> InputId,
) -> Decision<BoardChange> {
    let Some(seat) = board.seat(who) else {
        return Decision::Refuse(Rule::T1, Refusal::NoSuchThread);
    };
    let dropped = match &op {
        Op::Withdraw { input, by } => {
            let mut inputs = seat.thread.waiting().filter_map(|(_, i, _)| i.get(*input));
            let opened = inputs.next().and_then(|i| {
                let id = i.source.opens()?;
                Some((id, i.resent_from.is_some()))
            });
            if opened.is_some() && *by != Withdrawer::User {
                return Decision::Refuse(Rule::T15, Refusal::WithdrawMessage);
            }
            opened
        }
        _ => None,
    };
    let from_user = matches!(
        &op,
        Op::Arrive { input, .. } | Op::Steer { input, .. } if input.source == Source::User
    );
    let released = match &op {
        Op::Release {
            hold: Hold::RoundTrip { peer },
            ..
        } => Some(Pair::new(who, *peer)),
        _ => None,
    };
    // 待ちに戻る入力があり得るか。あれば、読まれていないと分かっているか
    let back = match &op {
        Op::Return(_)
        | Op::Stop {
            unwritten: Some(_), ..
        }
        | Op::SteerResult { .. } => Some(true),
        Op::Resolve { resend: true, .. } => Some(false),
        _ => None,
    };
    let restarted = matches!(op, Op::Restart(_));
    let rewound = matches!(op, Op::Rewind { .. });
    let change = match decide(&seat.thread, op, now, ids) {
        Decision::Change(change) => change,
        Decision::RecordOnly(rule) => return Decision::RecordOnly(rule),
        Decision::Refuse(rule, why) => return Decision::Refuse(rule, why),
    };
    let halted = change.save.iter().find_map(|s| match s {
        // 計画した停止は、起動した後に続ける。不明を決めたときは、もう知らせてある
        Save::Interrupt {
            why: Why::PlannedStop { .. } | Why::Decided,
            ..
        } => None,
        Save::Interrupt { turn, .. } | Save::MarkUnknown { turn, .. } => Some(*turn),
        _ => None,
    });
    let completed = change
        .save
        .iter()
        .any(|s| matches!(s, Save::Complete { .. }));

    let mut draft = Draft::new(board, now, ids);
    draft.adopt(who, change);
    let counted = board.counts.iter().map(|(pair, _)| *pair);
    for pair in counted.filter(|p| released == Some(*p) || (from_user && p.has(who))) {
        draft.set_count(pair, 0);
    }
    if completed {
        // 直前に送ったTurnが完了したので、また催促の対象になる
        for (m, _, marks) in board.held_by(who).filter(|(_, _, marks)| marks.halted) {
            let mut m = *m;
            m.set_marks(Marks {
                halted: false,
                ..marks
            });
            draft.put(m);
        }
    }
    if rewound {
        // 番を持つ側の会話が戻ったので、「止まった」の印を付け直す。催促の印は、読んだ催促が取り消されて、会話に
        // 残らないときだけ付け直す。「返信なし」まで伝えたものは残す
        let after = draft.board.seats.iter().find(|s| s.thread.id() == who);
        let gone: Vec<MessageId> = board
            .held_by(who)
            .map(|(m, _, _)| m.id)
            .filter(|id| {
                reminded(&seat.thread, *id) && after.is_some_and(|s| !reminded(&s.thread, *id))
            })
            .collect();
        for (m, _, marks) in board.held_by(who) {
            let nudge = match marks.nudge {
                Nudge::Reminded if gone.contains(&m.id) => Nudge::None,
                other => other,
            };
            let new = Marks {
                nudge,
                halted: false,
            };
            if new != marks {
                let mut m = *m;
                m.set_marks(new);
                draft.put(m);
            }
        }
    }
    let result = after_change(&mut draft, who, halted, dropped, back, restarted);
    answer(draft, result)
}

/// 会話に残る催促があるか。待ちのものと、取り消していないTurnで読んだもの
fn reminded(thread: &Thread, id: MessageId) -> bool {
    let is = |input: &Input| matches!(input.source, Source::Acz(Own::Reminder(of)) if of == id);
    let mut live = thread.turns().iter().filter(|t| !t.undone);
    live.any(|t| match &t.state {
        TurnState::Waiting { inputs, .. } => inputs.as_slice().iter().any(is),
        TurnState::Completed(body) | TurnState::Interrupted { body, .. } => {
            body.inputs.iter().any(is) || body.steers.iter().any(|s| is(&s.input))
        }
        _ => false,
    })
}

fn after_change(
    draft: &mut Draft,
    who: ThreadId,
    halted: Option<TurnNo>,
    dropped: Option<(MessageId, bool)>,
    back: Option<bool>,
    restarted: bool,
) -> Result<(), Refused> {
    if let Some(turn) = halted {
        draft.tell_halted(who, turn)?;
    }
    if let Some((id, resent)) = dropped {
        draft.decline(id, resent)?;
    }
    if let Some(never_read) = back {
        draft.drop_ended(who, never_read)?;
    }
    if restarted && !draft.seat(who, Rule::T10)?.thread.gone() {
        let stopped = unresumed(&draft.seat(who, Rule::T10)?.thread);
        if let Some(turn) = stopped {
            let change = Change {
                save: alloc::vec![Save::MarkResumed { turn }],
                then: Vec::new(),
            };
            draft.adopt(who, change);
            draft.arrive(who, Source::Acz(Own::Resume), Rule::T10)?;
        }
    }
    Ok(())
}

/// メッセージへの操作を決める。保存と、相手の待ちに入ることは、必ず一つの変更になる（ACZ-11）。
pub fn decide_message(
    board: &Board,
    op: MessageOp,
    now: Time,
    ids: &mut dyn FnMut() -> InputId,
) -> Decision<BoardChange> {
    let mut draft = Draft::new(board, now, ids);
    let result = match op {
        MessageOp::Send { id, kind, from, to } => send(&mut draft, id, kind, from, to),
        MessageOp::Reply {
            id,
            by,
            answer,
            lacking,
        } => reply(&mut draft, id, by, answer, lacking),
        MessageOp::Withdraw { id, by } => withdraw(&mut draft, id, by),
        MessageOp::Remove { thread } => remove(&mut draft, thread),
        MessageOp::Withhold { thread, input } => withhold(&mut draft, thread, input),
        MessageOp::TaskProgress { pair } => {
            draft.set_count(pair, 0);
            Ok(())
        }
    };
    answer(draft, result)
}

fn send(
    draft: &mut Draft,
    id: MessageId,
    kind: MessageKind,
    from: ThreadId,
    to: ThreadId,
) -> Result<(), Refused> {
    let refuse = |why| Err((Rule::M1, why));
    if from == to {
        return refuse(Refusal::ToSelf);
    }
    if draft.board.message(id).is_some() {
        return refuse(Refusal::DuplicateMessage);
    }
    for who in [from, to] {
        if draft.seat(who, Rule::M1)?.thread.gone() {
            return refuse(Refusal::ThreadGone);
        }
    }
    let (mail, stage) = match kind {
        MessageKind::Request { .. } => (Mail::Request(id), first_turn()),
        MessageKind::Question => (Mail::Question(id), first_turn()),
        MessageKind::Notice => (Mail::Notice(id), Stage::Done(Ending::Notice)),
    };
    draft.put(Message {
        id,
        kind,
        from,
        reply_to: from,
        to,
        stage,
    });
    draft.arrive(to, Source::Thread(from, mail), Rule::M1)?;
    draft.count(from, to, Rule::M1)
}

fn first_turn() -> Stage {
    Stage::Receiver {
        accepted: false,
        marks: Marks::default(),
    }
}

fn open_message(draft: &Draft, id: MessageId, rule: Rule) -> Result<Message, Refused> {
    let found = draft.board.message(id).copied();
    let m = found.ok_or((rule, Refusal::NoSuchMessage))?;
    match m.open() {
        Some(_) => Ok(m),
        None => Err((rule, Refusal::AlreadyDone)),
    }
}

fn reply(
    draft: &mut Draft,
    id: MessageId,
    by: ThreadId,
    how: ReplyAs,
    lacking: bool,
) -> Result<(), Refused> {
    let refuse = |why| Err((Rule::M2, why));
    let mut m = open_message(draft, id, Rule::M2)?;
    let Some((holder, waiter, _)) = m.open() else {
        return refuse(Refusal::AlreadyDone);
    };
    if holder != by {
        return refuse(Refusal::NotYourTurn);
    }
    let marks = Marks::default();
    m.stage = match (m.stage, m.kind) {
        // 返された質問に答えると、番が受け手に戻る。理解の確認も、これで済む
        (Stage::Sender { accepted, .. }, _) => {
            if how != ReplyAs::Answer {
                return refuse(Refusal::WrongAnswer);
            }
            m.kind = MessageKind::Request { confirm: false };
            Stage::Receiver { accepted, marks }
        }
        (Stage::Receiver { .. }, _) if draft.board.unread(&m).is_some() => {
            return refuse(Refusal::NotReceived);
        }
        (
            Stage::Receiver {
                accepted,
                marks: now,
            },
            MessageKind::Request { confirm },
        ) => match how {
            ReplyAs::Accept { .. } | ReplyAs::Result if lacking => {
                return refuse(Refusal::TaskIncomplete);
            }
            ReplyAs::Accept { .. } | ReplyAs::Result if confirm => {
                return refuse(Refusal::NeedsUnderstanding);
            }
            ReplyAs::Accept { .. } if accepted => return refuse(Refusal::AlreadyAccepted),
            // 引き受けても番は変わらないので、印も戻さない
            ReplyAs::Accept { .. } => Stage::Receiver {
                accepted: true,
                marks: now,
            },
            ReplyAs::Question => Stage::Sender { accepted, marks },
            ReplyAs::Decline => Stage::Done(Ending::Declined),
            ReplyAs::Result => Stage::Done(Ending::Result),
            ReplyAs::Answer => return refuse(Refusal::WrongAnswer),
        },
        (Stage::Receiver { .. }, _) => match how {
            ReplyAs::Answer => Stage::Done(Ending::Answer),
            ReplyAs::Decline => Stage::Done(Ending::Declined),
            _ => return refuse(Refusal::WrongAnswer),
        },
        (Stage::Done(_), _) => return refuse(Refusal::AlreadyDone),
    };
    draft.put(m);
    if how == (ReplyAs::Accept { text: false }) {
        return Ok(());
    }
    draft.arrive(waiter, Source::Thread(by, Mail::Reply(id)), Rule::M2)?;
    draft.count(by, waiter, Rule::M2)
}

fn withdraw(draft: &mut Draft, id: MessageId, by: ThreadId) -> Result<(), Refused> {
    let m = open_message(draft, id, Rule::M6)?;
    if m.reply_to != by {
        return Err((Rule::M6, Refusal::NotSender));
    }
    draft.call_off(m, Source::Thread(by, Mail::Withdrawn(id)), Rule::M6)?;
    draft.finish(m, Ending::Withdrawn);
    draft.count(by, m.to, Rule::M6)
}

fn remove(draft: &mut Draft, who: ThreadId) -> Result<(), Refused> {
    let seat = draft.seat(who, Rule::M8)?;
    if seat.thread.gone() {
        return Err((Rule::M8, Refusal::ThreadGone));
    }
    if seat.thread.sent().is_some() {
        return Err((Rule::M8, Refusal::StillAnswering));
    }
    let messages = draft.board.messages.clone();
    for m in messages.into_iter().filter(|m| m.open().is_some()) {
        let closed = Source::Acz(Own::Closed(m.id));
        if m.reply_to == who {
            draft.call_off(m, closed, Rule::M8)?;
        } else if m.to == who {
            draft.arrive(m.reply_to, closed, Rule::M8)?;
        } else {
            continue;
        }
        draft.finish(m, Ending::ThreadGone);
    }
    let thread = &draft.seat(who, Rule::M8)?.thread;
    let inputs = thread.waiting().flat_map(|(_, i, _)| i.as_slice());
    let inputs: Vec<InputId> = inputs.map(|i| i.id).collect();
    for input in inputs {
        let by = Withdrawer::User;
        draft.run(who, Op::Withdraw { input, by }, Rule::M8)?;
    }
    draft.seat(who, Rule::M8)?.thread.set_gone();
    draft.change.save.push(BoardSave::Gone(who));
    Ok(())
}

fn withhold(draft: &mut Draft, who: ThreadId, input: InputId) -> Result<(), Refused> {
    let mut waiting = draft.waiting(who).into_iter();
    let found = waiting.find(|i| i.id == input);
    let by = Withdrawer::User;
    draft.run(who, Op::Withdraw { input, by }, Rule::M8)?;
    let hold = Hold::ConfirmSend;
    if draft.seat(who, Rule::M8)?.thread.holds().contains(hold) {
        let by = ReleasedBy::User;
        draft.run(who, Op::Release { hold, by }, Rule::M8)?;
    }
    match found.map(|i| (i.source, i.resent_from.is_some())) {
        Some((Source::Thread(_, Mail::Reply(id)), _)) => {
            draft.arrive(who, Source::Acz(Own::Undelivered(id)), Rule::M8)
        }
        Some((source, resent)) => {
            let opened = source.opens();
            opened.map_or(Ok(()), |id| draft.decline(id, resent))
        }
        None => Ok(()),
    }
}
