//! つないでいる製品と、その実行ファイル。

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::SystemTime;

use super::Product;

/// つなぎ方。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Link {
    /// つないでいない。
    Off,
    /// 利用者はつないだが、使えない。版が合わないか、まだ確かめられていない。
    Waiting,
    /// 使える。
    Ready,
}

/// 実行ファイルが入れ替わっていないかを、中を読まずに見分ける。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Stamp {
    size: u64,
    changed: Option<SystemTime>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Program {
    pub path: PathBuf,
    pub stamp: Stamp,
}

impl Program {
    /// 設定に書いた場所。なければ `search`（`PATH`）から。相対の場所は使わない。作業フォルダに置かれたものを動かさない
    pub fn find(name: &str, set: Option<&Path>, search: &OsStr) -> Option<Self> {
        if let Some(path) = set {
            return Self::at(path.into());
        }
        let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
        let folders = std::env::split_paths(search).filter(|folder| folder.is_absolute());
        folders.map(|folder| folder.join(&file)).find_map(Self::at)
    }

    fn at(path: PathBuf) -> Option<Self> {
        let found = path.metadata().ok().filter(std::fs::Metadata::is_file)?;
        let stamp = Stamp {
            size: found.len(),
            changed: found.modified().ok(),
        };
        Some(Self { path, stamp })
    }

    fn is_same(&self) -> bool {
        Self::at(self.path.clone()).as_ref() == Some(self)
    }
}

#[derive(Debug, Clone)]
struct Seat {
    link: Link,
    /// 版を確かめた実行ファイル。
    program: Option<Program>,
}

/// つないでいる製品の一覧。写しても、同じものを見る。
#[derive(Debug, Clone, Default)]
pub struct Connected(Arc<RwLock<[Option<Seat>; 2]>>);

impl Connected {
    pub(super) fn set(&self, product: Product, link: Link, program: Option<Program>) {
        let mut all = self.0.write().unwrap_or_else(PoisonError::into_inner);
        all[product as usize] = Some(Seat { link, program });
    }

    /// 版を確かめた結果に合わせる。確かめる間に外されていれば、何も変えない
    pub(super) fn settle(&self, product: Product, link: Link, program: Option<Program>) {
        let mut all = self.0.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(seat) = &mut all[product as usize]
            && seat.link != Link::Off
        {
            *seat = Seat { link, program };
        }
    }

    fn seat(&self, name: &str) -> Option<Seat> {
        let product = Product::named(name)?;
        let all = self.0.read().unwrap_or_else(PoisonError::into_inner);
        all[product as usize].clone()
    }

    /// 利用者がつないだか。使えるとは限らない。
    pub fn is_linked(&self, name: &str) -> bool {
        self.seat(name).is_some_and(|seat| seat.link != Link::Off)
    }

    /// 使えるか。確かめた後に実行ファイルが入れ替わっていれば、確かめ直すまでは、使えない（ACZ-49）。
    pub fn contains(&self, name: &str) -> bool {
        self.seat(name).is_some_and(|seat| {
            seat.link == Link::Ready && seat.program.as_ref().is_none_or(Program::is_same)
        })
    }

    /// 使える製品の名前。
    pub fn names(&self) -> Vec<&'static str> {
        let all = Product::ALL.map(Product::name).into_iter();
        all.filter(|name| self.contains(name)).collect()
    }
}

/// 確かめ終えた製品の一覧から作る。
impl<'a> FromIterator<&'a str> for Connected {
    fn from_iter<I: IntoIterator<Item = &'a str>>(names: I) -> Self {
        let all = Self::default();
        for product in names.into_iter().filter_map(Product::named) {
            all.set(product, Link::Ready, None);
        }
        all
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ACZ-49
    #[test]
    fn acz_49_a_replaced_program_is_not_used_until_it_is_checked_again() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir
            .path()
            .join(format!("wmh{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&file, "一つ目").unwrap();
        let search = std::env::join_paths(["relative".into(), dir.path().to_owned()]).unwrap();
        let found = Program::find("wmh", None, &search).unwrap();
        assert_eq!(found.path, file);
        assert!(Program::find("kbp", None, &search).is_none());
        // 書いた場所になければ、`PATH` からは探さない
        assert!(Program::find("wmh", Some(&dir.path().join("none")), &search).is_none());

        let connected = Connected::default();
        assert!(!connected.is_linked("wmh"));
        connected.set(Product::Wmh, Link::Waiting, Some(found.clone()));
        assert!(connected.is_linked("wmh") && !connected.contains("wmh"));
        connected.set(Product::Wmh, Link::Ready, Some(found));
        assert_eq!(connected.clone().names(), ["wmh"]);
        std::fs::write(&file, "入れ替えた").unwrap();
        assert!(connected.is_linked("wmh") && !connected.contains("wmh"));
        std::fs::remove_file(&file).unwrap();
        assert!(!connected.contains("wmh"));
        // 確かめる間に外された
        connected.set(Product::Wmh, Link::Off, None);
        connected.settle(Product::Wmh, Link::Ready, None);
        connected.settle(Product::Kbp, Link::Ready, None);
        assert!(connected.names().is_empty() && !connected.is_linked("wmh"));
    }
}
