use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::PlatformError;
use crate::agent::{ProcessId, StopOutcome};

/// 起動したプロセスを頭とするプロセスグループ。
#[derive(Debug)]
pub(crate) struct Group {
    leader: u32,
    /// 止めた後に番号が使い回されても、別のグループを止めない。
    stopped: AtomicBool,
}

impl Group {
    pub(crate) fn stop(&self) -> Result<(), PlatformError> {
        if self.stopped.swap(true, Ordering::SeqCst) {
            return Ok(());
        }
        kill_group(self.leader).map(|_| ())
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

/// もう誰もいなければ偽。
fn kill_group(leader: u32) -> Result<bool, PlatformError> {
    let status = Command::new("kill")
        .args(["-KILL", "--", &format!("-{leader}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    Ok(status.success())
}

pub(crate) fn end_children_with_me() -> Result<(), PlatformError> {
    Ok(())
}

pub(crate) fn spawn_agent(
    command: &mut Command,
) -> Result<(Child, ProcessId, Group), PlatformError> {
    super::configure_agent_process(command);
    let mut child = command.spawn()?;
    let pid = child.id();
    let group = Group {
        leader: pid,
        stopped: AtomicBool::new(false),
    };
    match process_started_at(pid) {
        Some(started) => Ok((child, ProcessId { pid, started }, group)),
        None => {
            let _ = group.stop();
            let _ = child.wait();
            Err(PlatformError::CommandFailed(
                "起動したプロセスの開始時刻を読めません".into(),
            ))
        }
    }
}

pub(crate) fn spawn_helper(command: &mut Command) -> Result<(Child, Option<Group>), PlatformError> {
    super::configure_agent_process(command);
    let child = command.spawn()?;
    let group = Group {
        leader: child.id(),
        stopped: AtomicBool::new(false),
    };
    Ok((child, Some(group)))
}

#[cfg(target_os = "linux")]
pub(crate) fn process_started_at(pid: u32) -> Option<i64> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    crate::agent::started_in_stat(&stat)
}

#[cfg(not(target_os = "linux"))]
pub(crate) fn process_started_at(pid: u32) -> Option<i64> {
    let output = Command::new("ps")
        .args(["-o", "lstart=", "-p", &pid.to_string()])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    crate::agent::started_in_lstart(&String::from_utf8_lossy(&output.stdout))
}

pub(crate) fn stop_same_process(id: ProcessId) -> Result<StopOutcome, PlatformError> {
    if process_started_at(id.pid) != Some(id.started) {
        return Ok(StopOutcome::NotThere);
    }
    Ok(match kill_group(id.pid)? {
        true => StopOutcome::Stopped,
        false => StopOutcome::NotThere,
    })
}
