//! 会話の保存。再開と分岐と指示欄を、起動をまたいで再現する。

use std::path::Path;

use serde::{Deserialize, Serialize};

use super::record::write_whole;
use crate::Provider;

/// 終わった応答。
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Past {
    pub turn: String,
    /// 分岐の位置に使う番号。
    pub point: String,
    pub inputs: Vec<String>,
    pub output: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Session {
    pub id: String,
    /// いま効いている指示。
    pub effective: Option<String>,
    /// 最後に起動したときに渡された指示。圧縮で効くようになる。
    pub latest: Option<String>,
    pub history: Vec<Past>,
    /// 最後に知らせた使用量（Codex）。再開すると、もう一度知らせる。
    #[serde(default)]
    pub usage: Option<serde_json::Value>,
}

pub enum Open {
    New,
    Resume(String),
    Fork { source: String, through: String },
}

fn load(dir: &Path, id: &str) -> Result<Session, String> {
    let valid = id
        .bytes()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'));
    let file = dir.join(format!("session-{id}.json"));
    std::fs::read_to_string(file)
        .ok()
        .filter(|_| valid)
        .and_then(|text| serde_json::from_str(&text).ok())
        .ok_or_else(|| "session not found".to_string())
}

impl Session {
    pub fn open(
        dir: &Path,
        provider: Provider,
        new_id: String,
        how: Open,
        instructions: Option<String>,
    ) -> Result<Self, String> {
        let session = match how {
            Open::New => Session {
                id: new_id,
                effective: instructions.clone(),
                latest: instructions,
                history: Vec::new(),
                usage: None,
            },
            Open::Resume(id) => {
                let mut session = load(dir, &id)?;
                if let Some(text) = instructions {
                    session.latest = Some(text);
                }
                // 再開で指示がすぐ替わるのは agy だけ。
                if provider == Provider::Acp {
                    session.effective = session.latest.clone();
                }
                session
            }
            Open::Fork { source, through } => {
                let mut session = load(dir, &source)?;
                let end = session
                    .history
                    .iter()
                    .position(|past| past.point == through)
                    .ok_or("fork point not found")?;
                session.history.truncate(end + 1);
                session.id = new_id;
                if let Some(text) = instructions {
                    session.latest = Some(text);
                }
                session
            }
        };
        session.save(dir);
        Ok(session)
    }

    pub fn save(&self, dir: &Path) {
        let file = dir.join(format!("session-{}.json", self.id));
        if let Ok(text) = serde_json::to_string(self) {
            let _ = write_whole(&file, &text);
        }
    }
}
