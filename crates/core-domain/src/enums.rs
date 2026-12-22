use serde::{Deserialize, Serialize};

/// DB の TEXT 列と 1 対 1 に対応する列挙を定義する。
/// `as_str` の値は SQLite の CHECK 制約と一致させること。
macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
        pub enum $name {
            $(#[serde(rename = $text)] $variant),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub fn as_str(self) -> &'static str {
                match self { $($name::$variant => $text),+ }
            }

            pub fn parse(text: &str) -> Option<Self> {
                match text { $($text => Some($name::$variant),)+ _ => None }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

text_enum! {
    /// スレッドの役割。エージェント用トークンの権限もこの値で決まる。
    ThreadRole {
        Coordinator => "coordinator",
        Worker => "worker",
        Reviewer => "reviewer",
        Free => "free",
    }
}

text_enum! {
    ThreadStatus {
        Active => "active",
        Idle => "idle",
        Archived => "archived",
    }
}

text_enum! {
    ProviderKind {
        Acp => "acp",
        ClaudeNative => "claude-native",
        CodexNative => "codex-native",
    }
}

text_enum! {
    AgentRunStatus {
        Running => "running",
        Idle => "idle",
        RateLimited => "rate_limited",
        Stopped => "stopped",
        Failed => "failed",
    }
}

text_enum! {
    /// 使用量 1 件の状態。値が取れなかった記録は `NotReported` とし、0 では埋めない。
    UsageStatus {
        Reported => "reported",
        NotReported => "not_reported",
        Invalid => "invalid",
    }
}

text_enum! {
    ApprovalKind {
        ToolPermission => "tool_permission",
        Question => "question",
    }
}

text_enum! {
    ApprovalState {
        Open => "open",
        Answered => "answered",
        Cancelled => "cancelled",
    }
}

/// `thread_events.kind` の既知の値。未知の種類も保存できるよう、列自体は自由な文字列にしている。
pub mod event_kind {
    pub const USER_MESSAGE: &str = "user_message";
    pub const ASSISTANT_MESSAGE: &str = "assistant_message";
    pub const TOOL_CALL: &str = "tool_call";
    pub const TOOL_RESULT: &str = "tool_result";
    pub const HISTORY_RESTORED: &str = "history_restored";
    pub const HANDOFF_INJECTED: &str = "handoff_injected";
    pub const SYSTEM_NOTICE: &str = "system_notice";
    pub const APPROVAL_OPENED: &str = "approval_opened";
    pub const APPROVAL_RESOLVED: &str = "approval_resolved";
    pub const QUESTION_ANSWERED: &str = "question_answered";
    pub const THREAD_SPAWNED: &str = "thread_spawned";
    pub const PROVIDER_SELECTED: &str = "provider_selected";
    pub const RATE_LIMIT_REACHED: &str = "rate_limit_reached";
    pub const AUTO_FALLBACK_SCHEDULED: &str = "auto_fallback_scheduled";
    pub const THREAD_STOPPED: &str = "thread_stopped";
    /// 画像が添付のために保存された。中身は ID、種類、ファイル名、大きさだけ。
    pub const ATTACHMENT_UPLOADED: &str = "attachment_uploaded";
    pub const THREAD_PROMOTED: &str = "thread_promoted";
    /// 会話を巻き戻した。`to_seq` より後で、このイベントより前の記録は、取り消したものとして扱う。
    pub const CONVERSATION_REWOUND: &str = "conversation_rewound";
    /// ほかのスレッドから分岐して作った。これより前の記録は、分岐元から写したもの。
    pub const THREAD_FORKED: &str = "thread_forked";
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_round_trips() {
        for role in ThreadRole::ALL {
            assert_eq!(ThreadRole::parse(role.as_str()), Some(*role));
        }
        assert_eq!(ProviderKind::ClaudeNative.as_str(), "claude-native");
        assert_eq!(ThreadRole::parse("admin"), None);
    }

    #[test]
    fn serde_uses_the_same_text() {
        let json = serde_json::to_string(&AgentRunStatus::RateLimited).unwrap();
        assert_eq!(json, "\"rate_limited\"");
    }
}
