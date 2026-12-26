//! 巻き戻し（T16）。指定したTurnより後に応答した、終わったTurnに取り消し済みを付ける。
//!
//! 取り消したTurnに届いていた入力のうち、戻った先より前から待っていたものは、新しい待ちの入力として
//! もう一度届ける。届けないと、依頼と決まったことが抜ける。待ちのTurnは残すが、取り消すTurnの
//! 続きでしかない入力は取り下げる。残すと、取り消した指示で作業が進む。

use alloc::vec::Vec;

use crate::change::{Opening, Refusal, Rule, Save};
use crate::input::{Input, InputId, Inputs, Mail, Own, Source};
use crate::transition::{Outcome, changed, redo_prep};
use crate::turn::{
    Body, Hold, Sent, SteerFate, Stopper, Thread, Time, Turn, TurnNo, TurnState, Why,
};
use crate::turnset::TurnSet;

/// 入力が、この会話のどこを頼りに届いたか。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Since {
    /// どこにも頼らない。利用者のふつうの発言など。
    #[default]
    Nothing,
    /// このTurn。返信などは元の依頼か質問を出したTurn、受けた依頼にまつわるものはそれを受け取った
    /// Turn、pushの結果と問いの答えは求めたTurn。
    Turn(TurnNo),
    /// この会話より前。担当を続ける前の会話で出したもの。
    Before,
}

/// 入力一つについて、呼ぶ側が記録から調べること。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tie {
    pub input: InputId,
    pub since: Since,
    /// 元の依頼か質問が、まだ終わっていない。
    pub open: bool,
    /// もう送り直してある。取り下げた送り直しも数える。
    pub resent: bool,
}

impl Tie {
    /// 取り消すTurnに届いていた入力を、もう一度届けるか。`gone` は、取り消し済みのTurnと、今取り消すTurn。
    /// 控えから戻したときの当て直しも、これで決める
    pub fn delivers_again(&self, source: Source, gone: &TurnSet) -> bool {
        let kept = match self.since {
            Since::Nothing => false,
            Since::Turn(no) => !gone.contains(no),
            Since::Before => true,
        };
        !self.resent && owed(source, kept, self.open)
    }

    /// 待ちの入力が、取り消すTurnの続きでしかないか。`resumed` は、「再開」を作った元のTurnを取り消すか
    pub fn goes_with(&self, source: Source, gone: &TurnSet, resumed: bool) -> bool {
        let of_gone = matches!(self.since, Since::Turn(no) if gone.contains(no));
        stale(source, of_gone, resumed)
    }

    fn none(input: InputId) -> Self {
        Self {
            input,
            since: Since::Nothing,
            open: false,
            resent: false,
        }
    }
}

pub(crate) fn rewind(
    thread: &Thread,
    to: TurnNo,
    ties: &[Tie],
    ids: &mut dyn FnMut() -> InputId,
    now: Time,
) -> Outcome {
    let refuse = |why| Err((Rule::T16, why));
    if thread.sent().is_some() {
        return refuse(Refusal::StillAnswering);
    }
    if thread.turns().iter().any(undecided) {
        return refuse(Refusal::Undecided);
    }
    let Some(target) = thread.turn(to) else {
        return refuse(Refusal::NoSuchTurn);
    };
    let order = |t: &Turn| t.sending.as_ref().map(|s| s.order);
    let Some(from) = order(target).filter(|_| !target.undone && ended(target).is_some()) else {
        return refuse(Refusal::CannotRewindTo);
    };
    let mut undo: Vec<&Turn> = thread
        .turns()
        .iter()
        .filter(|t| !t.undone && ended(t).is_some() && order(t).is_some_and(|o| o > from))
        .collect();
    if undo.is_empty() {
        return refuse(Refusal::NothingToRewind);
    }
    undo.sort_by_key(|t| order(t));
    let before = thread.turns().iter().filter(|t| t.undone);
    let gone: TurnSet = before.chain(undo.iter().copied()).map(|t| t.no).collect();
    let tie = |id: InputId| {
        let found = ties.iter().find(|t| t.input == id).copied();
        found.unwrap_or_else(|| Tie::none(id))
    };

    let (cleared, dropped) = redo_prep(thread);
    let mut after = thread.clone();
    let mut save: Vec<Save> = cleared.into_iter().collect();
    save.extend(undo.iter().map(|t| Save::Undo { turn: t.no }));
    save.iter().for_each(|s| after.note(s));

    // 取り消すTurnの続きでしかない待ちの入力
    let resumed = resumed_from(thread).is_some_and(|no| gone.contains(no));
    let mut withdrawn = Vec::new();
    for (turn, inputs, _) in after.waiting() {
        let mut left = Some(inputs.clone());
        for input in inputs.as_slice() {
            if !tie(input.id).goes_with(input.source, &gone, resumed) {
                continue;
            }
            withdrawn.push(Save::WithdrawInput {
                turn,
                input: input.id,
                at: now,
            });
            left = left.and_then(|left| left.without(input.id));
        }
        if left.is_none() {
            withdrawn.push(Save::CloseUnsent { turn, at: now });
        }
    }
    withdrawn.iter().for_each(|s| after.note(s));
    save.extend(withdrawn);

    // もう一度届けるもの。元の順のまま、新しいTurnに入れる。依頼は一つのTurnに一件まで
    let owed = undo.iter().flat_map(|t| read(t));
    let owed = owed.filter(|input| tie(input.id).delivers_again(input.source, &gone));
    let mut current: Option<(TurnNo, bool)> = None;
    for input in owed {
        let again = input.again(ids());
        let request = again.source.is_request();
        let put = match current {
            Some((turn, full)) if !(full && request) => {
                current = Some((turn, full || request));
                Save::PutInput { turn, input: again }
            }
            _ => {
                let turn = after.next_no();
                current = Some((turn, request));
                Save::OpenTurn {
                    turn,
                    opening: Opening::Waiting(Inputs::one(again)),
                    at: now,
                }
            }
        };
        after.note(&put);
        save.push(put);
    }

    // 入力が変わったので、収まるかと送ってよいかは、次の準備で確かめ直す
    let again = [Hold::TooLarge, Hold::ConfirmSend];
    let lifted = again.into_iter().filter(|h| thread.holds().contains(*h));
    save.extend(lifted.map(Save::RemoveHold));
    // 戻した直後に勝手に送らない。利用者が確かめて再開する
    if after.waiting().next().is_some() {
        save.push(Save::AddHold(Hold::Stopped(Stopper::User)));
    }
    changed(save, dropped)
}

