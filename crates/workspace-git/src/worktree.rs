//! worktreeを作る（docs/DETAIL.md 10章「作業場所を作る」）。
//!
//! **リポジトリの設定を読む `git` に、書かせない。** 設定、フック、`.gitattributes` は、エージェントが書き換えられ、
//! `git worktree add` は、そこに書いたプログラムを、ACZの権限で動かす。`core.hooksPath` を空にしても、設定に直に
//! 書いたフック（`hook.<名前>.command`）は動く。名前を並べて打ち消すと、調べた後に書き足されたものが動く。
//!
//! そこで、ACZの空のリポジトリから、オブジェクトの置き場所だけを借りて書き出す。登録とブランチは、Gitの決めた形
//! （gitrepository-layout）で、ここで書く。

use std::collections::BTreeSet;
use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use acz_os_platform::real_place;

use crate::bounded::outside;
use crate::outgoing::{Oid, Piped, ReadError, Reading};

/// 書き出すのを待つ上限。大きなリポジトリでは、数分かかることがある。
const WRITING: Duration = Duration::from_secs(10 * 60);

/// 作ったworktree。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// 掛けなかった `filter` の名前と、そのファイルの数。LFSなら、指し先の文のままになっている。
    pub filters: BTreeSet<String>,
    pub filtered: usize,
    /// 取り込んでいない部分モジュールの数。
    pub submodules: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotAdded {
    #[error("まだコミットがない")]
    NoCommit,
    #[error("同じ名前のブランチかフォルダが、もうある")]
    Taken,
    #[error("リポジトリの形が、扱えるものと違う")]
    Unusual,
    /// 置く先が、リンクを経由している。
    #[error("置く先が、別の場所を指している")]
    Elsewhere,
    #[error("ファイルを書けない")]
    Unwritten,
    #[error(transparent)]
    Git(#[from] ReadError),
}

/// 作れなかった。`left` なら、作りかけを消し切れていない。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failed {
    pub why: NotAdded,
    pub left: bool,
}

/// フォルダとブランチの、両方の名前に使えるか。英数字と `-` `_` `.` だけ。
pub fn is_worktree_name(name: &str) -> bool {
    const DEVICES: [&str; 6] = ["CON", "PRN", "AUX", "NUL", "COM", "LPT"];
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.".contains(&b);
    let upper = name.to_ascii_uppercase();
    // Windowsでは、`nul.txt` も機器を指す
    let stem = upper.split('.').next().unwrap_or_default();
    let device = match stem.split_at_checked(3) {
        Some((kind, "")) => DEVICES[..4].contains(&kind),
        Some((kind, number)) => {
            DEVICES[4..].contains(&kind)
                && number.len() == 1
                && number.bytes().all(|b| b.is_ascii_digit())
        }
        None => false,
    };
    (1..=64).contains(&name.len())
        && name.bytes().all(plain)
        && !name.starts_with(['-', '.'])
        && !name.ends_with('.')
        && !name.contains("..")
        && !upper.ends_with(".LOCK")
        && upper != "HEAD"
        && !device
        // 番号と同じ形の名前は、どちらを指すか分からなくなる
        && Oid::new(&name.to_ascii_lowercase()).is_none()
}

fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// 途中でやめたら、自分が作ったものだけを消す。
#[derive(Default)]
struct Undo {
    folders: Vec<PathBuf>,
    /// ブランチのファイルと、書いた中身。
    branch: Option<(PathBuf, String)>,
}

impl Undo {
    /// 消し切れなければ真。
    fn run(self) -> bool {
        let gone = |done: std::io::Result<()>| match done {
            Ok(()) => true,
            Err(error) => error.kind() == ErrorKind::NotFound,
        };
        let mut all = true;
        if let Some((file, text)) = self.branch
            && fs::read_to_string(&file).is_ok_and(|now| now == text)
        {
            all &= gone(fs::remove_file(file));
        }
        for folder in self.folders {
            all &= gone(fs::remove_dir_all(folder));
        }
        !all
    }
}

