//! `claude` の知らせから、使用量、利用枠、文脈の大きさ、分岐の位置を読み取る。

use acz_provider_traits::quota::{FIVE_HOUR_MINS, WEEKLY_MINS, epoch_to_ms};
use acz_provider_traits::{ContextUsage, ProviderQuotaSnapshot, QuotaStatus, QuotaWindow, Usage};
use serde_json::Value;

use super::{text_of, valid_id};

/// 利用上限に達したことを示す文面か。
pub(super) fn looks_like_limit(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["usage limit", "rate limit", "limit reached", "quota"]
        .iter()
        .any(|phrase| lower.contains(phrase))
}

fn integer(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_i64)
}

/// `result` の行から、モデルごとの使用量を取り出す。無い欄は `None` のままにする。
pub(super) fn usages_of(result: &Value) -> Vec<Usage> {
    if let Some(models) = result.get("modelUsage").and_then(Value::as_object)
        && !models.is_empty()
    {
        return models
            .iter()
            .map(|(model, usage)| Usage {
                model: Some(model.clone()),
                input_tokens: integer(usage, "inputTokens"),
                output_tokens: integer(usage, "outputTokens"),
                cache_read_tokens: integer(usage, "cacheReadInputTokens"),
                cache_write_tokens: integer(usage, "cacheCreationInputTokens"),
                cost_usd: usage.get("costUSD").and_then(Value::as_f64),
            })
            .collect();
    }
    // モデル別の内訳が無いときは、全体の値を 1 件として渡す。
    let usage = result.get("usage").cloned().unwrap_or(Value::Null);
    vec![Usage {
        model: None,
        input_tokens: integer(&usage, "input_tokens"),
        output_tokens: integer(&usage, "output_tokens"),
        cache_read_tokens: integer(&usage, "cache_read_input_tokens"),
        cache_write_tokens: integer(&usage, "cache_creation_input_tokens"),
        cost_usd: result.get("total_cost_usd").and_then(Value::as_f64),
    }]
}

/// 利用枠の種類の名前から、画面に出す名前と、枠の長さ（分）を決める。
fn quota_label(kind: &str) -> (String, Option<i64>) {
    match kind {
        "five_hour" => ("5h".into(), Some(FIVE_HOUR_MINS)),
        "seven_day" => ("weekly".into(), Some(WEEKLY_MINS)),
        other if other.starts_with("seven_day_") => (
            format!("weekly ({})", &other["seven_day_".len()..]),
            Some(WEEKLY_MINS),
        ),
        other => (other.to_string(), None),
    }
}

/// 利用枠 1 つぶんの知らせを読む。使った割合は 0〜1 の比で届くので、百分率にする。
fn quota_window(kind: &str, info: &Value) -> QuotaWindow {
    let (label, window_mins) = quota_label(kind);
    let used_percent = info
        .get("utilization")
        .and_then(Value::as_f64)
        .map(|ratio| ratio * 100.0);
    let status = match info.get("status").and_then(Value::as_str) {
        Some("rejected") => QuotaStatus::Exhausted,
        Some("allowed_warning") => QuotaStatus::Warning,
        Some("allowed") => QuotaStatus::Ok,
        _ => QuotaStatus::of_percent(used_percent),
    };
    QuotaWindow {
        label,
        window_mins,
        used_percent,
        resets_at_ms: info
            .get("resetsAt")
            .and_then(Value::as_i64)
            .map(epoch_to_ms),
        status,
    }
}

/// `rate_limit_event` の行から、知らせてきた利用枠だけを取り出す。
pub(super) fn quota_windows_of(line: &Value) -> Vec<QuotaWindow> {
    let info = &line["rate_limit_info"];
    if let Some(windows) = info.get("unifiedWindows").and_then(Value::as_object)
        && !windows.is_empty()
    {
        return windows
            .iter()
            .filter(|(_, window)| window.is_object())
            .map(|(kind, window)| quota_window(kind, window))
            .collect();
    }
    match info.get("rateLimitType").and_then(Value::as_str) {
        Some(kind) => vec![quota_window(kind, info)],
        None => Vec::new(),
    }
}

