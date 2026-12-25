//! 番号の上限と、復元の後の番号の試験（ACZ-42）。

use acz_rules::*;
use proptest::prelude::*;

/// JSONの整数として、どの言語でも崩れない最も大きい数
const LIMIT: u64 = 9_007_199_254_740_991;
/// 2026年1月1日0時（UTC）。1970年からのミリ秒
const START: u64 = 1_767_225_600_000;
const DAY: u64 = 86_400_000;

fn restore(
    in_backup: u64,
    before: Option<u64>,
    ceiling: Option<Ceiling>,
) -> Result<Restored, NumbersRefusal> {
    numbers_after_restore(Numbers {
        in_backup,
        before,
        ceiling,
    })
}

fn here(ceiling: u64) -> Option<Ceiling> {
    Some(Ceiling::Here(ceiling))
}

/// 2026年の初めから `made` ミリ秒後に作った控えを、`now` ミリ秒後に戻す
fn copied(ceiling: u64, made: u64, now: u64) -> Option<Ceiling> {
    Some(Ceiling::Copied {
        ceiling,
        made: START + made,
        now: START + now,
    })
}

#[test]
fn acz_42_ceiling_is_extended_before_a_number_passes_it() {
    assert_eq!(extend_ceiling(1, None), Ok(Some(1_001)));
    assert_eq!(extend_ceiling(1_001, Some(1_001)), Ok(None));
    assert_eq!(extend_ceiling(1_002, Some(1_001)), Ok(Some(2_002)));
    // 使える最も大きい番号は超えない
    assert_eq!(extend_ceiling(LIMIT - 5, Some(9)), Ok(Some(LIMIT)));
    assert_eq!(extend_ceiling(LIMIT, Some(LIMIT)), Ok(None));
    let over = extend_ceiling(LIMIT + 1, Some(u64::MAX));
    assert_eq!(over, Err(NumbersRefusal::Exhausted));
}

#[test]
fn acz_42_table_of_restores() {
    // 控え、戻す前、上限、最後に使ったとみなす番号
    let table = [
        // 戻す前のDBが読める
        (10, Some(25), None, 25),
        (10, Some(25), here(25), 25),
        (10, Some(10), None, 10),
        // 控えと上限より小さくはしない
        (10, Some(25), here(1_020), 1_020),
        (40, Some(25), here(30), 40),
        // 写した上限なら、DBが読めても、その最後の番号は信じない
        (10, Some(5_000), copied(1_010, 0, 2_000_000), 20_000),
        // 読めなければ、上限の次から。時刻は関わらない
        (10, None, here(1_010), 1_010),
        (0, None, here(1_001), 1_001),
        (2_000, None, here(1_010), 2_000),
        // 写した上限しかない
        (10, None, copied(1_010, 0, DAY), 864_000),
        // いつ作った控えかは関わらない
        (10, None, copied(1_010, DAY, DAY), 864_000),
        (10, None, copied(1_010, 0, DAY + 1), 864_001),
        // 引き継いだ上限の方が大きい
        (10, None, copied(1_010, 0, 0), 1_010),
        (2_000, None, copied(1_010, 0, 0), 2_000),
    ];
    for (in_backup, before, ceiling, last) in table {
        let lost = (last > in_backup).then_some((in_backup + 1, last));
        let expected = Restored {
            next: last + 1,
            lost,
            ceiling: last + 1_001,
        };
        let got = restore(in_backup, before, ceiling);
        assert_eq!(got, Ok(expected), "{in_backup} {before:?} {ceiling:?}");
    }
}

#[test]
fn acz_42_refuses_when_it_cannot_know() {
    assert_eq!(restore(10, None, None), Err(NumbersRefusal::Unknown));
    let last = restore(10, None, here(LIMIT - 1)).unwrap();
    assert_eq!((last.next, last.ceiling), (LIMIT, LIMIT));
    let full = [
        here(LIMIT),
        here(u64::MAX),
        copied(LIMIT, 0, 0),
        copied(u64::MAX, 0, 0),
        copied(0, 0, u64::MAX - START),
    ];
    for ceiling in full {
        let got = restore(10, None, ceiling);
        assert_eq!(got, Err(NumbersRefusal::Exhausted), "{ceiling:?}");
    }
}

/// 時計が、控えを作った時刻か、2026年より前なら、どこまで使ったかを時刻から決められない
#[test]
fn acz_42_refuses_when_the_clock_went_back() {
    let clock = |made, now| {
        let ceiling = Ceiling::Copied {
            ceiling: 1_010,
            made,
            now,
        };
        restore(10, None, Some(ceiling))
    };
    assert_eq!(clock(START + 1, START), Err(NumbersRefusal::Clock));
    assert_eq!(clock(START - 2, START - 1), Err(NumbersRefusal::Clock));
    assert_eq!(clock(START - 2, START).map(|r| r.next), Ok(1_011));
}