impl Reading {
    /// worktreeを並べるフォルダ。`root` がなければ、元のリポジトリの隣。まだ作らない。
    ///
    /// 作業フォルダの `.git` は、エージェントが書き換えられる。別のリポジトリを指していないかを、本体の側の登録で
    /// 確かめる。
    pub fn worktrees_folder(&self, root: Option<&Path>) -> Result<PathBuf, NotAdded> {
        let real = |path: &Path| real_place(path).map_err(|_| NotAdded::Unusual);
        let common = real(&self.common)?;
        let top = real(self.top().ok_or(NotAdded::Unusual)?)?;
        let main = common == top.join(".git");
        // 一覧の初めは、本体
        let mut others = self.homes()?.into_iter().skip(1);
        if !main && !others.any(|home| real_place(&home).is_ok_and(|home| home == top)) {
            return Err(NotAdded::Unusual);
        }
        // 書く先が、リンクで別の場所へ出ていない。参照を別の形で持つもの（reftable）は、書き方が違う
        let straight = |name: &str| {
            let at = common.join(name);
            at.symlink_metadata().is_err() || real_place(&at).is_ok_and(|to| to == at)
        };
        let straight = ["refs", "refs/heads", "worktrees"]
            .into_iter()
            .all(straight);
        if !straight || common.join("reftable").exists() {
            return Err(NotAdded::Unusual);
        }
        let home = match common.ends_with(".git") {
            true => common.parent().ok_or(NotAdded::Unusual)?,
            false => &common,
        };
        let name = home.file_name().ok_or(NotAdded::Unusual)?;
        let root = root.or(home.parent()).ok_or(NotAdded::Unusual)?;
        let root = real_place(root).map_err(|_| NotAdded::Elsewhere)?;
        Ok(root.join(format!("{}-worktrees", name.to_string_lossy())))
    }

    /// 今のコミットから、`name` のブランチと、`folder` の中のworktreeを作る。どちらも、もうあれば断る。
    ///
    /// `folder` は [`Self::worktrees_folder`]、`name` は [`is_worktree_name`] を通ったもの。
    pub fn add_worktree(&self, folder: &Path, name: &str) -> Result<Worktree, Failed> {
        let mut undo = Undo::default();
        self.add(folder, name, &mut undo).map_err(|why| Failed {
            why,
            left: undo.run(),
        })
    }

    fn add(&self, folder: &Path, name: &str, undo: &mut Undo) -> Result<Worktree, NotAdded> {
        let unwritten = |_| NotAdded::Unwritten;
        let taken = |error: std::io::Error| match error.kind() {
            ErrorKind::AlreadyExists => NotAdded::Taken,
            _ => NotAdded::Unwritten,
        };
        let have = |at: &Path| match fs::create_dir(at) {
            Err(error) if error.kind() != ErrorKind::AlreadyExists => Err(unwritten(error)),
            _ => Ok(()),
        };
        let straight = |at: &Path| match real_place(at) {
            Ok(real) if real == at => Ok(()),
            _ => Err(NotAdded::Elsewhere),
        };
        let head = self.head()?.ok_or(NotAdded::NoCommit)?;
        // 大文字と小文字を区別しない場所では、同じファイルになる
        let branch = format!("refs/heads/{name}").to_ascii_lowercase();
        let same = |known: &Vec<u8>| {
            let known = String::from_utf8_lossy(known).to_ascii_lowercase();
            let rest = known.strip_prefix(&branch);
            rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
        };
        if self.refs()?.all.iter().any(|(_, _, known)| same(known)) {
            return Err(NotAdded::Taken);
        }
        let common = real_place(&self.common).map_err(|_| NotAdded::Unusual)?;

        have(folder)?;
        straight(folder)?;
        let to = folder.join(name);
        fs::create_dir(&to).map_err(taken)?;
        undo.folders.push(to.clone());

        let text = format!("{head}\n");
        let heads = common.join("refs/heads");
        write_ref(&heads, name, &text).map_err(taken)?;
        undo.branch = Some((heads.join(name), text));

        have(&common.join("worktrees"))?;
        let own = self.own_folder(&common, name).map_err(unwritten)?;
        undo.folders.push(own.clone());
        let mark = to.join(".git");
        for (file, text) in [
            (own.join("HEAD"), format!("ref: refs/heads/{name}\n")),
            (own.join("commondir"), "../..\n".into()),
            (own.join("gitdir"), format!("{}\n", slashed(&mark))),
            (mark, format!("gitdir: {}\n", slashed(&own))),
        ] {
            fs::write(file, text).map_err(unwritten)?;
        }

        let index = own.join("index");
        let write = ["read-tree", "--reset", "-u", head.as_str()];
        let write = self.apart(&self.room, &to, &index, &write);
        let (status, _) = outside(write, WRITING).map_err(|why| why.of("read-tree"))?;
        if !status.success() {
            return Err(ReadError::Failed("read-tree").into());
        }
        Ok(self.left_undone(&to, &index)?)
    }

    /// 本体の中の、このworktreeのフォルダ。同じ名前があれば、Gitと同じに、番号を付ける。
    fn own_folder(&self, common: &Path, name: &str) -> std::io::Result<PathBuf> {
        let mut at = common.join("worktrees").join(name);
        let mut number = 0;
        loop {
            match fs::create_dir(&at) {
                Err(error) if error.kind() == ErrorKind::AlreadyExists && number < 1000 => {
                    number += 1;
                    at.set_file_name(format!("{name}{number}"));
                }
                done => return done.map(|()| at),
            }
        }
    }

