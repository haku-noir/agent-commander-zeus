mod agent;
mod freeze;
pub(crate) use agent::*;
pub(crate) use freeze::*;

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use windows_sys::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows_sys::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW, GetVolumePathNameW,
};
use windows_sys::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTimeEx};

use crate::{FsKind, PlatformError};

fn wide(path: &Path) -> Vec<u16> {
    path.as_os_str().encode_wide().chain(Some(0)).collect()
}

pub(crate) fn detect_fs_kind(path: &Path) -> FsKind {
    // まだ無いパスでも、存在する祖先のボリュームで判定する。
    let existing = path.ancestors().find(|p| p.exists()).unwrap_or(path);
    let Ok(absolute) = std::path::absolute(existing) else {
        return FsKind::Unknown;
    };
    let input = wide(&absolute);
    let mut volume = [0u16; 512];
    let mut fs_name = [0u16; 64];
    // SAFETY: 渡すバッファはすべてこの関数の中の配列で、長さも合わせて渡している。
    // 入力は NUL で終わる UTF-16 文字列。
    let found = unsafe {
        GetVolumePathNameW(input.as_ptr(), volume.as_mut_ptr(), volume.len() as u32) != 0
            && GetVolumeInformationW(
                volume.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                fs_name.as_mut_ptr(),
                fs_name.len() as u32,
            ) != 0
    };
    if !found {
        return FsKind::Unknown;
    }
    let len = fs_name
        .iter()
        .position(|c| *c == 0)
        .unwrap_or(fs_name.len());
    FsKind::from_name(&String::from_utf16_lossy(&fs_name[..len]))
}

pub(crate) fn kill_process_tree(pid: u32) -> Result<(), PlatformError> {
    let status = Command::new("taskkill")
        .args(["/T", "/F", "/PID", &pid.to_string()])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()?;
    if status.success() {
        Ok(())
    } else {
        Err(PlatformError::CommandFailed(format!("taskkill: {status}")))
    }
}

pub(crate) fn local_date(seconds: i64) -> Option<(i32, u8, u8)> {
    // 1601年から、100ナノ秒の数
    let ticks = u64::try_from(seconds.checked_add(11_644_473_600)?)
        .ok()?
        .checked_mul(10_000_000)?;
    let file = FILETIME {
        dwLowDateTime: ticks as u32,
        dwHighDateTime: (ticks >> 32) as u32,
    };
    let empty = SYSTEMTIME {
        wYear: 0,
        wMonth: 0,
        wDayOfWeek: 0,
        wDay: 0,
        wHour: 0,
        wMinute: 0,
        wSecond: 0,
        wMilliseconds: 0,
    };
    let (mut utc, mut local) = (empty, empty);
    // SAFETY: どれも、この関数が持つ値への参照。時間帯の空は、PCの今の時間帯
    let done = unsafe {
        FileTimeToSystemTime(&file, &mut utc) != 0
            && SystemTimeToTzSpecificLocalTimeEx(std::ptr::null(), &utc, &mut local) != 0
    };
    done.then_some((i32::from(local.wYear), local.wMonth as u8, local.wDay as u8))
}

pub(crate) fn cosmos_bases() -> (Option<PathBuf>, Option<PathBuf>) {
    (crate::place_in("LOCALAPPDATA"), crate::place_in("APPDATA"))
}

pub(crate) fn is_in_use(error: &std::io::Error) -> bool {
    const ERROR_SHARING_VIOLATION: i32 = 32;
    const ERROR_LOCK_VIOLATION: i32 = 33;
    matches!(
        error.raw_os_error(),
        Some(ERROR_SHARING_VIOLATION | ERROR_LOCK_VIOLATION)
    )
}

pub(crate) fn sync_dir(path: &Path) -> std::io::Result<()> {
    use std::os::windows::fs::OpenOptionsExt;
    // フォルダを開くには、この指定が要る。届けるには、書く権利も要る
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    std::fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?
        .sync_all()
}

