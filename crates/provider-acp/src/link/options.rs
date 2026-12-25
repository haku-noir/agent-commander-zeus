//! セッションの設定の選択肢（モデル、努力度）。

use serde_json::Value;

use super::text_of;

/// セッションの設定の選択肢 1 つ（モデル、努力度など）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ConfigOption {
    pub(super) id: String,
    pub(super) current: Option<String>,
    /// 選べる値と、その表示名。
    pub(super) choices: Vec<(String, String)>,
}

impl ConfigOption {
    fn of(option: &Value) -> Option<Self> {
        let mut choices = Vec::new();
        // 選択肢は、そのまま並ぶことも、組に分かれて並ぶこともある。
        fn collect(items: &Value, choices: &mut Vec<(String, String)>) {
            for item in items.as_array().into_iter().flatten() {
                if item.get("options").is_some() {
                    collect(&item["options"], choices);
                } else if let Some(value) = text_of(item, "value") {
                    let name = text_of(item, "name").unwrap_or_else(|| value.clone());
                    choices.push((value, name));
                }
            }
        }
        collect(&option["options"], &mut choices);
        Some(Self {
            id: text_of(option, "id")?,
            current: text_of(option, "currentValue"),
            choices,
        })
    }

    /// 指定に合う値を選ぶ。値そのもの、または大文字小文字を無視した値・表示名で探す。
    pub(super) fn resolve(&self, wanted: &str) -> Option<&str> {
        let exact = self.choices.iter().find(|(value, _)| value == wanted);
        exact
            .or_else(|| {
                self.choices.iter().find(|(value, name)| {
                    value.eq_ignore_ascii_case(wanted) || name.eq_ignore_ascii_case(wanted)
                })
            })
            .map(|(value, _)| value.as_str())
    }
}

/// セッションの設定のうち、このアプリが扱うもの。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct ConfigOptions {
    pub(super) model: Option<ConfigOption>,
    pub(super) effort: Option<ConfigOption>,
}

impl ConfigOptions {
    /// `session/new` などの応答の `configOptions` を読む。
    pub(super) fn of(config_options: &Value) -> Self {
        let mut found = Self::default();
        for option in config_options.as_array().into_iter().flatten() {
            let id = option["id"].as_str().unwrap_or_default();
            let category = option["category"].as_str().unwrap_or_default();
            let slot = if category == "model" || id == "model" {
                &mut found.model
            } else if category == "thought_level"
                || matches!(
                    id,
                    "effort" | "reasoning" | "reasoning_effort" | "thought_level"
                )
            {
                &mut found.effort
            } else {
                continue;
            };
            if slot.is_none() {
                *slot = ConfigOption::of(option);
            }
        }
        found
    }

    pub(super) fn current(&self) -> (Option<String>, Option<String>) {
        let current = |option: &Option<ConfigOption>| option.as_ref()?.current.clone();
        (current(&self.model), current(&self.effort))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn config_options_are_found_by_category_or_id() {
        let options = ConfigOptions::of(&json!([
            { "id": "mode", "category": "mode", "currentValue": "ask", "options": [] },
            { "id": "m", "category": "model", "currentValue": "a", "options": [
                { "value": "a", "name": "Model A" }, { "value": "b", "name": "Model B" } ] },
            { "id": "reasoning", "currentValue": "low", "options": [
                { "group": "g", "name": "G", "options": [
                    { "value": "low", "name": "Low" }, { "value": "high", "name": "High" } ] } ] },
        ]));
        let model = options.model.clone().unwrap();
        assert_eq!(model.id, "m");
        assert_eq!(model.current.as_deref(), Some("a"));
        assert_eq!(model.resolve("b"), Some("b"));
        assert_eq!(model.resolve("model b"), Some("b"));
        assert_eq!(model.resolve("c"), None);
        let effort = options.effort.clone().unwrap();
        assert_eq!(effort.id, "reasoning");
        assert_eq!(effort.resolve("HIGH"), Some("high"));
        assert_eq!(options.current(), (Some("a".into()), Some("low".into())));

        // 設定の無いエージェントでは、どちらも無い。
        assert_eq!(ConfigOptions::of(&Value::Null), ConfigOptions::default());
        assert_eq!(ConfigOptions::default().current(), (None, None));
    }
}
