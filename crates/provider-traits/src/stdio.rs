//! プロバイダの実行ファイルを子プロセスとして動かし、標準入出力で 1 行ずつやり取りする。

use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::ProviderError;

/// 起動の指定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub env: Vec<(String, String)>,
}

/// 動いている子プロセス。
pub struct StdioProcess {
    pid: u32,
    child: Mutex<Child>,
    stdin: Mutex<Option<ChildStdin>>,
    stopped: AtomicBool,
}

impl StdioProcess {
    /// 子プロセスを起動する。返すのは、プロセスと、その標準出力を 1 行ずつ読む口。
    pub fn spawn(spec: &LaunchSpec) -> Result<(Self, BufReader<ChildStdout>), ProviderError> {
        let mut command = Command::new(&spec.program);
        command
            .args(&spec.args)
            .current_dir(&spec.cwd)
            .envs(spec.env.iter().map(|(k, v)| (k, v)))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        acz_os_platform::configure_agent_process(&mut command);
        let mut child = command
            .spawn()
            .map_err(|e| ProviderError::Spawn(format!("{}: {e}", spec.program)))?;
        let stdin = child.stdin.take();
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| ProviderError::Spawn("標準出力をつなげませんでした".into()))?;
        Ok((
            Self {
                pid: child.id(),
                child: Mutex::new(child),
                stdin: Mutex::new(stdin),
                stopped: AtomicBool::new(false),
            },
            BufReader::new(stdout),
        ))
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// 1 行送る。改行は付け足す。
    pub fn write_line(&self, line: &str) -> Result<(), ProviderError> {
        let mut guard = self.stdin.lock().unwrap_or_else(|p| p.into_inner());
        let stdin = guard
            .as_mut()
            .ok_or_else(|| ProviderError::Transport("標準入力は閉じています".into()))?;
        stdin
            .write_all(line.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush())
            .map_err(|e| ProviderError::Transport(e.to_string()))
    }

    /// 子プロセスと、その子孫を止めて、終了を待つ。何度呼んでもよい。
    pub fn stop(&self) {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return;
        }
        // 標準入力を閉じてから、子孫ごと止める。
        self.stdin.lock().unwrap_or_else(|p| p.into_inner()).take();
        let _ = acz_os_platform::kill_process_tree(self.pid);
        let mut child = self.child.lock().unwrap_or_else(|p| p.into_inner());
        let _ = child.kill();
        let _ = child.wait();
    }

    /// 自分で止めたのか（`stop` を呼んだか）。
    pub fn was_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }
}

impl Drop for StdioProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

/// 標準出力を 1 行ずつ読み、空でない行を渡す。相手が閉じたら戻る。
pub fn read_lines(reader: BufReader<ChildStdout>, mut on_line: impl FnMut(&str)) {
    for line in reader.lines() {
        match line {
            Ok(line) => {
                let line = line.trim();
                if !line.is_empty() {
                    on_line(line);
                }
            }
            Err(_) => break,
        }
    }
}
