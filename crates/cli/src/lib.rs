//! エージェントがアプリと協調するための、ローカルの制御 API と CLI（`acz`）。
//!
//! エージェントは MCP ではなく、シェルから `acz` を呼ぶ。CLI は起動時に渡された
//! 環境変数の接続先とトークンで、サーバーのローカル口にある `/agent/v1/<command>` を呼ぶ。
//! どのコマンドを使えるかは、トークンに結び付いた役割でサーバーが決める。
//! このクレートには、コマンドの定義、役割ごとの権限表、CLI の引数の解釈がある。

mod cli;
mod permissions;
pub mod push;
pub mod terminal;
pub mod version;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use cli::{CliError, Invocation, parse_args, usage_text};
pub use permissions::{Forbidden, authorize};

/// サーバーの接続先。ローカル口の URL。
pub const ENV_URL: &str = "ACZ_URL";
/// スレッドごとに発行される、有効期間の短いトークン。
pub const ENV_TOKEN: &str = "ACZ_TOKEN";
/// 呼び出し元のスレッド。
pub const ENV_THREAD_ID: &str = "ACZ_THREAD_ID";
/// スレッド ID を運ぶ HTTP ヘッダ。
pub const HEADER_THREAD_ID: &str = "x-acz-thread";

pub const API_PREFIX: &str = "/agent/v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AgentCommand {
    Notify,
    Ask,
    Read,
    Spawn,
    Send,
    Status,
    Wait,
    Stop,
    /// 直接やり取りできる、ほかのスレッドの一覧。
    Peers,
    /// ピアへ、直接メッセージを送る。
    Message,
}

impl AgentCommand {
    pub const ALL: &'static [AgentCommand] = &[
        AgentCommand::Notify,
        AgentCommand::Ask,
        AgentCommand::Read,
        AgentCommand::Spawn,
        AgentCommand::Send,
        AgentCommand::Status,
        AgentCommand::Wait,
        AgentCommand::Stop,
        AgentCommand::Peers,
        AgentCommand::Message,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AgentCommand::Notify => "notify",
            AgentCommand::Ask => "ask",
            AgentCommand::Read => "read",
            AgentCommand::Spawn => "spawn",
            AgentCommand::Send => "send",
            AgentCommand::Status => "status",
            AgentCommand::Wait => "wait",
            AgentCommand::Stop => "stop",
            AgentCommand::Peers => "peers",
            AgentCommand::Message => "message",
        }
    }

    /// 読むだけのコマンドか。読むだけのコマンドは GET で、それ以外は POST で呼ぶ。
    pub fn is_read_only(self) -> bool {
        matches!(self, AgentCommand::Peers)
    }

    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|c| c.as_str() == text)
    }

    /// サーバー上のパス。
    pub fn path(self) -> String {
        format!("{API_PREFIX}/{}", self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AskRequest {
    pub title: String,
    /// 問いの背景の短い説明。
    #[serde(default)]
    pub summary: Option<String>,
    /// 問いの並び。各要素は `{"question", "options"?, "recommended"?}`。
    pub questions: Value,
    /// 採用の伺いのときに付ける、採用する内容の説明。付いていると、画面は確定の前に確認を挟む。
    #[serde(default)]
    pub adoption: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadRequest {
    pub from_seq: i64,
    pub to_seq: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SpawnRequest {
    /// 起動するプロバイダ。`profile` から決まるなら省略できる。
    #[serde(default)]
    pub provider: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// 役割の名前。サーバーの設定から、プロバイダ・モデル・努力度の既定値を引く。
    #[serde(default)]
    pub profile: Option<String>,
    /// 最初の指示。先頭の部分が、子スレッドの題にもなる。
    pub prompt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SendRequest {
    pub thread: String,
    pub message: String,
}

/// ピアへの直接のメッセージ。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MessageRequest {
    pub thread: String,
    pub message: String,
}

/// `wait` の対象と、待つ時間。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WaitRequest {
    pub thread: String,
    /// 待つ秒数。省略するとサーバーの既定値。
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
}

/// `status` と `stop` の対象。`status` は省略すると自分の子スレッドすべて。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadTarget {
    #[serde(default)]
    pub thread: Option<String>,
}

/// 接続先が自分の PC の中か。トークンを外へ送らないために、CLI が送る前に確かめる。
pub fn is_loopback_url(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("http://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return false;
    }
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => authority
            .rsplit_once(':')
            .map_or(authority, |(host, _)| host),
    };
    matches!(host, "127.0.0.1" | "localhost" | "::1")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_names_round_trip() {
        for command in AgentCommand::ALL {
            assert_eq!(AgentCommand::parse(command.as_str()), Some(*command));
        }
        assert_eq!(AgentCommand::Read.path(), "/agent/v1/read");
        assert_eq!(AgentCommand::parse("delete-everything"), None);
    }

    #[test]
    fn only_loopback_urls_are_accepted() {
        assert!(is_loopback_url("http://127.0.0.1:4420"));
        assert!(is_loopback_url("http://localhost:4420/"));
        assert!(is_loopback_url("http://[::1]:4420"));
        assert!(!is_loopback_url("https://127.0.0.1:4420"));
        assert!(!is_loopback_url("http://example.com"));
        assert!(!is_loopback_url("http://127.0.0.1.example.com"));
        assert!(!is_loopback_url("http://127.0.0.1@example.com"));
        assert!(!is_loopback_url("http://192.168.1.10:4420"));
    }
}
