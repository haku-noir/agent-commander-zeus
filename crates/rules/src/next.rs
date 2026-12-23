//! 次の一手。準備するTurnか、始めない理由を返す（T2、T3の条件）。

use alloc::vec::Vec;

use crate::turn::{Hold, Thread, Time, TurnNo, TurnState};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NextStep {
    Prepare(TurnNo),
    /// 始めない理由。一つ以上ある。
    Wait(Vec<Reason>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// 送信済みのTurnがある（ACZ-4）。
    Answering(TurnNo),
    /// 不明のTurnを、利用者がまだ決めていない（ACZ-8）。
    Undecided(TurnNo),
    Held(Hold),
    /// もう準備を始めている。
    Preparing(TurnNo),
    NothingWaiting,
    /// 消したか、保管した会話。
    Gone,
}

/// Threadの全Turnと止めている理由から、次に行うことを決める。
///
/// 合図に頼らず、保存された状態だけから答える。何度呼んでも同じ答えになる。
pub fn next_step(thread: &Thread, now: Time) -> NextStep {
    if thread.gone() {
        return NextStep::Wait(alloc::vec![Reason::Gone]);
    }
    let mut reasons = blockers(thread, now);
    match thread.waiting().next() {
        None => reasons.push(Reason::NothingWaiting),
        Some((no, _, Some(_))) => reasons.push(Reason::Preparing(no)),
        Some((no, _, None)) if reasons.is_empty() => return NextStep::Prepare(no),
        Some(_) => {}
    }
    NextStep::Wait(reasons)
}

/// 送信済み、不明、止めている理由。準備するときにも、送ると決めるときにも見る。
pub(crate) fn blockers(thread: &Thread, now: Time) -> Vec<Reason> {
    let turns = thread.turns().iter().filter_map(|t| match t.state {
        TurnState::Sent(_) => Some(Reason::Answering(t.no)),
        TurnState::Unknown { .. } => Some(Reason::Undecided(t.no)),
        _ => None,
    });
    let holds = thread.holds().as_slice().iter();
    turns
        .chain(holds.filter(|h| h.blocks(now)).map(|h| Reason::Held(*h)))
        .collect()
}
