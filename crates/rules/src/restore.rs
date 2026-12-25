//! 番号の上限と、復元の後の番号（11章「ACZを戻すとき」の2、ACZ-42）。
//!
//! 「使ってよい番号の上限」を、番号を使う前に先まで伸ばし、DBの外（`backup/`）に書いておく。上限を超える
//! 番号は使わないので、DBが読めなくなっても、上限の次から始めれば、使った番号と重ならない。

/// 上限を伸ばす先。毎回書かずに済むよう、これから使う番号より、これだけ先まで伸ばす。3製品で共通の約束。
const AHEAD: u64 = 1000;

/// 写した上限しかないときに、経過を数え始める時刻。2026年1月1日0時（UTC）。3製品で共通の約束。
const START: u64 = 1_767_225_600_000;

/// 写した上限しかないとき、番号を1つ飛ばすミリ秒。1秒に10になる。3製品で共通の約束。
const EACH: u64 = 100;

/// 使える最も大きい番号。返事のJSONを読む側で、整数が崩れない範囲（2の53乗より小さい）。
const LIMIT: u64 = (1 << 53) - 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumbersRefusal {
    /// 番号が、使える最も大きい番号に届いた。
    Exhausted,
    /// 戻す前のDBも上限も読めず、どこまで使ったか分からない。
    Unknown,
    /// 時計が、控えを作った時刻か、2026年より前になっている。写した上限からは決められない。
    Clock,
}

/// 番号を使う前に、上限を伸ばすかを決める。
///
/// `upto` は、これから使う番号。一度に二つ以上使うなら、最も大きいもの。`ceiling` は、今書いてある上限で、
/// まだなければ `None`。`Some` が返ったら、その値を書き終えてから番号を使う。`None` なら、そのまま使ってよい。
pub fn extend_ceiling(upto: u64, ceiling: Option<u64>) -> Result<Option<u64>, NumbersRefusal> {
    if upto > LIMIT {
        return Err(NumbersRefusal::Exhausted);
    }
    let enough = ceiling.is_some_and(|ceiling| upto <= ceiling);
    Ok((!enough).then(|| ahead_of(upto)))
}

fn ahead_of(number: u64) -> u64 {
    number.saturating_add(AHEAD).min(LIMIT)
}

/// 「使ってよい番号の上限」の出どころ。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ceiling {
    /// 戻すDBが使ってきた、その場所の上限。番号を使う前に、いつも伸ばしてある。
    Here(u64),
    /// ほかの場所へ写した控えと一緒に写したものか、失われた後にDBから作り直したもの。その場所で使い続けてきた
    /// 上限が残っていないときだけ使う。
    ///
    /// その後に使った番号を含まないので、決まった時刻からの経過で飛ばす。控えを作った時刻から数えると、
    /// 古い控えで大きく飛んだ後に、新しい控えから戻したとき、使った番号に届く。使う番号が、平均で1秒に10を
    /// 超えると、重なり得る。戻した後は、新しい上限を `Here` として使う。
    Copied {
        ceiling: u64,
        /// 控えを作った時刻と、今の時刻。1970年からのミリ秒
        made: u64,
        now: u64,
    },
}

/// 一つのThreadか、更新番号のように順に増える番号。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Numbers {
    /// 控えの中の、最後の番号。なければ0。失われた番号の範囲も、使った番号に数える。
    pub in_backup: u64,
    /// 戻す前のDBの、最後の番号。DBが読めないか、そのThreadがなければ `None`。
    pub before: Option<u64>,
    /// 読めなければ `None`。
    pub ceiling: Option<Ceiling>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Restored {
    /// 次に付ける番号。
    pub next: u64,
    /// 失われた番号の範囲（両端を含む）。`lost` を返す。
    pub lost: Option<(u64, u64)>,
    /// 新しい「使ってよい番号の上限」。これを書き終えてから、戻す操作を確定する。
    pub ceiling: u64,
}

/// 控えから戻した後に、番号を使い回さないように決める。同じ控えから二度戻しても重ならない。
///
/// 戻す前のDBが読めれば、その最後の番号の次。読めなければ、上限の次。使い続けてきた上限でなければ、時刻から
/// 決めた数より小さくもしない。どちらでも、控えの中の番号と上限より小さくはしない。DBが読めても、手で古い
/// ものに差し替えられていることがあるため。
pub fn numbers_after_restore(numbers: Numbers) -> Result<Restored, NumbersRefusal> {
    let ceiling = match (numbers.ceiling, numbers.before) {
        (Some(Ceiling::Here(ceiling)), _) => ceiling,
        (Some(Ceiling::Copied { ceiling, made, now }), _) => {
            if now < made.max(START) {
                return Err(NumbersRefusal::Clock);
            }
            ceiling.max((now - START).div_ceil(EACH))
        }
        (None, Some(_)) => 0,
        (None, None) => return Err(NumbersRefusal::Unknown),
    };
    let known = numbers.in_backup.max(numbers.before.unwrap_or(0));
    let last = known.max(ceiling);
    if last >= LIMIT {
        return Err(NumbersRefusal::Exhausted);
    }
    Ok(Restored {
        next: last + 1,
        lost: (last > numbers.in_backup).then(|| (numbers.in_backup + 1, last)),
        ceiling: ahead_of(last + 1),
    })
}
