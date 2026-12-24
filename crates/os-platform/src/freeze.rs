//! フォルダの中身への、書き込みの拒否（docs/DETAIL.md 10章の凍結）。
//!
//! フォルダと、その中の全部の一つずつに付ける。引き継ぎは使わない。引き継ぎを決め直すと、ほかのフォルダから
//! 動かしてきたものの権限が、外した後に元へ戻らないため。リンクの先へは進まない。
//!
//! 途中で止まっても、もう一度行えば続きから終わる。終えた印は、根に最後に付け、最初に外す。

use std::io::Error;
use std::path::{Path, PathBuf};

use crate::{home_root, imp};

/// 付き具合。根だけを見る。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WriteBan {
    /// 付いていないか、外し終えた。
    None,
    /// 付ける途中か、外す途中。
    Partly,
    /// 付け終えた。付けられなかった場所があったかは、[`check_write_ban`] で調べる。
    Whole,
}

/// 一つのファイルかフォルダの状態。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Mark {
    None,
    Banned,
    /// 根だけ。中の全部を終えた。
    Finished,
}

/// 思いどおりにならなかった場所。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreached {
    pub path: PathBuf,
    pub why: String,
}

/// 根と、その中の全部を見た結果。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BanReport {
    /// 見たファイルとフォルダの数。
    pub seen: u64,
    /// できなかった場所。初めの [`BanReport::MOST`] まで。
    pub unreached: Vec<Unreached>,
    /// 載せ切れなかった数。
    pub more: u64,
}

impl BanReport {
    pub const MOST: usize = 100;

    fn add(&mut self, path: &Path, why: impl ToString) {
        if self.unreached.len() == Self::MOST {
            self.more += 1;
            return;
        }
        self.unreached.push(Unreached {
            path: shown(path),
            why: why.to_string(),
        });
    }
}

#[derive(Debug, thiserror::Error)]
pub enum BanError {
    #[error("このOSでは、書き込みの拒否を付けられない")]
    Unsupported,
    #[error("フォルダがない")]
    NotThere,
    /// ドライブの根、利用者のフォルダ、守る場所を含むか、守る場所の中にある。
    #[error("広すぎるか、ACZが使う場所なので、書き込みを止められない")]
    TooWide,
    #[error("書き込みの拒否を変えられない: {0}")]
    Refused(Error),
}

/// `root` と、その中の全部に付ける。もう付いているものは変えない。`keep` は、止めると困る場所（ACZのデータなど）。
///
/// 終わった時に開いているファイルへは、開いたプロセスがまだ書ける。使っているプロセスは、先に止める。
/// 根のフォルダの名前を変えることは、上のフォルダの権限で決まるので、止まらない。
pub fn ban_writes(root: &Path, keep: &[PathBuf]) -> Result<BanReport, BanError> {
    ban(root, keep, &mut |_| {})
}

/// `root` と、その中の全部から、ACZが付けたものだけを外す。ほかの権限には触れない。
pub fn lift_write_ban(root: &Path) -> Result<BanReport, BanError> {
    lift(root, &mut |_| {})
}

/// 付き具合。中は見ない。
pub fn write_ban(root: &Path) -> Result<WriteBan, BanError> {
    let mark = imp::ban_mark(&folder(root)?).map_err(refused)?;
    Ok(match mark {
        Mark::None => WriteBan::None,
        Mark::Banned => WriteBan::Partly,
        Mark::Finished => WriteBan::Whole,
    })
}

/// 中の全部を見て、付いていない場所を返す。変えない。
pub fn check_write_ban(root: &Path) -> Result<BanReport, BanError> {
    let root = folder(root)?;
    let mut report = BanReport::default();
    each(&root, &mut report, &mut |path| match imp::ban_mark(path)? {
        Mark::None => Err(Error::other("書き込みの拒否が付いていない")),
        Mark::Banned | Mark::Finished => Ok(()),
    });
    Ok(report)
}

