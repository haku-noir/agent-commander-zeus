//! 利用上限の解除の時刻が来たときに、自動で続けてよいか。
//!
//! 週の枠も使い切っているのに、5時間の枠だけを見て続けると、すぐまた上限になる。契約によっては、枠を超えた分に
//! 課金される。だから、**枠が空いていると分かったときだけ**続ける。分からない枠は、空いているとみなさない。

use crate::turn::Time;

/// 続けて上限で終わったら、もう自動では続けない回数。
pub const LIMITS_IN_A_ROW: u32 = 3;

/// 上限で終わる直前に届いた知らせも、その時の値とみなす幅（ミリ秒）。
const JUST_BEFORE: i64 = 60_000;

/// 利用枠の一つについて、最後に知らされたこと。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QuotaSeen {
    /// 使い切っているか。分からなければ `None`。
    pub spent: Option<bool>,
    /// 枠が戻る時刻。
    pub resets_at: Option<Time>,
    /// プロバイダが、この枠の値を最後に知らせた時刻。
    pub seen_at: Time,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AfterLimit {
    Resume,
    /// まだ使い切っている枠がある。その枠が戻る時刻まで待つ。
    Wait(Time),
    /// 自動では続けない。
    Stop(NoResume),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoResume {
    /// 続けて上限で終わった。
    InARow,
    /// 空いているか分からない枠がある。後から知らされれば、続けられる。
    Unknown,
}

/// 上限で終わった会話を、代わりのプロバイダに替えてよい時か。解除を待つ間で、続けて上限になっていないときだけ。
pub fn may_switch(until: Time, in_a_row: u32, now: Time) -> bool {
    now < until && in_a_row < LIMITS_IN_A_ROW
}

/// 使い切っていて、まだ戻らないと分かっている枠があるか。代わりの候補から外すのに使う。分からない枠は数えない。
pub fn used_up(windows: &[QuotaSeen], now: Time) -> bool {
    let going = |w: &&QuotaSeen| w.resets_at.is_none_or(|at| at > now);
    windows.iter().filter(going).any(|w| w.spent == Some(true))
}

/// `limited_at` は、上限で終わった時刻。`in_a_row` は、続けて上限で終わった回数。
pub fn after_limit_is_lifted(
    windows: &[QuotaSeen],
    limited_at: Time,
    in_a_row: u32,
    now: Time,
) -> AfterLimit {
    if in_a_row >= LIMITS_IN_A_ROW {
        return AfterLimit::Stop(NoResume::InARow);
    }
    // 戻る時刻を過ぎた枠は、前の値が何でも、新しく始まっている
    let going = windows
        .iter()
        .filter(|w| w.resets_at.is_none_or(|at| at > now));
    let spent = going.clone().filter(|w| w.spent == Some(true));
    if let Some(until) = spent.filter_map(|w| w.resets_at).max() {
        return AfterLimit::Wait(until);
    }
    // 上限になる前の値は、その後に使い切っているかもしれない
    let fresh = |w: &QuotaSeen| w.seen_at.0 >= limited_at.0.saturating_sub(JUST_BEFORE);
    let sure = going.clone().all(|w| w.spent == Some(false) && fresh(w));
    match sure && !windows.is_empty() {
        true => AfterLimit::Resume,
        false => AfterLimit::Stop(NoResume::Unknown),
    }
}
