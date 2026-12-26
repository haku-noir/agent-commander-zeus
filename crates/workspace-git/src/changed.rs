//! 二つの時点の間に、変わったファイル。ファイルの中身は読まない。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::SystemTime;

use crate::{ReadError, Reading};

/// 一度に返すファイルの数の上限
const MOST: usize = 1000;

/// 索引を書き直させず、設定に書いた監視のプログラムも動かさない
const QUIET: [&str; 3] = ["--no-optional-locks", "-c", "core.fsmonitor=false"];

/// ある時点の、今いるコミットと、保存していない変更のあるファイル
#[derive(Debug, Clone)]
pub struct Snapshot {
    head: Option<String>,
    unsaved: BTreeMap<String, Mark>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Mark {
    code: String,
    size: u64,
    written: Option<SystemTime>,
}

impl Reading {
    fn quietly(&self, args: &[&str], name: &'static str) -> Result<String, ReadError> {
        self.ask(&[&QUIET[..], args].concat(), name)
    }

    pub fn snapshot(&self) -> Result<Snapshot, ReadError> {
        let top = self.top.as_deref().ok_or(ReadError::Failed("status"))?;
        // まだコミットがなければ、読めない
        let head = self.quietly(&["rev-parse", "--verify", "--quiet", "HEAD"], "rev-parse");
        let status = [
            "status",
            "--porcelain",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ];
        let told = self.quietly(&status, "status")?;
        let unsaved = told.split('\0').filter_map(|entry| {
            let (code, path) = entry.split_at_checked(3)?;
            Some((path.to_owned(), Mark::of(code, &top.join(path))))
        });
        Ok(Snapshot {
            head: head.ok(),
            unsaved: unsaved.collect(),
        })
    }

    /// `before` の後に変わったファイル。開いたフォルダからの相対の名前で、外のものは `../` で始まる
    pub fn changed_since(&self, before: &Snapshot) -> Result<Vec<String>, ReadError> {
        let now = self.snapshot()?;
        let either = before.unsaved.keys().chain(now.unsaved.keys());
        let mut changed: BTreeSet<String> = either
            .filter(|path| before.unsaved.get(*path) != now.unsaved.get(*path))
            .cloned()
            .collect();
        if let Some(new) = now.head.as_deref()
            && before.head != now.head
        {
            let told = match before.head.as_deref() {
                Some(old) => {
                    let diff = ["diff", "--name-only", "-z", "--no-renames", "--no-ext-diff"];
                    self.quietly(&[&diff[..], &[old, new]].concat(), "diff")?
                }
                None => self.quietly(&["ls-tree", "-r", "--name-only", "-z", new], "ls-tree")?,
            };
            let named = told.split('\0').filter(|path| !path.is_empty());
            changed.extend(named.map(str::to_owned));
        }
        let prefix = self.quietly(&["rev-parse", "--show-prefix"], "rev-parse")?;
        let under = |path: String| match path.strip_prefix(&prefix) {
            Some(rest) => rest.to_owned(),
            None => format!("../{path}"),
        };
        Ok(changed.into_iter().take(MOST).map(under).collect())
    }
}

impl Mark {
    fn of(code: &str, file: &Path) -> Self {
        let found = std::fs::symlink_metadata(file).ok();
        Self {
            code: code.to_owned(),
            size: found.as_ref().map_or(0, std::fs::Metadata::len),
            written: found.and_then(|found| found.modified().ok()),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::{Command, Stdio};

    use super::*;

    fn git(dir: &Path, args: &[&str]) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args([
                "-c",
                "user.name=test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }

    #[test]
    fn what_changed_between_two_moments_is_named_from_the_opened_folder() {
        let dir = tempfile::tempdir().unwrap();
        let (repo, rooms) = (dir.path().join("repo"), dir.path().join("rooms"));
        let sub = repo.join("sub");
        fs::create_dir_all(&sub).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        let write = |name: &str, text: &str| fs::write(repo.join(name), text).unwrap();
        for name in ["sub/kept", "sub/committed", "sub/edited", "sub/removed"] {
            write(name, "one");
        }
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        write("sub/dirty-before", "one");
        write("sub/untouched", "one");

        let reading = Reading::open(&rooms, &sub).unwrap();
        let before = reading.snapshot().unwrap();
        assert_eq!(
            reading.changed_since(&before).unwrap(),
            Vec::<String>::new()
        );

        write("sub/committed", "two");
        git(&repo, &["commit", "-q", "-am", "next"]);
        write("sub/edited", "three");
        write("sub/dirty-before", "longer than one");
        write("sub/new 名前", "one");
        write("outside", "one");
        fs::remove_file(sub.join("removed")).unwrap();

        let mut changed = reading.changed_since(&before).unwrap();
        changed.sort();
        let wanted = [
            "../outside",
            "committed",
            "dirty-before",
            "edited",
            "new 名前",
            "removed",
        ];
        assert_eq!(changed, wanted);
    }
}