/// まだ何も知らされていないときの利用枠。
pub(super) fn unknown_quota() -> ProviderQuotaSnapshot {
    ProviderQuotaSnapshot {
        provider: "claude".into(),
        windows: vec![
            QuotaWindow::unknown("5h", Some(FIVE_HOUR_MINS)),
            QuotaWindow::unknown("weekly", Some(WEEKLY_MINS)),
        ],
        observed_at_ms: 0,
        source: "rate_limit_event".into(),
    }
}

/// 主会話の直近の入力。子エージェントや result の累計は混ぜない。
#[derive(Default)]
pub(super) struct LastInput(Option<(String, i64)>);

impl LastInput {
    /// 文脈の大きさを伝える行なら、その値。分からなくなったときは `Some(None)`。
    pub(super) fn observe(&mut self, line: &Value) -> Option<Option<ContextUsage>> {
        if !line["parent_tool_use_id"].is_null() {
            return None;
        }
        match line["type"].as_str()? {
            "assistant" => {
                let message = &line["message"];
                let usage = &message["usage"];
                self.0 = (|| {
                    let model = text_of(message, "model")?;
                    let mut used = 0_i64;
                    for field in [
                        "input_tokens",
                        "cache_creation_input_tokens",
                        "cache_read_input_tokens",
                    ] {
                        used = used.checked_add(integer(usage, field).filter(|n| *n >= 0)?)?;
                    }
                    Some((model, used))
                })();
                None
            }
            "system" if line["subtype"] == "compact_boundary" => {
                self.0 = None;
                Some(None)
            }
            "result" => {
                let context = self.0.take().and_then(|(model, used)| {
                    let limit = integer(&line["modelUsage"][&model], "contextWindow")?;
                    ContextUsage::new(used, limit)
                });
                Some(context)
            }
            _ => None,
        }
    }
}

