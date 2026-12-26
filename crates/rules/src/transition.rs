//! 状態の変更（T1〜T16）。

use alloc::vec::Vec;

use crate::change::{
    Act, Change, Decision, Opening, Refusal, Rule, Save, Spent, WritePermit, WriteTo,
};
use crate::input::{Input, InputId, Inputs, Mail, Own, Source, ThreadId};
use crate::next::{NextStep, Reason, blockers, next_step};
use crate::place::{Slot, place};
use crate::rewind::{Tie, rewind};
use crate::turn::{
    Hold, PrepId, Saving, Sending, Sent, SteerFate, Stopper, Thread, Time, Token, Tokens, TurnNo,
    TurnState, Why,
};
use crate::turnset::TurnSet;

/// Threadへの操作。
///
/// T4は [`WritePermit`] を使うこと、T9はメモリが消えることなので、ここにはない。
#[derive(Debug, PartialEq, Eq)]
pub enum Op {
    /// T1。`duplicate` は、同じ操作IDを受けたことがあるか。
    Arrive { input: Input, duplicate: bool },
    /// T2
    Prepare { prep: PrepId },
    /// 準備が実を結ばなかった。準備中を外し、理由があれば止める。
    AbandonPrep { prep: PrepId, hold: Option<Hold> },
    /// T3。`token` は、送るたびに新しくする。
    ///
    /// `left_out` は、切替で会話から抜いてあるTurn（[`SwitchCheck::leave_out`]）。なければ空を渡す。
    /// 渡し忘れても値は厳しい側になる。
    ///
    /// [`SwitchCheck::leave_out`]: crate::SwitchCheck::leave_out
    Commit {
        prep: PrepId,
        token: Token,
        left_out: TurnSet,
    },
    /// T5。差し込んだ入力の番号なら、読まれたとする（T13）。
    /// 差し込みをまとめたTurnでは、その番号の入力だけを受領し、残りは「差し込み中」にする。
    Ack { token: Token },
    /// T6。`tokens` に番号のある差し込みは、読まれたとする。
    /// 差し込みをまとめたTurnが、受領の知らせのないまま終わったら、読んだ入力の番号をすべて渡す。
    /// ない分は、続きのTurnに移る。
    /// `unread` は、書き込んだが読まれないまま応答が終わった、新しい差し込み。まとめたTurnから残った
    /// 入力は、挙げなくても、番号が知らせになければ続きのTurnへ移る。
    Complete {
        tokens: Vec<Token>,
        unread: Vec<InputId>,
    },
    /// T7。`token` は、終わったと知らされた送信の番号。古いプロセスの知らせを取り違えない。
    Interrupt { token: Token, cause: Cause },
    /// T8
    Return(ReturnProof),
    /// T10
    Restart(RestartKind),
    /// T11
    Resolve { target: ResolveTarget, resend: bool },
    /// T12とT7。応答中なら止める。まだ書いていなければ、`unwritten` に書き込む権利を返す。
    Stop {
        by: Stopper,
        unwritten: Option<WritePermit>,
    },
    /// T12
    Hold(Hold),
    /// T12
    Release { hold: Hold, by: ReleasedBy },
    /// T12。上限の解除の時刻が変わった。もう止めていなければ、何もしない。
    MoveLimit { until: Option<Time> },
    /// T12。利用上限で中断したTurnの続きとして、「再開」の入力を作る。一つのTurnで一度だけ。
    ///
    /// `switched` は、プロバイダを替えたか。真なら、前のプロバイダの上限が解けていなくても続ける。
    Resume { switched: bool },
    /// T13。`supported` は、プロバイダが今の差し込みに対応しているか。
    Steer {
        input: Input,
        token: Token,
        supported: bool,
    },
    /// T13
    SteerResult { input: InputId, result: SteerResult },
    /// T14。`token` は、終わりの知らせと照らし合わせるために接続が付ける。
    /// `left_out` は、T3と同じ。応答を始めたプロバイダの、今の会話から抜いてあるTurn。
    SelfStart { token: Token, left_out: TurnSet },
    /// T15
    Withdraw { input: InputId, by: Withdrawer },
    /// T16。`to` より後に応答した、終わったTurnを取り消す。`ties` は、取り消すTurnと待ちのTurnの
    /// 入力が、何を頼りに届いたか。挙げない入力は、何にも頼らないものとする。
    Rewind { to: TurnNo, ties: Vec<Tie> },
}

/// 応答が途中で終わったわけ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// 同時に「利用上限」で止める。
    UsageLimit {
        until: Option<Time>,
    },
    /// プロバイダの安全の仕組みによる打ち切り。
    Safety,
    Failed,
    /// プロセスが終わった。受領していなければ、書けていても、読まれたかは分からないので、中断ではなく不明にする。
    ///
    /// プロセスが終わり、残った知らせをすべて規則に渡した後に使う。
    ProcessExit,
    PlannedStop,
}

