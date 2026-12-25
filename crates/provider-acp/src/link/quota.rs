//! 利用枠を出すコマンドの読み取り。

use acz_provider_traits::quota::{FIVE_HOUR_MINS, WEEKLY_MINS, parse_rfc3339_ms};
use acz_provider_traits::{QuotaStatus, QuotaWindow};
use serde_json::Value;

/// 利用枠を出すコマンドの JSON から、利用枠を読む。
///
/// モデルの組ごとに、5 時間の枠と週間の枠が、残りの割合で入っている。
pub(super) fn quota_windows_of_usage(usage: &Value) -> Vec<QuotaWindow> {
    let groups = usage["command"]["data"]["groups"].as_array();
    let mut windows = Vec::new();
    for group in groups.into_iter().flatten() {
        let group_name = group["name"].as_str().unwrap_or_default();
        for bucket in group["buckets"].as_array().into_iter().flatten() {
            let (kind, window_mins) = match bucket["window"].as_str() {
                Some("5h") => ("5h", Some(FIVE_HOUR_MINS)),
                Some("weekly") => ("weekly", Some(WEEKLY_MINS)),
                Some(other) => (other, None),
                None => continue,
            };
            // 範囲の外の値は、分からないものとして扱う。
            let used_percent = bucket["remaining_fraction"]
                .as_f64()
                .filter(|remaining| (0.0..=1.0).contains(remaining))
                .map(|remaining| (1.0 - remaining) * 100.0);
            windows.push(QuotaWindow {
                label: match group_name.is_empty() {
                    true => kind.to_string(),
                    false => format!("{group_name} / {kind}"),
                },
                window_mins,
                used_percent,
                resets_at_ms: bucket["reset_time"].as_str().and_then(parse_rfc3339_ms),
                status: QuotaStatus::of_percent(used_percent),
            });
        }
    }
    windows
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn usage_output_becomes_quota_windows() {
        let usage = json!({ "status": "SUCCESS", "command": { "data": { "groups": [
            { "name": "Group A", "buckets": [
                { "window": "weekly", "remaining_fraction": 0.75, "reset_time": "2027-01-15T08:00:00Z" },
                { "window": "5h", "remaining_fraction": 0.0 } ] },
            { "name": "Group B", "buckets": [
                { "window": "5h" },
                { "window": "monthly", "remaining_fraction": 2.5 },
                { "remaining_fraction": 0.5 } ] } ] } } });
        let windows = quota_windows_of_usage(&usage);
        assert_eq!(windows.len(), 4);
        assert_eq!(windows[0].label, "Group A / weekly");
        assert_eq!(windows[0].window_mins, Some(WEEKLY_MINS));
        assert_eq!(windows[0].used_percent, Some(25.0));
        assert_eq!(windows[0].resets_at_ms, Some(1_800_000_000_000));
        assert_eq!(windows[1].used_percent, Some(100.0));
        assert_eq!(windows[1].status, QuotaStatus::Exhausted);
        assert_eq!(windows[1].resets_at_ms, None);
        // 値の無い枠、範囲の外の値は、分からないままにする。
        assert_eq!(windows[2].used_percent, None);
        assert_eq!(windows[2].status, QuotaStatus::Unknown);
        assert_eq!(windows[3].label, "Group B / monthly");
        assert_eq!(windows[3].window_mins, None);
        assert_eq!(windows[3].used_percent, None);
        assert!(quota_windows_of_usage(&json!({ "status": "ERROR" })).is_empty());
    }
}
