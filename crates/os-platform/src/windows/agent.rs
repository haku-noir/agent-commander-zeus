use std::io::Error;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};

use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, GetProcessTimes, OpenProcess, OpenThread,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE, ResumeThread,
    THREAD_SUSPEND_RESUME, TerminateProcess, WaitForSingleObject,
};

use crate::agent::{ProcessId, StopOutcome};
use crate::{PlatformError, kill_process_tree};

/// 持ち主がハンドルを閉じるか落ちると、中のプロセスが全部止まるジョブ。
#[derive(Debug)]
pub(crate) struct Group(OwnedHandle);

/// 開いたハンドルを受け取る。閉じるのは `OwnedHandle` に任せる。
fn owned(handle: HANDLE) -> Result<OwnedHandle, PlatformError> {
    if handle.is_null() || handle == INVALID_HANDLE_VALUE {
        return Err(Error::last_os_error().into());
    }
    // SAFETY: 開いたばかりの有効なハンドルで、ほかに持ち主はいない。
    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
}

fn check(done: i32) -> Result<(), PlatformError> {
    match done {
        0 => Err(Error::last_os_error().into()),
        _ => Ok(()),
    }
}

impl Group {
    fn new() -> Result<Self, PlatformError> {
        // SAFETY: 名前も権限も指定しない。子には引き継がれない。
        let job = owned(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) })?;
        // SAFETY: 数だけの構造体で、全部 0 は「制限なし」を表す。
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // SAFETY: 渡すのはこの関数の中の値で、大きさも合わせている。
        check(unsafe {
            SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&raw const limits).cast(),
                size_of_val(&limits) as u32,
            )
        })?;
        Ok(Self(job))
    }

    pub(crate) fn stop(&self) -> Result<(), PlatformError> {
        // SAFETY: ハンドルは、この値が生きている間は有効。
        check(unsafe { TerminateJobObject(self.0.as_raw_handle(), 1) })
    }
}

pub(crate) fn spawn_agent(
    command: &mut Command,
) -> Result<(Child, ProcessId, Group), PlatformError> {
    let group = Group::new()?;
    let mut child = command
        .creation_flags(CREATE_NO_WINDOW | CREATE_SUSPENDED)
        .spawn()?;
    let process = child.as_raw_handle();
    // SAFETY: どちらのハンドルも、この関数の間は有効。
    let ready = check(unsafe { AssignProcessToJobObject(group.0.as_raw_handle(), process) })
        .and_then(|()| started(process))
        .and_then(|started| resume(child.id()).map(|()| started));
    match ready {
        Ok(started) => {
            let id = ProcessId {
                pid: child.id(),
                started,
            };
            Ok((child, id, group))
        }
        Err(error) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(error)
        }
    }
}

/// 止めた状態で起動したプロセスを動かす。まだ動いていないので、スレッドは最初の一つだけ。
fn resume(pid: u32) -> Result<(), PlatformError> {
    // SAFETY: 大きさを入れた、この関数の中の値だけを渡す。開いたハンドルは必ず閉じる。
    unsafe {
        let threads = owned(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0))?;
        let mut entry: THREADENTRY32 = std::mem::zeroed();
        entry.dwSize = size_of::<THREADENTRY32>() as u32;
        let mut resumed = false;
        let mut more = Thread32First(threads.as_raw_handle(), &mut entry) != 0;
        while more {
            if entry.th32OwnerProcessID == pid {
                let thread = owned(OpenThread(THREAD_SUSPEND_RESUME, 0, entry.th32ThreadID))?;
                if ResumeThread(thread.as_raw_handle()) == u32::MAX {
                    return Err(Error::last_os_error().into());
                }
                resumed = true;
            }
            more = Thread32Next(threads.as_raw_handle(), &mut entry) != 0;
        }
        match resumed {
            true => Ok(()),
            false => Err(PlatformError::CommandFailed(
                "起動したプロセスを動かせません".into(),
            )),
        }
    }
}

fn started(process: HANDLE) -> Result<i64, PlatformError> {
    const ZERO: FILETIME = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (ZERO, ZERO, ZERO, ZERO);
    // SAFETY: 書き込み先は、この関数の中の値だけ。
    check(unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) })?;
    Ok((i64::from(created.dwHighDateTime) << 32) | i64::from(created.dwLowDateTime))
}

/// 動いているプロセスを開く。なければ `None`。
fn open(pid: u32, rights: u32) -> Result<Option<OwnedHandle>, PlatformError> {
    // SAFETY: 番号を渡すだけ。
    let handle = unsafe { OpenProcess(rights | PROCESS_SYNCHRONIZE, 0, pid) };
    if handle.is_null() {
        let error = Error::last_os_error();
        return match error.raw_os_error() {
            Some(code) if code == ERROR_INVALID_PARAMETER as i32 => Ok(None),
            _ => Err(error.into()),
        };
    }
    let process = owned(handle)?;
    // 終わっていても、ほかで開かれている間は開ける。
    Ok((!ended(&process, 0)).then_some(process))
}

fn ended(process: &OwnedHandle, wait_ms: u32) -> bool {
    // SAFETY: ハンドルは有効。
    unsafe { WaitForSingleObject(process.as_raw_handle(), wait_ms) == WAIT_OBJECT_0 }
}

pub(crate) fn process_started_at(pid: u32) -> Option<i64> {
    let process = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok()??;
    started(process.as_raw_handle()).ok()
}

pub(crate) fn stop_same_process(id: ProcessId) -> Result<StopOutcome, PlatformError> {
    let rights = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE;
    let Some(process) = open(id.pid, rights)? else {
        return Ok(StopOutcome::NotThere);
    };
    if started(process.as_raw_handle())? != id.started {
        return Ok(StopOutcome::NotThere);
    }
    // 開いている間は、番号が使い回されない。先に子孫ごと止め、残れば本体を止める。
    let tree = kill_process_tree(id.pid);
    // SAFETY: ハンドルは有効。もう終わっていれば失敗するだけ。
    unsafe { TerminateProcess(process.as_raw_handle(), 1) };
    match ended(&process, 5_000) {
        true => tree.map(|()| StopOutcome::Stopped),
        false => Err(PlatformError::CommandFailed(
            "プロセスを止められません".into(),
        )),
    }
}
