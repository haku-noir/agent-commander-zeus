//! `git` を動かし、上限までに終わらせる。
//!
//! 動かなくなった `git` を待ち続けると、`git push` が返らず、同時に調べる数の枠も空かず、サーバーも始め直せない。

use std::io::{BufReader, ErrorKind, Read};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::mpsc::{Receiver, channel, sync_channel};
use std::time::{Duration, Instant};

use acz_os_platform::{AgentGroup, AgentProcess, kill_process_tree, spawn_agent};

/// 通信しない命令を待つ上限。続けて読むものでは、何も届かない時間の上限。
pub(crate) const LOCAL: Duration = Duration::from_secs(60);

/// 続けて読むときに、一度に取る行の長さの上限。
pub(crate) const LINE: usize = 64 << 10;

/// 読む返事の大きさの上限。
const MOST: u64 = 64 << 20;

/// 終わりまで聞けなかったわけ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Unheard {
    Spawn,
    TooLong,
    Unreadable,
}

/// このPCの中を読むだけの命令を、終わらせる。終わり方と、標準出力を返す。
pub(crate) fn local(command: Command) -> Result<(ExitStatus, Vec<u8>), Unheard> {
    finish(command, LOCAL, Running::alone)
}

/// 送り先とやり取りする命令を、起動した子孫（`ssh` など）ごと、`limit` までに終わらせる。
pub(crate) fn outside(command: Command, limit: Duration) -> Result<(ExitStatus, Vec<u8>), Unheard> {
    finish(command, limit, Running::grouped)
}

fn finish(
    mut command: Command,
    limit: Duration,
    start: fn(&mut Command) -> Result<Running, Unheard>,
) -> Result<(ExitStatus, Vec<u8>), Unheard> {
    let end = Instant::now() + limit;
    command.stdin(Stdio::null()).stdout(Stdio::piped());
    let mut running = start(&mut command)?;
    let output = running.child.stdout.take().ok_or(Unheard::Spawn)?;
    let (tell, told) = channel();
    std::thread::spawn(move || {
        let mut all = Vec::new();
        let read = output.take(MOST + 1).read_to_end(&mut all);
        let _ = tell.send(read.map(|_| all));
    });
    let all = match told.recv_timeout(limit) {
        Ok(Ok(all)) if all.len() as u64 <= MOST => all,
        Ok(_) => return Err(Unheard::Unreadable),
        Err(_) => {
            if running.group.is_none() {
                stop_tree(running.child.id());
            }
            return Err(Unheard::TooLong);
        }
    };
    running.ended(end).map(|status| (status, all))
}

/// `git` は、本体を子として動かすだけのもののことがある。本体が残ると、出力が閉じない。
fn stop_tree(pid: u32) {
    let _ = kill_process_tree(pid);
}

/// 動いている `git`。捨てると止まる。
#[derive(Debug)]
pub(crate) struct Running {
    child: Child,
    group: Option<AgentGroup>,
}

impl Running {
    /// 一度のpushで何十回も動かすので、組は作らない。
    fn alone(command: &mut Command) -> Result<Self, Unheard> {
        #[cfg(feature = "tally")]
        crate::tally::note(command);
        let child = command.spawn().map_err(|_| Unheard::Spawn)?;
        Ok(Self { child, group: None })
    }

    fn grouped(command: &mut Command) -> Result<Self, Unheard> {
        #[cfg(feature = "tally")]
        crate::tally::note(command);
        let started = spawn_agent(command).map_err(|_| Unheard::Spawn)?;
        let AgentProcess { child, group, .. } = started;
        let group = Some(group);
        Ok(Self { child, group })
    }

