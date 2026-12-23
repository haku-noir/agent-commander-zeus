//! 代理の記録の発端（10章、ACZ-45）。

use crate::input::Source;
use crate::turn::{Sent, SteerFate, Turn, TurnState};

/// 代理の記録を断る理由。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OriginRefusal {
    NoSuchTurn,
    /// まだ送っていないか、届いたか分からない。
    NotDelivered,
    /// 巻き戻しで取り消した。
    Undone,
    /// 利用者の発言がない。
    NoUserWords,
}

/// 利用者の判断を代わりに記録してよいか。発端のTurnに、利用者の発言があるかを見る。
///
/// 差し込みは、読まれたものだけを数える。差し込みをまとめたTurnでは、受領するまで、どれが読まれたか
/// 分からないので断る。WMHの回答や、ほかのThreadが伝えた話は、発言に数えない。
pub fn proxy_origin(turn: Option<&Turn>) -> Result<(), OriginRefusal> {
    let turn = turn.ok_or(OriginRefusal::NoSuchTurn)?;
    if turn.undone {
        return Err(OriginRefusal::Undone);
    }
    let (inputs, steers) = match &turn.state {
        TurnState::Sent(Sent::Unreceived { inputs, tokens, .. })
            if tokens.as_slice().len() == 1 =>
        {
            (inputs.as_slice(), &[][..])
        }
        TurnState::Sent(Sent::Received { body, .. })
        | TurnState::Completed(body)
        | TurnState::Interrupted { body, .. } => (&body.inputs[..], &body.steers[..]),
        TurnState::Sent(Sent::Unreceived { .. })
        | TurnState::Waiting { .. }
        | TurnState::Unknown { .. }
        | TurnState::Withdrawn => {
            return Err(OriginRefusal::NotDelivered);
        }
    };
    let read = steers.iter().filter(|s| s.fate == SteerFate::Read);
    let mut all = inputs.iter().chain(read.map(|s| &s.input));
    if all.any(|i| i.source == Source::User) {
        Ok(())
    } else {
        Err(OriginRefusal::NoUserWords)
    }
}
