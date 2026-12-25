//! 使用量と、文脈の大きさの読み取り。

use acz_provider_traits::{ContextUsage, Usage};
use serde_json::Value;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Totals {
    input: Option<i64>,
    cached: Option<i64>,
    output: Option<i64>,
    cache_write: Option<i64>,
}

impl Totals {
    pub(super) fn of(value: &Value) -> Self {
        let number = |key: &str| value.get(key).and_then(Value::as_i64);
        Self {
            input: number("inputTokens"),
            cached: number("cachedInputTokens"),
            output: number("outputTokens"),
            cache_write: number("cacheWriteInputTokens"),
        }
    }

    /// 前の累計からの増分。前の値が無い欄は、いまの値をそのまま使う。
    pub(super) fn since(&self, earlier: &Totals) -> Totals {
        let diff = |now: Option<i64>, before: Option<i64>| {
            now.map(|now| (now - before.unwrap_or(0)).max(0))
        };
        Totals {
            input: diff(self.input, earlier.input),
            cached: diff(self.cached, earlier.cached),
            output: diff(self.output, earlier.output),
            cache_write: diff(self.cache_write, earlier.cache_write),
        }
    }

    /// 使用量にする。Codex の入力トークンはキャッシュから読んだ分を含むので、分けて数える。
    pub(super) fn usage(&self, model: Option<String>) -> Usage {
        Usage {
            model,
            input_tokens: match (self.input, self.cached) {
                (Some(input), Some(cached)) => Some((input - cached).max(0)),
                (input, _) => input,
            },
            output_tokens: self.output,
            cache_read_tokens: self.cached,
            cache_write_tokens: self.cache_write,
            cost_usd: None,
        }
    }
}

pub(super) fn context_of(usage: &Value) -> Option<ContextUsage> {
    ContextUsage::new(
        usage["last"]["totalTokens"].as_i64()?,
        usage["modelContextWindow"].as_i64()?,
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn context_reads_only_the_latest_report() {
        let mut value = json!({"total":{"totalTokens":5000},"modelContextWindow":1000});
        assert_eq!(context_of(&value), None);
        value["last"] = json!({"totalTokens":55});
        assert_eq!(context_of(&value), ContextUsage::new(55, 1000));
        for invalid in [Value::Null, json!(0), json!(-1)] {
            value["modelContextWindow"] = invalid;
            assert_eq!(context_of(&value), None);
        }
    }

    #[test]
    fn usage_is_counted_as_increments_and_cached_input_is_separated() {
        let first =
            Totals::of(&json!({ "inputTokens": 100, "cachedInputTokens": 40, "outputTokens": 10 }));
        let usage = first.usage(Some("m".into()));
        assert_eq!(
            usage.input_tokens,
            Some(60),
            "キャッシュから読んだ分は入力から除く"
        );
        assert_eq!(usage.cache_read_tokens, Some(40));
        assert_eq!(usage.cache_write_tokens, None, "報告されない欄は None");
        assert_eq!(usage.cost_usd, None);

        let second =
            Totals::of(&json!({ "inputTokens": 250, "cachedInputTokens": 90, "outputTokens": 25 }));
        let increment = second.since(&first).usage(None);
        assert_eq!(increment.input_tokens, Some(100));
        assert_eq!(increment.cache_read_tokens, Some(50));
        assert_eq!(increment.output_tokens, Some(15));

        assert!(Totals::of(&json!({})).usage(None).is_unreported());
    }
}
