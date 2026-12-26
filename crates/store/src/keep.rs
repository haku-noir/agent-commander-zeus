//! 控えの残し方（docs/DETAIL.md 11章）。どれを消すかを決めるだけで、ファイルに触れない。
//!
//! 今の日と、控えを作った日は、PCの時刻の暦で、呼ぶ側が渡す。

use std::collections::{BTreeMap, BTreeSet};

use crate::Ulid;

/// 日ごとに残す日数。今日を含める
const DAYS: i64 = 7;
/// 週ごとに残す週の数。今週を含める。週は月曜から数える
const WEEKS: i64 = 4;
/// 月ごとに残す月の数。今の月を含める
const MONTHS: i64 = 12;

/// 暦の上の一日
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Day {
    year: i32,
    month: u8,
    day: u8,
}

/// `2030-01-09` の形
impl std::fmt::Display for Day {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl Day {
    /// 暦にない日なら `None`
    pub fn new(year: i32, month: u8, day: u8) -> Option<Self> {
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let longest = match month {
            2 => 28 + u8::from(leap),
            4 | 6 | 9 | 11 => 30,
            1..=12 => 31,
            _ => return None,
        };
        (1..=longest)
            .contains(&day)
            .then_some(Self { year, month, day })
    }

    /// 1970年1月1日からの日数
    pub(crate) fn number(self) -> i64 {
        // 3月から始まる年で数えると、うるう日が年の最後に来る
        let year = i64::from(self.year) - i64::from(self.month <= 2);
        let month = (i64::from(self.month) + 9) % 12;
        let (era, year) = (year.div_euclid(400), year.rem_euclid(400));
        let day = (153 * month + 2) / 5 + i64::from(self.day) - 1;
        era * 146_097 + year * 365 + year / 4 - year / 100 + day - 719_468
    }

    fn week(self) -> i64 {
        // 1970年1月1日は木曜
        (self.number() + 3).div_euclid(7)
    }

    fn month(self) -> i64 {
        i64::from(self.year) * 12 + i64::from(self.month)
    }
}

/// 記録にある時刻（UTC）の、PCの時刻の暦の日。OSが決められなければ、UTCの日
pub fn local_day(at: &str) -> Day {
    let seconds = crate::id::ms_of(at).map(|ms| (ms / 1000) as i64);
    let found = seconds.and_then(acz_os_platform::local_date);
    let found = found.and_then(|(year, month, day)| Day::new(year, month, day));
    let written = || {
        let number = |from: usize, to: usize| at.get(from..to)?.parse::<u16>().ok();
        let (month, day) = (number(5, 7)?, number(8, 10)?);
        Day::new(number(0, 4)?.into(), month as u8, day as u8)
    };
    // 読めない時刻は、いつの今日とも合わない日
    let never = Day {
        year: 0,
        month: 1,
        day: 1,
    };
    found.or_else(written).unwrap_or(never)
}

/// 残し方を決めるための、一つの控え。読めるものだけを渡す
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Aged {
    pub(crate) id: Ulid,
    pub(crate) day: Day,
    /// 形を変える前か、戻す前に取ったもの。7日だけ残し、日、週、月の1個には数えない。3製品の組に
    /// 入らないので、数えると、WMHとKBPが残す各月の1個と、組が合わなくなる
    pub(crate) short: bool,
}

/// 消してよい控え。日、週、月のそれぞれの、最初の1個を残す。今日の分と、最も新しい一つは、必ず残す
pub(crate) fn to_remove(all: &[Aged], today: Day) -> Vec<Ulid> {
    let mut sorted: Vec<&Aged> = all.iter().collect();
    sorted.sort_by_key(|one| (one.day, one.id));
    let (mut days, mut weeks, mut months) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    for one in sorted.iter().filter(|one| !one.short) {
        days.entry(one.day.number()).or_insert(one.id);
        weeks.entry(one.day.week()).or_insert(one.id);
        months.entry(one.day.month()).or_insert(one.id);
    }
    // 時計が戻っていて、先の日の控えがあっても残す
    let mut keep: BTreeSet<Ulid> = sorted
        .iter()
        .filter(|one| {
            let age = today.number() - one.day.number();
            age <= 0 || (one.short && age < DAYS)
        })
        .map(|one| one.id)
        .collect();
    keep.extend(sorted.last().map(|one| one.id));
    for (firsts, now, span) in [
        (days, today.number(), DAYS),
        (weeks, today.week(), WEEKS),
        (months, today.month(), MONTHS),
    ] {
        keep.extend(firsts.range(now - span + 1..).map(|(_, id)| *id));
    }
    sorted
        .iter()
        .map(|one| one.id)
        .filter(|id| !keep.contains(id))
        .collect()
}
