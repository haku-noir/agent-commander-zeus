//! 番号の上限と、復元の後の番号（11章「ACZを戻すとき」の2、ACZ-42）。
//!
//! 「使ってよい番号の上限」を、番号を使う前に先まで伸ばし、DBの外（`backup/`）に書いておく。上限を超える
//! 番号は使わないので、DBが読めなくなっても、上限の次から始めれば、使った番号と重ならない。

/// 上限を伸ばす先。毎回書かずに済むよう、これから使う番号より、これだけ先まで伸ばす。3製品で共通の約束。
const AHEAD: u64 = 1000;

/// 写した上限しかないとき、写してからの1日あたりに飛ばす数。3製品で共通の約束。
const SKIP_PER_DAY: u64 = 100_000;

/// 使える最も大きい番号。DBの整数の上限。
const LIMIT: u64 = i64::MAX as u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NumbersRefusal {
    /// 番号が、使える最も大きい番号に届いた。
    Exhausted,
    /// 戻す前のDBも上限も読めず、どこまで使ったか分からない。
    Unknown,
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
    /// ほかの場所へ写した控えと一緒に、写したもの。その場所の上限が残っていないときだけ使う。
    ///
    /// 写した後に使った番号を含まないので、日数で飛ばす。写してから1日に10万を超えて使っていると、
    /// 重なり得る。戻した後は、新しい上限を `Here` として使う。
    Copied {
        ceiling: u64,
        /// 写してからの日数。時計が戻っていて負になるなら0にする。
        days: u32,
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
/// 戻す前のDBが読めれば、その最後の番号の次。読めなければ、上限の次。どちらでも、控えの中の番号と
/// 上限より小さくはしない。DBが読めても、手で古いものに差し替えられていることがあるため。
pub fn numbers_after_restore(numbers: Numbers) -> Result<Restored, NumbersRefusal> {
    let ceiling = match (numbers.ceiling, numbers.before) {
        (Some(Ceiling::Here(ceiling)), _) => ceiling,
        // 戻す前のDBが読めれば、写した後に使った番号も分かるので、飛ばさない
        (Some(Ceiling::Copied { ceiling, .. }), Some(_)) => ceiling,
        (Some(Ceiling::Copied { ceiling, days }), None) => {
            let days = u64::from(days).saturating_add(1);
            ceiling.saturating_add(days.saturating_mul(SKIP_PER_DAY))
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
