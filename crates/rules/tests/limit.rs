//! 利用上限の後に、自動で続けてよいか。

use acz_rules::{AfterLimit, NoResume, QuotaSeen, Time, after_limit_is_lifted};

const LIMITED: i64 = 1_000_000;
const NOW: i64 = 20_000_000;

fn window(spent: Option<bool>, resets_at: Option<i64>, seen_at: i64) -> QuotaSeen {
    QuotaSeen {
        spent,
        resets_at: resets_at.map(Time),
        seen_at: Time(seen_at),
    }
}

fn ask(windows: &[QuotaSeen], in_a_row: u32) -> AfterLimit {
    after_limit_is_lifted(windows, Time(LIMITED), in_a_row, Time(NOW))
}

/// 使い切った5時間の枠が戻り、週の枠に空きがあると分かっている
const LIFTED: (Option<bool>, Option<i64>, i64) = (Some(true), Some(NOW - 1), LIMITED);

#[test]
fn it_goes_on_only_when_every_window_is_known_to_be_open() {
    let short = window(LIFTED.0, LIFTED.1, LIFTED.2);
    let open = window(Some(false), Some(NOW + 9), LIMITED);
    assert_eq!(ask(&[short, open], 1), AfterLimit::Resume);
    assert_eq!(ask(&[short], 2), AfterLimit::Resume);
    // 上限で終わる直前の知らせも、その時の値
    let before = window(Some(false), Some(NOW + 9), LIMITED - 1_000);
    assert_eq!(ask(&[short, before], 1), AfterLimit::Resume);
    let unknown = AfterLimit::Stop(NoResume::Unknown);
    for week in [
        // 値がない
        window(None, Some(NOW + 9), LIMITED),
        window(None, None, 0),
        // 上限になる前に見た、低い値
        window(Some(false), Some(NOW + 9), LIMITED - 3_600_000),
        // 使い切っていて、いつ戻るか分からない
        window(Some(true), None, LIMITED),
    ] {
        assert_eq!(ask(&[short, week], 1), unknown, "{week:?}");
    }
    // 枠のことを何も知らされていない
    assert_eq!(ask(&[], 1), unknown);
}

#[test]
fn it_waits_for_the_latest_window_that_is_still_spent() {
    let short = window(LIFTED.0, LIFTED.1, LIFTED.2);
    let week = window(Some(true), Some(NOW + 500), LIMITED);
    let other = window(Some(true), Some(NOW + 900), LIMITED);
    let wait = AfterLimit::Wait(Time(NOW + 900));
    assert_eq!(ask(&[short, week, other], 1), wait);
    // 分からない枠があっても、待つ時刻は分かる
    let vague = window(None, None, 0);
    assert_eq!(ask(&[vague, other], 1), wait);
}

#[test]
fn it_stops_after_three_limits_in_a_row() {
    let short = window(LIFTED.0, LIFTED.1, LIFTED.2);
    assert_eq!(ask(&[short], 3), AfterLimit::Stop(NoResume::InARow));
}
