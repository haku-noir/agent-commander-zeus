//! 控えの残し方。ファイルに触れない計算だけを見る。

use std::collections::BTreeSet;

use super::*;
use crate::Day;
use crate::keep::{Aged, to_remove};

fn day(text: &str) -> Day {
    let part = |at: std::ops::Range<usize>| text[at].parse::<u16>().unwrap();
    Day::new(i32::from(part(0..4)), part(5..7) as u8, part(8..10) as u8).unwrap()
}

/// 順番に番号を付けた控え。`-` で始まる日は、短い間だけ残すもの
fn backups(days: &[&str]) -> Vec<Aged> {
    let mut ids = Ids::new(fixed());
    days.iter()
        .map(|text| Aged {
            id: ids.next().unwrap(),
            day: day(text.trim_start_matches('-')),
            short: text.starts_with('-'),
        })
        .collect()
}

/// 残るものの日
fn kept<'a>(days: &[&'a str], today: &str) -> Vec<&'a str> {
    let all = backups(days);
    let gone = to_remove(&all, day(today));
    let left = days
        .iter()
        .zip(&all)
        .filter(|(_, one)| !gone.contains(&one.id));
    left.map(|(day, _)| *day).collect()
}

#[test]
fn a_day_is_in_the_calendar() {
    for (year, month, date, good) in [
        (2032, 2, 29, true),
        (2031, 2, 29, false),
        (2100, 2, 29, false),
        (2000, 2, 29, true),
        (2030, 4, 31, false),
        (2030, 13, 1, false),
        (2030, 0, 1, false),
        (2030, 1, 0, false),
    ] {
        assert_eq!(
            Day::new(year, month, date).is_some(),
            good,
            "{year}-{month}-{date}"
        );
    }
}

/// 2030年5月15日は水曜。週は月曜から数える
#[test]
fn the_first_of_each_day_week_and_month_is_kept() {
    // 今日の分はすべて、7日の間は日ごとの最初の1個
    let days = [
        "2030-05-08",
        "2030-05-09",
        "2030-05-14",
        "2030-05-14",
        "2030-05-15",
        "2030-05-15",
    ];
    let all = backups(&days);
    assert_eq!(to_remove(&all, day("2030-05-15")), [all[3].id]);

    // 今週（13日から）と前の3週（4月22日から）は、各週の最初の1個。4月21日は日曜で、その前の週
    let days = [
        "2030-04-02",
        "2030-04-21",
        "2030-04-22",
        "2030-04-28",
        "2030-04-29",
        "2030-05-15",
    ];
    assert_eq!(
        kept(&days, "2030-05-15"),
        ["2030-04-02", "2030-04-22", "2030-04-29", "2030-05-15"]
    );

    // その先は、今の月を含めて12か月分の、各月の最初の1個
    let days = [
        "2029-05-31",
        "2029-06-10",
        "2029-06-20",
        "2029-12-31",
        "2030-01-01",
        "2030-05-15",
    ];
    assert_eq!(
        kept(&days, "2030-05-15"),
        ["2029-06-10", "2029-12-31", "2030-01-01", "2030-05-15"]
    );
}

#[test]
fn a_backup_before_a_change_of_form_stays_for_seven_days() {
    // 日ごとの1個には数えないので、後の普通の控えも残る
    let days = ["-2030-05-09", "2030-05-09", "-2030-05-09", "2030-05-15"];
    assert_eq!(kept(&days, "2030-05-15"), days);
    assert_eq!(kept(&days, "2030-05-16"), ["2030-05-09", "2030-05-15"]);
}

/// 長く使わなかった後も、最も新しい一つは残る。時計が戻っていても、先の日の分は消さない
#[test]
fn the_newest_and_those_of_the_future_are_kept() {
    let days = ["2030-01-01", "2030-01-02"];
    assert_eq!(kept(&days, "2035-01-01"), ["2030-01-02"]);
    assert_eq!(kept(&["-2030-01-01"], "2035-01-01"), ["-2030-01-01"]);
    assert_eq!(kept(&["2030-05-20"; 3], "2030-05-15").len(), 3);
}

/// 毎日掃除しても、たまにだけ掃除しても、残るものは同じ。先に消したものが、後で要ることはない
#[test]
fn cleaning_every_day_or_once_leaves_the_same() {
    let start = 18;
    let mut seed = 7_u64;
    let mut random = |under: u64| {
        // 線形合同法。毎回同じ列になる
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) % under
    };
    for _ in 0..40 {
        let mut ids = Ids::new(fixed());
        let (mut all, mut left): (Vec<Aged>, Vec<Aged>) = (vec![], vec![]);
        let often = 1 + random(9);
        for at in 0..460_u64 {
            // 30日の月だけの暦では週が合わないので、実際の暦の日を順に作る
            let today = nth(start + at);
            for _ in 0..random(4) {
                if random(often) == 0 {
                    let one = Aged {
                        id: ids.next().unwrap(),
                        day: today,
                        short: random(5) == 0,
                    };
                    all.push(one);
                    left.push(one);
                }
            }
            let gone = to_remove(&left, today);
            left.retain(|one| !gone.contains(&one.id));
            // 最も新しい一つの分だけは、時期で変わる
            let newest = all.iter().map(|one| one.id).max();
            let gone = to_remove(&all, today);
            let once: BTreeSet<Ulid> = all
                .iter()
                .map(|one| one.id)
                .filter(|id| !gone.contains(id))
                .collect();
            let daily: BTreeSet<Ulid> = left.iter().map(|one| one.id).collect();
            assert!(once.is_subset(&daily), "要るものを先に消した");
            assert!(
                daily
                    .iter()
                    .all(|id| once.contains(id) || Some(*id) == newest)
            );
        }
    }
}

/// 2029年1月1日からの日数の日
fn nth(mut days: u64) -> Day {
    for year in 2029.. {
        for month in 1..=12 {
            let long = (28..=31)
                .rev()
                .find(|d| Day::new(year, month, *d).is_some())
                .unwrap();
            if days < u64::from(long) {
                return Day::new(year, month, days as u8 + 1).unwrap();
            }
            days -= u64::from(long);
        }
    }
    unreachable!()
}