/// 届いていないことの証拠。
#[derive(Debug, PartialEq, Eq)]
pub enum ReturnProof {
    /// まだ書いていない。
    Unwritten(WritePermit),
    /// 書こうとしたが、1バイトも書けなかった。
    NotWritten(Spent),
    /// プロセスが何も出さずに終わったと確かめた。一つのTurnで一度まで。
    SilentExit(Token),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestartKind {
    Normal,
    /// 10分以内に続けて2回落ちた。
    CrashedTwice,
    /// 控えから戻した。
    Restored,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResolveTarget {
    Turn(TurnNo),
    Steer(TurnNo, InputId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReleasedBy {
    /// 利用者の操作（再開、確かめる、送ってよいと決める）。担当の登録待ちでは、担当を選んだ人の操作。
    User,
    /// 理由そのものがなくなった（取得できた、凍結を解いた、プロバイダを替えた、Taskが変わった、登録の結果が分かった）。
    Cleared,
}

#[derive(Debug, PartialEq, Eq)]
pub enum SteerResult {
    /// 断られた。届いていないので、T1と同じ決まりで待ちに移す。
    Rejected,
    /// まだ書いていない。待ちに移すが、「停止した」は外さない。止めたので書かなかったこともあるため。
    Unwritten(WritePermit),
    /// 書こうとしたが、1バイトも書けなかった。`Unwritten` と同じに扱う。
    NotWritten(Spent),
    /// 返事がなく、受け取ったか分からない。
    NoAnswer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Withdrawer {
    User,
    Thread(ThreadId),
}

pub(crate) type Outcome = Result<Decision, (Rule, Refusal)>;

/// 今の状態と操作から、変更か、断る理由と決まりの番号を返す。
///
/// `ids` は、作る入力のIDを一つずつ返す。使うのは、送り直しと、利用上限の続きだけ。
pub fn decide(thread: &Thread, op: Op, now: Time, ids: &mut dyn FnMut() -> InputId) -> Decision {
    if thread.gone()
        && let Some(answer) = after_gone(&op)
    {
        return answer;
    }
    let outcome = match op {
        Op::Arrive { input, duplicate } => arrive(thread, input, duplicate, now),
        Op::Prepare { prep } => prepare(thread, prep, now),
        Op::AbandonPrep { prep, hold } => abandon_prep(thread, prep, hold),
        Op::Commit {
            prep,
            token,
            left_out,
        } => commit(thread, prep, token, &left_out, now),
        Op::Ack { token } => ack(thread, token, now),
        Op::Complete { tokens, unread } => complete(thread, &tokens, &unread, now),
        Op::Interrupt { token, cause } => interrupt(thread, token, cause, now),
        Op::Return(proof) => give_back(thread, proof, now),
        Op::Restart(kind) => restart(thread, kind, now),
        Op::Resolve { target, resend } => {
            let ids = resend.then_some(ids);
            resolve(thread, target, ids, now)
        }
        Op::Stop { by, unwritten } => stop(thread, by, unwritten, now),
        Op::Hold(hold) => add_hold(thread, hold),
        Op::Release { hold, by } => release(thread, hold, by),
        Op::MoveLimit { until } => move_limit(thread, until),
        Op::Resume { switched } => resume(thread, switched, ids, now),
        Op::Steer {
            input,
            token,
            supported,
        } => steer(thread, input, token, supported, now),
        Op::SteerResult { input, result } => steer_result(thread, input, result, now),
        Op::SelfStart { token, left_out } => self_start(thread, token, &left_out, now),
        Op::Withdraw { input, by } => withdraw(thread, input, by, now),
        Op::Rewind { to, ties } => rewind(thread, to, &ties, ids, now),
    };
    outcome.unwrap_or_else(|(rule, why)| Decision::Refuse(rule, why))
}

/// 片付け済みのThreadでは、何も始めない。遅れて届いた知らせは記録だけにする。
/// `None` なら、普段と同じに扱う。
fn after_gone(op: &Op) -> Option<Decision> {
    let refuse = |rule| Some(Decision::Refuse(rule, Refusal::ThreadGone));
    let record = |rule| Some(Decision::RecordOnly(rule));
    match op {
        Op::Arrive {
            duplicate: false, ..
        } => refuse(Rule::T1),
        Op::Prepare { .. } => refuse(Rule::T2),
        Op::Commit { .. } => refuse(Rule::T3),
        Op::Resolve { resend: true, .. } => refuse(Rule::T11),
        Op::Steer { .. } => refuse(Rule::T13),
        Op::SelfStart { .. } => refuse(Rule::T14),
        Op::Resume { .. } => refuse(Rule::T12),
        Op::Rewind { .. } => refuse(Rule::T16),
        Op::MoveLimit { .. } => record(Rule::T12),
        Op::Ack { .. } => record(Rule::T5),
        Op::Complete { .. } => record(Rule::T6),
        Op::Interrupt { .. } => record(Rule::T7),
        Op::Return(_) => record(Rule::T8),
        Op::SteerResult { .. } => record(Rule::T13),
        Op::Arrive { .. }
        | Op::AbandonPrep { .. }
        | Op::Restart(_)
        | Op::Resolve { .. }
        | Op::Stop { .. }
        | Op::Hold(_)
        | Op::Release { .. }
        | Op::Withdraw { .. } => None,
    }
}

pub(crate) fn changed(
    save: impl IntoIterator<Item = Save>,
    then: impl IntoIterator<Item = Act>,
) -> Outcome {
    Ok(Decision::Change(Change {
        save: save.into_iter().collect(),
        then: then.into_iter().collect(),
    }))
}

/// 決まりに従って、入力を待ちのTurnに入れる。
fn put(thread: &Thread, input: Input, at: Time) -> Save {
    match place(thread, input.source) {
        Slot::Existing(turn) => Save::PutInput { turn, input },
        Slot::New(turn) => Save::OpenTurn {
            turn,
            opening: Opening::Waiting(Inputs::one(input)),
            at,
        },
    }
}

fn arrive(thread: &Thread, input: Input, duplicate: bool, now: Time) -> Outcome {
    if duplicate {
        return Ok(Decision::RecordOnly(Rule::T1));
    }
    if thread.has_input(input.id) {
        return Err((Rule::T1, Refusal::DuplicateInput));
    }
    changed(take_in(thread, input, now), [])
}

/// 待ちに入れ、それで外れる理由を外す。
fn take_in(thread: &Thread, input: Input, now: Time) -> Vec<Save> {
    let mut save = lifted(thread, input.source);
    save.push(put(thread, input, now));
    save
}

/// 待ちに入る入力で、外れる理由。
fn lifted(thread: &Thread, source: Source) -> Vec<Save> {
    let lifted = |hold: &Hold| match (hold, source) {
        // 「停止した」は利用者の次の入力で外れる。エージェントが止めたなら、その相手の依頼でも外れる
        (Hold::Stopped(_), Source::User) => true,
        (Hold::Stopped(Stopper::Thread(who)), Source::Thread(from, Mail::Request(_))) => {
            *who == from
        }
        // 入力が変わったので、収まるかをもう一度確かめる
        (Hold::TooLarge, _) => true,
        _ => false,
    };
    let holds = thread.holds().as_slice().iter().copied();
    holds.filter(lifted).map(Save::RemoveHold).collect()
}

fn prepare(thread: &Thread, prep: PrepId, now: Time) -> Outcome {
    match next_step(thread, now) {
        NextStep::Prepare(turn) => changed(
            [Save::StartPrep { turn, prep }],
            [Act::Prepare { turn, prep }],
        ),
        NextStep::Wait(reasons) => Err((Rule::T2, Refusal::CannotStart(reasons))),
    }
}

/// 準備中なら外す。止めた後や、自分から始まった応答の後は、準備の初めの確かめ直しからやり直す（ACZ-23）。
pub(crate) fn redo_prep(thread: &Thread) -> (Option<Save>, Option<Act>) {
    match thread.preparing() {
        Some((turn, prep)) => (Some(Save::ClearPrep { turn }), Some(Act::DropPrep(prep))),
        None => (None, None),
    }
}

fn add_hold(thread: &Thread, hold: Hold) -> Outcome {
    let (cleared, dropped) = redo_prep(thread);
    changed(cleared.into_iter().chain([Save::AddHold(hold)]), dropped)
}

fn abandon_prep(thread: &Thread, prep: PrepId, hold: Option<Hold>) -> Outcome {
    match thread.preparing() {
        Some((turn, current)) if current == prep => {
            let hold = hold.map(Save::AddHold);
            changed([Save::ClearPrep { turn }].into_iter().chain(hold), [])
        }
        _ => Ok(Decision::RecordOnly(Rule::T2)),
    }
}

/// 計画した停止で止めたまま、まだ続けていないTurn。最後に送ったTurnだけを見る。
///
/// その後に別のTurnを送っていれば、会話は続いている。送ると決めても、書く前に待ちへ戻せば、
/// 送ったことにならないので、続きは失われない。
pub(crate) fn unresumed(thread: &Thread) -> Option<TurnNo> {
    let stopped = Why::PlannedStop { resumed: false };
    let last = thread.last_sent().filter(|t| !t.undone)?;
    matches!(last.state, TurnState::Interrupted { why, .. } if why == stopped).then_some(last.no)
}

fn commit(thread: &Thread, prep: PrepId, token: Token, left_out: &TurnSet, now: Time) -> Outcome {
    let turn = match thread.preparing() {
        Some((turn, current)) if current == prep => turn,
        _ => return Err((Rule::T3, Refusal::StalePrep)),
    };
    let reasons = blockers(thread, now);
    if !reasons.is_empty() {
        return Err((Rule::T3, Refusal::CannotStart(reasons)));
    }
    // 残っている理由は、時刻が来て外れたものだけ
    let expired = thread.holds().as_slice().iter().copied();
    let mut save: Vec<Save> = expired.map(Save::RemoveHold).collect();
    save.push(Save::MarkSent {
        turn,
        token,
        sending: Sending {
            order: thread.next_order(),
            context: Some(thread.context_without(left_out)),
        },
        at: now,
    });
    let permit = WritePermit {
        thread: thread.id(),
        to: WriteTo::Turn(turn),
        token,
    };
    changed(save, [Act::Write(permit)])
}

fn ack(thread: &Thread, token: Token, now: Time) -> Outcome {
    match thread.sent() {
        Some((
            turn,
            Sent::Unreceived {
                inputs: sent_inputs,
                tokens,
                ..
            },
        )) if tokens.contains(token) => {
            let rest = not_yet(sent_inputs, tokens, token);
            return changed(
                [Save::MarkReceived {
                    turn,
                    rest,
                    at: now,
                }],
                [],
            );
        }
        Some((turn, Sent::Received { saving, .. })) => {
            if let Some(s) = saving.iter().find(|s| s.token == token) {
                return changed([settle(turn, s, SteerFate::Read)], []);
            }
        }
        _ => {}
    }
    let save = late_proof(thread, &[token]);
    if save.is_empty() {
        return Ok(Decision::RecordOnly(Rule::T5));
    }
    changed(save, [])
}

/// 不明にした差し込みの番号が、後から知らせに出てきた。読まれていたと分かる。
/// 利用者が送り直しを決めた後なら、もうここにはない。
fn late_proof(thread: &Thread, tokens: &[Token]) -> Vec<Save> {
    let mut save = Vec::new();
    for turn in thread.turns() {
        let body = match &turn.state {
            TurnState::Sent(Sent::Received { body, .. })
            | TurnState::Completed(body)
            | TurnState::Interrupted { body, .. } => body,
            _ => continue,
        };
        for steer in &body.steers {
            if steer.fate == SteerFate::Unknown && tokens.contains(&steer.token) {
                save.push(Save::SettleSteer {
                    turn: turn.no,
                    input: steer.input.id,
                    fate: SteerFate::Read,
                });
            }
        }
    }
    save
}

fn settle(turn: TurnNo, saving: &Saving, fate: SteerFate) -> Save {
    Save::SettleSteer {
        turn,
        input: saving.input.id,
        fate,
    }
}

/// 差し込みをまとめたTurnの、`token` のほかの入力。
fn not_yet(inputs: &Inputs, tokens: &Tokens, token: Token) -> Vec<Saving> {
    if tokens.as_slice().len() == 1 {
        return Vec::new();
    }
    let pairs = inputs.as_slice().iter().zip(tokens.as_slice());
    let rest = pairs.filter(|(_, t)| **t != token);
    rest.map(|(input, token)| Saving {
        input: *input,
        token: *token,
        carried: true,
    })
    .collect()
}

fn complete(thread: &Thread, done: &[Token], unread: &[InputId], now: Time) -> Outcome {
    let mut save = late_proof(thread, done);
    let (turn, sent) = match thread.sent() {
        Some((turn, sent)) if done.iter().any(|t| sent.answers_to(*t)) => (turn, sent),
        // 番号の違う完了の知らせは、記録に残すだけ
        _ if save.is_empty() => return Ok(Decision::RecordOnly(Rule::T6)),
        _ => return changed(save, []),
    };
    let saving = match sent {
        Sent::Unreceived { inputs, tokens, .. } => {
            // 受領の知らせがないまま終わった。知らせに番号のない入力は、読まれていない
            let first = tokens.as_slice().iter().find(|t| done.contains(t));
            let first = first.or(tokens.as_slice().first());
            let rest = first.map_or(Vec::new(), |t| not_yet(inputs, tokens, *t));
            save.push(Save::MarkReceived {
                turn,
                rest: rest.clone(),
                at: now,
            });
            rest
        }
        Sent::Received { saving, .. } => saving.clone(),
    };
    // 完了の知らせに番号があれば、読まれた証拠になる
    let (read, left): (Vec<Saving>, Vec<Saving>) =
        saving.into_iter().partition(|s| done.contains(&s.token));
    save.extend(read.iter().map(|s| settle(turn, s, SteerFate::Read)));
    if let Some(s) = left
        .iter()
        .find(|s| !s.carried && !unread.contains(&s.input.id))
    {
        return Err((Rule::T6, Refusal::SteerPending(s.input.id)));
    }
    if unread
        .iter()
        .any(|id| !left.iter().any(|s| s.input.id == *id))
    {
        return Err((Rule::T6, Refusal::NoSuchInput));
    }
    save.extend(left.iter().map(|s| Save::TakeSteer {
        turn,
        input: s.input.id,
    }));
    save.push(Save::Complete { turn, at: now });
    // 読まれなかった分で、プロバイダは続けて応答する。待ちに移すと二度届くので、送信済みにする
    if let (Some(inputs), Some(tokens)) = (
        Inputs::from_vec(left.iter().map(|s| s.input).collect()),
        Tokens::from_vec(left.iter().map(|s| s.token).collect()),
    ) {
        let context = thread.turn(turn).map(|t| thread.context_after(t));
        let sending = Sending {
            order: thread.next_order(),
            context,
        };
        save.push(Save::OpenTurn {
            turn: thread.next_no(),
            opening: Opening::Carried {
                inputs,
                tokens,
                sending,
            },
            at: now,
        });
    }
    changed(save, [])
}

/// 送信済みのTurnを中断にする。結果の決まっていない差し込みは、不明にする。
fn cut(turn: TurnNo, sent: &Sent, why: Why, at: Time) -> Vec<Save> {
    let mut save = match sent {
        // 引き継いだ入力のどれが読まれたか分からない
        Sent::Unreceived { carried: true, .. } => alloc::vec![Save::DoubtCarried { turn }],
        Sent::Unreceived { .. } => Vec::new(),
        Sent::Received { saving, .. } => {
            let unknown = saving.iter().map(|s| settle(turn, s, SteerFate::Unknown));
            unknown.collect()
        }
    };
    save.push(Save::Interrupt { turn, why, at });
    save
}

fn interrupt(thread: &Thread, token: Token, cause: Cause, now: Time) -> Outcome {
    let (turn, sent) = match thread.sent() {
        Some((turn, sent)) if sent.answers_to(token) => (turn, sent),
        _ => return Ok(Decision::RecordOnly(Rule::T7)),
    };
    let why = match (cause, sent) {
        // 引き継いだ入力は、もう届いている。こちらが書いた結果ではない
        (Cause::ProcessExit, Sent::Unreceived { carried: false, .. }) => {
            return changed([Save::MarkUnknown { turn, at: now }], []);
        }
        (cause, _) => cause,
    };
    let why = match why {
        Cause::UsageLimit { .. } => Why::UsageLimit { resumed: false },
        Cause::Safety => Why::Safety,
        Cause::Failed => Why::Failed,
        Cause::ProcessExit => Why::ProcessExit,
        Cause::PlannedStop => Why::PlannedStop { resumed: false },
    };
    let mut save = cut(turn, sent, why, now);
    if let Cause::UsageLimit { until } = cause {
        save.push(Save::AddHold(Hold::UsageLimit { until }));
    }
    changed(save, [])
}

/// 書き込む権利が、今の送信済みのTurnのものなら、その番号。
fn unwritten_turn(thread: &Thread, permit: &WritePermit) -> Result<TurnNo, (Rule, Refusal)> {
    match thread.sent() {
        Some((turn, Sent::Unreceived { .. })) if permit.is_current(thread) => Ok(turn),
        _ => Err((Rule::T8, Refusal::WrongPermit)),
    }
}

fn give_back(thread: &Thread, proof: ReturnProof, now: Time) -> Outcome {
    let token = match proof {
        ReturnProof::Unwritten(permit) | ReturnProof::NotWritten(Spent(permit)) => {
            let turn = unwritten_turn(thread, &permit)?;
            return changed(
                [Save::ReturnToWaiting {
                    turn,
                    silent: false,
                }],
                [],
            );
        }
        ReturnProof::SilentExit(token) => token,
    };
    match thread.sent() {
        Some((
            turn,
            Sent::Unreceived {
                returned, tokens, ..
            },
        )) if tokens.contains(token) => {
            if *returned {
                let why = Why::SilentTwice;
                changed([Save::Interrupt { turn, why, at: now }], [])
            } else {
                changed([Save::ReturnToWaiting { turn, silent: true }], [])
            }
        }
        Some((_, sent)) if sent.answers_to(token) => Err((Rule::T8, Refusal::AlreadyReceived)),
        _ => Ok(Decision::RecordOnly(Rule::T8)),
    }
}

fn restart(thread: &Thread, kind: RestartKind, now: Time) -> Outcome {
    let mut save = Vec::new();
    match thread.sent() {
        Some((turn, Sent::Unreceived { .. })) => save.push(Save::MarkUnknown { turn, at: now }),
        Some((turn, sent)) => save.extend(cut(turn, sent, Why::ServerCrash, now)),
        None => {}
    }
    if let Some((turn, _)) = thread.preparing() {
        save.push(Save::ClearPrep { turn });
    }
    if kind != RestartKind::Normal {
        save.push(Save::AddHold(Hold::Recovery));
    }
    changed(save, [])
}

/// 送り直す入力は、待ちに混ぜず、いつも新しいTurnにする。ほかの待ちより先に送るため（[`Thread::waiting`]）。
/// 不明の差し込みは次のTurnを止めないので、準備中のTurnがあり得る。順が変わるので、準備をやり直す。
fn send_again(thread: &Thread, inputs: Inputs, now: Time) -> (Vec<Save>, Option<Act>) {
    let (cleared, dropped) = redo_prep(thread);
    let mut save: Vec<Save> = cleared.into_iter().collect();
    save.push(Save::OpenTurn {
        turn: thread.next_no(),
        opening: Opening::Waiting(inputs),
        at: now,
    });
    (save, dropped)
}

/// `ids` があれば、送り直す。
fn resolve(
    thread: &Thread,
    target: ResolveTarget,
    ids: Option<&mut dyn FnMut() -> InputId>,
    now: Time,
) -> Outcome {
    let no = match target {
        ResolveTarget::Turn(no) | ResolveTarget::Steer(no, _) => no,
    };
    let turn = thread.turn(no).ok_or((Rule::T11, Refusal::NoSuchTurn))?;
    match (target, &turn.state) {
        (ResolveTarget::Turn(_), TurnState::Unknown { inputs }) => {
            let why = Why::Decided;
            let closed = Save::Interrupt {
                turn: no,
                why,
                at: now,
            };
            let again = ids.map(|ids| send_again(thread, inputs.again(ids), now));
            let (again, dropped) = again.unwrap_or_default();
            changed([closed].into_iter().chain(again), dropped)
        }
        (
            ResolveTarget::Steer(_, id),
            TurnState::Sent(Sent::Received { body, .. })
            | TurnState::Completed(body)
            | TurnState::Interrupted { body, .. },
        ) => {
            let steer = body.steers.iter().find(|s| s.input.id == id);
            let steer = steer.ok_or((Rule::T11, Refusal::NoSuchInput))?;
            if steer.fate != SteerFate::Unknown {
                return Err((Rule::T11, Refusal::NotUnknown));
            }
            let settled = |fate| Save::SettleSteer {
                turn: no,
                input: id,
                fate,
            };
            match ids {
                Some(ids) => {
                    // 待ちに入るものは、T1と同じように止める理由を外す
                    let mut save = alloc::vec![settled(SteerFate::Resent)];
                    save.extend(lifted(thread, steer.input.source));
                    let inputs = Inputs::one(steer.input.again(ids()));
                    let (again, dropped) = send_again(thread, inputs, now);
                    changed(save.into_iter().chain(again), dropped)
                }
                None => changed([settled(SteerFate::Read)], []),
            }
        }
        _ => Err((Rule::T11, Refusal::NotUnknown)),
    }
}

fn stop(thread: &Thread, by: Stopper, unwritten: Option<WritePermit>, now: Time) -> Outcome {
    let mut save = Vec::new();
    let mut then = Vec::new();
    if let Some(permit) = unwritten {
        let turn = unwritten_turn(thread, &permit)?;
        save.push(Save::ReturnToWaiting {
            turn,
            silent: false,
        });
    } else if let Some((turn, sent)) = thread.sent() {
        save.extend(cut(turn, sent, Why::Stopped(by), now));
        then.push(Act::StopProvider { turn });
    } else {
        let (cleared, dropped) = redo_prep(thread);
        save.extend(cleared);
        then.extend(dropped);
    }
    // 止めた仕事を、上限が解けたときに勝手に続けない。待ちに戻した後の形で見る
    let mut after = thread.clone();
    save.iter().for_each(|s| after.note(s));
    save.extend(after_limit(&after).map(|turn| Save::MarkResumed { turn }));
    save.push(Save::AddHold(Hold::Stopped(by)));
    changed(save, then)
}

fn release(thread: &Thread, hold: Hold, by: ReleasedBy) -> Outcome {
    if !thread.holds().contains(hold) {
        return Err((Rule::T12, Refusal::NoSuchHold));
    }
    let allowed = match hold {
        // 登録の結果が分かったか、選んだ人が「担当なしで始める」と決めた
        Hold::UsageLimit { .. } | Hold::ActorPending => true,
        Hold::Stopped(_)
        | Hold::ConfirmSend
        | Hold::CannotStart
        | Hold::RoundTrip { .. }
        | Hold::Recovery => by == ReleasedBy::User,
        Hold::Materials { .. } | Hold::TooLarge | Hold::Frozen => by == ReleasedBy::Cleared,
    };
    if allowed {
        changed([Save::RemoveHold(hold)], [])
    } else {
        Err((Rule::T12, Refusal::CannotRelease))
    }
}

fn move_limit(thread: &Thread, until: Option<Time>) -> Outcome {
    let limited = |h: &Hold| matches!(h, Hold::UsageLimit { .. });
    match thread.holds().as_slice().iter().find(|h| limited(h)) {
        Some(now) if *now != (Hold::UsageLimit { until }) => {
            add_hold(thread, Hold::UsageLimit { until })
        }
        _ => Ok(Decision::RecordOnly(Rule::T12)),
    }
}

/// 利用上限で中断したまま、続きを作っていないTurn。[`unresumed`] と同じく、最後に送ったTurnだけを見る。
pub fn after_limit(thread: &Thread) -> Option<TurnNo> {
    let limited = Why::UsageLimit { resumed: false };
    let last = thread.last_sent().filter(|t| !t.undone)?;
    matches!(last.state, TurnState::Interrupted { why, .. } if why == limited).then_some(last.no)
}

/// ほかに止める理由があれば続けない。上限が外れるのも、続きの入力が入るのも、同じ保存にする。
fn resume(thread: &Thread, switched: bool, ids: &mut dyn FnMut() -> InputId, now: Time) -> Outcome {
    let turn = after_limit(thread).ok_or((Rule::T12, Refusal::NothingToResume))?;
    let limit = |hold: &Hold| matches!(hold, Hold::UsageLimit { .. });
    let mut reasons = blockers(thread, now);
    reasons.retain(|r| !(switched && matches!(r, Reason::Held(hold) if limit(hold))));
    if !reasons.is_empty() {
        return Err((Rule::T12, Refusal::CannotStart(reasons)));
    }
    let holds = thread.holds().as_slice().iter().copied();
    let mut save: Vec<Save> = holds.filter(limit).map(Save::RemoveHold).collect();
    save.push(Save::MarkResumed { turn });
    // 準備中のTurnがあっても、二つのTurnに分けず、同じTurnに入れる
    let (cleared, dropped) = redo_prep(thread);
    let mut thread = thread.clone();
    cleared.iter().for_each(|s| thread.note(s));
    save.extend(cleared);
    let input = Input::new(ids(), Source::Acz(Own::Resume));
    save.push(put(&thread, input, now));
    changed(save, dropped)
}

fn steer(thread: &Thread, input: Input, token: Token, supported: bool, now: Time) -> Outcome {
    let refuse = |why| Err((Rule::T13, why));
    if !supported {
        return refuse(Refusal::SteerUnsupported);
    }
    if matches!(
        input.source,
        Source::Thread(_, Mail::Reply(_) | Mail::Request(_)) | Source::Acz(Own::Pushed(_))
    ) {
        return refuse(Refusal::NotSteerable);
    }
    if thread.has_input(input.id) {
        return refuse(Refusal::DuplicateInput);
    }
    let Some((turn, Sent::Received { .. })) = thread.sent() else {
        return refuse(Refusal::NotAnswering);
    };
    // 次のTurnを始めない間は、差し込みもしない。始まっている応答の記録だけを続ける
    let mut reasons = blockers(thread, now);
    reasons.retain(|r| !matches!(r, Reason::Answering(_)));
    if !reasons.is_empty() {
        return refuse(Refusal::CannotStart(reasons));
    }
    let permit = WritePermit {
        thread: thread.id(),
        to: WriteTo::Steer(turn, input.id),
        token,
    };
    changed(
        [Save::AddSteer { turn, input, token }],
        [Act::Write(permit)],
    )
}

fn steer_result(thread: &Thread, id: InputId, result: SteerResult, now: Time) -> Outcome {
    let found = match thread.sent() {
        Some((turn, Sent::Received { saving, .. })) => {
            saving.iter().find(|s| s.input.id == id).map(|s| (turn, s))
        }
        _ => None,
    };
    let Some((turn, saving)) = found else {
        // 先にTurnが終わり、もう結果が決まっている。書く権利が残っていれば、書いていないと分かる
        return match result {
            SteerResult::Unwritten(permit) | SteerResult::NotWritten(Spent(permit)) => {
                Ok(take_back(thread, id, &permit, now))
            }
            _ => Ok(Decision::RecordOnly(Rule::T13)),
        };
    };
    match result {
        SteerResult::Rejected => {
            let taken = Save::TakeSteer { turn, input: id };
            let waits = take_in(thread, saving.input, now);
            changed([taken].into_iter().chain(waits), [])
        }
        SteerResult::Unwritten(permit) | SteerResult::NotWritten(Spent(permit)) => {
            if permit.to != WriteTo::Steer(turn, id) || !permit.is_current(thread) {
                return Err((Rule::T13, Refusal::WrongPermit));
            }
            changed(unwritten(thread, turn, saving.input, now), [])
        }
        SteerResult::NoAnswer => changed([settle(turn, saving, SteerFate::Unknown)], []),
    }
}

/// 書いていない差し込みを、待ちに移す。「停止した」などは外さない。
fn unwritten(thread: &Thread, turn: TurnNo, input: Input, now: Time) -> Vec<Save> {
    let taken = Save::TakeSteer {
        turn,
        input: input.id,
    };
    let mut save = alloc::vec![taken];
    if thread.holds().contains(Hold::TooLarge) {
        save.push(Save::RemoveHold(Hold::TooLarge));
    }
    save.push(put(thread, input, now));
    save
}

/// 不明にした差し込みに、書いていないと分かる権利があれば、書いていないので待ちに戻す。
fn take_back(thread: &Thread, id: InputId, permit: &WritePermit, now: Time) -> Decision {
    let nothing = Decision::RecordOnly(Rule::T13);
    let WriteTo::Steer(no, input) = permit.to else {
        return nothing;
    };
    if permit.thread != thread.id() || input != id {
        return nothing;
    }
    let steers = match thread.turn(no).map(|t| &t.state) {
        Some(
            TurnState::Sent(Sent::Received { body, .. })
            | TurnState::Completed(body)
            | TurnState::Interrupted { body, .. },
        ) => &body.steers,
        _ => return nothing,
    };
    let steer = steers
        .iter()
        .find(|s| s.input.id == id && s.token == permit.token && s.fate == SteerFate::Unknown);
    steer.map_or(nothing, |steer| {
        Decision::Change(Change {
            save: unwritten(thread, no, steer.input, now),
            then: Vec::new(),
        })
    })
}

fn self_start(thread: &Thread, token: Token, left_out: &TurnSet, now: Time) -> Outcome {
    if thread.sent().is_some() {
        // 送信済みのTurnの記録に入れる
        return Ok(Decision::RecordOnly(Rule::T14));
    }
    let (cleared, dropped) = redo_prep(thread);
    // 最後に送ったTurnの続きとは限らない（巻き戻した後や、プロバイダを戻した後）
    let sending = Sending {
        order: thread.next_order(),
        context: Some(thread.context_without(left_out)),
    };
    let started = Save::OpenTurn {
        turn: thread.next_no(),
        opening: Opening::SelfStarted { token, sending },
        at: now,
    };
    changed(cleared.into_iter().chain([started]), dropped)
}

fn withdraw(thread: &Thread, id: InputId, by: Withdrawer, now: Time) -> Outcome {
    let found = thread
        .waiting()
        .find_map(|(turn, inputs, prep)| inputs.get(id).map(|i| (turn, inputs, prep, i)));
    let Some((turn, inputs, prep, input)) = found else {
        let why = if thread.has_input(id) {
            Refusal::AlreadySent
        } else {
            Refusal::NoSuchInput
        };
        return Err((Rule::T15, why));
    };
    if let Withdrawer::Thread(who) = by
        && !matches!(input.source, Source::Thread(from, _) if from == who)
    {
        return Err((Rule::T15, Refusal::NotSender));
    }
    let mut save = alloc::vec![Save::WithdrawInput {
        turn,
        input: id,
        at: now,
    }];
    if prep.is_some() {
        save.push(Save::ClearPrep { turn });
    }
    if inputs.without(id).is_none() {
        save.push(Save::CloseUnsent { turn, at: now });
    }
    if thread.holds().contains(Hold::TooLarge) {
        save.push(Save::RemoveHold(Hold::TooLarge));
    }
    // 送れない入力が外れたかもしれない。まだ残っていれば、次の準備でまた止まる。ただし、送ると決めて、まだ書いて
    // いないかもしれない間に付いた止めは、残す。外すと、止めたはずの入力を書いてしまう
    let unwritten = matches!(thread.sent(), Some((_, Sent::Unreceived { .. })));
    if thread.holds().contains(Hold::ConfirmSend) && !unwritten {
        save.push(Save::RemoveHold(Hold::ConfirmSend));
    }
    changed(save, prep.map(Act::DropPrep))
}
