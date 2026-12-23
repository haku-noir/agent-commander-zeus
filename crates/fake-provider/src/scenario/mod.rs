//! 台本がないときの偽の CLI。
//!
//! 偽の CLI は、受け取った指示の中の `scenario:<名前>` で、どう振る舞うかを決める。
//! 本物のプロバイダも、外部のサービスも呼ばない。

pub mod acp;
pub mod claude;
pub mod codex;

use std::io::Write;

use serde_json::{Value, json};

/// 起動したときの様子を、作業フォルダのファイルに書き残す。試験がこれを読む。
pub fn record_start(provider: &str) {
    let env = |name: &str| std::env::var(name).ok();
    // スレッドのために起動されたときだけ書く（利用枠を読むための起動では書かない）。
    if env("ACZ_THREAD_ID").is_none() {
        return;
    }
    let record = json!({
        "provider": provider,
        "pid": std::process::id(),
        "args": std::env::args().skip(1).collect::<Vec<_>>(),
        "env": {
            "test_path": std::env::var_os("PATH").is_some_and(|path| {
                std::env::split_paths(&path).any(|dir| dir.ends_with("fake-agent-tools"))
            }),
            "ACZ_URL": env("ACZ_URL"),
            "has_control_token": env("ACZ_TOKEN").is_some_and(|value| value.len() == 64),
            "ACZ_THREAD_ID": env("ACZ_THREAD_ID"),
            "ACZ_SCRATCH_DIR": env("ACZ_SCRATCH_DIR"),
        },
    });
    // 書いている途中のファイルを試験に読ませない。
    let written = "acz-fake.json.tmp";
    let _ = std::fs::write(written, record.to_string())
        .and_then(|()| std::fs::rename(written, "acz-fake.json"));
}

/// 受け取った指示を、作業フォルダのファイルに書き足す。試験がこれを読む。
pub fn record_prompt(provider: &str, prompt: &str) {
    use std::io::Write as _;
    let line = json!({ "provider": provider, "pid": std::process::id(), "prompt": prompt });
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("acz-fake-prompts.jsonl")
    {
        let _ = writeln!(file, "{line}");
    }
}

/// 受け取った入力（文章と添付）を、そのまま作業フォルダのファイルに書き残す。試験がこれを読む。
pub fn record_input(input: &Value) {
    let _ = std::fs::write("acz-fake-input.json", input.to_string());
}

/// 1 行出して、すぐに流す。
pub fn send(message: &Value) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{message}");
    let _ = out.flush();
}

/// 許可を求める操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ask {
    Write(&'static str),
    Shell(&'static str),
}

/// 指示から決まる振る舞い。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Scenario {
    /// 文章を 2 回に分けて流して終わる。
    Stream,
    /// 引継ぎを受け取ったことを伝えて終わる。
    Handoff,
    /// 操作の許可を求め、回答に応じた文章を流して終わる。
    Approval(Ask),
    /// 文章を少し流したあと、止められるまで何もしない。
    Slow,
    /// 利用上限に達したと伝えて終わる。
    RateLimit,
    /// 使用量を、一部の欄だけ報告して終わる。
    Usage,
    /// 利用枠の変化を知らせてから、文章を流して終わる。
    Quota,
}

impl Scenario {
    pub fn of(prompt: &str) -> Self {
        // 引継ぎの文章には、前の会話の指示が含まれる。それを新しい指示として読まない。
        if prompt.starts_with("# ACZ 引継ぎ") {
            return Scenario::Handoff;
        }
        let name = prompt
            .split("scenario:")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .unwrap_or("stream");
        match name {
            "write-inside" => Scenario::Approval(Ask::Write("src/generated.rs")),
            "write-outside" => Scenario::Approval(Ask::Write("../outside/escaped.txt")),
            "git-push" => Scenario::Approval(Ask::Shell("git push origin main")),
            "publish" => Scenario::Approval(Ask::Shell("npm publish")),
            "git-status" => Scenario::Approval(Ask::Shell("git status")),
            "slow" => Scenario::Slow,
            "rate-limit" => Scenario::RateLimit,
            "usage" => Scenario::Usage,
            "quota" => Scenario::Quota,
            _ => Scenario::Stream,
        }
    }
}

pub const CHUNKS: [&str; 2] = ["こん", "にちは"];
pub const HANDOFF_TEXT: &str = "引継ぎを受け取りました";
pub const ALLOWED_TEXT: &str = "許可されたので実行しました";
pub const DENIED_TEXT: &str = "拒否されたのでやめました";
pub const SLOW_TEXT: &str = "作業中です";
pub const LIMIT_MESSAGE: &str = "usage limit reached";
/// 利用枠が戻る時刻（秒）。
pub const QUOTA_RESETS_AT: i64 = 1_800_000_000;
