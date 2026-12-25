//! 会話の始め方ごとの呼び出しと、分岐の境界の確かめ。

use acz_provider_traits::ProviderError;
use serde_json::{Value, json};

#[derive(Clone, Copy)]
pub(super) enum Start<'a> {
    New,
    Resume(&'a str),
    Fork { source: &'a str, through: &'a str },
}

impl Start<'_> {
    pub(super) fn request(self, params: &mut Value) -> &'static str {
        match self {
            Self::New => "thread/start",
            Self::Resume(id) => {
                params["threadId"] = json!(id);
                "thread/resume"
            }
            Self::Fork { source, through } => {
                params["threadId"] = json!(source);
                params["lastTurnId"] = json!(through);
                "thread/fork"
            }
        }
    }

    // 未対応のサーバーが lastTurnId を無視しても、取り消した発言を含む
    // 履歴を次の入力に使わない。元スレッドの履歴は一切変更しない。
    pub(super) fn validate(self, thread: &Value) -> Result<(), ProviderError> {
        let Self::Fork { source, through } = self else {
            return Ok(());
        };
        let id = thread["id"].as_str().unwrap_or_default();
        let turns = thread["turns"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let exact_end = turns.split_last().is_some_and(|(last, earlier)| {
            last["id"] == through
                && last["status"] == "completed"
                && earlier.iter().all(|turn| turn["id"] != through)
        });
        if id.trim().is_empty() || id == source || thread["forkedFromId"] != source || !exact_end {
            return Err(ProviderError::Protocol(
                "Codex の分岐元と保持するターンの境界を確認できませんでした".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fork_keeps_execution_settings_and_requires_the_exact_history_boundary() {
        let launch = Start::Fork {
            source: "parent",
            through: "keep",
        };
        let mut params = json!({"sandbox":"workspace-write","approvalPolicy":"on-request","approvalsReviewer":"user","model":"chosen"});
        assert_eq!(launch.request(&mut params), "thread/fork");
        assert_eq!(
            params,
            json!({"threadId":"parent","lastTurnId":"keep","sandbox":"workspace-write","approvalPolicy":"on-request","approvalsReviewer":"user","model":"chosen"})
        );
        let good = json!({"id":"new","forkedFromId":"parent","turns":[{"id":"first","status":"completed"},{"id":"keep","status":"completed"}]});
        launch.validate(&good).unwrap();
        for (path, value) in [
            ("/id", json!("parent")),
            ("/id", json!("")),
            ("/forkedFromId", json!("other")),
            ("/forkedFromId", Value::Null),
            ("/turns", json!([])),
            ("/turns/1/id", json!("later")),
            ("/turns/0/id", json!("keep")),
            ("/turns/1/status", json!("inProgress")),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(launch.validate(&bad).is_err(), "{path}");
        }
        let mut full = good;
        full["turns"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"discarded","status":"completed"}));
        assert!(launch.validate(&full).is_err());
    }
}