/// 分岐点は result.uuid ではなく主会話の最後の assistant.uuid。
pub(super) fn observe_message(line: &Value, point: &mut Option<String>) {
    if line["parent_tool_use_id"].is_null() {
        match line["type"].as_str() {
            Some("assistant") => *point = text_of(line, "uuid").filter(|id| valid_id(id)),
            Some("user") => *point = None,
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn completed_boundary_uses_only_the_last_main_assistant_uuid() {
        let mut b = None;
        observe_message(&json!({"type":"assistant","uuid":"earlier"}), &mut b);
        observe_message(&json!({"type":"assistant","uuid":"kept"}), &mut b);
        observe_message(
            &json!({"type":"assistant","uuid":"child","parent_tool_use_id":"tool"}),
            &mut b,
        );
        observe_message(&json!({"type":"result","uuid":"result-id"}), &mut b);
        assert_eq!(b.as_deref(), Some("kept"));
        observe_message(&json!({"type":"assistant","uuid":"--resume"}), &mut b);
        assert_eq!(b, None);
    }

    #[test]
    fn context_matches_the_main_models_last_input_and_clears_on_compaction() {
        let mut input = LastInput::default();
        let mut assistant = json!({"type":"assistant","message":{"model":"p","usage":{"input_tokens":13,"cache_creation_input_tokens":5,"cache_read_input_tokens":20}}});
        let result =
            json!({"type":"result","modelUsage":{"p":{"contextWindow":1234,"inputTokens":777}}});
        let empty = Some(None);
        input.observe(&assistant);
        input.observe(&json!({"type":"assistant","parent_tool_use_id":"child"}));
        assert_eq!(input.observe(&result), Some(ContextUsage::new(38, 1234)));
        assert_eq!(input.observe(&result), empty);
        input.observe(&assistant);
        assert_eq!(
            input.observe(&json!({"type":"system","subtype":"compact_boundary"})),
            empty
        );
        assert_eq!(input.observe(&result), empty);
        assistant["message"]["usage"]["cache_read_input_tokens"] = Value::Null;
        input.observe(&assistant);
        assert_eq!(input.observe(&result), empty);
    }

    #[test]
    fn usage_keeps_missing_values_as_none() {
        let usages = usages_of(&json!({
            "type": "result", "subtype": "success", "is_error": false, "result": "ok",
            "total_cost_usd": 0.5,
            "modelUsage": {
                "model-a": { "inputTokens": 10, "outputTokens": 2, "cacheReadInputTokens": 3,
                             "cacheCreationInputTokens": 4, "costUSD": 0.4 },
                "model-b": { "inputTokens": 1 }
            }
        }));
        assert_eq!(usages.len(), 2);
        assert_eq!(usages[0].model.as_deref(), Some("model-a"));
        assert_eq!(
            (usages[0].cache_read_tokens, usages[0].cache_write_tokens),
            (Some(3), Some(4))
        );
        assert_eq!(usages[0].cost_usd, Some(0.4));
        assert_eq!(usages[1].input_tokens, Some(1));
        assert_eq!(usages[1].output_tokens, None, "無い欄を 0 にしない");
        assert_eq!(usages[1].cost_usd, None);

        // 内訳も合計も無ければ、何も報告されなかったことになる。
        let bare = usages_of(&json!({ "type": "result", "is_error": false }));
        assert!(bare[0].is_unreported());
    }

    #[test]
    fn rate_limit_events_become_quota_windows() {
        // 枠が 1 つだけ知らされる形。使った割合は比で届く。
        let single = json!({ "type": "rate_limit_event", "rate_limit_info": {
            "status": "allowed_warning", "rateLimitType": "five_hour",
            "utilization": 0.8, "resetsAt": 1_800_000_000 } });
        let windows = quota_windows_of(&single);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].label, "5h");
        assert_eq!(windows[0].window_mins, Some(FIVE_HOUR_MINS));
        assert_eq!(windows[0].used_percent, Some(80.0));
        assert_eq!(windows[0].resets_at_ms, Some(1_800_000_000_000));
        assert_eq!(windows[0].status, QuotaStatus::Warning);

        // 枠がまとめて知らされる形。
        let unified = json!({ "type": "rate_limit_event", "rate_limit_info": {
            "status": "allowed", "unifiedWindows": {
                "five_hour": { "utilization": 0.25, "resetsAt": 1_800_000_000 },
                "seven_day": { "utilization": 1.0, "resetsAt": 1_800_600_000, "status": "rejected" } } } });
        let windows = quota_windows_of(&unified);
        let weekly = windows.iter().find(|w| w.label == "weekly").unwrap();
        assert_eq!(weekly.window_mins, Some(WEEKLY_MINS));
        assert_eq!(weekly.used_percent, Some(100.0));
        assert_eq!(weekly.status, QuotaStatus::Exhausted);
        let five_hour = windows.iter().find(|w| w.label == "5h").unwrap();
        assert_eq!(five_hour.used_percent, Some(25.0));
        assert_eq!(five_hour.status, QuotaStatus::Ok);

        // 割合や時刻が無ければ、分からないままにする。
        let bare = json!({ "rate_limit_info": { "rateLimitType": "seven_day_opus" } });
        let windows = quota_windows_of(&bare);
        assert_eq!(windows[0].label, "weekly (opus)");
        assert_eq!(windows[0].used_percent, None);
        assert_eq!(windows[0].resets_at_ms, None);
        assert_eq!(windows[0].status, QuotaStatus::Unknown);
        assert!(
            quota_windows_of(&json!({ "rate_limit_info": { "status": "allowed" } })).is_empty()
        );

        // 知らされる前は、5 時間と週間の枠が、どちらも分からない。
        let unknown = unknown_quota();
        assert_eq!(unknown.windows.len(), 2);
        assert!(unknown.windows.iter().all(|w| w.used_percent.is_none()));
    }
}
