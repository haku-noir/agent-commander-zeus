//! 作業フォルダの差分と、編集中のファイルを読む口。
//!
//! リポジトリの設定、フック、`.gitattributes` は、エージェントが書き換えられる。[`Reading`] の他の読み方と同じに、
//! ACZの空のリポジトリの設定で動かし、索引とオブジェクトだけを借りる。索引は書き直さない。

use std::collections::BTreeMap;
use std::io::{BufRead, Read};

use crate::outgoing::{Oid, Piped, ReadError, Reading};
use crate::{WorktreeEdits, bounded};

/// どこまで返すか。
#[derive(Debug, Clone, Copy)]
pub struct DiffLimits {
    /// ファイルの数
    pub files: usize,
    /// 一つのファイルの差分のバイト数
    pub each: usize,
    /// 差分の合計のバイト数
    pub all: usize,
}

impl Default for DiffLimits {
    fn default() -> Self {
        Self {
            files: 1000,
            each: 64 << 10,
            all: 1 << 20,
        }
    }
}

/// これを超えるファイルは、Gitにバイナリとして扱わせる。中身を比べない
const BIG: &str = "core.bigFileThreshold=4m";

/// 一度の差分で、捨てる分も合わせて読むバイト数の上限
const MOST_READ: usize = 32 << 20;

/// 変わったファイル一つ。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    /// 作業ツリーの根からの相対パス
    pub path: String,
    /// `git status --porcelain` の先頭2文字
    pub code: String,
    /// Gitの知らないファイルの大きさ。中身は読まない
    pub size: Option<u64>,
    /// バイナリか、大きすぎて中身を比べないもの
    pub binary: bool,
    /// ユニファイド形式の差分。中身の違いがないか、Gitの知らないファイルなら `None`
    pub patch: Option<String>,
    /// 上限を超えて、差分が途中まで
    pub cut: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Diff {
    pub files: Vec<FileDiff>,
    /// ファイルの一覧が途中まで
    pub cut: bool,
}

impl Reading {
    /// 保存していない変更のある、ファイルの名前と状態。
    fn unsaved_files(&self, head: Option<&Oid>) -> Result<Vec<(String, String)>, ReadError> {
        let told = self.status(head, &["-z", "--no-renames", "--untracked-files=all"])?;
        let each = told.split('\0').filter_map(|entry| {
            let (code, path) = entry.split_at_checked(3)?;
            Some((code[..2].to_owned(), path.to_owned()))
        });
        Ok(each.collect())
    }

    /// 編集中のファイル。作業フォルダがなければ誤り。
    pub fn edits(&self) -> Result<WorktreeEdits, ReadError> {
        let top = self.top().ok_or(ReadError::Failed("status"))?;
        let head = self.head_now()?;
        let files = self.unsaved_files(head.as_ref())?;
        Ok(WorktreeEdits {
            toplevel: top.to_string_lossy().into_owned(),
            common_dir: self.common_dir().to_string_lossy().into_owned(),
            paths: files.into_iter().map(|(_, path)| path).collect(),
        })
    }

    /// 今のコミットと、作業フォルダの違い。
    pub fn diff(&self, limits: DiffLimits) -> Result<Diff, ReadError> {
        let top = self.top().ok_or(ReadError::Failed("status"))?;
        let head = self.head_now()?;
        let listed = self.unsaved_files(head.as_ref())?;
        let cut = listed.len() > limits.files;
        let mut patches = self.patches(head.as_ref(), limits)?;
        let files = listed.into_iter().take(limits.files).map(|(code, path)| {
            let untracked = code == "??";
            let size = untracked
                .then(|| std::fs::symlink_metadata(top.join(&path)).ok())
                .flatten()
                .map(|found| found.len());
            let found = patches.each.remove(&path);
            // 打ち切った先のファイルは、差分があるかも分からない
            let lost = patches.stopped && !untracked && found.is_none();
            let (patch, binary, over) = match found {
                Some(one) => (Some(one.text), one.binary, one.cut),
                None => (None, false, lost),
            };
            FileDiff {
                path,
                code,
                size,
                binary,
                patch,
                cut: over,
            }
        });
        Ok(Diff {
            files: files.collect(),
            cut,
        })
    }

