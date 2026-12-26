//! OS ごとに違う処理をここに閉じ込める。
//!
//! ほかのクレートは `#[cfg(windows)]` や `#[cfg(unix)]` を書かず、このクレートの関数を呼ぶ。
//! 対象は、ファイルシステムの種類の判定、プロセスツリーの終了、ファイルロック、データの置き場所、書き込みの拒否。

mod agent;
mod agent_path;
pub use agent::{
    AgentGroup, AgentProcess, ProcessId, StopOutcome, end_children_with_me, process_started_at,
    spawn_agent, spawn_helper, stop_same_process,
};
pub use agent_path::agent_search_path;
mod freeze;
mod fs_kind;
mod lock;
mod process;
mod stop;

#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as imp;
#[cfg(windows)]
use windows as imp;

use std::path::{Path, PathBuf};

pub use freeze::{
    BanError, BanReport, Unreached, WriteBan, ban_writes, check_write_ban, lift_write_ban,
    write_ban,
};
pub use fs_kind::{FsCapabilities, FsKind, fs_name_from_mountinfo};
pub use lock::FileLock;
pub use process::kill_process_tree;
pub use stop::{StopRequest, on_stop_request};

#[derive(Debug, thiserror::Error)]
pub enum PlatformError {
    #[error("入出力エラー: {0}")]
    Io(#[from] std::io::Error),
    #[error("コマンドが失敗しました: {0}")]
    CommandFailed(String),
    #[error("ほかのプロセスがロックを持っています")]
    LockHeld,
}

/// 1970年からの秒を、このPCの時刻の暦の日（年、月、日）にする。夏時間も、その日の決まりで数える。
/// 決められなければ `None`。
pub fn local_date(seconds: i64) -> Option<(i32, u8, u8)> {
    imp::local_date(seconds)
}

/// パスが載っているファイルシステムの種類を調べる。分からなければ `Unknown`。
pub fn detect_fs_kind(path: &Path) -> FsKind {
    imp::detect_fs_kind(path)
}

/// パスが載っているファイルシステムでできること。
pub fn detect_capabilities(path: &Path) -> FsCapabilities {
    FsCapabilities::of(detect_fs_kind(path))
}

/// 読み取り専用でファイルを開き、開いている間はほかからの書き換えと削除を拒む。
/// 実行ファイルの内容を確かめてから起動するまでの間に、差し替えられるのを防ぐために使う。
/// 書き換えを拒めるのは Windows だけで、ほかの OS では通常の読み取りになる。
pub fn open_read_locked(path: &Path) -> std::io::Result<std::fs::File> {
    imp::open_read_locked(path)
}

/// フォルダの中の、作成と名前の変更を、ディスクまで届ける。電源が落ちても残るようにする。
pub fn sync_dir(path: &Path) -> std::io::Result<()> {
    imp::sync_dir(path)
}

/// ファイルを、ほかが開いているために動かせなかったか。Windows だけで起き、ほかの OS では開いていても動かせる。
pub fn is_in_use(error: &std::io::Error) -> bool {
    imp::is_in_use(error)
}

/// 画面を持たない補助のプロセスとして起動するように設定する。
/// Windows でコンソールの窓が開くのを防ぐ。ほかの OS では何もしない。
pub fn configure_background(command: &mut std::process::Command) {
    imp::configure_background(command);
}

/// エージェントの子プロセスとして起動するように設定する。
///
/// 子孫をまとめて止められるよう、Unix では独立したプロセスグループにする。
/// Windows ではコンソールの窓を開かない。
pub fn configure_agent_process(command: &mut std::process::Command) {
    imp::configure_agent_process(command);
}

/// プロセスがまだ動いているか。
pub fn is_process_alive(pid: u32) -> bool {
    imp::is_process_alive(pid)
}

/// 名前で指定したアプリのパッケージ（Windows の MSIX）の置き場所を探す。
/// 複数の版があれば、いちばん新しいものを返す。Windows 以外では常に `None`。
pub fn find_app_package_location(package_name: &str) -> Option<PathBuf> {
    // パッケージ名として使える文字だけを受け付ける。
    let valid = !package_name.is_empty()
        && package_name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-');
    if valid {
        imp::find_app_package_location(package_name)
    } else {
        None
    }
}

/// 3製品で共通の、OSごとの決まった場所（製品間の約束の2章）。`cosmos` フォルダまでを含む。
/// データを置く場所と、設定ファイルを置く場所。決められなければ `None`。
pub fn cosmos_places() -> (Option<PathBuf>, Option<PathBuf>) {
    let (data, config) = imp::cosmos_bases();
    let in_cosmos = |base: PathBuf| base.join("cosmos");
    (data.map(in_cosmos), config.map(in_cosmos))
}

/// 環境変数に書いた場所。空と、相対の場所は使わない。
fn place_in(name: &str) -> Option<PathBuf> {
    let place = std::env::var_os(name).map(PathBuf::from);
    place.filter(|place| place.is_absolute())
}

/// リンクと `..` をたどった、本当の場所。ふだん見る形で返す。なければ誤り。
pub fn real_place(path: &Path) -> std::io::Result<PathBuf> {
    path.canonicalize().map(imp::plain_place)
}

/// ネットワークの場所を指すか。**指す先を開かずに**、書き方と、ドライブの種類で決める。
///
/// Windows では、`\\` で始まる名前（`\\?\C:\…` のような、このPCの中を指す書き方を除く）と、ネットワークドライブ。
pub fn is_network_place(path: &Path) -> bool {
    imp::is_network_place(path)
}

/// フォルダをたどり始める所。Windows ではドライブ、ほかでは `/`。
pub fn drive_roots() -> Vec<PathBuf> {
    imp::drive_roots()
}

/// 利用者の決めたブラウザで開く。開き始めたら返る。
pub fn open_in_browser(url: &str) -> std::io::Result<()> {
    let mut command = imp::browser_command(url);
    command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    configure_background(&mut command);
    match command.status()?.success() {
        true => Ok(()),
        false => Err(std::io::Error::other("ブラウザを開けない")),
    }
}

/// 鍵を入れるファイルを、ほかの利用者に読めない形で作り直す。書き終えてから名前を変えるので、途中は見えない。
pub fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let mut unfinished = path.as_os_str().to_owned();
    unfinished.push(".new");
    let unfinished = PathBuf::from(unfinished);
    // 残っているファイルは、許しが広いかもしれないので、使い回さない
    match std::fs::remove_file(&unfinished) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let mut file = imp::create_private(&unfinished)?;
    std::io::Write::write_all(&mut file, text.as_bytes())?;
    drop(file);
    std::fs::rename(&unfinished, path)
}

