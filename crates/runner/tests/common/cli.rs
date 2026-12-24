//! 3つのプロバイダの、本物の接続と偽のCLI。

use std::sync::Arc;

use acz_fake_provider::binary;
use acz_fake_provider::harness::Script;
use acz_provider_acp::link::AgyConnector;
use acz_provider_claude::link::ClaudeConnector;
use acz_provider_codex::link::CodexConnector;
use acz_provider_traits::link::Connector;
use serde_json::{Value, json};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Kind {
    Claude,
    Codex,
    Agy,
}
use Kind::*;

pub const ALL: [Kind; 3] = [Claude, Codex, Agy];

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Claude => "claude",
            Codex => "codex",
            Agy => "agy",
        }
    }

    pub fn connector(self) -> Arc<dyn Connector> {
        match self {
            Claude => Arc::new(ClaudeConnector::new(
                binary("fake-claude"),
                Default::default(),
            )),
            Codex => Arc::new(CodexConnector::new(
                Some(binary("fake-codex")),
                Default::default(),
            )),
            Agy => Arc::new(AgyConnector::new(binary("fake-acp"), Default::default())),
        }
    }

    /// 入力を受け取り、受領を返す。agyには、受領の知らせがない。
    pub fn begin(self, script: Script) -> Script {
        match self {
            Agy => script.then("await_input"),
            _ => script.then("await_input").then("ack"),
        }
    }
}

pub fn text(words: &str) -> Value {
    json!({ "do": "say", "text": words })
}