/// 作った時刻の違う写しを順に使っても、同じ写しを続けて使っても、前の復旧の後に使った番号に届かない
#[test]
fn acz_42_every_recovery_goes_past_the_last_one() {
    let at = |day: u64, late: u64| day * DAY + late;
    // 戻す日時、使う写しを作った日と上限
    let story = [
        (at(40, 0), 30, 1_010),
        (at(40, 200_000), 39, 1_500),
        (at(40, 400_000), 39, 1_500),
        (at(41, 0), 30, 1_010),
    ];
    let mut used = 0;
    for (now, made, ceiling) in story {
        let got = restore(10, None, copied(ceiling, made * DAY, now)).unwrap();
        assert!(got.next > used, "{} は、{used} までに使った", got.next);
        used = got.next + 500;
    }
}

#[derive(Clone, Debug)]
enum Step {
    /// 使う数。式の前提のとおり、平均で1秒に10まで
    Use(u64),
    /// 上限を伸ばして書いた後、番号を使う前に落ちた。
    ExtendThenCrash,
    /// 何もしないで過ぎた時間。ミリ秒
    Wait(u64),
    Backup,
    /// 控えと上限を、ほかの場所へ写す。
    Copy,
    Restore {
        pick: usize,
        readable: bool,
    },
    /// その場所の上限が残っておらず、写したものだけで戻す。
    RestoreElsewhere(usize),
}

fn step() -> impl Strategy<Value = Step> {
    let many = prop_oneof![1..5u64, 1..3_000u64, 1..5_000_000u64];
    prop_oneof![
        5 => many.prop_map(Step::Use),
        1 => Just(Step::ExtendThenCrash),
        1 => (0..3 * DAY).prop_map(Step::Wait),
        2 => Just(Step::Backup),
        1 => Just(Step::Copy),
        3 => (any::<usize>(), any::<bool>())
            .prop_map(|(pick, readable)| Step::Restore { pick, readable }),
        1 => any::<usize>().prop_map(Step::RestoreElsewhere),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4000,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// ACZ-42。どの控えから、どの写しから、何度、DBが読めても読めなくても、番号を使い回さない。
    #[test]
    fn acz_42_numbers_are_never_used_again(steps in prop::collection::vec(step(), 1..60)) {
        // 一度でも使った、最も大きい番号。DBの外から見た、本当の値
        let mut used = 0;
        let (mut last, mut clock) = (0, 0);
        let mut ceiling = None;
        let mut backups = vec![0];
        // 写した時刻、控えの中の番号、上限
        let mut copies: Vec<(u64, u64, u64)> = vec![];
        for step in steps {
            let restored = match step {
                Step::Use(n) => {
                    prop_assert!(last >= used, "番号を使い回した");
                    last += n;
                    ceiling = extend_ceiling(last, ceiling).unwrap().or(ceiling);
                    prop_assert!(ceiling.is_some_and(|c| last <= c), "上限を超えて使った");
                    used = last;
                    clock += n * 100;
                    continue;
                }
                Step::ExtendThenCrash => {
                    ceiling = extend_ceiling(last + 1, ceiling).unwrap().or(ceiling);
                    clock += 101_000;
                    continue;
                }
                Step::Wait(ms) => {
                    clock += ms;
                    continue;
                }
                Step::Backup => {
                    backups.push(last);
                    continue;
                }
                Step::Copy => {
                    copies.extend(ceiling.map(|c| (clock, *backups.last().unwrap(), c)));
                    continue;
                }
                Step::Restore { pick, readable } => {
                    let in_backup = backups[pick % backups.len()];
                    let before = readable.then_some(last);
                    let got = restore(in_backup, before, ceiling.map(Ceiling::Here));
                    if before.is_none() && ceiling.is_none() {
                        prop_assert_eq!(got, Err(NumbersRefusal::Unknown));
                        continue;
                    }
                    (in_backup, got.unwrap())
                }
                Step::RestoreElsewhere(pick) => {
                    if copies.is_empty() {
                        continue;
                    }
                    let (made, in_backup, at) = copies[pick % copies.len()];
                    (in_backup, restore(in_backup, None, copied(at, made, clock)).unwrap())
                }
            };
            let (in_backup, r) = restored;
            prop_assert!(r.next > used, "番号を使い回した");
            prop_assert!(r.ceiling >= r.next, "上限を書いても、次の番号を使えない");
            // 控えの続きから次の番号までは、すべて失われた番号
            let lost = r.lost.unwrap_or((r.next, r.next - 1));
            prop_assert_eq!(lost, (in_backup + 1, r.next - 1));
            last = r.next - 1;
            ceiling = Some(r.ceiling);
            // 上限は1000先まで取るので、続けて戻すのは、100秒より空ける
            clock += 101_000;
        }
    }
}
