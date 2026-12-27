//! 分岐。元の会話の状態は何も変えないので、操作にせず、写すTurnを決める関数にする。
//!
//! 写すのは、分岐点までに応答した、取り消していない終わったTurn。番号の順と応答した順は違うことがあるので、
//! どこまで写すかは、応答した順で決める。

use alloc::vec::Vec;

use crate::rewind::{ended, undecided};
use crate::turn::{Turn, TurnNo, TurnState};

/// 分岐で写すもの。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Forked {
    /// 分岐点
    pub at: TurnNo,
    /// 写すTurn。応答した順
    pub turns: Vec<TurnNo>,
}

/// 分岐を断るわけ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ForkRefusal {
    /// 応答している
    Answering,
    /// 届いたか分からないTurnか、差し込みがある
    Undecided,
    NoSuchTurn,
    /// 分岐点が、送って終わった、取り消していないTurnではない。省いたときは、そのTurnが一つもない
    CannotForkAt,
}

/// `at` は分岐点。省くと、最後に応答したもの。
pub fn fork(turns: &[Turn], at: Option<TurnNo>) -> Result<Forked, ForkRefusal> {
    if turns.iter().any(|t| matches!(t.state, TurnState::Sent(_))) {
        return Err(ForkRefusal::Answering);
    }
    if turns.iter().any(undecided) {
        return Err(ForkRefusal::Undecided);
    }
    let mut live: Vec<(u64, TurnNo)> = turns.iter().filter_map(answered).collect();
    live.sort_unstable();
    let at = match at {
        None => live.last().ok_or(ForkRefusal::CannotForkAt)?.1,
        Some(no) if turns.iter().any(|t| t.no == no) => no,
        Some(_) => return Err(ForkRefusal::NoSuchTurn),
    };
    let end = live.iter().position(|(_, no)| *no == at);
    let end = end.ok_or(ForkRefusal::CannotForkAt)?;
    live.truncate(end + 1);
    Ok(Forked {
        at,
        turns: live.into_iter().map(|(_, no)| no).collect(),
    })
}

/// 応答して終わった、取り消していないTurnなら、応答した順と番号。
fn answered(turn: &Turn) -> Option<(u64, TurnNo)> {
    let order = turn.sending.as_ref()?.order;
    (ended(turn).is_some() && !turn.undone).then_some((order, turn.no))
}
