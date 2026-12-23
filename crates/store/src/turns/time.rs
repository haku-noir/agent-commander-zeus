//! 規則の時刻と、DBの時刻の行き来。ここだけで行う。規則の `Time` は、1970年からのミリ秒。

use acz_rules::Time;

use super::{Mismatch, TurnError};
use crate::id::rfc3339;

/// 9999年の終わり。これより先は、文字列の順番が時刻の順番と合わなくなる
const LAST: u64 = 253_402_300_799_999;

pub(super) fn write(time: Time) -> Result<String, TurnError> {
    let ms = u64::try_from(time.0).ok().filter(|ms| *ms <= LAST);
    let ms = ms.ok_or_else(|| Mismatch::Row(format!("保存できない時刻: {}", time.0)))?;
    Ok(rfc3339(ms))
}

/// [`rfc3339`] の書いた形だけを読む
pub(super) fn read(text: &str) -> Result<Time, TurnError> {
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<u64>().ok();
    let parsed = || {
        let (year, month, day) = (number(0, 4)?, number(5, 7)?, number(8, 10)?);
        let (hour, minute, second) = (number(11, 13)?, number(14, 16)?, number(17, 19)?);
        // 3月1日から始まる年で数える（rfc3339 の逆）
        let year = if month < 3 {
            year.checked_sub(1)?
        } else {
            year
        };
        let month = if month < 3 { month + 9 } else { month - 3 };
        let days = 365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day;
        let days = days.checked_sub(719_469)?;
        let ms = (((days * 24 + hour) * 60 + minute) * 60 + second) * 1000 + number(20, 23)?;
        (rfc3339(ms) == text).then_some(Time(i64::try_from(ms).ok()?))
    };
    parsed().ok_or_else(|| Mismatch::Row("時刻の形が違う".into()).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_go_and_come_back() {
        for ms in (0..LAST)
            .step_by(86_399_999 * 997)
            .chain([0, 951_782_400_000, LAST])
        {
            let time = Time(i64::try_from(ms).unwrap());
            assert_eq!(read(&write(time).unwrap()).unwrap(), time);
        }
        for bad in [
            "",
            "x",
            "2030-02-30T00:00:00.000Z",
            "2030-01-01T00:00:00Z",
            "2030-01-01 00:00:00.000Z",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
        assert!(write(Time(-1)).is_err() && write(Time(i64::MAX)).is_err());
    }
}