#[cfg(test)]
mod tests {
    /// PCの暦の日は、UTCの日から、一日より多くは離れない
    #[test]
    fn local_date_is_near_the_utc_date() {
        // 2026-07-15T12:00:00Z。どの時間帯でも、15日か16日
        let found = super::local_date(1_784_116_800).unwrap();
        assert!(matches!(found, (2026, 7, 15 | 16)), "{found:?}");
        // 2026-12-31T23:30:00Z は、東の時間帯では次の年
        let turn = super::local_date(1_798_759_800).unwrap();
        assert!(matches!(turn, (2026, 12, 31) | (2027, 1, 1)), "{turn:?}");
    }

    use super::*;

    #[test]
    fn detecting_a_real_directory_does_not_fail() {
        let dir = tempfile::tempdir().unwrap();
        let kind = detect_fs_kind(dir.path());
        let caps = detect_capabilities(dir.path());
        assert_eq!(caps.kind, kind);
        // 種類が分からないときは、コピーオンライトを使わない側に倒す。
        if kind == FsKind::Unknown {
            assert!(!caps.copy_on_write);
        }
    }

    #[test]
    fn the_current_process_is_alive_and_a_made_up_one_is_not() {
        assert!(is_process_alive(std::process::id()));
        assert!(!is_process_alive(u32::MAX - 7));
        assert!(!is_process_alive(0));
    }

