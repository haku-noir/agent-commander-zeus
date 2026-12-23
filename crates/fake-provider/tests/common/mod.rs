//! 偽の CLI を、標準入出力で直接動かす。

// 試験のファイルごとに、使うものが違う。
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::Duration;

use serde_json::{Value, json};

pub const CLAUDE: &str = env!("CARGO_BIN_EXE_fake-claude");
pub const CODEX: &str = env!("CARGO_BIN_EXE_fake-codex");
pub const ACP: &str = env!("CARGO_BIN_EXE_fake-acp");

/// 台本を置き、そのための環境変数を返す。
pub fn script_env(dir: &Path, lines: &[Value]) -> Vec<(String, String)> {
    let script = dir.join("script.jsonl");
    let text: Vec<String> = lines.iter().map(Value::to_string).collect();
    std::fs::write(&script, text.join("\n")).unwrap();
    let path = |p: &Path| p.to_str().unwrap().to_string();
    vec![
        ("ACZ_FAKE_SCRIPT".into(), path(&script)),
        ("ACZ_FAKE_RECORD_DIR".into(), path(&dir.join("records"))),
    ]
}

pub struct Fake {
    child: Child,
    stdin: Option<ChildStdin>,
    lines: Receiver<Value>,
}

impl Fake {
    pub fn start(program: &str, dir: &Path, script: &[Value], args: &[&str]) -> Self {
        let mut child = Command::new(program)
            .args(args)
            .current_dir(dir)
            .envs(script_env(dir, script))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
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
                .recv_timeout(Duration::from_secs(20))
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
        let output = self.child.wait_with_output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        (rest, output.status.code().unwrap(), stderr)
    }
}

/// 起動ごとの記録を、順に読む。
pub fn records(dir: &Path, launch: u32) -> Vec<Value> {
    let launch = dir.join("records").join(format!("launch-{launch:03}"));
    let mut files: Vec<_> = std::fs::read_dir(launch)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|e| e == "json"))
        .collect();
    files.sort();
    files
        .iter()
        .map(|path| serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap())
        .collect()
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