    /// ファイルごとの差分。
    ///
    /// `git diff` は、`--no-optional-locks` を付けても索引を書き直すので、`diff-index` を使う。
    fn patches(&self, head: Option<&Oid>, limits: DiffLimits) -> Result<Patches, ReadError> {
        const NAME: &str = "diff-index";
        let top = self.top().ok_or(ReadError::Failed(NAME))?;
        // コミットがまだなければ、空の木と比べる
        let base = match head {
            Some(head) => head.as_str(),
            None if self.digits == 64 => {
                "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321"
            }
            None => "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
        };
        let args = [
            "--no-optional-locks",
            "-c",
            "core.quotePath=false",
            "-c",
            BIG,
            NAME,
            "-p",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--no-color",
            // 部分モジュールの中では、その設定のプログラムが動くので、指すコミットの違いだけを見る
            "--ignore-submodules=dirty",
            base,
            "--",
        ];
        let command = self.apart(&self.room, top, &self.index, &args);
        let mut piped = Piped::start(command, NAME, String::new())?;
        let mut patches = Patches::default();
        let (mut read, mut kept) = (0, 0);
        // 今読んでいるファイル
        let mut current: Option<(String, Patch)> = None;
        let mut line = Vec::new();
        // 長い行は分けて読む。続きの塊は、`diff --git` で始まっても、行の初めではない
        let mut first = true;
        loop {
            line.clear();
            let most = bounded::LINE as u64;
            let got = piped.output().take(most).read_until(b'\n', &mut line);
            let got = got.map_err(|_| ReadError::Unreadable(NAME))?;
            if got == 0 {
                piped.finish()?;
                break;
            }
            read += got;
            let begins = std::mem::replace(&mut first, line.ends_with(b"\n"));
            let header = begins && line.starts_with(b"diff --git ");
            if header || begins && line.starts_with(b"* Unmerged path ") {
                patches.put(current.take());
                if header {
                    let path = header_path(&String::from_utf8_lossy(&line));
                    current = path.map(|path| (path, Patch::default()));
                }
            }
            if let Some((_, patch)) = &mut current {
                patch.binary |= begins && line.starts_with(b"Binary files ");
                let fits = !patch.cut && patch.text.len() + got <= limits.each;
                if fits && kept + got <= limits.all {
                    patch.text += &String::from_utf8_lossy(&line);
                    kept += got;
                } else {
                    patch.cut = true;
                    patches.stopped |= kept + got > limits.all;
                }
            }
            if patches.stopped || read > MOST_READ {
                patches.stopped = true;
                break;
            }
        }
        patches.put(current);
        Ok(patches)
    }
}

#[derive(Default)]
struct Patch {
    text: String,
    binary: bool,
    cut: bool,
}

#[derive(Default)]
struct Patches {
    each: BTreeMap<String, Patch>,
    /// 合計の上限で、途中で読むのをやめた
    stopped: bool,
}

impl Patches {
    fn put(&mut self, one: Option<(String, Patch)>) {
        let Some((path, patch)) = one else { return };
        // 種類が変わったファイルは、消した分と加えた分に分かれて出る
        let all = self.each.entry(path).or_default();
        all.text += &patch.text;
        all.binary |= patch.binary;
        all.cut |= patch.cut;
    }
}

/// `diff --git a/P b/P` の行の `P`。名前の変更を出させていないので、二つは同じ。
fn header_path(line: &str) -> Option<String> {
    let rest = line
        .strip_prefix("diff --git ")?
        .trim_end_matches(['\r', '\n']);
    if let Some(quoted) = rest.strip_prefix('"') {
        return unquote(quoted)?.strip_prefix("a/").map(str::to_owned);
    }
    let length = rest.len().checked_sub(5)? / 2;
    let path = rest.strip_prefix("a/")?.get(..length)?;
    Some(path.to_owned())
}

/// Gitが引用した名前の、閉じる `"` までを戻す。
fn unquote(text: &str) -> Option<String> {
    let mut bytes = text.bytes();
    let mut name = Vec::new();
    loop {
        match bytes.next()? {
            b'"' => return String::from_utf8(name).ok(),
            b'\\' => name.push(match bytes.next()? {
                b'a' => 7,
                b'b' => 8,
                b't' => b'\t',
                b'n' => b'\n',
                b'v' => 11,
                b'f' => 12,
                b'r' => b'\r',
                first @ b'0'..=b'7' => {
                    let digit = |b: Option<u8>| b?.checked_sub(b'0').filter(|d| *d < 8);
                    let (second, third) = (digit(bytes.next())?, digit(bytes.next())?);
                    (first - b'0') * 64 + second * 8 + third
                }
                other => other,
            }),
            other => name.push(other),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::header_path;

    #[test]
    fn the_name_is_read_from_the_header_line() {
        let read = |line| header_path(line).unwrap();
        assert_eq!(read("diff --git a/x.txt b/x.txt\n"), "x.txt");
        assert_eq!(read("diff --git a/a b/c d b/a b/c d\n"), "a b/c d");
        assert_eq!(read("diff --git a/名前 b/名前\r\n"), "名前");
        assert_eq!(
            read("diff --git \"a/q\\\"t\\tu\\343\\201\\202\" \"b/q\\\"t\\tu\\343\\201\\202\"\n"),
            "q\"t\tuあ"
        );
    }
}