pub(crate) fn ban(
    root: &Path,
    keep: &[PathBuf],
    at: &mut dyn FnMut(&Path),
) -> Result<BanReport, BanError> {
    let root = folder(root)?;
    if too_wide(&root, keep) {
        return Err(BanError::TooWide);
    }
    // 根に付けられなければ、中にも付けない。
    imp::set_ban_mark(&root, Mark::Banned).map_err(refused)?;
    let mut report = BanReport::default();
    // フォルダに付けてから、中を数える。先に数えると、その後に作られたものを見落とす。
    each(&root, &mut report, &mut |path| {
        at(path);
        imp::set_ban_mark(path, Mark::Banned)
    });
    at(&root);
    imp::set_ban_mark(&root, Mark::Finished).map_err(refused)?;
    Ok(report)
}

pub(crate) fn lift(root: &Path, at: &mut dyn FnMut(&Path)) -> Result<BanReport, BanError> {
    let root = folder(root)?;
    // 途中で止まったら、根に「途中」の印が残るようにする。
    if imp::ban_mark(&root).map_err(refused)? != Mark::None {
        imp::set_ban_mark(&root, Mark::Banned).map_err(refused)?;
    }
    let mut report = BanReport::default();
    each(&root, &mut report, &mut |path| {
        at(path);
        match path == root {
            true => Ok(()),
            // 触れなくても、ACZの付けたものがなければ、残っていない。
            false => imp::set_ban_mark(path, Mark::None).or_else(|why| match imp::has_ban(path) {
                Ok(true) => Err(why),
                _ => Ok(()),
            }),
        }
    });
    at(&root);
    if report.unreached.is_empty() {
        imp::set_ban_mark(&root, Mark::None).map_err(refused)?;
    }
    Ok(report)
}

/// 根から順に、上のフォルダを先に行う。できなかった所は記録して、先へ進む。
fn each(root: &Path, report: &mut BanReport, act: &mut dyn FnMut(&Path) -> std::io::Result<()>) {
    let mut left = vec![(root.to_path_buf(), true)];
    while let Some((path, folder)) = left.pop() {
        report.seen += 1;
        if let Err(why) = act(&path) {
            report.add(&path, why);
        }
        if !folder {
            continue;
        }
        let inside = std::fs::read_dir(&path).and_then(|all| {
            let each = all.map(|one| {
                let one = one?;
                // リンクは、フォルダへのものでも、`is_dir` が偽になる。先へは進まない。
                Ok((one.path(), one.file_type()?.is_dir()))
            });
            each.collect::<std::io::Result<Vec<_>>>()
        });
        match inside {
            Ok(inside) => left.extend(inside),
            Err(why) => report.add(&path, format!("中を見られない: {why}")),
        }
    }
}

/// 長い場所と、リンクを直した、本当の場所。
fn folder(root: &Path) -> Result<PathBuf, BanError> {
    let real = std::fs::canonicalize(root).map_err(|_| BanError::NotThere)?;
    match real.is_dir() {
        true => Ok(real),
        false => Err(BanError::NotThere),
    }
}

fn refused(error: Error) -> BanError {
    match error.kind() {
        std::io::ErrorKind::Unsupported => BanError::Unsupported,
        _ => BanError::Refused(error),
    }
}

fn too_wide(root: &Path, keep: &[PathBuf]) -> bool {
    let real = |path: &Path| std::fs::canonicalize(path).ok();
    let wide = [home_root(), Some(std::env::temp_dir())];
    let mut wide = wide.into_iter().flatten();
    root.parent().is_none()
        || wide.any(|place| real(&place).is_some_and(|place| place.starts_with(root)))
        || keep.iter().filter_map(|place| real(place)).any(|place| {
            // 中にあるときも、止めると使えなくなる。
            place.starts_with(root) || root.starts_with(&place)
        })
}

/// 人に見せる形。
fn shown(path: &Path) -> PathBuf {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) if !rest.starts_with("UNC") => rest.into(),
        _ => path.into(),
    }
}

#[cfg(all(test, windows))]
mod tests;
