//! 台本の読み取りと、始める前の確かめ。1 行に 1 つの動きを書く。

use serde::{Deserialize, Serialize};

use crate::Provider;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Completed,
    Failed,
    Interrupted,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SteerMode {
    #[default]
    Accept,
    Reject,
    /// 返事をしない。受け取ったか分からない形。
    Silent,
}

/// 1 行の動き。
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(tag = "do", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    /// ここから次の `launch` までは、`n` 回目に開いた会話だけの動き。
    Launch {
        n: u32,
    },
    Options {
        /// `false` なら、`command_lifecycle` を出さない版の Claude。
        lifecycle: Option<bool>,
        /// 中断の要求に応じない。
        #[serde(default)]
        ignore_interrupt: bool,
        /// `false` なら、応答の終わりを会話の記録に書かない（Codex）。
        rollout: Option<bool>,
    },
    AwaitInput {
        /// 受け取ったことを何も出さない。
        #[serde(default)]
        silent: bool,
    },
    Ack {
        /// 読んだとする入力。届いた順の番号（1 から）。
        inputs: Option<Vec<usize>>,
    },
    Say {
        text: Option<String>,
        chunks: Option<Vec<String>>,
    },
    Tool {
        command: Option<String>,
        path: Option<String>,
        #[serde(default)]
        output: String,
        #[serde(default)]
        error: bool,
    },
    Ask {
        command: Option<String>,
        path: Option<String>,
        /// フックが許可しても、CLI が自分の確認（`can_use_tool`）を出す（Claude）。
        #[serde(default)]
        even_if_hook_allows: bool,
        /// `<サーバー>/<道具>`。MCP の道具の許可を求める（Codex）。
        mcp: Option<String>,
        /// 囲いの外で動かしたいわけ（Codex）。
        outside: Option<String>,
    },
    OnAllow {},
    OnDeny {},
    End {},
    Run {
        argv: Vec<String>,
    },
    Usage {
        input_tokens: i64,
        output_tokens: i64,
        #[serde(default)]
        cached_tokens: i64,
        context_window: Option<i64>,
    },
    Quota {
        used_percent: f64,
        resets_at: i64,
    },
    Limit {
        resets_at: Option<i64>,
    },
    CompactBegin {},
    CompactEnd {
        #[serde(default)]
        failed: bool,
    },
    SteerPolicy {
        mode: SteerMode,
        message: Option<String>,
    },
    SelfStart {},
    /// 裏の処理の一覧が変わった（Claude）。
    Background {
        running: u32,
    },
    /// 後で自分から始める予約を作る。`cancel` なら、前に作った予約を消す（Claude）。
    Book {
        #[serde(default)]
        cancel: bool,
    },
    Complete {
        inputs: Option<Vec<usize>>,
        #[serde(default)]
        wrong_id: bool,
        status: Option<Status>,
    },
    SafetyStop {
        message: Option<String>,
        status: Option<Status>,
    },
    Wait {
        ms: Option<u64>,
        file: Option<String>,
    },
    Stderr {
        text: String,
    },
    Exit {
        #[serde(default)]
        code: i32,
    },
    /// 強制終了、中断、標準入力が閉じるまで、ここで止まる。
    Hold {},
}

