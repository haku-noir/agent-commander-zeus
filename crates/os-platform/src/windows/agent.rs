use std::io::Error;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, FILETIME, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW, TH32CS_SNAPPROCESS,
    TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_SUSPENDED, GetCurrentProcess, GetProcessTimes, OpenProcess,
    OpenThread, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE, PROCESS_TERMINATE,
    ResumeThread, THREAD_SUSPEND_RESUME, TerminateProcess, WaitForSingleObject,
};

use crate::PlatformError;
use crate::agent::{ProcessId, StopOutcome};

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

/// 自分をジョブに入れる。起動するものは、できた時から同じジョブに入る。
pub(crate) fn end_children_with_me() -> Result<(), PlatformError> {
    let job = Group::new()?;
    // SAFETY: 自分のプロセスを指す、閉じなくてよいハンドルと、有効なジョブ。
    check(unsafe { AssignProcessToJobObject(job.0.as_raw_handle(), GetCurrentProcess()) })?;
    // 閉じると、自分も止まる。プロセスが終わるときに、OS が閉じる。
    std::mem::forget(job);
    Ok(())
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

pub(crate) fn spawn_helper(command: &mut Command) -> Result<(Child, Option<Group>), PlatformError> {
    let group = Group::new()?;
    let mut child = command.creation_flags(CREATE_NO_WINDOW).spawn()?;
    // SAFETY: どちらのハンドルも、この関数の間は有効。
    let put =
        check(unsafe { AssignProcessToJobObject(group.0.as_raw_handle(), child.as_raw_handle()) });
    match put {
        Ok(()) => Ok((child, Some(group))),
        // 終わったプロセスは、入れられない
        Err(_) if matches!(child.try_wait(), Ok(Some(_))) => Ok((child, None)),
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
    stop_tree(process, id)?;
    Ok(StopOutcome::Stopped)
}

/// 動いている全部のプロセスの、番号と親の番号。
fn processes() -> Result<Vec<(u32, u32)>, PlatformError> {
    // SAFETY: 大きさを入れた、この関数の中の値だけを渡す。
    unsafe {
        let all = owned(CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0))?;
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = size_of::<PROCESSENTRY32W>() as u32;
        let mut found = Vec::new();
        let mut more = Process32FirstW(all.as_raw_handle(), &mut entry) != 0;
        while more {
            found.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(all.as_raw_handle(), &mut entry) != 0;
        }
        Ok(found)
    }
}

/// 本体から順に止め、新しい子孫が見つからなくなるまで繰り返す。
///
/// 止めたもののハンドルは、終わるまで持つ。その間は番号が使い回されないので、親の番号でたどれる。
fn stop_tree(root: OwnedHandle, id: ProcessId) -> Result<(), PlatformError> {
    let end = Instant::now() + Duration::from_secs(5);
    let terminate = |process: &OwnedHandle| {
        // SAFETY: ハンドルは有効。もう終わっていれば失敗するだけで、下で終わりを確かめる。
        unsafe { TerminateProcess(process.as_raw_handle(), 1) };
    };
    terminate(&root);
    let mut members = vec![(id, root)];
    loop {
        let before = members.len();
        for (pid, parent) in processes()? {
            let parent = members.iter().find(|(m, _)| m.pid == parent);
            let Some(parent) = parent.map(|(m, _)| m.started) else {
                continue;
            };
            if members.iter().any(|(m, _)| m.pid == pid) {
                continue;
            }
            let rights = PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_TERMINATE;
            let Some(process) = open(pid, rights)? else {
                continue;
            };
            let started = started(process.as_raw_handle())?;
            // 親より先に始まったものは、親の番号が使い回されただけで、子ではない。
            if started >= parent {
                terminate(&process);
                members.push((ProcessId { pid, started }, process));
            }
        }
        if members.len() == before && members.iter().all(|(_, process)| ended(process, 0)) {
            return Ok(());
        }
        if Instant::now() >= end {
            return Err(PlatformError::CommandFailed(
                "プロセスを止められません".into(),
            ));
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}
