//! 作業場所を選ぶために、フォルダの名前を読む。ファイルの名前と中身は読まない。
//!
//! 場所は、一つずつたどる。リンクは、先を開く前に行き先の書き方を見て、ネットワークの場所なら開かない。最後に本当の
//! 場所に直すので、大文字と小文字、短い名前（`8.3`）、末尾の点と空白の違いで、選べない所をすり抜けない。

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs::FileType;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use acz_os_platform::{is_network_place, real_place};

use super::Desk;

/// 一度に返すフォルダの数
const MOST: usize = 1000;
/// 一つのフォルダで、調べる項目の数
const MOST_READ: usize = 100_000;
/// たどるリンクの数
const DEEPEST: usize = 32;

/// 選べないわけ。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Why {
    /// ACZ、WMH、KBPのデータと設定の場所
    Products,
    Network,
    Unreadable,
    /// 名前が点か空白で終わり、ふつうの書き方では開けない
    Name,
}

/// たどった先。
#[derive(Debug, PartialEq, Eq)]
pub enum Followed {
    /// 本当の場所。フォルダでないこともある
    At(PathBuf),
    Network,
    Unreadable,
    Missing,
}

#[derive(Debug, PartialEq, Eq)]
pub struct Folder {
    pub name: String,
    pub path: PathBuf,
    /// シンボリックリンクか、ジャンクション
    pub link: bool,
    pub why: Option<Why>,
}

/// 3製品のデータと設定の場所。作業場所にできない。
pub fn products(desk: &Desk) -> Vec<PathBuf> {
    let places = [desk.here.data.path(), desk.here.config.as_path()];
    places.iter().filter_map(|at| real_place(at).ok()).collect()
}

/// `real`（本当の場所）が、`places` のどれかの中か。
pub fn is_within(real: &Path, places: &[PathBuf]) -> bool {
    places.iter().any(|place| real.starts_with(place))
}

fn failed(error: &std::io::Error) -> Followed {
    match error.kind() {
        ErrorKind::NotFound | ErrorKind::NotADirectory => Followed::Missing,
        _ => Followed::Unreadable,
    }
}

/// 根と、その下の名前に分ける。
fn parts(path: &Path) -> (PathBuf, Vec<OsString>) {
    let mut root = PathBuf::new();
    let mut names = Vec::new();
    for part in path.components() {
        match part {
            Component::Prefix(_) | Component::RootDir => root.push(part),
            Component::CurDir => {}
            Component::ParentDir => names.push("..".into()),
            Component::Normal(name) => names.push(name.into()),
        }
    }
    (root, names)
}

/// 絶対の場所 `path` を、リンクをたどって本当の場所にする。
pub fn follow(path: &Path) -> Followed {
    if is_network_place(path) {
        return Followed::Network;
    }
    let (mut done, names) = parts(path);
    let mut left: VecDeque<OsString> = names.into();
    let mut links = 0;
    while let Some(name) = left.pop_front() {
        if name == ".." {
            done.pop();
            continue;
        }
        let next = done.join(&name);
        let found = match std::fs::symlink_metadata(&next) {
            Ok(found) => found,
            Err(error) => return failed(&error),
        };
        if !found.file_type().is_symlink() {
            done = next;
            continue;
        }
        links += 1;
        let to = match std::fs::read_link(&next) {
            Ok(to) if links <= DEEPEST => to,
            Ok(_) => return Followed::Unreadable,
            Err(error) => return failed(&error),
        };
        if is_network_place(&to) {
            return Followed::Network;
        }
        // 相対の行き先は、リンクのあるフォルダから
        let (root, names) = parts(&done.join(to));
        done = root;
        for name in names.into_iter().rev() {
            left.push_front(name);
        }
    }
    match real_place(&done) {
        Ok(real) => Followed::At(real),
        Err(error) => failed(&error),
    }
}

/// フォルダを指すリンクか。Windows では、先を開かずに分かる。
#[cfg(windows)]
fn may_lead_to_folder(kind: FileType) -> bool {
    std::os::windows::fs::FileTypeExt::is_symlink_dir(&kind)
}

#[cfg(not(windows))]
fn may_lead_to_folder(_kind: FileType) -> bool {
    true
}

/// リンク `at` を選べないわけ。フォルダを指していなければ `None`。
fn link_why(at: &Path, kind: FileType, places: &[PathBuf]) -> Option<Option<Why>> {
    if !may_lead_to_folder(kind) {
        return None;
    }
    Some(match follow(at) {
        Followed::At(to) if !to.is_dir() => return None,
        Followed::At(to) => is_within(&to, places).then_some(Why::Products),
        Followed::Network => Some(Why::Network),
        Followed::Unreadable | Followed::Missing => Some(Why::Unreadable),
    })
}

/// `real`（本当の場所）の下のフォルダと、途中までか。
pub fn list(real: &Path, places: &[PathBuf]) -> std::io::Result<(Vec<Folder>, bool)> {
    let mut folders = Vec::new();
    let mut cut = false;
    for (read, entry) in std::fs::read_dir(real)?.enumerate() {
        if read == MOST_READ {
            cut = true;
            break;
        }
        let entry = entry?;
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if !kind.is_dir() && !kind.is_symlink() {
            continue;
        }
        // 文字にできない名前は、選んでも渡し返せない
        let Ok(name) = entry.file_name().into_string() else {
            cut = true;
            continue;
        };
        let path = real.join(&name);
        let why = match kind.is_symlink() {
            true => match link_why(&path, kind, places) {
                Some(why) => why,
                None => continue,
            },
            false if is_within(&path, places) => Some(Why::Products),
            false => (cfg!(windows) && name.ends_with(['.', ' '])).then_some(Why::Name),
        };
        folders.push(Folder {
            name,
            path,
            link: kind.is_symlink(),
            why,
        });
    }
    folders.sort_by_cached_key(|folder| (folder.name.to_lowercase(), folder.name.clone()));
    cut |= folders.len() > MOST;
    folders.truncate(MOST);
    Ok((folders, cut))
}

#[cfg(test)]
mod tests;
