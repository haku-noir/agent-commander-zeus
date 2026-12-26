//! AI プロバイダとの接続に共通する型。接続の口は [`link`] にある。
//!
//! プロバイダごとの違い（ACP、各 CLI の独自プロトコル）は接続の中に閉じ込める。どの接続も、
//! プロバイダの公式の実行ファイルを子プロセスとして起動し、標準入出力で直接やり取りする。

pub mod link;
pub mod quota;

use serde::{Deserialize, Serialize};

pub use quota::{ProviderQuotaSnapshot, QuotaStatus, QuotaWindow};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("プロバイダの起動に失敗しました: {0}")]
    Spawn(String),
    #[error("プロバイダとの通信に失敗しました: {0}")]
    Transport(String),
    #[error("プロバイダの応答を解釈できません: {0}")]
    Protocol(String),
    /// 会話の続きを開くことを、CLI が答えて断ったか、CLI が自分で終わった。新しい会話なら開けるかもしれない。
    /// 返事がないときと、CLI を起動できないときは含まない。
    #[error("前の会話の続きを開けませんでした: {0}")]
    Resume(String),
}

/// 1 回分の使用量。プロバイダが返さなかった欄は `None` のままにし、0 にしない。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub model: Option<String>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
}

impl Usage {
    /// どの欄にも値が無いか。
    pub fn is_unreported(&self) -> bool {
        self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.cache_read_tokens.is_none()
            && self.cache_write_tokens.is_none()
            && self.cost_usd.is_none()
    }
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellOrigin {
    #[default]
    Session,
    Directory(String),
    Unknown,
    Tracked {
        call_id: Option<String>,
    },
}

/// 許可を求められている操作の中身。ツールの規則にかけるために、接続が読み取る。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolIntent {
    Shell {
        command: String,
        #[serde(default)]
        cwd: ShellOrigin,
    },
    FileRead {
        path: String,
    },
    FileSearch {
        path: String,
    },
    FileWrite {
        path: String,
    },
    FileDelete {
        path: String,
    },
    /// 中身を読み取れなかった。規則では判定できないので、必ず人に確認する。
    Other,
}

/// 直近の一回のコンテキスト。累計の使用量とは別に扱う。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsage {
    pub used: i64,
    pub limit: i64,
}

impl ContextUsage {
    pub fn new(used: i64, limit: i64) -> Option<Self> {
        (used >= 0 && limit > 0).then_some(Self { used, limit })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionPhase {
    Started,
    Completed,
    Failed,
}

/// ターンに添えるファイル。中身はアプリのデータ領域のファイルにあり、接続が送る直前に読む。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnAttachment {
    pub id: String,
    /// 保存時に検証した MIME。
    pub mime: String,
    pub filename: String,
    /// 保存したファイルの絶対パス。
    pub path: String,
}

impl TurnAttachment {
    pub fn is_image(&self) -> bool {
        self.mime.starts_with("image/")
    }
    pub fn is_audio(&self) -> bool {
        self.mime.starts_with("audio/")
    }
    pub fn is_pdf(&self) -> bool {
        self.mime == "application/pdf"
    }
    pub fn is_text_like(&self) -> bool {
        self.mime.starts_with("text/")
            || matches!(
                self.mime.as_str(),
                "application/json" | "application/toml" | "application/yaml" | "application/xml"
            )
    }
    pub fn fits(&self, max_bytes: u64) -> bool {
        std::fs::metadata(&self.path).is_ok_and(|m| m.len() <= max_bytes)
    }
    pub fn read_utf8_if_small(&self, max_bytes: usize) -> Option<String> {
        use std::io::Read;
        if !self.is_text_like() || !self.fits(max_bytes as u64) {
            return None;
        }
        let mut text = String::new();
        std::fs::File::open(&self.path)
            .ok()?
            .take((max_bytes as u64).saturating_add(1))
            .read_to_string(&mut text)
            .ok()?;
        (text.len() <= max_bytes && !text.contains('\0')).then_some(text)
    }
    pub fn append_hint(&self, text: &mut String) {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&format!(
            "[添付ファイル: {} ({}) パス: {}]",
            self.filename, self.mime, self.path
        ));
    }

    /// ファイルを読んで、base64 にする。
    pub fn read_base64(&self) -> Result<String, ProviderError> {
        std::fs::read(&self.path)
            .map(|bytes| encode_base64(&bytes))
            .map_err(|e| ProviderError::Transport(format!("添付を読めません: {e}")))
    }
}

/// 標準の base64（詰め物あり）。
pub fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        let at = |shift: u32| TABLE[((n >> shift) & 63) as usize] as char;
        out.push(at(18));
        out.push(at(12));
        out.push(if chunk.len() > 1 { at(6) } else { '=' });
        out.push(if chunk.len() > 2 { at(0) } else { '=' });
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnInput {
    pub text: String,
    /// 添えるファイル。
    #[serde(default)]
    pub attachments: Vec<TurnAttachment>,
}

impl TurnInput {
    /// 添付順に、1 件 64 KiB、合計 128 KiB に収まるテキストだけを読み込む。
    pub fn files(&self) -> impl Iterator<Item = (&TurnAttachment, Option<String>)> {
        let mut remaining = 128 * 1024;
        self.attachments.iter().map(move |file| {
            let text = file.read_utf8_if_small(remaining.min(64 * 1024));
            remaining -= text.as_ref().map_or(0, String::len);
            (file, text)
        })
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            attachments: Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_without_values_is_unreported_not_zero() {
        let usage = Usage::default();
        assert!(usage.is_unreported());
        let json = serde_json::to_value(&usage).unwrap();
        assert!(json["input_tokens"].is_null());

        let zero = Usage {
            input_tokens: Some(0),
            ..Usage::default()
        };
        assert!(!zero.is_unreported());
    }

    #[test]
    fn base64_matches_the_standard_encoding() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(encode_base64(&[0xff, 0xfe, 0xfd]), "//79");
    }
}
