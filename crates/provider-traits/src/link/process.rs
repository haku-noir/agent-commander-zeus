//! CLI を子プロセスとして動かし、標準入出力で 1 行ずつやり取りする。
//!
//! 読む係と書く係を分ける。どちらかが詰まっても、もう一方は進む。

use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use acz_os_platform::{AgentGroup, AgentProcess, ProcessId, spawn_agent};

use super::{EnvVars, Unwritten, Wrote};
use crate::ProviderError;

/// 標準エラーの、伝える部分と、手元に残す部分の長さ。
const STDERR_SHOWN: usize = 4 * 1024;
const STDERR_KEPT: usize = 4 * STDERR_SHOWN;
/// 終わった後の残りの出力と、止めた後の終わりを待つ上限。
const GRACE: Duration = Duration::from_secs(3);
const STUCK: &str = "CLI が入力を読まないので、書き込みをやめました";

pub struct Launch<'a> {
    pub program: &'a str,
    pub args: &'a [String],
    pub cwd: &'a Path,
    pub env: &'a EnvVars,
    /// 1 行を書き終えるのを待つ上限。CLI が入力を読まなくなると、書き込みは終わらない。
    pub write_limit: Duration,
}

/// 届いたもの。最後に一度だけ `Exit` が来る。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Heard {
    Line(String),
    Exit(Exit),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Exit {
    /// 外から止められたときなど、分からなければ `None`。
    pub code: Option<i32>,
    /// こちらが止めた。
    pub closed: bool,
    /// 終わったことを確かめ、出力を最後まで読んだ。偽なら、何も出さなかったとは言えない。
    pub complete: bool,
    /// 標準エラーの終わりの部分。鍵は伏せてある。
    pub stderr: String,
}

#[derive(Default)]
struct Life {
    /// 終わっていれば、終了コード。
    ended: Option<Option<i32>>,
    closed: bool,
}

#[derive(Default)]
struct Watch {
    life: Mutex<Life>,
    changed: Condvar,
}

impl Watch {
    fn lock(&self) -> MutexGuard<'_, Life> {
        self.life.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn wait_end(&self) {
        let life = self.lock();
        let _ = self
            .changed
            .wait_timeout_while(life, GRACE, |life| life.ended.is_none());
    }
}

struct Job {
    line: Vec<u8>,
    /// 書き始めたか、書くのをやめたか。先に立てた方が決める。
    taken: Arc<AtomicBool>,
    reply: Sender<Wrote>,
}

enum Pumped {
    Line(String),
    /// 標準出力が閉じた。
    Closed,
    /// プロセスが終わった。
    Ended,
}

/// 動いている CLI。値を捨てると、子孫ごと止まる。
pub struct LinkProcess {
    id: ProcessId,
    group: Arc<AgentGroup>,
    watch: Arc<Watch>,
    writer: Mutex<Sender<Job>>,
    write_limit: Duration,
    /// 上限までに書き終わらなかった。もう何も書かない。
    stuck: Arc<AtomicBool>,
}

/// CLI からの出力を読む口。
pub struct LineReader {
    pumped: Receiver<Pumped>,
    stderr: Arc<Mutex<Vec<u8>>>,
    stderr_closed: Receiver<()>,
    env: EnvVars,
    group: Arc<AgentGroup>,
    watch: Arc<Watch>,
}