    /// 書き出したもののうち、`filter` を掛けていないものと、部分モジュールを数える。
    fn left_undone(&self, to: &Path, index: &Path) -> Result<Worktree, ReadError> {
        let ask = |args: &[&str], name, input| {
            Piped::start(self.apart(&self.room, to, index, args), name, input)?.all()
        };
        let mut found = Worktree {
            filters: BTreeSet::new(),
            filtered: 0,
            submodules: 0,
        };
        let listed = ask(&["ls-files", "-s", "-z"], "ls-files", String::new())?;
        let mut names = String::new();
        for one in String::from_utf8_lossy(&listed).split_terminator('\0') {
            let (what, name) = one
                .split_once('\t')
                .ok_or(ReadError::Unreadable("ls-files"))?;
            found.submodules += usize::from(what.starts_with("160000 "));
            names += name;
            names.push('\0');
        }
        // 属性を書いたファイルがなければ、掛かるものもない
        let written = names
            .split('\0')
            .any(|name| name.rsplit('/').next() == Some(".gitattributes"));
        if !written && !self.common.join("info/attributes").exists() {
            return Ok(found);
        }
        let told = ask(
            &["check-attr", "--stdin", "-z", "filter"],
            "check-attr",
            names,
        )?;
        let told = String::from_utf8_lossy(&told);
        let told: Vec<&str> = told.split_terminator('\0').collect();
        for one in told.chunks(3) {
            let [_, _, filter] = one else {
                return Err(ReadError::Unreadable("check-attr"));
            };
            if !["unspecified", "unset", "set", ""].contains(filter) {
                found.filtered += 1;
                found.filters.insert(filter.to_string());
            }
        }
        Ok(found)
    }

    /// 作業フォルダを、リポジトリの設定を読まずに扱う命令。`git_dir` は、ACZのもの。
    ///
    /// 改行の扱いなど、決まった値しか取らないものだけを、元の設定から写す。
    pub(crate) fn apart(
        &self,
        git_dir: &Path,
        work_tree: &Path,
        index: &Path,
        args: &[&str],
    ) -> Command {
        let mut command = crate::outgoing::git(&self.room.with_file_name("nothing"));
        command.arg("-C").arg(work_tree);
        command.arg("--git-dir").arg(git_dir);
        command.arg("--work-tree").arg(work_tree);
        command.args(["-c", "core.longPaths=true"]);
        for (name, file) in [
            ("core.excludesFile", "exclude"),
            ("core.attributesFile", "attributes"),
        ] {
            let file = slashed(&self.common.join("info").join(file));
            command.arg("-c").arg(format!("{name}={file}"));
        }
        for setting in self.kept.plain.get_or_init(|| self.plain_settings()) {
            command.arg("-c").arg(setting);
        }
        command.args(args).env("GIT_INDEX_FILE", index);
        self.lend(&mut command);
        command
    }

    fn plain_settings(&self) -> Vec<String> {
        const NAMES: &str = "^core\\.(autocrlf|eol|filemode|symlinks|ignorecase)$";
        const VALUES: [&str; 9] = [
            "true", "false", "input", "lf", "crlf", "native", "yes", "no", "",
        ];
        // 一つもなければ、失敗で終わる
        let told = self.ask(&["config", "-z", "--get-regexp", NAMES], "config");
        let told = told.unwrap_or_default();
        let each = told
            .split_terminator('\0')
            .filter_map(|one| one.split_once('\n'));
        let plain = each.filter(|(_, value)| VALUES.contains(&value.to_ascii_lowercase().as_str()));
        plain
            .map(|(name, value)| format!("{name}={value}"))
            .collect()
    }
}

/// Gitと同じに、鍵のファイルに書いてから、名前を付ける。もうあれば `AlreadyExists`。
fn write_ref(heads: &Path, name: &str, text: &str) -> std::io::Result<()> {
    let (file, lock) = (heads.join(name), heads.join(format!("{name}.lock")));
    let mut open = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)?;
    let done = open.write_all(text.as_bytes()).and_then(|()| {
        drop(open);
        match file.symlink_metadata() {
            Err(error) if error.kind() == ErrorKind::NotFound => fs::rename(&lock, &file),
            Err(error) => Err(error),
            Ok(_) => Err(ErrorKind::AlreadyExists.into()),
        }
    });
    if done.is_err() {
        let _ = fs::remove_file(&lock);
    }
    done
}
