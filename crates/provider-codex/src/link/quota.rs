//! 利用枠の読み取りと、分かっている様子の保ち方。

use std::sync::Mutex;

use acz_provider_traits::quota::{FIVE_HOUR_MINS, WEEKLY_MINS, epoch_to_ms};
use acz_provider_traits::{ProviderQuotaSnapshot, QuotaStatus, QuotaWindow};
use serde_json::Value;

/// 利用枠の読み取りの名前。
pub(super) const RATE_LIMITS_READ: &str = "account/rateLimits/read";

/// `rateLimits` の中の、知らせてきた利用枠だけを取り出す。
pub(super) fn quota_windows_of(rate_limits: &Value) -> Vec<QuotaWindow> {
    ["primary", "secondary"]
        .iter()
        .filter_map(|slot| {
            let window = rate_limits.get(slot).filter(|window| window.is_object())?;
            let window_mins = window.get("windowDurationMins").and_then(Value::as_i64);
            let label = match window_mins {
                Some(FIVE_HOUR_MINS) => "5h".to_string(),
                Some(WEEKLY_MINS) => "weekly".to_string(),
                _ => slot.to_string(),
            };
            let used_percent = window.get("usedPercent").and_then(Value::as_f64);
            let status = QuotaStatus::of_percent(used_percent);
            Some(QuotaWindow {
                label,
                window_mins,
                used_percent,
                resets_at_ms: window
                    .get("resetsAt")
                    .and_then(Value::as_i64)
                    .map(epoch_to_ms),
                status,
            })
        })
        .collect()
}

/// アカウントの利用枠の、いま分かっている様子。セッションをまたいで持つ。
#[derive(Default)]
pub(super) struct QuotaBook {
    known: Mutex<Option<ProviderQuotaSnapshot>>,
}

impl QuotaBook {
    /// 届いた `rateLimits` を重ねて、重ねたあとの様子を返す。枠が 1 つも無ければ `None`。
    pub(super) fn absorb(
        &self,
        rate_limits: &Value,
        source: &str,
        replace: bool,
    ) -> Option<ProviderQuotaSnapshot> {
        let windows = quota_windows_of(rate_limits);
        if windows.is_empty() {
            return None;
        }
        let update = ProviderQuotaSnapshot {
            provider: "codex".into(),
            windows,
            observed_at_ms: acz_provider_traits::quota::now_ms(),
            source: source.to_string(),
        };
        let mut known = self.known.lock().unwrap_or_else(|p| p.into_inner());
        let merged = match known.as_ref() {
            Some(earlier) if !replace => earlier.merged_with(&update),
            _ => update,
        };
        *known = Some(merged.clone());
        Some(merged)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn rate_limit_snapshots_become_quota_windows() {
        let full = json!({
            "primary": { "usedPercent": 42, "windowDurationMins": 300, "resetsAt": 1_800_000_000 },
            "secondary": { "usedPercent": 100, "windowDurationMins": 10080, "resetsAt": null },
        });
        let windows = quota_windows_of(&full);
        assert_eq!(windows[0].label, "5h");
        assert_eq!(windows[0].used_percent, Some(42.0));
        assert_eq!(windows[0].resets_at_ms, Some(1_800_000_000_000));
        assert_eq!(windows[0].status, QuotaStatus::Ok);
        assert_eq!(windows[1].label, "weekly");
        assert_eq!(windows[1].resets_at_ms, None);
        assert_eq!(windows[1].status, QuotaStatus::Exhausted);

        // 長さの分からない枠は、位置の名前で呼ぶ。無い枠は作らない。
        let sparse = json!({ "primary": { "usedPercent": 5 }, "secondary": null });
        let windows = quota_windows_of(&sparse);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].label, "primary");
        assert_eq!(windows[0].window_mins, None);
        assert!(quota_windows_of(&Value::Null).is_empty());

        // 変わった枠だけの知らせは、前に分かっていた分に重ねる。
        let book = QuotaBook::default();
        assert!(book.absorb(&Value::Null, "read", true).is_none());
        book.absorb(&full, "read", true).unwrap();
        let update = json!({ "primary": { "usedPercent": 55, "windowDurationMins": 300 } });
        let merged = book.absorb(&update, "updated", false).unwrap();
        assert_eq!(merged.source, "updated");
        assert_eq!(merged.windows[0].used_percent, Some(55.0));
        assert_eq!(merged.windows[1].used_percent, Some(100.0));
    }
}