impl LinkProcess {
    /// CLI を起動する。環境変数は `env` に書いたものだけを渡し、ほかは引き継がない。
    pub fn spawn(launch: &Launch<'_>) -> Result<(Self, LineReader), ProviderError> {
        let mut command = Command::new(launch.program);
        command
            .args(launch.args)
            .current_dir(launch.cwd)
            .env_clear()
            .envs(launch.env.iter())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let AgentProcess {
            mut child,
            id,
            group,
        } = spawn_agent(&mut command)
            .map_err(|error| ProviderError::Spawn(format!("{}: {error}", launch.program)))?;
        let group = Arc::new(group);
        let (Some(stdin), Some(stdout), Some(stderr)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(ProviderError::Spawn("標準入出力をつなげません".into()));
        };
        let watch = Arc::new(Watch::default());
        let (pump, pumped) = channel();

        let (writer, jobs) = channel::<Job>();
        let stuck = Arc::new(AtomicBool::new(false));
        let gave_up = stuck.clone();
        std::thread::spawn(move || write_jobs(stdin, &jobs, &gave_up));

        let lines = pump.clone();
        std::thread::spawn(move || {
            read_lines(stdout, |line| {
                let _ = lines.send(Pumped::Line(line));
            });
            let _ = lines.send(Pumped::Closed);
        });

        let kept = Arc::new(Mutex::new(Vec::new()));
        let (stderr_open, stderr_closed) = channel();
        let tail = kept.clone();
        std::thread::spawn(move || {
            keep_tail(stderr, &tail);
            drop(stderr_open);
        });

        let (ending, rest) = (watch.clone(), group.clone());
        std::thread::spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            // 本体が終わったら、残った子孫も止める。出力を握ったままにさせない。
            let _ = rest.stop();
            ending.lock().ended = Some(code);
            ending.changed.notify_all();
            let _ = pump.send(Pumped::Ended);
        });

        let reader = LineReader {
            pumped,
            stderr: kept,
            stderr_closed,
            env: launch.env.clone(),
            group: group.clone(),
            watch: watch.clone(),
        };
        let process = Self {
            id,
            group,
            watch,
            writer: Mutex::new(writer),
            write_limit: launch.write_limit,
            stuck,
        };
        Ok((process, reader))
    }

    pub fn id(&self) -> ProcessId {
        self.id
    }

    /// 1 行を書く。改行は付け足す。書き終えるか、失敗が分かるか、上限の時間まで待つ。
    ///
    /// 上限を過ぎたら、この後は何も書けない。[`close`](Self::close) するしかない。
    pub fn write(&self, line: &str) -> Wrote {
        if self.stuck.load(Ordering::SeqCst) {
            return Wrote::NotWritten(Unwritten::Closed(STUCK.into()));
        }
        let (reply, answer) = channel();
        let taken = Arc::new(AtomicBool::new(false));
        let job = Job {
            line: format!("{line}\n").into_bytes(),
            taken: taken.clone(),
            reply,
        };
        let sent = self
            .writer
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .send(job);
        if sent.is_err() {
            return Wrote::NotWritten(Unwritten::Closed("書く係が終わっています".into()));
        }
        match answer.recv_timeout(self.write_limit) {
            Ok(wrote) => wrote,
            Err(error) => {
                self.stuck.store(true, Ordering::SeqCst);
                match taken.swap(true, Ordering::SeqCst) {
                    // 前の書き込みが詰まっていて、これはまだ書き始めていない。
                    false => Wrote::NotWritten(Unwritten::Closed(STUCK.into())),
                    // 書いている途中か、書く係が答えずに終わった。
                    true => Wrote::Unclear(match error {
                        RecvTimeoutError::Timeout => STUCK.into(),
                        RecvTimeoutError::Disconnected => "書いた結果が分かりません".into(),
                    }),
                }
            }
        }
    }

    /// 子孫ごと止めて、終わるのを待つ。何度呼んでもよい。
    pub fn close(&self) {
        {
            let mut life = self.watch.lock();
            // 先に自分で終わっていれば、こちらが止めたことにしない。
            if life.ended.is_some() {
                return;
            }
            life.closed = true;
        }
        let _ = self.group.stop();
        self.watch.wait_end();
    }
}

impl Drop for LinkProcess {
    fn drop(&mut self) {
        self.close();
    }
}

impl LineReader {
    /// 別のスレッドで読み、届いた順に渡す。
    pub fn start(self, mut hear: impl FnMut(Heard) + Send + 'static) {
        std::thread::spawn(move || {
            let (mut closed, mut ended) = (false, false);
            while !(closed && ended) {
                let next = match closed || ended {
                    // 片方が済んだら、もう片方を待つ時間を限る。
                    true => self.pumped.recv_timeout(GRACE),
                    false => self
                        .pumped
                        .recv()
                        .map_err(|_| RecvTimeoutError::Disconnected),
                };
                match next {
                    Ok(Pumped::Line(line)) => hear(Heard::Line(line)),
                    Ok(Pumped::Closed) => closed = true,
                    Ok(Pumped::Ended) => ended = true,
                    Err(_) => break,
                }
            }
            if !ended {
                // 出力だけを閉じて残っている。もうやり取りできないので止める。
                let _ = self.group.stop();
                self.watch.wait_end();
            }
            let _ = self.stderr_closed.recv_timeout(GRACE);
            hear(Heard::Exit(self.exit(closed)));
        });
    }

    fn exit(&self, read_all: bool) -> Exit {
        let kept = self.stderr.lock().unwrap_or_else(|p| p.into_inner());
        let text = String::from_utf8_lossy(&kept);
        let whole = match kept.len() < STDERR_KEPT {
            true => &text[..],
            // 残した先頭で鍵が切れていると、伏せられない。最初の語を捨てる。
            false => text
                .split_once(char::is_whitespace)
                .map_or("", |(_, rest)| rest),
        };
        let text = self.env.redact(whole);
        let from = text.ceil_char_boundary(text.len().saturating_sub(STDERR_SHOWN));
        let life = self.watch.lock();
        Exit {
            code: life.ended.flatten(),
            closed: life.closed,
            complete: read_all && life.ended.is_some(),
            stderr: text[from..].trim().to_string(),
        }
    }
}

