//! 送るコミットと、その中身を読む口（docs/DETAIL.md 10章）。
//!
//! 作業フォルダのリポジトリには、エージェントが書ける。その設定、差し替え（`refs/replace`）、
//! 追加の履歴（`info/grafts`）で、読むものを変えられないよう、ACZの空のリポジトリから、オブジェクトの
//! 置き場所だけを借りて読む。利用者の設定も読まない。
//!
//! Gitの出力には、ファイル名やコミット文が混じる。誤りには、命令の名前だけを入れる。

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use acz_os_platform::configure_background;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    #[error("git を実行できない")]
    Spawn,
    #[error("git {0} が失敗した")]
    Failed(&'static str),
    #[error("git {0} の返事を読めない")]
    Unreadable(&'static str),
    #[error("送るものが、リポジトリにない")]
    Missing,
}

/// オブジェクトの番号。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Oid(String);

impl Oid {
    /// 16進の40桁か64桁だけを受ける。0だけのもの（「ない」の印）は受けない。
    pub fn new(text: &str) -> Option<Self> {
        let hex = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        let fits = matches!(text.len(), 40 | 64) && text.bytes().all(hex);
        (fits && text.bytes().any(|b| b != b'0')).then(|| Self(text.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn short(&self) -> &str {
        &self.0[..10]
    }
}

impl std::fmt::Display for Oid {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ObjectKind {
    Commit,
    Tree,
    Blob,
    Tag,
}

/// 1つのファイルの変わり方。
#[derive(Clone, PartialEq, Eq)]
pub struct Change {
    pub path: Vec<u8>,
    /// 変わった後の種類（`100644` など）と番号。消えたら `None`。
    pub new: Option<(String, Oid)>,
    /// 親にあった中身。統合のコミットでは、親ごと。
    pub old: Vec<Oid>,
}

// ファイル名を出さない。
impl std::fmt::Debug for Change {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let new = self.new.as_ref().map(|(_, oid)| oid.short());
        f.debug_struct("Change")
            .field("new", &new)
            .finish_non_exhaustive()
    }
}

/// 一つのリポジトリを読む口。
#[derive(Debug, Clone)]
pub struct Reading {
    /// 読むリポジトリ。名前を番号に直すときだけ使う。
    pub(crate) repository: PathBuf,
    /// ACZの空のリポジトリ。
    pub(crate) room: PathBuf,
    objects: PathBuf,
    /// 浅い複製の、履歴の切れ目。
    pub(crate) shallow: Option<PathBuf>,
}

/// 引き継いだ `GIT_*` を外した `git`。
pub(crate) fn plain_git() -> Command {
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name
            .to_string_lossy()
            .to_ascii_uppercase()
            .starts_with("GIT_")
        {
            command.env_remove(name);
        }
    }
    command
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stderr(Stdio::null());
    configure_background(&mut command);
    command
}

/// 利用者の設定も読まない `git`。
fn git(nothing: &Path) -> Command {
    let mut command = plain_git();
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", nothing);
    command
}

fn text_of(mut command: Command, name: &'static str) -> Result<String, ReadError> {
    let out = command
        .stdin(Stdio::null())
        .output()
        .map_err(|_| ReadError::Spawn)?;
    if !out.status.success() {
        return Err(ReadError::Failed(name));
    }
    let text = String::from_utf8(out.stdout).map_err(|_| ReadError::Unreadable(name))?;
    Ok(text.trim_end_matches(['\r', '\n']).to_string())
}

/// 空の設定ファイル。なければ作る。
fn nothing(rooms: &Path) -> Result<PathBuf, ReadError> {
    let nothing = rooms.join("nothing");
    std::fs::create_dir_all(rooms)
        .and_then(|()| std::fs::write(&nothing, ""))
        .map_err(|_| ReadError::Failed("init"))?;
    Ok(nothing)
}

/// ACZの空のリポジトリ。なければ作る。`format` は、番号の作り方。
pub(crate) fn room(rooms: &Path, format: &str) -> Result<PathBuf, ReadError> {
    let nothing = nothing(rooms)?;
    let room = rooms.join(format!("{format}.git"));
    if !room.join("HEAD").is_file() {
        let mut command = git(&nothing);
        command.args(["init", "-q", "--bare", "--template=", "-b", "none"]);
        command.arg(format!("--object-format={format}")).arg(&room);
        text_of(command, "init")?;
    }
    Ok(room)
}

impl Reading {
    /// `rooms` は、ACZが空のリポジトリを置くフォルダ。なければ作る。
    pub fn open(rooms: &Path, repository: &Path) -> Result<Self, ReadError> {
        let nothing = nothing(rooms)?;
        let mut command = git(&nothing);
        command.arg("-C").arg(repository);
        command.args(["rev-parse", "--path-format=absolute"]);
        command.args(["--git-path", "objects", "--git-path", "shallow"]);
        command.arg("--show-object-format");
        let told = text_of(command, "rev-parse")?;
        let told: Vec<&str> = told.lines().collect();
        let [objects, shallow, format @ ("sha1" | "sha256")] = told[..] else {
            return Err(ReadError::Unreadable("rev-parse"));
        };
        let (objects, shallow) = (PathBuf::from(objects), PathBuf::from(shallow));
        Ok(Self {
            repository: repository.into(),
            room: room(rooms, format)?,
            objects,
            shallow: shallow.is_file().then_some(shallow),
        })
    }

    /// 元のリポジトリの中で、名前を調べる。
    pub(crate) fn ask(&self, args: &[&str], name: &'static str) -> Result<String, ReadError> {
        let mut command = git(&self.room.with_file_name("nothing"));
        command.arg("-C").arg(&self.repository).args(args);
        text_of(command, name)
    }

    pub(crate) fn command(&self, args: &[&str]) -> Command {
        let mut command = git(&self.room.with_file_name("nothing"));
        command.arg("--git-dir").arg(&self.room).args(args);
        self.lend(&mut command);
        command
    }

    /// 送るものの置き場所を貸す。
    pub(crate) fn lend(&self, command: &mut Command) {
        // `;` などを含む場所も渡せるよう、引用する。
        let place = self.objects.to_string_lossy();
        let place = place.replace('\\', "/").replace('"', "\\\"");
        command.env("GIT_ALTERNATE_OBJECT_DIRECTORIES", format!("\"{place}\""));
        if let Some(shallow) = &self.shallow {
            command.env("GIT_SHALLOW_FILE", shallow);
        }
    }

    /// 標準入力に書きながら、標準出力を読む。
    pub(crate) fn start(
        &self,
        args: &[&str],
        name: &'static str,
        input: String,
    ) -> Result<Piped, ReadError> {
        let mut child = self
            .command(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| ReadError::Spawn)?;
        let mut stdin = child.stdin.take().ok_or(ReadError::Spawn)?;
        let output = BufReader::new(child.stdout.take().ok_or(ReadError::Spawn)?);
        // 書き終える前に、相手の出力が詰まることがある。
        std::thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        });
        Ok(Piped {
            child,
            output,
            name,
        })
    }

    /// 送り先にまだないコミットを、新しい順に返す。
    ///
    /// `known` は、送り先が持っていると分かっている番号。送り先が今示したものと、前に送って届いたもの。
    /// 手元の追跡ブランチ（`refs/remotes`）はエージェントが書き換えられるので、渡さない。手元にない
    /// 番号は、無視する。何も分からなければ、履歴の全部になる。
    pub fn outgoing(
        &self,
        objects: &mut Objects,
        tips: &[Oid],
        known: &[Oid],
    ) -> Result<Vec<Oid>, ReadError> {
        let mut input = String::new();
        for tip in tips {
            match objects.commit_of(tip)? {
                Some(commit) => input += &format!("{commit}\n"),
                // コミットを指さないタグ。[`Objects::tags`] の側で扱う。
                None => continue,
            }
        }
        if input.is_empty() {
            return Ok(Vec::new());
        }
        for oid in self.commits_here(known)? {
            input += &format!("^{oid}\n");
        }
        let out = self
            .start(&["rev-list", "--stdin"], "rev-list", input)?
            .all()?;
        let out = String::from_utf8(out).map_err(|_| ReadError::Unreadable("rev-list"))?;
        out.lines()
            .map(|line| Oid::new(line).ok_or(ReadError::Unreadable("rev-list")))
            .collect()
    }

    /// 手元にあるコミット。タグは、指す先のコミットにする。
    fn commits_here(&self, known: &[Oid]) -> Result<Vec<String>, ReadError> {
        // 手元にない番号を1つ調べるたびに、Gitは置き場所を読み直す。多ければ、一覧と突き合わせる。
        const MANY: usize = 1000;
        let mut known: Vec<&str> = known.iter().map(Oid::as_str).collect();
        let all;
        if known.len() > MANY {
            let args = [
                "cat-file",
                "--batch-all-objects",
                "--unordered",
                "--batch-check=%(objectname)",
            ];
            all = self.start(&args, "cat-file", String::new())?.all()?;
            let here: HashSet<&[u8]> = all.split(|b| *b == b'\n').collect();
            known.retain(|oid| here.contains(oid.as_bytes()));
        }
        if known.is_empty() {
            return Ok(Vec::new());
        }
        let check = known.iter().map(|oid| format!("{oid}^{{commit}}\n"));
        let args = ["cat-file", "--batch-check=%(objectname) %(objecttype)"];
        let found = self.start(&args, "cat-file", check.collect())?.all()?;
        let found = String::from_utf8_lossy(&found);
        let commits = found.lines().filter_map(|l| l.strip_suffix(" commit"));
        Ok(commits.map(str::to_string).collect())
    }

    /// コミットごとの、変わったファイル。渡した順に返し、変わりのないコミットは飛ばす。
    ///
    /// 統合のコミットでは、どの親とも違うファイルだけを返す。改名は、消えたものと加わったものに分かれる。
    pub fn changes(&self, commits: &[Oid]) -> Result<Changes, ReadError> {
        let args = [
            "diff-tree",
            "--stdin",
            "-r",
            "-c",
            "--root",
            "--raw",
            "-z",
            "--no-renames",
            "--no-abbrev",
        ];
        let input: String = commits.iter().map(|oid| format!("{oid}\n")).collect();
        Ok(Changes {
            piped: self.start(&args, "diff-tree", input)?,
            next: None,
            done: false,
        })
    }

    pub fn objects(&self) -> Result<Objects, ReadError> {
        let mut child = self
            .command(&["cat-file", "--batch-command"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|_| ReadError::Spawn)?;
        let input = child.stdin.take().ok_or(ReadError::Spawn)?;
        let output = BufReader::new(child.stdout.take().ok_or(ReadError::Spawn)?);
        Ok(Objects {
            child,
            input,
            output,
        })
    }
}

/// 動いている `git`。
#[derive(Debug)]
pub(crate) struct Piped {
    child: Child,
    output: BufReader<ChildStdout>,
    name: &'static str,
}

impl Piped {
    pub(crate) fn all(mut self) -> Result<Vec<u8>, ReadError> {
        let mut out = Vec::new();
        self.output
            .read_to_end(&mut out)
            .map_err(|_| ReadError::Unreadable(self.name))?;
        self.finish()?;
        Ok(out)
    }

    fn finish(&mut self) -> Result<(), ReadError> {
        match self.child.wait() {
            Ok(status) if status.success() => Ok(()),
            _ => Err(ReadError::Failed(self.name)),
        }
    }
}

impl Drop for Piped {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// [`Reading::changes`] の結果。順に読む。
#[derive(Debug)]
pub struct Changes {
    piped: Piped,
    /// 読んでしまった、次のコミットの番号。
    next: Option<Oid>,
    done: bool,
}

impl Changes {
    fn token(&mut self) -> Result<Option<Vec<u8>>, ReadError> {
        let mut token = Vec::new();
        self.piped
            .output
            .read_until(0, &mut token)
            .map_err(|_| ReadError::Unreadable("diff-tree"))?;
        match token.pop() {
            None => Ok(None),
            Some(0) => Ok(Some(token)),
            // 途中で切れた。
            Some(_) => Err(ReadError::Unreadable("diff-tree")),
        }
    }

    fn read(&mut self) -> Result<Option<(Oid, Vec<Change>)>, ReadError> {
        const BAD: ReadError = ReadError::Unreadable("diff-tree");
        let mut commit = self.next.take();
        let mut changes = Vec::new();
        while let Some(token) = self.token()? {
            let text = std::str::from_utf8(&token).map_err(|_| BAD)?;
            let fields = text.trim_start_matches(':');
            let parents = text.len() - fields.len();
            if parents == 0 {
                let next = Oid::new(text).ok_or(BAD)?;
                match commit {
                    Some(commit) => {
                        self.next = Some(next);
                        return Ok(Some((commit, changes)));
                    }
                    None => commit = Some(next),
                }
                continue;
            }
            // 親ごとの種類、新しい種類、親ごとの番号、新しい番号、変わり方。
            let fields: Vec<&str> = fields.split(' ').collect();
            if fields.len() != 2 * parents + 3 {
                return Err(BAD);
            }
            let path = self.token()?.ok_or(BAD)?;
            let new = Oid::new(fields[2 * parents + 1]);
            changes.push(Change {
                path,
                new: new.map(|oid| (fields[parents].to_string(), oid)),
                old: fields[parents + 1..2 * parents + 1]
                    .iter()
                    .filter_map(|oid| Oid::new(oid))
                    .collect(),
            });
        }
        self.piped.finish()?;
        self.done = true;
        Ok(commit.map(|commit| (commit, changes)))
    }
}

impl Iterator for Changes {
    type Item = Result<(Oid, Vec<Change>), ReadError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let read = self.read().transpose();
        self.done |= !matches!(read, Some(Ok(_)));
        read
    }
}

/// 一度に書く問い合わせの数。書き終えてから読むので、パイプに入り切る分にする。
const AT_ONCE: usize = 32;

/// オブジェクトの中身を読む。
#[derive(Debug)]
pub struct Objects {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

impl Objects {
    /// 種類と大きさ。手元になければ `None`。
    pub fn info(&mut self, oid: &Oid) -> Result<Option<(ObjectKind, u64)>, ReadError> {
        Ok(self.infos(&[oid])?.pop().flatten())
    }

    fn write(&mut self, what: &str, oids: &[&Oid]) -> Result<(), ReadError> {
        let lines: String = oids.iter().map(|oid| format!("{what} {oid}\n")).collect();
        self.input
            .write_all(lines.as_bytes())
            .and_then(|()| self.input.flush())
            .map_err(|_| ReadError::Unreadable("cat-file"))
    }

    fn answer(&mut self) -> Result<Option<(ObjectKind, u64)>, ReadError> {
        const BAD: ReadError = ReadError::Unreadable("cat-file");
        let mut line = String::new();
        self.output.read_line(&mut line).map_err(|_| BAD)?;
        let mut fields = line.split_whitespace().skip(1);
        let kind = match fields.next() {
            Some("commit") => ObjectKind::Commit,
            Some("tree") => ObjectKind::Tree,
            Some("blob") => ObjectKind::Blob,
            Some("tag") => ObjectKind::Tag,
            Some("missing") => return Ok(None),
            _ => return Err(BAD),
        };
        let size = fields.next().and_then(|size| size.parse().ok());
        Ok(Some((kind, size.ok_or(BAD)?)))
    }

    /// 種類と大きさを、まとめて尋ねる。
    pub fn infos(&mut self, oids: &[&Oid]) -> Result<Vec<Option<(ObjectKind, u64)>>, ReadError> {
        let mut found = Vec::with_capacity(oids.len());
        for some in oids.chunks(AT_ONCE) {
            self.write("info", some)?;
            for _ in some {
                found.push(self.answer()?);
            }
        }
        Ok(found)
    }

    /// 中身を、順に `take` へ渡す。大きさは、先に [`Objects::infos`] で確かめる。
    pub fn read(
        &mut self,
        oids: &[&Oid],
        mut take: impl FnMut(Option<Vec<u8>>),
    ) -> Result<(), ReadError> {
        const BAD: ReadError = ReadError::Unreadable("cat-file");
        for some in oids.chunks(AT_ONCE) {
            self.write("contents", some)?;
            for _ in some {
                let Some((_, size)) = self.answer()? else {
                    take(None);
                    continue;
                };
                let size = usize::try_from(size).map_err(|_| BAD)?;
                let mut data = vec![0; size + 1];
                self.output.read_exact(&mut data).map_err(|_| BAD)?;
                data.pop();
                take(Some(data));
            }
        }
        Ok(())
    }

    /// 中身。大きさは、先に [`Objects::info`] で確かめる。
    pub fn contents(&mut self, oid: &Oid) -> Result<Option<Vec<u8>>, ReadError> {
        let mut found = None;
        self.read(&[oid], |data| found = data)?;
        Ok(found)
    }

    /// 注釈付きのタグを、外側から順に返す。最後の組は、指す先の種類と番号。
    pub fn tags(&mut self, tip: &Oid) -> Result<(Vec<Oid>, ObjectKind, Oid), ReadError> {
        let (mut tags, mut at) = (Vec::new(), tip.clone());
        loop {
            let (kind, _) = self.info(&at)?.ok_or(ReadError::Missing)?;
            if kind != ObjectKind::Tag {
                return Ok((tags, kind, at));
            }
            let raw = self.contents(&at)?.ok_or(ReadError::Missing)?;
            let first = raw.split(|b| *b == b'\n').next().unwrap_or_default();
            let target = std::str::from_utf8(first).ok();
            let target = target.and_then(|line| Oid::new(line.strip_prefix("object ")?));
            tags.push(std::mem::replace(
                &mut at,
                target.ok_or(ReadError::Unreadable("cat-file"))?,
            ));
        }
    }

    /// 指す先のコミット。コミットを指さなければ `None`。
    pub(crate) fn commit_of(&mut self, tip: &Oid) -> Result<Option<Oid>, ReadError> {
        let (_, kind, at) = self.tags(tip)?;
        Ok((kind == ObjectKind::Commit).then_some(at))
    }
}

impl Drop for Objects {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