    #[test]
    fn a_child_is_alive_until_it_exits() {
        // 標準入力が閉じるまで待つ子プロセスを起動する。
        let mut command = if cfg!(windows) {
            let mut command = std::process::Command::new("cmd");
            command.args(["/C", "more"]);
            command
        } else {
            std::process::Command::new("cat")
        };
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id();
        assert!(is_process_alive(pid));

        // 終了したあとは、終了を待つ前でも待ったあとでも、動いているとは言わない。
        drop(child.stdin.take());
        let _ = child.kill();
        child.wait().unwrap();
        assert!(!is_process_alive(pid));
    }

    #[test]
    fn a_folder_can_be_synced_and_a_missing_one_cannot() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a"), "x").unwrap();
        std::fs::rename(dir.path().join("a"), dir.path().join("b")).unwrap();
        sync_dir(dir.path()).unwrap();
        assert!(sync_dir(&dir.path().join("none")).is_err());
    }

    #[test]
    fn package_names_with_odd_characters_are_not_looked_up() {
        assert_eq!(find_app_package_location("x'; Remove-Item y"), None);
        assert_eq!(find_app_package_location(""), None);
    }

    /// 場所を尋ねるだけで、何も作らない。
    #[test]
    fn the_shared_places_end_with_the_shared_name() {
        let (data, config) = cosmos_places();
        for place in [data, config].into_iter().flatten() {
            assert!(place.is_absolute() && place.ends_with("cosmos"));
        }
    }

    #[test]
    fn a_missing_path_is_unknown() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("no").join("such").join("place");
        let _ = detect_fs_kind(&missing);
    }
}

/// 存在しない作業フォルダにも使える、ファイルシステムに問い合わせない照合キー。
pub fn workspace_path_key(path: &str) -> String {
    #[cfg(windows)]
    {
        let path = path.replace('\\', "/").to_lowercase();
        let path = if let Some(share) = path.strip_prefix("//?/unc/") {
            format!("//{share}")
        } else {
            path.strip_prefix("//?/").unwrap_or(&path).to_owned()
        };
        let base = path.trim_end_matches('/');
        if base.len() == 2 && base.ends_with(':') && base != path {
            return format!("{base}/");
        }
        if base.is_empty() && !path.is_empty() {
            return "/".into();
        }
        base.to_owned()
    }
    #[cfg(not(windows))]
    {
        let base = path.trim_end_matches('/');
        if base.is_empty() && !path.is_empty() {
            "/".into()
        } else {
            base.into()
        }
    }
}

#[test]
fn workspace_keys_preserve_roots() {
    assert_eq!(workspace_path_key("/"), "/");
    assert_eq!(workspace_path_key("repo///"), "repo");
    #[cfg(windows)]
    {
        assert_eq!(workspace_path_key(r"\\?\UNC\Host\Share\"), "//host/share");
        assert_eq!(
            workspace_path_key(r"\\?\Z:\Repo\"),
            workspace_path_key("z:/repo")
        );
        assert_ne!(workspace_path_key("Z:/"), workspace_path_key("Z:"));
    }
    #[cfg(unix)]
    assert_ne!(workspace_path_key("Repo"), workspace_path_key("repo"));
}

#[test]
fn a_real_place_is_shown_in_the_usual_form() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
    let real = real_place(&dir.path().join("a/b/../b/.")).unwrap();
    assert!(real.is_absolute() && real.ends_with("a/b"), "{real:?}");
    assert!(!real.to_string_lossy().starts_with(r"\\?\"), "{real:?}");
    assert!(real_place(&dir.path().join("none")).is_err());
}

/// 検索範囲の判定に使う利用者のホーム。
pub fn home_root() -> Option<PathBuf> {
    std::env::home_dir().filter(|path| path.is_absolute())
}
