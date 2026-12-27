//! 送るコミットと、その中身を読む口（docs/DETAIL.md 10章）。
//!
//! 作業フォルダのリポジトリには、エージェントが書ける。その設定、差し替え（`refs/replace`）、
//! 追加の履歴（`info/grafts`）で、読むものを変えられないよう、ACZの空のリポジトリから、オブジェクトの
//! 置き場所だけを借りて読む。利用者の設定も読まない。
//!
//! Gitの出力には、ファイル名やコミット文が混じる。誤りには、命令の名前だけを入れる。
//!
//! PCが混んでいると、`git` の起動だけで1秒ほどかかる。一つの [`Reading`] の間は、オブジェクトを読む `git` を
//! 一つだけ動かして使い回し、手元の参照も一度だけ読む。番号で読むものは、いつ読んでも同じ中身になる。

use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use acz_os_platform::configure_background;

use crate::bounded::{Heard, LOCAL, Running, Unheard, local, talk};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReadError {
    #[error("git を実行できない")]
    Spawn,
    #[error("git {0} が失敗した")]
    Failed(&'static str),
    #[error("git {0} の返事を読めない")]
    Unreadable(&'static str),
    #[error("git {0} が、時間の上限までに終わらなかった")]
    TooLong(&'static str),
    #[error("送るものが、リポジトリにない")]
    Missing,
}

impl Unheard {
    pub(crate) fn of(self, name: &'static str) -> ReadError {
        match self {
            Self::Spawn => ReadError::Spawn,
            Self::TooLong => ReadError::TooLong(name),
            Self::Unreadable => ReadError::Unreadable(name),
        }
    }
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

/// 一つのリポジトリを読む口。複製しても、使い回すものは一つ。
#[derive(Debug, Clone)]
pub struct Reading {
    /// 読むリポジトリ。名前を番号に直すときだけ使う。
    pub(crate) repository: PathBuf,
    /// ACZの空のリポジトリ。
    pub(crate) room: PathBuf,
    objects: PathBuf,
    /// 浅い複製の、履歴の切れ目。
    pub(crate) shallow: Option<PathBuf>,
    /// 番号の桁数。
    pub(crate) digits: usize,
    pub(crate) common: PathBuf,
    /// この作業フォルダの索引。
    pub(crate) index: PathBuf,
    pub(crate) top: Option<PathBuf>,
    pub(crate) kept: Arc<Kept>,
}

/// 一度だけ読んで、使い回すもの。
#[derive(Default)]
pub(crate) struct Kept {
    /// 誰も使っていない、オブジェクトを読む `git`。
    cat: Mutex<Option<Cat>>,
    pub(crate) refs: Mutex<Option<Arc<LocalRefs>>>,
    /// 今いる所の番号。なければ、中が `None`。
    pub(crate) head: Mutex<Option<Option<Oid>>>,
    /// 元の設定から写す、改行の扱いなど。
    pub(crate) plain: OnceLock<Vec<String>>,
}

// 参照の名前を出さない。
impl std::fmt::Debug for Kept {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Kept").finish_non_exhaustive()
    }
}

/// 手元の参照の全部。
pub(crate) struct LocalRefs {
    /// 種類、番号、名前。
    pub all: Vec<(String, Oid, Vec<u8>)>,
    /// 今いる所は、この中のブランチ。
    pub on_branch: bool,
}

pub(crate) fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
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
pub(crate) fn git(nothing: &Path) -> Command {
    let mut command = plain_git();
    // 親子の索引は、コミットそのものと食い違っていても、Gitは気付かない。調べるコミットが抜けるので、使わない。
    command
        .args(["-c", "core.commitGraph=false"])
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", nothing);
    command
}

pub(crate) fn text_of(command: Command, name: &'static str) -> Result<String, ReadError> {
    let (status, told) = local(command).map_err(|why| why.of(name))?;
    if !status.success() {
        return Err(ReadError::Failed(name));
    }
    let text = String::from_utf8(told).map_err(|_| ReadError::Unreadable(name))?;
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
    // 作るのは、一度に一つ。重なると `git init` が失敗し、作る途中の `HEAD` を見て先へ進むこともある
    static MAKING: Mutex<()> = Mutex::new(());
    let _making = lock(&MAKING);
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
        command.args(["--git-path", "index"]);
        // 作業フォルダがなければ、最後の問いだけが失敗し、前の答えは出ている。
        command.args(["--show-object-format", "--git-common-dir"]);
        command.arg("--show-toplevel");
        let (status, told) = local(command).map_err(|why| why.of("rev-parse"))?;
        let told = String::from_utf8(told).map_err(|_| ReadError::Unreadable("rev-parse"))?;
        let told: Vec<&str> = told.lines().collect();
        let (all, top) = match told.split_at_checked(5) {
            Some((all, [])) => (all, None),
            Some((all, [top])) if status.success() => (all, Some(top)),
            None if !status.success() => return Err(ReadError::Failed("rev-parse")),
            _ => return Err(ReadError::Unreadable("rev-parse")),
        };
        let [
            objects,
            shallow,
            index,
            format @ ("sha1" | "sha256"),
            common,
        ] = *all
        else {
            return Err(ReadError::Unreadable("rev-parse"));
        };
        let (objects, shallow) = (PathBuf::from(objects), PathBuf::from(shallow));
        Ok(Self {
            repository: repository.into(),
            room: room(rooms, format)?,
            objects,
            shallow: shallow.is_file().then_some(shallow),
            digits: if format == "sha256" { 64 } else { 40 },
            common: common.into(),
            index: index.into(),
            top: top.filter(|top| !top.is_empty()).map(PathBuf::from),
            kept: Arc::default(),
        })
    }

    /// 元のリポジトリの中で動かす命令。
    pub(crate) fn inside(&self, args: &[&str]) -> Command {
        let mut command = git(&self.room.with_file_name("nothing"));
        command.arg("-C").arg(&self.repository).args(args);
        command
    }

    /// 元のリポジトリの中で調べる。
    pub(crate) fn ask(&self, args: &[&str], name: &'static str) -> Result<String, ReadError> {
        text_of(self.inside(args), name)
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
        Piped::start(self.command(args), name, input)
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
        for oid in self.commits_here(objects, known)? {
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
    fn commits_here(&self, objects: &mut Objects, known: &[Oid]) -> Result<Vec<Oid>, ReadError> {
        // 手元にない番号を1つ調べるたびに、Gitは置き場所を読み直す。多ければ、一覧と突き合わせる。
        const MANY: usize = 1000;
        let mut known: Vec<&Oid> = known.iter().collect();
        if known.len() > MANY {
            let args = [
                "cat-file",
                "--batch-all-objects",
                "--unordered",
                "--batch-check=%(objectname)",
            ];
            let all = self.start(&args, "cat-file", String::new())?.all()?;
            let here: HashSet<&[u8]> = all.split(|b| *b == b'\n').collect();
            known.retain(|oid| here.contains(oid.as_str().as_bytes()));
        }
        objects.commits(&known)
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
        let some = !commits.is_empty();
        let piped = some.then(|| self.start(&args, "diff-tree", input));
        Ok(Changes {
            piped: piped.transpose()?,
            next: None,
        })
    }

    /// オブジェクトを読む口。捨てると、動いている `git` を残し、次に使い回す。同時に二つ持つと、二つ動く。
    pub fn objects(&self) -> Result<Objects, ReadError> {
        let kept = lock(&self.kept.cat).take();
        let cat = match kept {
            Some(cat) => cat,
            None => Cat::start(self.command(&["cat-file", "--batch-command"]), LOCAL)?,
        };
        Ok(Objects {
            cat: Some(cat),
            whole: true,
            kept: self.kept.clone(),
        })
    }
}

/// 動いている `git`。
#[derive(Debug)]
pub(crate) struct Piped {
    running: Running,
    output: BufReader<Heard>,
    name: &'static str,
}

impl Piped {
    pub(crate) fn start(
        command: Command,
        name: &'static str,
        input: String,
    ) -> Result<Self, ReadError> {
        let started = talk(command, LOCAL);
        let (running, mut stdin, output) = started.map_err(|why| why.of(name))?;
        // 書き終える前に、相手の出力が詰まることがある。
        std::thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        });
        Ok(Self {
            running,
            output,
            name,
        })
    }

    /// 出力を、少しずつ読む。終わりまで読んだら [`Self::finish`]。途中で捨てれば、`git` も止まる
    pub(crate) fn output(&mut self) -> &mut BufReader<Heard> {
        &mut self.output
    }

    pub(crate) fn all(mut self) -> Result<Vec<u8>, ReadError> {
        let mut out = Vec::new();
        self.output
            .read_to_end(&mut out)
            .map_err(|_| ReadError::Unreadable(self.name))?;
        self.finish()?;
        Ok(out)
    }

    pub(crate) fn finish(&mut self) -> Result<(), ReadError> {
        match self.running.succeeded() {
            true => Ok(()),
            false => Err(ReadError::Failed(self.name)),
        }
    }
}

/// [`Reading::changes`] の結果。順に読む。
#[derive(Debug)]
pub struct Changes {
    /// 読み終えたか、誤りがあれば `None`。
    piped: Option<Piped>,
    /// 読んでしまった、次のコミットの番号。
    next: Option<Oid>,
}

impl Changes {
    fn token(piped: &mut Piped) -> Result<Option<Vec<u8>>, ReadError> {
        let mut token = Vec::new();
        piped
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

    fn read(&mut self, piped: &mut Piped) -> Result<Option<(Oid, Vec<Change>)>, ReadError> {
        const BAD: ReadError = ReadError::Unreadable("diff-tree");
        let mut commit = self.next.take();
        let mut changes = Vec::new();
        while let Some(token) = Self::token(piped)? {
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
            let path = Self::token(piped)?.ok_or(BAD)?;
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
        piped.finish()?;
        Ok(commit.map(|commit| (commit, changes)))
    }
}

impl Iterator for Changes {
    type Item = Result<(Oid, Vec<Change>), ReadError>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut piped = self.piped.take()?;
        let read = self.read(&mut piped).transpose();
        // 次の番号を読んであるときだけ、続きがある。
        if self.next.is_some() {
            self.piped = Some(piped);
        }
        read
    }
}

/// 一度に書く問い合わせの数。書き終えてから読むので、パイプに入り切る分にする。
const AT_ONCE: usize = 32;

/// 動き続けて、番号で尋ねるたびに答える `git`。
#[derive(Debug)]
struct Cat {
    input: ChildStdin,
    output: BufReader<Heard>,
    _running: Running,
}

/// 種類と大きさ。手元になければ `None`。
type Info = Option<(ObjectKind, u64)>;

impl Cat {
    fn start(command: Command, silent: Duration) -> Result<Self, ReadError> {
        let started = talk(command, silent);
        let (running, input, output) = started.map_err(|why| why.of("cat-file"))?;
        Ok(Self {
            input,
            output,
            _running: running,
        })
    }

    fn write(&mut self, what: &str, oids: &[&Oid], end: &str) -> Result<(), ReadError> {
        let lines = oids.iter().map(|oid| format!("{what} {oid}{end}\n"));
        let lines: String = lines.collect();
        self.input
            .write_all(lines.as_bytes())
            .and_then(|()| self.input.flush())
            .map_err(|_| ReadError::Unreadable("cat-file"))
    }

    /// 一つの答えの見出し。初めは、見つけた番号か、なければ尋ねた名前。
    fn answer(&mut self) -> Result<(String, Info), ReadError> {
        const BAD: ReadError = ReadError::Unreadable("cat-file");
        let mut line = String::new();
        self.output.read_line(&mut line).map_err(|_| BAD)?;
        // 途中で切れた。
        let line = line.strip_suffix('\n').ok_or(BAD)?;
        let mut fields = line.split(' ');
        let name = fields.next().unwrap_or_default().to_string();
        let kind = match fields.next() {
            Some("commit") => ObjectKind::Commit,
            Some("tree") => ObjectKind::Tree,
            Some("blob") => ObjectKind::Blob,
            Some("tag") => ObjectKind::Tag,
            Some("missing") => return Ok((name, None)),
            _ => return Err(BAD),
        };
        let size = fields.next().and_then(|size| size.parse().ok());
        Ok((name, Some((kind, size.ok_or(BAD)?))))
    }

    /// `oid` について尋ねた答え。ほかの番号の答えなら、誤りにする。
    fn answer_about(&mut self, oid: &Oid) -> Result<Info, ReadError> {
        let (name, info) = self.answer()?;
        match name == oid.as_str() {
            true => Ok(info),
            false => Err(ReadError::Unreadable("cat-file")),
        }
    }
}

/// オブジェクトの中身を読む。
#[derive(Debug)]
pub struct Objects {
    cat: Option<Cat>,
    /// 尋ねたことの全部に、答えを聞き終えている。途中でやめたものを使うと、前の問いの答えを、次の答えと取り違える。
    whole: bool,
    kept: Arc<Kept>,
}

impl Drop for Objects {
    fn drop(&mut self) {
        if self.whole {
            let old = std::mem::replace(&mut *lock(&self.kept.cat), self.cat.take());
            drop(old);
        }
    }
}

impl Objects {
    /// 種類と大きさ。手元になければ `None`。
    pub fn info(&mut self, oid: &Oid) -> Result<Option<(ObjectKind, u64)>, ReadError> {
        Ok(self.infos(&[oid])?.pop().flatten())
    }

    /// 尋ねて、答えを全部聞く。途中で誤りがあれば、もう使わない。
    fn talk<T>(
        &mut self,
        work: impl FnOnce(&mut Cat) -> Result<T, ReadError>,
    ) -> Result<T, ReadError> {
        const BAD: ReadError = ReadError::Unreadable("cat-file");
        if !std::mem::take(&mut self.whole) {
            return Err(BAD);
        }
        let done = work(self.cat.as_mut().ok_or(BAD)?)?;
        self.whole = true;
        Ok(done)
    }

    /// 種類と大きさを、まとめて尋ねる。
    pub fn infos(&mut self, oids: &[&Oid]) -> Result<Vec<Info>, ReadError> {
        self.talk(|cat| {
            let mut found = Vec::with_capacity(oids.len());
            for some in oids.chunks(AT_ONCE) {
                cat.write("info", some, "")?;
                for oid in some {
                    found.push(cat.answer_about(oid)?);
                }
            }
            Ok(found)
        })
    }

    /// 指す先のコミット。手元にないものと、コミットを指さないものは飛ばす。
    fn commits(&mut self, oids: &[&Oid]) -> Result<Vec<Oid>, ReadError> {
        self.talk(|cat| {
            let mut found = Vec::new();
            for some in oids.chunks(AT_ONCE) {
                cat.write("info", some, "^{commit}")?;
                for _ in some {
                    let (name, answer) = cat.answer()?;
                    if let Some((ObjectKind::Commit, _)) = answer {
                        found.push(Oid::new(&name).ok_or(ReadError::Unreadable("cat-file"))?);
                    }
                }
            }
            Ok(found)
        })
    }

    /// 中身を、順に `take` へ渡す。大きさは、先に [`Objects::infos`] で確かめる。
    pub fn read(
        &mut self,
        oids: &[&Oid],
        mut take: impl FnMut(Option<Vec<u8>>),
    ) -> Result<(), ReadError> {
        const BAD: ReadError = ReadError::Unreadable("cat-file");
        self.talk(|cat| {
            for some in oids.chunks(AT_ONCE) {
                cat.write("contents", some, "")?;
                for oid in some {
                    let Some((_, size)) = cat.answer_about(oid)? else {
                        take(None);
                        continue;
                    };
                    let size = usize::try_from(size).map_err(|_| BAD)?;
                    let mut data = vec![0; size + 1];
                    cat.output.read_exact(&mut data).map_err(|_| BAD)?;
                    data.pop();
                    take(Some(data));
                }
            }
            Ok(())
        })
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

    /// コミットの `tip` から親をたどって、`wanted` に着くか。近くで決まらなければ `None`。
    pub(crate) fn leads_to(&mut self, tip: &Oid, wanted: &Oid) -> Result<Option<bool>, ReadError> {
        const NEAR: usize = 256;
        let mut seen = HashSet::from([tip.clone()]);
        let mut layer = vec![tip.clone()];
        while !seen.contains(wanted) && !layer.is_empty() {
            if seen.len() > NEAR {
                return Ok(None);
            }
            let (mut parents, mut sure) = (Vec::new(), true);
            let asked: Vec<&Oid> = layer.iter().collect();
            self.read(&asked, |raw| {
                let raw = raw.unwrap_or_default();
                let mut lines = raw.split(|b| *b == b'\n');
                sure &= lines.next().is_some_and(|line| line.starts_with(b"tree "));
                for line in lines.map_while(|line| line.strip_prefix(b"parent ")) {
                    let parent = std::str::from_utf8(line).ok().and_then(Oid::new);
                    sure &= parent.is_some();
                    parents.extend(parent);
                }
            })?;
            if !sure {
                return Ok(None);
            }
            parents.retain(|parent| seen.insert(parent.clone()));
            layer = parents;
        }
        Ok(Some(seen.contains(wanted)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ACT: &str = "ACZ_TEST_CAT";
    const BEGIN: &str = "<<begin>>";
    /// 混んだPCでも、起動して一行を返すまでに足りる。
    const ENOUGH: Duration = Duration::from_secs(60);

    /// 決めた答えだけを返して黙る、偽の `git`。`end` で終わる答えなら、そこで終わる。
    #[test]
    fn body() {
        let Ok(act) = std::env::var(ACT) else { return };
        let (told, ends) = match act.strip_suffix("end") {
            Some(told) => (told, true),
            None => (act.as_str(), false),
        };
        print!("\n{BEGIN}\n{told}");
        std::io::stdout().flush().unwrap();
        if ends {
            std::process::exit(0);
        }
        std::thread::sleep(Duration::from_secs(600));
    }

    fn fake(told: &str) -> Objects {
        let mut command = Command::new(std::env::current_exe().unwrap());
        command.args(["--exact", "outgoing::tests::body", "--nocapture"]);
        command.env(ACT, told);
        let mut cat = Cat::start(command, ENOUGH).unwrap();
        let mut line = String::new();
        while line.trim_end() != BEGIN {
            line.clear();
            assert_ne!(cat.output.read_line(&mut line).unwrap(), 0);
        }
        Objects {
            cat: Some(cat),
            whole: true,
            kept: Arc::default(),
        }
    }

    fn oid(digit: &str) -> Oid {
        Oid::new(&digit.repeat(40)).unwrap()
    }

    fn repository() -> (tempfile::TempDir, Reading) {
        let dir = tempfile::tempdir().unwrap();
        let mut command = git(&dir.path().join("none"));
        command.args(["init", "-q"]).arg(dir.path().join("a"));
        text_of(command, "init").unwrap();
        let reading = Reading::open(&dir.path().join("rooms"), &dir.path().join("a"));
        (dir, reading.unwrap())
    }

    fn is_kept(kept: &Kept) -> bool {
        lock(&kept.cat).is_some()
    }

    /// 初めての読み出しが重なっても、どれも読める
    #[test]
    fn acz_25_the_first_readings_at_once_all_succeed() {
        let (dir, _) = repository();
        let at = dir.path().join("a");
        for round in 0..5 {
            let rooms = dir.path().join(format!("fresh-{round}"));
            let start = std::sync::Barrier::new(8);
            std::thread::scope(|scope| {
                let open = || {
                    start.wait();
                    Reading::open(&rooms, &at).map(|_| ())
                };
                let all: Vec<_> = (0..8).map(|_| scope.spawn(open)).collect();
                for one in all {
                    assert_eq!(one.join().unwrap(), Ok(()));
                }
            });
        }
    }

    const BAD: ReadError = ReadError::Unreadable("cat-file");

    /// 途中で切れた答え、ほかの番号の答え、答えの足りないものは、「ない」とせずに断る。その後も、使わない
    #[test]
    fn a_broken_answer_is_never_taken_for_another() {
        let (a, b) = (oid("a"), oid("b"));
        for told in [
            "end".to_string(),
            format!("{a} blob 1end"),
            format!("{a} missingend"),
            format!("{b} missing\nend"),
            format!("{b} blob 1\nx\nend"),
            format!("{a} blob 9\nxxend"),
            format!("{a} 何か\nend"),
        ] {
            let mut objects = fake(&told);
            let read = objects.contents(&a);
            assert_eq!(read, Err(BAD), "{told:?}");
            assert_eq!(objects.contents(&a), Err(BAD), "{told:?}");
            let kept = objects.kept.clone();
            drop(objects);
            assert!(!is_kept(&kept), "{told:?}");
        }
        // 二つ尋ねて、二つ目の途中で終わったもの。一つ目の答えも使わせない
        let mut objects = fake(&format!("{a} commit 5\n{b} comend"));
        assert_eq!(objects.infos(&[&a, &b]), Err(BAD));
        // 偽物でも、正しい答えなら読め、残して使い回す
        let mut objects = fake(&format!("{a} blob 1\nx\n{b} missing\n"));
        assert_eq!(objects.contents(&a), Ok(Some(b"x".to_vec())));
        assert_eq!(objects.info(&b), Ok(None));
        let kept = objects.kept.clone();
        drop(objects);
        assert!(is_kept(&kept));
    }

    /// 使い回している間に黙ったら、上限で止めて断る
    #[test]
    fn a_kept_git_that_goes_silent_is_given_up() {
        let (a, b) = (oid("a"), oid("b"));
        let mut objects = fake(&format!("{a} blob 1\nx\n"));
        assert_eq!(objects.contents(&a), Ok(Some(b"x".to_vec())));
        let output = &mut objects.cat.as_mut().unwrap().output;
        output.get_mut().wait_only(Duration::from_millis(500));
        let begun = std::time::Instant::now();
        assert_eq!(objects.info(&b), Err(BAD));
        assert!(begun.elapsed() < ENOUGH, "{:?}", begun.elapsed());
        let kept = objects.kept.clone();
        drop(objects);
        assert!(!is_kept(&kept));
    }

    /// 本物の `git` を使い回し、使っていない間に死んだら、「手元にない」とは言わない
    #[test]
    fn a_kept_git_that_died_is_an_error() {
        let (_dir, reading) = repository();
        let away = oid("a");
        for _ in 0..2 {
            assert_eq!(reading.objects().unwrap().info(&away), Ok(None));
            assert!(is_kept(&reading.kept));
        }
        lock(&reading.kept.cat).as_ref().unwrap()._running.kill();
        // 複製も、同じものを使う
        let mut objects = reading.clone().objects().unwrap();
        assert_eq!(objects.info(&away), Err(BAD));
        drop(objects);
        assert!(!is_kept(&reading.kept));
    }

    /// 読んでいる途中で異常に終わったものは、残りの答えがあるので、使い回さない
    #[test]
    fn a_read_cut_off_by_a_panic_is_not_kept() {
        let (_dir, reading) = repository();
        let mut objects = reading.objects().unwrap();
        let (a, b) = (oid("a"), oid("b"));
        let cut = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _ = objects.read(&[&a, &b], |_| panic!("試験のための異常"));
        }));
        assert!(cut.is_err());
        assert!(!is_kept(&reading.kept));
    }
}