    /// 出力を閉じたものが、`end` までに終わるのを待つ。
    fn ended(&mut self, end: Instant) -> Result<ExitStatus, Unheard> {
        loop {
            match self.child.try_wait() {
                Ok(Some(status)) => return Ok(status),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(5)),
                Ok(None) => return Err(Unheard::TooLong),
                Err(_) => return Err(Unheard::Unreadable),
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn kill(&self) {
        stop_tree(self.child.id());
    }

    /// 終わりまで読んだ後に、成功で終わったか。
    pub fn succeeded(&mut self) -> bool {
        let ended = self.ended(Instant::now() + LOCAL);
        ended.is_ok_and(|status| status.success())
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if let Some(group) = &self.group {
            let _ = group.stop();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 書きながら読む `git` を動かす。出力は、`silent` の間に何も届かなければ、誤りになる。
pub(crate) fn talk(
    mut command: Command,
    silent: Duration,
) -> Result<(Running, ChildStdin, BufReader<Heard>), Unheard> {
    command.stdin(Stdio::piped()).stdout(Stdio::piped());
    let mut running = Running::alone(&mut command)?;
    let input = running.child.stdin.take().ok_or(Unheard::Spawn)?;
    let mut output = running.child.stdout.take().ok_or(Unheard::Spawn)?;
    // 読む側が遅ければ、相手も待たせる。ためない
    let (tell, chunks) = sync_channel(2);
    std::thread::spawn(move || {
        loop {
            let mut chunk = vec![0; 64 << 10];
            let read = output.read(&mut chunk).map(|size| {
                chunk.truncate(size);
                chunk
            });
            let last = !matches!(&read, Ok(chunk) if !chunk.is_empty());
            if tell.send(read).is_err() || last {
                return;
            }
        }
    });
    let heard = Heard {
        pid: running.child.id(),
        chunks,
        silent,
        chunk: vec![],
        at: 0,
        over: false,
    };
    Ok((running, input, BufReader::new(heard)))
}

/// 相手が黙っても、待ち続けない標準出力。
#[derive(Debug)]
pub(crate) struct Heard {
    pid: u32,
    chunks: Receiver<std::io::Result<Vec<u8>>>,
    silent: Duration,
    chunk: Vec<u8>,
    at: usize,
    over: bool,
}

#[cfg(test)]
impl Heard {
    pub(crate) fn wait_only(&mut self, silent: Duration) {
        self.silent = silent;
    }
}

impl Read for Heard {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        if self.at == self.chunk.len() && !self.over {
            let Ok(next) = self.chunks.recv_timeout(self.silent) else {
                self.over = true;
                stop_tree(self.pid);
                return Err(ErrorKind::TimedOut.into());
            };
            self.chunk = next?;
            (self.at, self.over) = (0, self.chunk.is_empty());
        }
        let left = &self.chunk[self.at..];
        let size = left.len().min(into.len());
        into[..size].copy_from_slice(&left[..size]);
        self.at += size;
        Ok(size)
    }
}

#[cfg(test)]
mod tests {
    use std::io::{BufRead, Write};

    use super::*;

    const ACT: &str = "ACZ_TEST_STUCK";
    const SHORT: Duration = Duration::from_millis(500);
    /// 混んだPCでも、起動して一行を返すまでに足りる。
    const ENOUGH: Duration = Duration::from_secs(60);

    /// 決めた所で動かなくなる、偽の `git`。
    fn stuck(act: &str) -> Command {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "bounded::tests::body", "--nocapture"]);
        command.env(ACT, act);
        command
    }

    #[test]
    fn body() {
        let Ok(act) = std::env::var(ACT) else { return };
        if act == "after" {
            println!("一行目");
        }
        if act != "ends" {
            std::thread::sleep(Duration::from_secs(600));
        }
    }

    /// 何も返さない `git` を、上限で止めて返る
    #[test]
    fn a_stuck_git_is_ended_at_the_limit() {
        let began = Instant::now();
        for start in [Running::alone, Running::grouped] {
            let ended = finish(stuck("never"), SHORT, start);
            assert_eq!(ended.err(), Some(Unheard::TooLong));
            let ended = finish(stuck("ends"), ENOUGH, start);
            assert!(ended.unwrap().0.success());
        }
        assert!(began.elapsed() < ENOUGH * 2, "{:?}", began.elapsed());
    }

    /// 途中まで返して黙ったものも、待ち続けない。届いた分は読め、捨てるときも固まらない
    #[test]
    fn a_git_that_goes_silent_is_given_up() {
        let began = Instant::now();
        let (running, mut input, mut output) = talk(stuck("after"), ENOUGH).unwrap();
        input.write_all(b"x\n").unwrap();
        let mut line = String::new();
        while !line.contains("一行目") {
            line.clear();
            assert_ne!(output.read_line(&mut line).unwrap(), 0);
        }
        output.get_mut().silent = SHORT;
        let why = output.read_line(&mut line).unwrap_err();
        assert_eq!(why.kind(), ErrorKind::TimedOut);
        drop(running);
        assert!(began.elapsed() < ENOUGH * 2, "{:?}", began.elapsed());
    }
}
