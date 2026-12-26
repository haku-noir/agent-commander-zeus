mod agent;
pub(crate) use agent::*;

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{FsKind, PlatformError};

pub(crate) fn detect_fs_kind(path: &Path) -> FsKind {
    let existing = path.ancestors().find(|p| p.exists()).unwrap_or(path);
    let Ok(real) = std::fs::canonicalize(existing) else {
        return FsKind::Unknown;
    };
    detect_real(&real)
}

#[cfg(target_os = "linux")]
fn detect_real(real: &Path) -> FsKind {
    let Ok(mountinfo) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return FsKind::Unknown;
    };
    crate::fs_kind::fs_name_from_mountinfo(&mountinfo, &real.to_string_lossy())
        .map(|name| FsKind::from_name(&name))
        .unwrap_or(FsKind::Unknown)
}

#[cfg(target_os = "macos")]
fn detect_real(real: &Path) -> FsKind {
    // `stat -f %T` はファイルシステム名を返す。
    Command::new("stat")
        .args(["-f", "%T"])
        .arg(real)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| FsKind::from_name(&String::from_utf8_lossy(&out.stdout)))
        .unwrap_or(FsKind::Unknown)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn detect_real(_: &Path) -> FsKind {
    FsKind::Unknown
}

/// 同じ利用者のプロセスを確かに止める方法を、動かして確かめていないので、付けない。
pub(crate) fn ban_mark(_: &Path) -> std::io::Result<crate::freeze::Mark> {
    Err(std::io::ErrorKind::Unsupported.into())
}

pub(crate) fn has_ban(_: &Path) -> std::io::Result<bool> {
    Err(std::io::ErrorKind::Unsupported.into())
}

pub(crate) fn set_ban_mark(_: &Path, _: crate::freeze::Mark) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

pub(crate) fn kill_process_tree(pid: u32) -> Result<(), PlatformError> {
    // 負の番号はプロセスグループ全体を指す。
    let status = Command::new("kill")
        .args(["-TERM", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(PlatformError::CommandFailed(format!("kill: {status}")))
    }
}

pub(crate) fn local_date(seconds: i64) -> Option<(i32, u8, u8)> {
    let at = libc::time_t::try_from(seconds).ok()?;
    // SAFETY: `tm` は、0で埋めてよい構造体
    let mut found: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: どちらも、この関数が持つ値への参照
    if unsafe { libc::localtime_r(&at, &mut found) }.is_null() {
        return None;
    }
    let (month, day) = (u8::try_from(found.tm_mon + 1), u8::try_from(found.tm_mday));
    Some((found.tm_year + 1900, month.ok()?, day.ok()?))
}

pub(crate) fn cosmos_bases() -> (Option<PathBuf>, Option<PathBuf>) {
    let home = |rest: &str| crate::home_root().map(|home| home.join(rest));
    if cfg!(target_os = "macos") {
        let support = home("Library/Application Support");
        return (support.clone(), support);
    }
    let either = |name: &str, rest: &str| crate::place_in(name).or_else(|| home(rest));
    (
        either("XDG_DATA_HOME", ".local/share"),
        either("XDG_CONFIG_HOME", ".config"),
    )
}

pub(crate) fn is_in_use(_: &std::io::Error) -> bool {
    false
}

pub(crate) fn is_network_place(_path: &Path) -> bool {
    false
}

pub(crate) fn drive_roots() -> Vec<std::path::PathBuf> {
    vec!["/".into()]
}

pub(crate) fn sync_dir(path: &Path) -> std::io::Result<()> {
    std::fs::File::open(path)?.sync_all()
}

pub(crate) fn open_read_locked(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::open(path)
}

pub(crate) fn configure_background(_: &mut Command) {}

pub(crate) fn configure_agent_process(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

pub(crate) fn is_process_alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

pub(crate) fn find_app_package_location(_: &str) -> Option<PathBuf> {
    None
}

pub(crate) fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true).mode(0o600).open(path)
}

mod stop;
pub(crate) use stop::on_stop_request;

pub(crate) fn plain_place(real: PathBuf) -> PathBuf {
    real
}

pub(crate) fn browser_command(url: &str) -> Command {
    let mut command = Command::new(match std::env::consts::OS {
        "macos" => "open",
        _ => "xdg-open",
    });
    command.arg(url);
    command
}
