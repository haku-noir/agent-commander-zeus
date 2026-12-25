//! 契約の利用枠（5 時間の枠、週間の枠など）の、プロバイダによらない形。
//!
//! 分からない値、取れなかった値は `None` のままにする。0 で埋めない。

use serde::{Deserialize, Serialize};

/// 5 時間の枠の長さ（分）。
pub const FIVE_HOUR_MINS: i64 = 300;
/// 週間の枠の長さ（分）。
pub const WEEKLY_MINS: i64 = 10_080;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuotaStatus {
    Ok,
    /// 上限が近い。
    Warning,
    /// 上限に達している。
    Exhausted,
    Unknown,
}

impl QuotaStatus {
    /// 使った割合から決める。割合が分からなければ `Unknown`。
    pub fn of_percent(used_percent: Option<f64>) -> Self {
        match used_percent {
            None => QuotaStatus::Unknown,
            Some(p) if p >= 100.0 => QuotaStatus::Exhausted,
            Some(p) if p >= 80.0 => QuotaStatus::Warning,
            Some(_) => QuotaStatus::Ok,
        }
    }
}

/// 利用枠 1 つ。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindow {
    /// 画面に出す名前（`5h`、`weekly`、モデルの組の名前つき、など）。
    pub label: String,
    /// 枠の長さ（分）。
    pub window_mins: Option<i64>,
    /// 使った割合（0〜100）。
    pub used_percent: Option<f64>,
    /// 枠が戻る時刻（UNIX エポックからのミリ秒）。
    pub resets_at_ms: Option<i64>,
    pub status: QuotaStatus,
}

impl QuotaWindow {
    /// まだ何も分かっていない枠。
    pub fn unknown(label: &str, window_mins: Option<i64>) -> Self {
        Self {
            label: label.to_string(),
            window_mins,
            used_percent: None,
            resets_at_ms: None,
            status: QuotaStatus::Unknown,
        }
    }
}

/// あるプロバイダの利用枠を、ある時点で見たもの。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderQuotaSnapshot {
    pub provider: String,
    pub windows: Vec<QuotaWindow>,
    pub observed_at_ms: i64,
    /// どこから得たか（`account/rateLimits/read`、`rate_limit_event`、`usage --json` など）。
    pub source: String,
}

impl ProviderQuotaSnapshot {
    /// 新しく届いた分を重ねる。届いた枠だけを差し替え、届かなかった枠は前の値を残す。
    pub fn merged_with(&self, newer: &ProviderQuotaSnapshot) -> ProviderQuotaSnapshot {
        let mut windows = self.windows.clone();
        for window in &newer.windows {
            match windows.iter_mut().find(|w| w.label == window.label) {
                Some(existing) => *existing = window.clone(),
                None => windows.push(window.clone()),
            }
        }
        ProviderQuotaSnapshot {
            provider: newer.provider.clone(),
            windows,
            observed_at_ms: newer.observed_at_ms,
            source: newer.source.clone(),
        }
    }
}

/// 現在時刻（UNIX エポックからのミリ秒）。利用枠を知らされた時刻に使う。
pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// 秒かミリ秒か分からない時刻を、ミリ秒にそろえる。
pub fn epoch_to_ms(value: i64) -> i64 {
    // 10^11 より小さければ秒（西暦 5138 年まで）。
    if value.abs() < 100_000_000_000 {
        value * 1000
    } else {
        value
    }
}

/// `2026-01-02T03:04:05Z` の形の時刻を、ミリ秒にする。読めなければ `None`。
pub fn parse_rfc3339_ms(text: &str) -> Option<i64> {
    let (date, rest) = text.split_once('T')?;
    let mut parts = date.split('-').map(str::parse::<i64>);
    let (year, month, day) = (
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    // 時刻の後ろの、時差の指定を分ける。
    let (clock, offset_minutes) = if let Some(clock) = rest.strip_suffix('Z') {
        (clock, 0)
    } else {
        let index = rest.rfind(['+', '-'])?;
        let (clock, offset) = rest.split_at(index);
        let (hours, minutes) = offset[1..].split_once(':')?;
        let total = hours.parse::<i64>().ok()? * 60 + minutes.parse::<i64>().ok()?;
        (
            clock,
            if offset.starts_with('-') {
                -total
            } else {
                total
            },
        )
    };
    let (clock, fraction) = clock.split_once('.').unwrap_or((clock, ""));
    let mut parts = clock.split(':').map(str::parse::<i64>);
    let (hour, minute, second) = (
        parts.next()?.ok()?,
        parts.next()?.ok()?,
        parts.next()?.ok()?,
    );
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    let millis = format!("{fraction:0<3}")[..3].parse::<i64>().ok()?;
    // 日付を、1970-01-01 からの日数にする。
    let (y, m) = if month <= 2 {
        (year - 1, month + 9)
    } else {
        (year, month - 3)
    };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let doy = (153 * m + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(((days * 24 + hour) * 60 + minute - offset_minutes) * 60_000 + second * 1000 + millis)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_values_stay_null() {
        let window = QuotaWindow::unknown("5h", Some(FIVE_HOUR_MINS));
        let json = serde_json::to_value(&window).unwrap();
        assert!(json["used_percent"].is_null());
        assert!(json["resets_at_ms"].is_null());
        assert_eq!(json["status"], "unknown");
        assert_eq!(QuotaStatus::of_percent(Some(0.0)), QuotaStatus::Ok);
        assert_eq!(QuotaStatus::of_percent(Some(85.0)), QuotaStatus::Warning);
        assert_eq!(QuotaStatus::of_percent(Some(100.0)), QuotaStatus::Exhausted);
    }

    #[test]
    fn a_sparse_update_keeps_the_windows_it_does_not_mention() {
        let window = |label: &str, used| QuotaWindow {
            used_percent: Some(used),
            ..QuotaWindow::unknown(label, None)
        };
        let first = ProviderQuotaSnapshot {
            provider: "p".into(),
            windows: vec![window("5h", 10.0), window("weekly", 20.0)],
            observed_at_ms: 1,
            source: "read".into(),
        };
        let update = ProviderQuotaSnapshot {
            provider: "p".into(),
            windows: vec![window("5h", 30.0)],
            observed_at_ms: 2,
            source: "updated".into(),
        };
        let merged = first.merged_with(&update);
        assert_eq!(merged.windows[0].used_percent, Some(30.0));
        assert_eq!(merged.windows[1].used_percent, Some(20.0));
        assert_eq!(merged.observed_at_ms, 2);
    }

    #[test]
    fn times_are_normalised_to_milliseconds() {
        assert_eq!(epoch_to_ms(1_800_000_000), 1_800_000_000_000);
        assert_eq!(epoch_to_ms(1_800_000_000_000), 1_800_000_000_000);
        assert_eq!(parse_rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_ms("2001-09-09T01:46:40Z"),
            Some(1_000_000_000_000)
        );
        assert_eq!(
            parse_rfc3339_ms("2001-09-09T10:46:40.5+09:00"),
            Some(1_000_000_000_500)
        );
        assert_eq!(parse_rfc3339_ms("not a time"), None);
        assert_eq!(parse_rfc3339_ms(""), None);
    }
}