pub(crate) fn open_read_locked(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt;
    // FILE_SHARE_READ だけを許す。書き込みと削除の共有は許さない。
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(path)
}

pub(crate) fn configure_background(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

pub(crate) fn configure_agent_process(command: &mut Command) {
    configure_background(command);
}

pub(crate) fn is_process_alive(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    // SAFETY: 開いたハンドルは、この関数の中で必ず閉じる。終了コードの書き込み先は、
    // この関数の中の変数。
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            // 開けないのは、プロセスが無いか、見る権限が無いとき。どちらも「動いている」とは言えない。
            return false;
        }
        let mut exit_code: u32 = 0;
        let read = GetExitCodeProcess(handle, &mut exit_code) != 0;
        CloseHandle(handle);
        read && exit_code == STILL_ACTIVE as u32
    }
}

pub(crate) fn find_app_package_location(package_name: &str) -> Option<PathBuf> {
    // パッケージの置き場所は一覧できないので、OS に問い合わせる。
    let script = format!(
        "(Get-AppxPackage -Name '{package_name}' | Sort-Object Version -Descending | \
         Select-Object -First 1).InstallLocation"
    );
    let mut command = Command::new("powershell");
    command
        .args(["-NoProfile", "-NonInteractive", "-Command", &script])
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    configure_background(&mut command);
    let output = command.output().ok()?;
    let location = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.status.success() && !location.is_empty()).then(|| PathBuf::from(location))
}

/// 利用者のフォルダの許しを引き継ぐ。
pub(crate) fn create_private(path: &Path) -> std::io::Result<std::fs::File> {
    std::fs::File::create_new(path)
}

mod stop;
pub(crate) use stop::on_stop_request;

/// `\\?\` で始まる形を、ふだんの形に戻す。戻せない長さのものは、そのまま。
pub(crate) fn plain_place(real: PathBuf) -> PathBuf {
    const LONGEST: usize = 259;
    let Some(text) = real.to_str().filter(|text| text.len() <= LONGEST) else {
        return real;
    };
    match text.strip_prefix(r"\\?\") {
        Some(rest) if rest.starts_with(r"UNC\") => format!(r"\\{}", &rest[4..]).into(),
        Some(rest) if rest.as_bytes().get(1) == Some(&b':') => rest.into(),
        _ => real,
    }
}

pub(crate) fn is_network_place(path: &Path) -> bool {
    let text = path.to_string_lossy().replace('/', "\\");
    // `GetDriveTypeW` の返す、ネットワークドライブの番号
    const REMOTE: u32 = 4;
    let remote = |text: &str| match text.as_bytes() {
        [letter, b':', ..] if letter.is_ascii_alphabetic() => {
            let root = wide(Path::new(&format!("{}:\\", char::from(*letter))));
            // SAFETY: 終わりに0を置いた名前を渡し、呼び出しの間は持っている
            Some(unsafe { GetDriveTypeW(root.as_ptr()) } == REMOTE)
        }
        _ => None,
    };
    let verbatim = [r"\\?\", r"\??\"];
    match verbatim.iter().find_map(|mark| text.strip_prefix(mark)) {
        // ドライブでも、ボリュームでもなければ、ネットワークか機器
        Some(rest) => !rest.starts_with("Volume{") && remote(rest).unwrap_or(true),
        None => text.starts_with(r"\\") || remote(&text).unwrap_or(false),
    }
}

pub(crate) fn drive_roots() -> Vec<PathBuf> {
    // SAFETY: 引数はない
    let drives = unsafe { GetLogicalDrives() };
    let each = (b'A'..=b'Z').enumerate();
    let each = each.filter(|(at, _)| drives & (1 << at) != 0);
    each.map(|(_, letter)| format!("{}:\\", char::from(letter)).into())
        .collect()
}

/// シェルを通さない。URLの中の記号を、コマンドとして読ませないため。
pub(crate) fn browser_command(url: &str) -> Command {
    let mut command = Command::new("rundll32");
    command.args(["url.dll,FileProtocolHandler", url]);
    command
}