fn write_jobs(mut stdin: impl Write, jobs: &Receiver<Job>, stuck: &AtomicBool) {
    let mut broken = None;
    for job in jobs {
        // 待つ側がもうやめている。
        if job.taken.swap(true, Ordering::SeqCst) {
            continue;
        }
        if stuck.load(Ordering::SeqCst) {
            broken.get_or_insert(STUCK.to_string());
        }
        let wrote = match &broken {
            // 途中まで書いた行に続けて書くと、別の行と混ざる。
            Some(why) => Wrote::NotWritten(Unwritten::Closed(String::clone(why))),
            None => put(&mut stdin, &job.line),
        };
        if let Wrote::NotWritten(Unwritten::Closed(why)) | Wrote::Unclear(why) = &wrote {
            broken = Some(why.clone());
        }
        let _ = job.reply.send(wrote);
    }
}

/// 最初の 1 バイトだけを先に書く。長い書き込みの失敗では、何バイト渡ったかを OS が
/// 教えないことがあるが、1 バイトなら、失敗したときは渡っていない。
fn put(stdin: &mut impl Write, line: &[u8]) -> Wrote {
    let (first, rest) = line.split_at(1);
    if let Err(error) = stdin.write_all(first) {
        return Wrote::NotWritten(Unwritten::Closed(error.to_string()));
    }
    match stdin.write_all(rest).and_then(|()| stdin.flush()) {
        Ok(()) => Wrote::Written,
        Err(error) => Wrote::Unclear(error.to_string()),
    }
}

/// 空でない行を渡す。UTF-8 でない所があっても、読むのをやめない。
fn read_lines(stdout: impl Read, mut on_line: impl FnMut(String)) {
    let mut stdout = BufReader::new(stdout);
    let mut line = Vec::new();
    while stdout.read_until(b'\n', &mut line).is_ok_and(|n| n > 0) {
        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        if !text.is_empty() {
            on_line(text.to_string());
        }
        line.clear();
    }
}

fn keep_tail(mut stderr: impl Read, tail: &Mutex<Vec<u8>>) {
    let mut chunk = [0; 4096];
    while let Ok(n @ 1..) = stderr.read(&mut chunk) {
        let mut tail = tail.lock().unwrap_or_else(|p| p.into_inner());
        tail.extend_from_slice(&chunk[..n]);
        let extra = tail.len().saturating_sub(STDERR_KEPT);
        tail.drain(..extra);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `room` バイトまで受け取り、その後は失敗する。
    struct Narrow {
        room: usize,
        got: Vec<u8>,
    }

    impl Write for Narrow {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            let n = bytes.len().min(self.room);
            if n == 0 {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            self.room -= n;
            self.got.extend_from_slice(&bytes[..n]);
            Ok(n)
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_failed_write_says_whether_anything_was_written() {
        let write = |room| {
            let mut pipe = Narrow {
                room,
                got: Vec::new(),
            };
            (put(&mut pipe, b"{}\n"), pipe.got.len())
        };
        assert!(matches!(
            write(0),
            (Wrote::NotWritten(Unwritten::Closed(_)), 0)
        ));
        assert!(matches!(write(1), (Wrote::Unclear(_), 1)));
        assert!(matches!(write(2), (Wrote::Unclear(_), 2)));
        assert_eq!(write(3), (Wrote::Written, 3));
    }

    #[test]
    fn nothing_is_written_after_a_half_written_line() {
        let (jobs, work) = channel();
        let answers: Vec<_> = (0..2)
            .map(|_| {
                let (reply, answer) = channel();
                let line = b"{}\n".to_vec();
                let taken = Arc::default();
                jobs.send(Job { line, taken, reply }).unwrap();
                answer
            })
            .collect();
        drop(jobs);
        write_jobs(
            Narrow {
                room: 2,
                got: Vec::new(),
            },
            &work,
            &AtomicBool::new(false),
        );
        assert!(matches!(answers[0].recv().unwrap(), Wrote::Unclear(_)));
        assert!(matches!(answers[1].recv().unwrap(), Wrote::NotWritten(_)));
    }

    #[test]
    fn broken_text_does_not_stop_the_reading() {
        let mut lines = Vec::new();
        read_lines(&b"a\n\n\xff\xfe\r\nb"[..], |line| lines.push(line));
        assert_eq!(lines, ["a", "\u{fffd}\u{fffd}", "b"]);
    }
}
