//! 入れる先（4章「入力の入れ方」）。

use crate::input::Source;
use crate::turn::{Thread, TurnNo};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    /// 今ある待ちのTurn。
    Existing(TurnNo),
    /// この番号の、新しい待ちのTurn。
    New(TurnNo),
}

/// 入力の種類と送り手から、入れる待ちのTurnを決める。
pub fn place(thread: &Thread, source: Source) -> Slot {
    // 決まり4：準備中のTurnには入れない
    let open = || thread.waiting().filter(|(_, _, prep)| prep.is_none());
    let chosen = if source.goes_last() {
        // 決まり1の後半。決まり3：依頼は一つのTurnに一件まで。先に送るTurnには戻さず、新しいTurnにする
        open().last().filter(|(_, inputs, _)| {
            !(source.is_request() && inputs.as_slice().iter().any(|i| i.source.is_request()))
        })
    } else {
        // 決まり2：同じ送り手の入力が、もっと後で待っていれば、そこへ。なければ、決まり1の前半
        open()
            .filter(|(_, inputs, _)| {
                let mut inputs = inputs.as_slice().iter();
                inputs.any(|i| i.source.same_sender(source))
            })
            .last()
            .or_else(|| open().next())
    };
    match chosen {
        Some((no, _, _)) => Slot::Existing(no),
        // 決まり5
        None => Slot::New(thread.next_no()),
    }
}
