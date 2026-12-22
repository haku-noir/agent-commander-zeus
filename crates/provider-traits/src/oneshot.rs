//! 短いコマンドを 1 回動かして、標準出力を受け取る。

use std::io::Read;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::ProviderError;

/// コマンドを動かし、標準出力を `max_output` バイトまで受け取る。
/// 時間内に終わらない、出力が上限を超える、終了コードが 0 でないときは失敗にする。
pub fn run_capture(
    program: &str,
    args: &[String],
    cwd: &std::path::Path,
    timeout: Duration,
    max_output: usize,
) -> Result<Vec<u8>, ProviderError> {
    let mut command = Command::new(program);
    command
        .args(args)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    acz_os_platform::configure_background(&mut command);
    let mut child = command
        .spawn()
        .map_err(|e| ProviderError::Spawn(format!("{program}: {e}")))?;
    let stdout = child.stdout.take();
    // 上限より 1 バイト多く読めたら、上限を超えている。
    let cap = max_output as u64 + 1;
    let (sender, receiver) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buffer = Vec::new();
        if let Some(pipe) = stdout {
            let _ = pipe.take(cap).read_to_end(&mut buffer);
        }
        let _ = sender.send(buffer);
    });

    let deadline = Instant::now() + timeout;
    let mut output: Option<Vec<u8>> = None;
    let status = loop {
        if output.is_none()
            && let Ok(bytes) = receiver.try_recv()
        {
            if bytes.len() as u64 >= cap {
                let _ = child.kill();
                let _ = child.wait();
                return Err(ProviderError::Protocol("出力が大きすぎます".into()));
            }
            output = Some(bytes);
        }
        match child.try_wait() {
            Ok(Some(status)) if output.is_some() => break status,
            Ok(_) => {}
            Err(e) => return Err(ProviderError::Transport(e.to_string())),
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(ProviderError::Transport(
                "時間内に終わりませんでした".into(),
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    if !status.success() {
        return Err(ProviderError::Transport(format!(
            "{program} が失敗しました（{status}）"
        )));
    }
    Ok(output.unwrap_or_default())
}
