//! 偽の CLI を、標準入出力で直接動かす。

// 試験のファイルごとに、使うものが違う。
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};

use acz_fake_provider::SESSION_ENV;
use acz_fake_provider::harness::{LIMIT, Records, Script};
use serde_json::{Value, json};

pub const CLAUDE: &str = env!("CARGO_BIN_EXE_fake-claude");
pub const CODEX: &str = env!("CARGO_BIN_EXE_fake-codex");
pub const ACP: &str = env!("CARGO_BIN_EXE_fake-acp");

/// 台本を置き、そのための環境変数を返す。
pub fn script_env(dir: &Path, lines: &[Value]) -> Vec<(String, String)> {
    Script::from(lines).write(dir).0
}

pub struct Fake {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Value>,
}

impl Fake {
    pub fn start(program: &str, dir: &Path, script: &[Value], args: &[&str]) -> Self {
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(dir)
            .envs(script_env(dir, script))
            // 会話の番号を `fake-session-1` から始める
            .env(SESSION_ENV, "fake-session")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // 実物と同じく、子孫ごと止められるようにする。
        acz_os_platform::configure_agent_process(&mut command);
        let mut child = command.spawn().unwrap();
        let stdout = BufReader::new(child.stdout.take().unwrap());
        let (sender, lines) = channel();
        std::thread::spawn(move || {
            for line in stdout.lines().map_while(Result::ok) {
                let _ = sender.send(serde_json::from_str(&line).unwrap());
            }
        });
        Self {
            stdin: child.stdin.take(),
            child,
            lines,
        }
    }

    pub fn send(&mut self, message: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{message}").unwrap();
    }

    /// `wanted` の行まで読む。時間は、止まったままになるのを防ぐためだけに使う。
    pub fn until(&self, wanted: impl Fn(&Value) -> bool) -> Vec<Value> {
        let mut seen = Vec::new();
        loop {
            let line = self
                .lines
                .recv_timeout(LIMIT)
                .unwrap_or_else(|e| panic!("{e}: ここまでの出力 {seen:#?}"));
            let done = wanted(&line);
            seen.push(line);
            if done {
                return seen;
            }
        }
    }

    /// 標準入力を閉じ、残りの出力、終了の番号、標準エラーを返す。
    pub fn finish(mut self) -> (Vec<Value>, i32, String) {
        self.stdin.take();
        let rest = self.lines.iter().collect();
        let mut stderr = Vec::new();
        let mut errors = self.child.stderr.take().unwrap();
        errors.read_to_end(&mut stderr).unwrap();
        let status = self.child.wait().unwrap();
        let stderr = String::from_utf8_lossy(&stderr).into_owned();
        (rest, status.code().unwrap_or(-1), stderr)
    }
}

/// 終わらせずに捨てた CLI は、子孫ごと止めて、終わりを待つ。動いている間は、作業フォルダが消せない
impl Drop for Fake {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = acz_os_platform::kill_process_tree(self.child.id());
        }
        let _ = self.child.wait();
    }
}

/// 起動ごとの記録を、順に読む。
pub fn records(dir: &Path, launch: u32) -> Vec<Value> {
    let all = Records::new(dir.join("records")).launch(launch).read();
    all.into_iter().map(|(_, record)| record).collect()
}

pub fn of_kind(records: &[Value], kind: &str) -> Vec<Value> {
    records
        .iter()
        .filter(|r| r["kind"] == kind)
        .cloned()
        .collect()
}

pub fn act(name: &str) -> Value {
    json!({ "do": name })
}
