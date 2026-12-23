//! Turnの後始末。催促、返信なしの知らせ（M3、M4）と、待ちの輪（M7）。
//!
//! 止まったことの知らせ（M5）は、Turnが止まる変更と同時に行うので、`deliver` にある。

use alloc::vec::Vec;

use crate::board::{
    Board, BoardChange, BoardSave, Cycle, Marks, Message, MessageKind, Nudge, Stage, UserNotice,
};
use crate::change::{Decision, Rule};
use crate::deliver::Draft;
use crate::input::{InputId, Own, Source, ThreadId};
use crate::next::{NextStep, Reason, next_step};
use crate::turn::Time;

/// 番を持ったまま止まっているThreadに催促し、催促済みなら、待つ側に知らせる。
///
/// 実行係がDBを見るたびに、Threadごとに呼ぶ。Turnの終わりだけで呼ぶと、後から待ちの入力が
/// 取り下げられたときに、催促の機会がなくなる。することがなければ `RecordOnly` を返す。
pub fn follow_up(
    board: &Board,
    who: ThreadId,
    now: Time,
    ids: &mut dyn FnMut() -> InputId,
) -> Decision<BoardChange> {
    let nothing = Decision::RecordOnly(Rule::M3);
    let Some(seat) = board.seat(who) else {
        return nothing;
    };
    // 動いているか、これから動くか、利用者の答えを待っている
    let busy = seat.thread.sent().is_some() || seat.thread.waiting().next().is_some();
    if seat.thread.gone() || busy || seat.asking {
        return nothing;
    }
    let mut draft = Draft::new(board, now, ids);
    for (m, waiter, marks) in board.held_by(who) {
        if marks.halted || waits_for_another(board, who, m, waiter) {
            continue;
        }
        let (nudge, to, own, rule) = match marks.nudge {
            Nudge::None => (Nudge::Reminded, who, Own::Reminder(m.id), Rule::M3),
            Nudge::Reminded => (Nudge::SilentTold, waiter, Own::Silent(m.id), Rule::M4),
            Nudge::SilentTold => continue,
        };
        let mut m = *m;
        m.set_marks(Marks { nudge, ..marks });
        draft.put(m);
        if let Err((rule, why)) = draft.arrive(to, Source::Acz(own), rule) {
            return Decision::Refuse(rule, why);
        }
    }
    if draft.change.save.is_empty() {
        nothing
    } else {
        Decision::Change(draft.change)
    }
}

/// `who` が、`m` のほかに、誰かの返事を待っているか。
///
/// 尋ねられたことに答える番では、尋ねた本人の返事を待っていても、待っているとみなさない。
/// 答え忘れると、両方が待ったまま止まるため。
fn waits_for_another(board: &Board, who: ThreadId, m: &Message, asker: ThreadId) -> bool {
    let asked = m.kind == MessageKind::Question || matches!(m.stage, Stage::Sender { .. });
    board
        .messages
        .iter()
        .filter(|other| other.id != m.id)
        .filter_map(Message::open)
        .any(|(holder, waiter, _)| waiter == who && !(asked && holder == asker))
}

/// 互いに返事を待つ輪のうち、まだ知らせていないものを、利用者に知らせる（M7）。
///
/// 輪と、そこからたどれる待ち先が、どれも動いていないときだけ知らせる。関係のないThreadは見ない。
pub fn find_cycles(board: &Board, now: Time) -> Decision<BoardChange> {
    let edges: Vec<(ThreadId, ThreadId)> = board
        .messages
        .iter()
        .filter_map(Message::open)
        .map(|(holder, waiter, _)| (waiter, holder))
        .collect();
    let mut found: Vec<Cycle> = Vec::new();
    for seat in &board.seats {
        let who = seat.thread.id();
        let ahead = reach(&edges, who);
        if !ahead.contains(&who) || ahead.iter().any(|t| moving(board, *t, now)) {
            continue;
        }
        // 互いにたどり着けるものが、同じ輪
        let ring: Vec<ThreadId> = ahead
            .iter()
            .copied()
            .filter(|t| reach(&edges, *t).contains(&who))
            .collect();
        let mut links: Vec<_> = board
            .messages
            .iter()
            .filter_map(|m| m.open().map(|(holder, waiter, _)| (m.id, holder, waiter)))
            .filter(|(_, holder, waiter)| ring.contains(holder) && ring.contains(waiter))
            .map(|(id, holder, _)| (id, holder))
            .collect();
        links.sort_unstable();
        let cycle = Cycle(links);
        if !found.contains(&cycle) && !board.told.contains(&cycle) {
            found.push(cycle);
        }
    }
    if found.is_empty() {
        return Decision::RecordOnly(Rule::M7);
    }
    let tell = |cycle| BoardSave::TellUser(UserNotice::Cycle(cycle));
    Decision::Change(BoardChange {
        save: found.into_iter().map(tell).collect(),
        then: Vec::new(),
    })
}

/// `from` から、待っている相手を1回以上たどって着くThread。
fn reach(edges: &[(ThreadId, ThreadId)], from: ThreadId) -> Vec<ThreadId> {
    let mut seen: Vec<ThreadId> = Vec::new();
    let mut next = alloc::vec![from];
    while let Some(at) = next.pop() {
        for (_, to) in edges.iter().filter(|(waiter, _)| *waiter == at) {
            if !seen.contains(to) {
                seen.push(*to);
                next.push(*to);
            }
        }
    }
    seen
}

/// 応答中か、準備中か、すぐに始められるか。
fn moving(board: &Board, who: ThreadId, now: Time) -> bool {
    let Some(seat) = board.seat(who) else {
        return false;
    };
    match next_step(&seat.thread, now) {
        NextStep::Prepare(_) => true,
        NextStep::Wait(reasons) => reasons
            .iter()
            .any(|r| matches!(r, Reason::Answering(_) | Reason::Preparing(_))),
    }
}