/// 届いたかどうか、利用者がまだ決めていないもの。
pub(crate) fn undecided(turn: &Turn) -> bool {
    matches!(turn.state, TurnState::Unknown { .. })
        || body(turn).is_some_and(|b| b.steers.iter().any(|s| s.fate == SteerFate::Unknown))
}

fn body(turn: &Turn) -> Option<&Body> {
    match &turn.state {
        TurnState::Sent(Sent::Received { body, .. }) => Some(body),
        _ => ended(turn),
    }
}

/// 送って終わったTurnの中身。
pub(crate) fn ended(turn: &Turn) -> Option<&Body> {
    match &turn.state {
        TurnState::Completed(body) | TurnState::Interrupted { body, .. } => {
            turn.sending.as_ref().map(|_| body)
        }
        _ => None,
    }
}

/// このTurnに届いた入力。送り直すと決めた差し込みは、もう別の入力になっている。
fn read(turn: &Turn) -> Vec<Input> {
    let Some(body) = ended(turn) else {
        return Vec::new();
    };
    let steers = body.steers.iter().filter(|s| s.fate != SteerFate::Resent);
    let steers = steers.map(|s| s.input);
    body.inputs.iter().copied().chain(steers).collect()
}

/// 「再開」の入力を最後に作ったときの、元のTurn。
fn resumed_from(thread: &Thread) -> Option<TurnNo> {
    let resumed = |t: &&Turn| {
        matches!(
            t.state,
            TurnState::Interrupted {
                why: Why::UsageLimit { resumed: true } | Why::PlannedStop { resumed: true },
                ..
            }
        )
    };
    let from = thread.turns().iter().filter(resumed);
    from.max_by_key(|t| t.sending.as_ref().map(|s| s.order))
        .map(|t| t.no)
}

/// 待ちの入力が、取り消すTurnの続きでしかないか。
fn stale(source: Source, of_gone: bool, resumed: bool) -> bool {
    match source {
        Source::Acz(Own::Resume) => resumed,
        Source::User
        | Source::Acz(Own::Reminder(_) | Own::Silent(_) | Own::Halted(..) | Own::Pushed(_)) => {
            of_gone
        }
        _ => false,
    }
}

/// 取り消すTurnに届いていた入力を、もう一度届けるか。`kept` は、頼る所が取り消されずに残る。
fn owed(source: Source, kept: bool, open: bool) -> bool {
    match source {
        // 相手の製品で決まったことは、戻らない
        Source::Wmh | Source::Kbp => true,
        Source::Thread(_, Mail::Request(_) | Mail::Question(_)) => open,
        Source::Thread(_, Mail::Reply(_) | Mail::Withdrawn(_)) => kept,
        Source::Thread(_, Mail::Notice(_)) => false,
        // 利用者の発言は、問いへの答えだけが何かに頼る
        Source::User => kept,
        Source::Acz(Own::Pushed(_) | Own::Closed(_) | Own::Undelivered(_)) => kept,
        Source::Acz(Own::Silent(_) | Own::Halted(..)) => kept && open,
        Source::Acz(Own::Resume | Own::Reminder(_)) => false,
    }
}