impl Action {
    /// そのプロバイダの実物にない動きなら、理由を返す。
    fn unsupported(&self, provider: Provider) -> Option<&'static str> {
        use Provider::{Acp, Claude, Codex};
        match self {
            Action::Ack { .. } if provider == Acp => Some("agy は受領を知らせません"),
            Action::CompactBegin {} | Action::CompactEnd { .. } if provider == Acp => {
                Some("agy は圧縮を知らせません")
            }
            Action::Quota { .. } if provider == Acp => Some("agy は利用枠を知らせません"),
            Action::SteerPolicy { .. } if provider != Codex => {
                Some("差し込みを断るのは Codex だけです")
            }
            Action::Ask {
                even_if_hook_allows: true,
                ..
            } if provider != Claude => Some("フックがあるのは Claude だけです"),
            Action::Ask { mcp, outside, .. }
                if provider != Codex && (mcp.is_some() || outside.is_some()) =>
            {
                Some("mcp と outside は Codex だけの指定です")
            }
            Action::SafetyStop { .. } if provider != Codex => {
                Some("安全の仕組みによる打ち切りは Codex だけです")
            }
            Action::Background { .. } | Action::Book { .. } if provider != Claude => {
                Some("裏の処理の一覧と予約が見えるのは Claude だけです")
            }
            Action::SelfStart {} if provider != Claude => {
                Some("入力なしで始まる応答が見えるのは Claude だけです")
            }
            Action::Options {
                lifecycle: Some(_), ..
            } if provider != Claude => Some("lifecycle は Claude だけの指定です"),
            Action::Options {
                rollout: Some(_), ..
            } if provider != Codex => Some("rollout は Codex だけの指定です"),
            _ => None,
        }
    }

    fn invalid(&self) -> Option<&'static str> {
        match self {
            Action::Say { text, chunks } if text.is_some() == chunks.is_some() => {
                Some("text か chunks の一方を指定します")
            }
            Action::Tool { command, path, .. } if command.is_some() == path.is_some() => {
                Some("command か path の一方を指定します")
            }
            Action::Ask {
                command, path, mcp, ..
            } if [command, path, mcp].iter().filter(|f| f.is_some()).count() != 1 => {
                Some("command、path、mcp のどれか一つを指定します")
            }
            Action::Wait { ms, file } if ms.is_some() == file.is_some() => {
                Some("ms か file の一方を指定します")
            }
            Action::Run { argv } if argv.is_empty() => Some("argv が空です"),
            Action::Launch { n: 0 } => Some("launch の番号は 1 からです"),
            _ => None,
        }
    }
}

/// 行の番号と、動き。
pub type Line = (usize, Action);

/// 台本を読む。誤りがあれば、行の番号を付けて返し、1 つも実行しない。
pub fn parse(text: &str, provider: Provider) -> Result<Vec<Line>, String> {
    let mut lines = Vec::new();
    // 開いている `ask` の分岐。中身は、始まった行と、`on_deny` を過ぎたか。
    let mut branch: Option<(usize, bool)> = None;
    let mut previous_was_ask = false;
    for (index, raw) in text.lines().enumerate() {
        let number = index + 1;
        let raw = raw.trim().trim_start_matches('\u{feff}');
        if raw.is_empty() {
            continue;
        }
        let fail = |why: &str| format!("台本の {number} 行目: {why}");
        let action: Action = serde_json::from_str(raw).map_err(|e| fail(&e.to_string()))?;
        if let Some(why) = action.invalid().or_else(|| action.unsupported(provider)) {
            return Err(fail(why));
        }
        match action {
            Action::OnAllow {} => match branch {
                None if previous_was_ask => branch = Some((number, false)),
                _ => return Err(fail("on_allow は ask のすぐ後に書きます")),
            },
            Action::OnDeny {} => match branch {
                None if previous_was_ask => branch = Some((number, true)),
                Some((start, false)) => branch = Some((start, true)),
                _ => return Err(fail("on_deny は ask の分岐の中に書きます")),
            },
            Action::End {} => {
                if branch.take().is_none() {
                    return Err(fail("対応する on_allow か on_deny がありません"));
                }
            }
            Action::Launch { .. } if branch.is_some() => {
                return Err(fail("分岐の中に launch は書けません"));
            }
            _ => {}
        }
        previous_was_ask = matches!(action, Action::Ask { .. });
        lines.push((number, action));
    }
    if let Some((start, _)) = branch {
        return Err(format!("台本の {start} 行目: 分岐が end で閉じていません"));
    }
    Ok(lines)
}

/// `open` 回目に開いた会話の動きを取り出す。最初の `launch` より前は、毎回実行する。
/// 実行する行が一つもない会話は、誤りにする。
pub fn section(lines: &[Line], open: u32) -> Result<Vec<Line>, String> {
    let mut picked = Vec::new();
    let (mut inside, mut found, mut any) = (true, false, false);
    for (number, action) in lines {
        match action {
            Action::Launch { n } => {
                inside = *n == open;
                found |= inside;
                any = true;
            }
            _ if inside => picked.push((*number, action.clone())),
            _ => {}
        }
    }
    match any && !found && picked.is_empty() {
        true => Err(format!("台本に {open} 回目の会話の節がありません")),
        false => Ok(picked),
    }
}
