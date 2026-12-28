//! ULIDと時刻。どちらの元も、外から渡せる。

use std::fmt;
use std::str::FromStr;
use std::time::{SystemTime, UNIX_EPOCH};

const DIGITS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const RANDOM_BITS: u32 = 80;

/// 26文字、大文字のULID
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Ulid(u128);

impl Ulid {
    /// 規則の使う数との行き来
    pub fn number(self) -> u128 {
        self.0
    }

    /// 作った時刻。1970年からのミリ秒
    pub(crate) fn time_ms(self) -> u64 {
        (self.0 >> RANDOM_BITS) as u64
    }

    pub const fn from_number(number: u128) -> Self {
        Self(number)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum IdError {
    #[error("IDは、26文字の大文字のULIDで書く")]
    Form,
    #[error("乱数を取れない: {0}")]
    Random(String),
}

impl fmt::Display for Ulid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        (0..26).rev().try_for_each(|place| {
            let digit = (self.0 >> (place * 5)) as usize & 31;
            write!(f, "{}", char::from(DIGITS[digit]))
        })
    }
}

impl FromStr for Ulid {
    type Err = IdError;

    fn from_str(text: &str) -> Result<Self, IdError> {
        // 26文字は130ビットなので、先頭は7まで
        if text.len() != 26 || text.as_bytes()[0] > b'7' {
            return Err(IdError::Form);
        }
        text.bytes()
            .try_fold(0, |value: u128, byte| {
                let digit = DIGITS.iter().position(|d| *d == byte)?;
                Some(value << 5 | digit as u128)
            })
            .map(Self)
            .ok_or(IdError::Form)
    }
}

/// 時刻と乱数の元
pub trait Source {
    /// 1970年からのミリ秒
    fn now_ms(&mut self) -> u64;
    fn random(&mut self) -> Result<[u8; 10], IdError>;
}

/// このPCの時計と、OSの乱数
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemSource;

impl SystemSource {
    /// 今の時刻。DBに書くのと同じ形
    pub fn now(&mut self) -> String {
        rfc3339(self.now_ms())
    }
}

impl Source for SystemSource {
    fn now_ms(&mut self) -> u64 {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        u64::try_from(since.as_millis()).unwrap_or(u64::MAX)
    }

    fn random(&mut self) -> Result<[u8; 10], IdError> {
        let mut bytes = [0; 10];
        getrandom::fill(&mut bytes).map_err(|error| IdError::Random(error.to_string()))?;
        Ok(bytes)
    }
}

/// 増える順にIDを作る。同じミリ秒の中でも、時計が戻っても、前より大きい
pub(crate) struct Ids {
    source: Box<dyn Source + Send>,
    last: u128,
}

impl Ids {
    pub(crate) fn new(source: impl Source + Send + 'static) -> Self {
        Self {
            source: Box::new(source),
            last: 0,
        }
    }

    /// これより大きいIDから始める
    pub(crate) fn start_after(&mut self, newest: Option<Ulid>) {
        self.last = self.last.max(newest.map_or(0, |id| id.0));
    }

    pub(crate) fn now(&mut self) -> String {
        rfc3339(self.source.now_ms())
    }

    pub(crate) fn next(&mut self) -> Result<Ulid, IdError> {
        // ULIDの時刻は48ビット
        let ms = u128::from(self.source.now_ms().min((1 << 48) - 1));
        self.last = if ms > self.last >> RANDOM_BITS {
            let mut bytes = [0; 16];
            bytes[6..].copy_from_slice(&self.source.random()?);
            ms << RANDOM_BITS | u128::from_be_bytes(bytes)
        } else {
            self.last + 1
        };
        Ok(Ulid(self.last))
    }
}

/// 時刻の文字列を、1970年からのミリ秒にする。3製品とも、同じ形で書く
pub fn time_ms(text: &str) -> Option<u64> {
    ms_of(text)
}

/// `rfc3339` の逆。この部品が書いた形だけを読む
pub(crate) fn ms_of(text: &str) -> Option<u64> {
    let number = |at: std::ops::Range<usize>| text.get(at)?.parse::<u64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let date = crate::Day::new(year as i32, month as u8, day as u8)?;
    let days = u64::try_from(date.number()).ok()?;
    let seconds = (number(11..13)? * 60 + number(14..16)?) * 60 + number(17..19)?;
    let ms = (days * 86_400 + seconds) * 1000 + number(20..23)?;
    (rfc3339(ms) == text).then_some(ms)
}

/// 1970年からのミリ秒を、このDBが書く時刻の形にする
pub fn time_text(ms: i64) -> String {
    rfc3339(u64::try_from(ms).unwrap_or_default())
}

/// UTCのRFC 3339形式。ミリ秒まで
pub(crate) fn rfc3339(ms: u64) -> String {
    let (seconds, ms) = (ms / 1000, ms % 1000);
    let (days, rest) = (seconds / 86_400, seconds % 86_400);
    // 3月1日から始まる年で数えると、うるう日が年の最後に来る。400年は146,097日
    let shifted = days + 719_468;
    let (era, day) = (shifted / 146_097, shifted % 146_097);
    let year = (day - day / 1460 + day / 36_524 - day / 146_096) / 365;
    let day = day - (365 * year + year / 4 - year / 100);
    let month = (5 * day + 2) / 153;
    let date = day - (153 * month + 2) / 5 + 1;
    let (month, carry) = if month < 10 {
        (month + 3, 0)
    } else {
        (month - 9, 1)
    };
    format!(
        "{:04}-{month:02}-{date:02}T{:02}:{:02}:{:02}.{ms:03}Z",
        era * 400 + year + carry,
        rest / 3600,
        rest / 60 % 60,
        rest % 60
    )
}
