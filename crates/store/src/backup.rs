//! ACZの控え（docs/DETAIL.md 11章「控え、復元、書き出し」）。
//!
//! 一つの控えは、`backup/` の二つのファイル。`<番号>.sqlite3.gz` が本体、`<番号>.json` が記録。
//! 記録の名前が付いて、初めて控えとして数える。大きなツールの結果と添付は写さない。
//!
//! 書く順番は、本体を書きかけの名前で書き終え、読み直して確かめ、記録を書きかけの名前で書き終え、
//! 本体、記録の順に名前を変える。本体の名前を変えた後に落ちたら、次に開いたときに、記録の名前も変える。
//! 秘密を消すときは、同じ番号のまま置き直す。書きかけの記録が、今の本体のものか、書きかけの本体のものかは、
//! 照合値で見分ける。

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use rusqlite::{Connection, OpenFlags};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::attachments::used_attachments;
use crate::config::DataRoot;
use crate::db::{APPLICATION, Writer, bring_up, connect, connect_to_read, forms, generation, lock};
use crate::digest;
use crate::id::{Ids, SystemSource};
use crate::keep::{Aged, Day, to_remove};
use crate::ledger::{Ceilings, Outside, Saved, forget_old};
use crate::results::{ResultStore, Working};
use crate::sealed::{self, Found, UNFINISHED};
use crate::{StoreError, Ulid};

const BODY: &str = "sqlite3.gz";
const RECORD: &str = "json";
/// 消すと決めた控えの記録。残っていれば、次に開いたときに消し終える
const REMOVED: &str = "removed";

/// 控えを作るわけ
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BackupReason {
    /// その日の最初のTurnの前
    Daily,
    /// 利用者が「今すぐ取る」を押した
    Asked,
    /// DBの形を変える前
    BeforeForm,
    /// 控えから戻す前
    BeforeRestore,
}

/// 控えの記録
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackupInfo {
    pub id: String,
    /// 作り手。担当がなければ `None`
    pub by: Option<String>,
    /// 写し始める時点を決めた時刻。UTC
    pub at: String,
    pub reason: BackupReason,
    /// DBの世代と、`acz changes` の位置
    pub generation: String,
    pub position: u64,
    /// DBの形の版
    pub form: u32,
    /// 表ごとの件数
    pub counts: BTreeMap<String, u64>,
    /// 本体のファイルの大きさと照合値
    pub bytes: u64,
    pub digest: String,
    /// DBの外に置いた、使っている結果の照合値
    pub results: BTreeSet<String>,
    /// 行のある添付の番号。ファイルは控えに写さず、控えが指す間は消さない
    #[serde(default)]
    pub attachments: BTreeSet<String>,
    /// 作った場所の番号と、その時の上限。ほかの場所へ写した控えから戻すときに使う
    pub(crate) place: String,
    pub(crate) ceilings: Ceilings,
    /// 印の世代。この世代の、`mark` までの印は、控えの中に入っている
    pub(crate) series: Option<String>,
    pub(crate) mark: u64,
    /// 秘密を消した操作のうち、この控えの中まで直し終えたもの。後の印のうち、これらの分は当てない
    #[serde(default)]
    pub(crate) erased: BTreeSet<String>,
    /// 頼まれて作ったときの操作ID。送り直しで、二つ目を作らないため
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op: Option<String>,
    /// 一緒に取った、WMHとKBPの控え。この控えの番号が、組の番号になる。取る前に落ちた製品は、入っていない
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub together: Vec<SetMember>,
}

/// 組にした、ほかの製品の控え。DBの外にあって消去が届かないので、相手の文や、場所の名前は書かない
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetMember {
    pub product: String,
    /// 欠けていれば `None`
    pub backup: Option<TheirBackup>,
    /// 欠けているわけ。ACZが決めた記号
    pub missing: Option<String>,
    /// 取ろうとした時刻。UTC
    pub tried_at: String,
}

/// 製品の控えの番号、作った時刻、変化の位置、その時の製品の版
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TheirBackup {
    pub id: String,
    pub at: String,
    pub position: String,
    pub version: String,
}

/// 使えない控えの、わけ
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum BackupFault {
    #[error("控えの記録がないか、壊れている")]
    NoRecord,
    #[error("控えの本体がない")]
    NoBody,
    #[error("控えの本体が、作った時と違う")]
    Changed,
    #[error("控えの中のDBを開けないか、壊れている")]
    NotOpen,
    #[error("控えの中の版、世代、件数のどれかが、記録と違う")]
    Differs,
}

/// 見つかった控え。使えないものも、消さずに示す
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listed {
    pub id: Ulid,
    pub info: Result<BackupInfo, BackupFault>,
}

/// 掃除の結果
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tidied {
    pub removed: Vec<Ulid>,
    /// 使えない控え。自動では消さない。一つでもあれば、使われていない結果と、古い印も消さない
    pub unusable: Vec<(Ulid, BackupFault)>,
    /// 壊れて移したDB。これも自動では消さず、残っている間は、使われていない結果も消さない
    pub broken: Vec<BrokenDb>,
    /// 消した結果のファイルの数
    pub results: usize,
    /// 残っている控えのどれにも要らないので、捨てた印の行の数
    pub marks: usize,
}

/// 控えの記録と本体の場所
pub(crate) struct Files {
    folder: PathBuf,
}

impl Files {
    pub(crate) fn new(root: &DataRoot) -> Self {
        Self {
            folder: root.backup(),
        }
    }

    /// ほかの場所へ写した控えのフォルダ
    pub(crate) fn at(folder: PathBuf) -> Self {
        Self { folder }
    }

    /// 本体を広げ、開いて、記録と比べる
    pub(crate) fn unpack(&self, info: &BackupInfo, to: &Path) -> Result<(), StoreError> {
        let packed = File::open(self.of(&info.id, BODY)).map_err(StoreError::CannotRead)?;
        let mut packed = GzDecoder::new(packed);
        let mut plain = File::create(to)?;
        io::copy(&mut packed, &mut plain).map_err(|error| match error.kind() {
            ErrorKind::StorageFull => StoreError::Io(error),
            ErrorKind::InvalidInput | ErrorKind::InvalidData | ErrorKind::UnexpectedEof => {
                BackupFault::NotOpen.into()
            }
            _ => StoreError::CannotRead(error),
        })?;
        drop(plain);
        let same = (|| {
            let conn = connect_to_read(to)?;
            let application: i64 =
                conn.pragma_query_value(None, "application_id", |row| row.get(0))?;
            if application != APPLICATION || !whole(&conn) {
                return Err(BackupFault::NotOpen.into());
            }
            let found = (form(&conn)?, generation(&conn)?.to_string());
            Ok::<_, StoreError>(
                (found.0, &found.1) == (info.form, &info.generation)
                    && counts(&conn)? == info.counts
                    && used_results(&conn)? == info.results,
            )
        })();
        if !same.map_err(|_| BackupFault::NotOpen)? {
            return Err(BackupFault::Differs.into());
        }
        Ok(())
    }

    fn of(&self, id: impl std::fmt::Display, kind: &str) -> PathBuf {
        self.folder.join(format!("{id}.{kind}"))
    }

    fn sync(&self) -> Result<(), StoreError> {
        Ok(acz_os_platform::sync_dir(&self.folder)?)
    }

    /// 番号の付いたファイルの、番号と、残りの名前
    fn all(&self) -> Result<Vec<(Ulid, String)>, StoreError> {
        let files = match fs::read_dir(&self.folder) {
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(vec![]),
            files => files?,
        };
        let mut found = vec![];
        for file in files {
            let name = file?.file_name();
            let split = name.to_str().and_then(|name| name.split_once('.'));
            if let Some((id, kind)) = split
                && let Ok(id) = id.parse()
            {
                found.push((id, kind.to_owned()));
            }
        }
        Ok(found)
    }

    /// 記録を読み、本体があって、大きさが合うかを見る。中身までは読まない
    fn look(&self, id: Ulid) -> Result<Result<BackupInfo, BackupFault>, StoreError> {
        let info = match sealed::read::<BackupInfo>(&self.of(id, RECORD))? {
            Found::Good(info) if info.id == id.to_string() => info,
            _ => return Ok(Err(BackupFault::NoRecord)),
        };
        Ok(match fs::metadata(self.of(id, BODY)) {
            Err(error) if error.kind() == ErrorKind::NotFound => Err(BackupFault::NoBody),
            Err(error) => return Err(StoreError::CannotRead(error)),
            Ok(body) if body.len() != info.bytes => Err(BackupFault::Changed),
            Ok(_) => Ok(info),
        })
    }

    /// 本体を最後まで読み、照合値も見る
    pub(crate) fn check(&self, id: Ulid) -> Result<Result<BackupInfo, BackupFault>, StoreError> {
        let info = match self.look(id)? {
            Ok(info) => info,
            fault => return Ok(fault),
        };
        let same = digest_of(&self.of(id, BODY))? == info.digest;
        Ok(same.then_some(info).ok_or(BackupFault::Changed))
    }

    /// 控えの中には文字列がなかったので、直し終えたことだけを、記録に足す
    pub(crate) fn note_erased(
        &self,
        mut info: BackupInfo,
        ops: &[String],
    ) -> Result<BackupInfo, StoreError> {
        info.erased.extend(ops.iter().cloned());
        let record = self.of(&info.id, RECORD);
        fs::rename(sealed::prepare(&record, &info)?, &record)?;
        self.sync()?;
        Ok(info)
    }

    /// 控えを広げて、秘密を消す操作 `ops` を中にも行い、同じ番号のまま置き直す。途中で落ちても、前のものか
    /// 新しいもののどちらかが残る。`change` は、消し切れたら真
    pub(crate) fn rewrite(
        &self,
        mut info: BackupInfo,
        ops: &[String],
        change: impl FnOnce(&Connection) -> Result<bool, StoreError>,
    ) -> Result<(BackupInfo, bool), StoreError> {
        let id = info.id.clone();
        let plain = Plain(self.of(&id, &format!("erase.{UNFINISHED}")));
        self.unpack(&info, &plain.0)?;
        let mut conn = open_plain(&plain.0)?;
        let tx = conn.transaction()?;
        tx.execute("INSERT INTO erase_gate DEFAULT VALUES", [])?;
        let done = change(&tx)?;
        tx.execute("DELETE FROM erase_gate", [])?;
        tx.commit()?;
        conn.execute_batch("VACUUM")?;
        if conn.prepare("PRAGMA foreign_key_check")?.exists([])? || !whole(&conn) {
            return Err(BackupFault::NotOpen.into());
        }
        // 残りがあれば、済みとしない。戻すときに、印でもう一度消す
        if done {
            info.erased.extend(ops.iter().cloned());
        }
        info.form = form(&conn)?;
        info.counts = counts(&conn)?;
        info.results = used_results(&conn)?;
        info.attachments = used_attachments(&conn)?;
        conn.close().map_err(|(_, error)| error)?;
        #[cfg(test)]
        crate::stop::at("rewrite:changed");

        let (body, record) = (self.of(&id, BODY), self.of(&id, RECORD));
        let unfinished = sealed::unfinished(&body);
        info.digest = pack(&plain.0, &unfinished)?;
        info.bytes = fs::metadata(&unfinished)?.len();
        let ready = sealed::prepare(&record, &info)?;
        self.sync()?;
        #[cfg(test)]
        crate::stop::at("rewrite:ready");
        fs::rename(&unfinished, &body)?;
        self.sync()?;
        #[cfg(test)]
        crate::stop::at("rewrite:body");
        fs::rename(ready, &record)?;
        self.sync()?;
        Ok((info, done))
    }

    /// 使えない控えの記録。記録だけは読めることがある
    pub(crate) fn record(&self, id: Ulid) -> Result<Option<BackupInfo>, StoreError> {
        Ok(match sealed::read::<BackupInfo>(&self.of(id, RECORD))? {
            Found::Good(info) => Some(info),
            _ => None,
        })
    }

    /// 控えがあれば、確かめた記録
    pub(crate) fn find(&self, id: Ulid) -> Result<Result<BackupInfo, BackupFault>, StoreError> {
        if !self.list()?.iter().any(|one| one.id == id) {
            return Err(StoreError::NoBackup);
        }
        self.check(id)
    }

    /// 使えそうな控えの記録。中身までは読まない
    pub(crate) fn records(&self) -> Result<Vec<BackupInfo>, StoreError> {
        let all = self.list()?.into_iter();
        Ok(all.filter_map(|one| one.info.ok()).collect())
    }

    pub(crate) fn list(&self) -> Result<Vec<Listed>, StoreError> {
        let all = self.all()?.into_iter();
        let ids: BTreeSet<Ulid> = all
            .filter(|(_, kind)| kind == BODY || kind == RECORD)
            .map(|(id, _)| id)
            .collect();
        ids.into_iter()
            .map(|id| {
                let info = self.look(id)?;
                Ok(Listed { id, info })
            })
            .collect()
    }

    /// 消すと決めた控えを、消し終える
    fn finish_removing(&self, id: Ulid) -> Result<(), StoreError> {
        match fs::remove_file(self.of(id, BODY)) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
        self.sync()?;
        Ok(fs::remove_file(self.of(id, REMOVED))?)
    }
}

/// 今ある控えの一覧。古い順。鍵は要らない
pub fn backups(root: &DataRoot) -> Result<Vec<Listed>, StoreError> {
    Files::new(root).list()
}

/// DBを開かずに、控えを確かめる口。DBが壊れていても使える。鍵を取るので、ほかが持っていれば [`StoreError::Busy`]
pub fn backups_apart(root: &DataRoot) -> Result<Backups, StoreError> {
    let lock = lock(root)?;
    Ok(Backups(ResultStore::open(root, lock)?))
}

/// 今ある控えの、最も大きい番号
pub(crate) fn newest(root: &DataRoot) -> Result<Option<Ulid>, StoreError> {
    let all = Files::new(root).all()?;
    Ok(all.into_iter().map(|(id, _)| id).max())
}

/// ファイルの照合値
fn digest_of(path: &Path) -> Result<String, StoreError> {
    let mut hash = Sha256::new();
    let read = File::open(path).and_then(|mut file| io::copy(&mut file, &mut hash));
    // 使用中で読めないだけのものを、壊れたものと取り違えない
    read.map_err(StoreError::CannotRead)?;
    Ok(digest::hex(&hash.finalize()))
}

/// 途中で止まって残ったものを片付ける。鍵を取った後、控えを作り始める前に呼ぶ
pub(crate) fn clear_unfinished(root: &DataRoot) -> Result<(), StoreError> {
    let files = Files::new(root);
    let all = files.all()?;
    let unfinished = format!("{RECORD}.{UNFINISHED}");
    for (id, kind) in &all {
        if *kind == unfinished {
            let (from, to) = (files.of(id, kind), files.of(id, RECORD));
            let Found::Good(info) = sealed::read::<BackupInfo>(&from)? else {
                continue;
            };
            let body = files.of(id, BODY);
            let mine = |body: &Path| -> Result<bool, StoreError> {
                Ok(body.try_exists()? && digest_of(body)? == info.digest)
            };
            // 記録を書き終えてから、本体の名前を変える。合う本体がなければ、この記録は捨て、前の組を残す
            let ready = sealed::unfinished(&body);
            if !mine(&body)? {
                // 新しい控えが、本体の名前を変える前に落ちたものは、控えとして数えない
                if !to.try_exists()? || !mine(&ready)? {
                    continue;
                }
                fs::rename(ready, body)?;
                files.sync()?;
            }
            fs::rename(from, to)?;
            files.sync()?;
        } else if kind == REMOVED {
            files.finish_removing(*id)?;
        }
    }
    let left = match fs::read_dir(&files.folder) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        left => left?,
    };
    for file in left {
        let path = file?.path();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if name.split('.').any(|part| part == UNFINISHED) {
            fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// 写し始める時点を決めた控え。別のスレッドで仕上げられる。その間も、会話の記録は続けられる
pub struct Backup {
    source: Connection,
    info: BackupInfo,
    files: Files,
    _working: Working,
}

impl Writer {
    /// 控えを作り始める。書く権利は、写し始める時点を決めるまでの一瞬だけ持つ。印を書いてから
    /// 確定するまでの間に決めると、その控えに、値も印も入らないため
    pub fn start_backup(
        &mut self,
        by: Option<&str>,
        reason: BackupReason,
    ) -> Result<Backup, StoreError> {
        let results = self.result_store();
        self.ledger.ready(&mut self.conn, &mut self.ids)?;
        let place = self.ledger.place();
        let mut tx = self.begin()?;
        let (id, at) = (tx.new_id()?, tx.now());
        begin(&results, place, id, at, by, reason)
    }

    /// 今の時刻。控えの記録に書くのと同じ形
    pub fn stamp(&mut self) -> String {
        self.ids.now()
    }

    /// 今日の控え（組にするもの）が、まだない。`day_of` は、記録にある時刻を、PCの暦の日にする
    pub fn daily_due(&mut self, day_of: impl Fn(&str) -> Day) -> Result<bool, StoreError> {
        let today = day_of(&self.stamp());
        let root = self.result_store().root().clone();
        let mut kept = Files::new(&root).records()?.into_iter();
        Ok(!kept.any(|one| {
            matches!(one.reason, BackupReason::Daily | BackupReason::Asked)
                && day_of(&one.at) == today
        }))
    }

    /// 頼まれた控え。同じ操作IDの送り直しには、前に作ったものを返す。作り手の担当がなければ `None`
    pub fn backup_asked(&mut self, op: Ulid, by: Option<&str>) -> Result<BackupAsked, StoreError> {
        self.unused_by_requests(op)?;
        let root = self.result_store().root().clone();
        let kept = Files::new(&root).records()?;
        let op = op.to_string();
        if let Some(before) = kept.into_iter().find(|one| one.op.as_ref() == Some(&op)) {
            if before.by.as_deref() != by {
                return Err(StoreError::OpMismatch);
            }
            return Ok(BackupAsked::Before(Box::new(before)));
        }
        let mut backup = self.start_backup(by, BackupReason::Asked)?;
        backup.info.op = Some(op);
        Ok(BackupAsked::New(Box::new(backup)))
    }

    /// DBを変える操作で使った操作IDは、控えと書き出しに使えない
    pub(crate) fn unused_by_requests(&self, op: Ulid) -> Result<(), StoreError> {
        let sql = "SELECT 1 FROM requests WHERE op_id = ?1";
        match self.conn.prepare(sql)?.exists([op.to_string()])? {
            true => Err(StoreError::OpMismatch),
            false => Ok(()),
        }
    }

    /// 控えの確かめと掃除をする口。書く口とは別に持てる
    pub fn backups(&self) -> Backups {
        Backups(self.result_store())
    }
}

/// 写し始める時点を決める。書く権利を持って呼ぶ
pub(crate) fn begin(
    results: &ResultStore,
    (place, ceilings): (String, Ceilings),
    id: Ulid,
    at: String,
    by: Option<&str>,
    reason: BackupReason,
) -> Result<Backup, StoreError> {
    let working = results.start_working()?;
    let source = connect_to_read(&results.root().db())?;
    // 読み始めた時点の内容が、`source` を閉じるまで見え続ける
    source.execute_batch("BEGIN")?;
    let saved = Saved::read(&source)?;
    let info = BackupInfo {
        id: id.to_string(),
        by: by.map(str::to_owned),
        at,
        reason,
        generation: generation(&source)?.to_string(),
        position: position(&source)?,
        form: form(&source)?,
        counts: BTreeMap::new(),
        bytes: 0,
        digest: String::new(),
        results: BTreeSet::new(),
        attachments: BTreeSet::new(),
        place,
        ceilings,
        series: saved.series,
        mark: saved.mark,
        erased: BTreeSet::new(),
        op: None,
        together: vec![],
    };
    Ok(Backup {
        source,
        info,
        files: Files::new(results.root()),
        _working: working,
    })
}

/// DBの形を変える前の控え。作れなければ、形を変えない
pub(crate) fn before_form(results: &ResultStore, ids: &mut Ids) -> Result<BackupInfo, StoreError> {
    let outside = Outside::read(results.root(), &[])?;
    let place = outside.place().unwrap_or_default().to_owned();
    ids.start_after(newest(results.root())?);
    let (id, at) = (ids.next()?, ids.now());
    let place = (place, outside.ceilings());
    begin(results, place, id, at, None, BackupReason::BeforeForm)?.finish()
}

pub(crate) fn position(conn: &Connection) -> Result<u64, StoreError> {
    let sql = "SELECT ifnull(max(seq), 0) FROM sqlite_sequence WHERE name = 'changes'";
    Ok(conn.query_row(sql, [], |row| row.get::<_, i64>(0).map(|n| n as u64))?)
}

fn form(conn: &Connection) -> Result<u32, StoreError> {
    Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

fn counts(conn: &Connection) -> Result<BTreeMap<String, u64>, StoreError> {
    let sql = "SELECT name FROM sqlite_schema WHERE type = 'table' AND name NOT LIKE 'sqlite_%'";
    let mut names = conn.prepare(sql)?;
    let names = names.query_map([], |row| row.get::<_, String>(0))?;
    names
        .map(|name| {
            let name = name?;
            let sql = format!("SELECT count(*) FROM \"{name}\"");
            let count = conn.query_row(&sql, [], |row| row.get::<_, i64>(0))?;
            Ok((name, count as u64))
        })
        .collect()
}

/// DBの外に置いた、使っている結果
fn used_results(conn: &Connection) -> Result<BTreeSet<String>, StoreError> {
    let sql = "SELECT DISTINCT result_digest FROM events WHERE result_digest IS NOT NULL";
    let mut found = conn.prepare(sql)?;
    let found = found.query_map([], |row| row.get::<_, [u8; 32]>(0))?;
    found.map(|one| Ok(digest::hex(&one?))).collect()
}

pub(crate) fn whole(conn: &Connection) -> bool {
    let sql = "PRAGMA quick_check(1)";
    conn.query_row(sql, [], |row| row.get::<_, String>(0))
        .is_ok_and(|found| found == "ok")
}

/// 書きながら、照合値も計算する
struct Hashing<W>(W, Sha256);

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let written = self.0.write(bytes)?;
        self.1.update(&bytes[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// 広げた控えを、直すために開く。前の版で取ったものは、戻すときと同じように、今の形に上げる。
/// 今の列の一覧で探して消せるようにするため
pub(crate) fn open_plain(plain: &Path) -> Result<Connection, StoreError> {
    let mut conn = connect(plain, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    // 落ちたら捨てる写しなので、ディスクを待たず、戻すための写しも書かない
    conn.execute_batch(
        "PRAGMA journal_mode = MEMORY; PRAGMA synchronous = OFF; PRAGMA foreign_keys = ON;
         PRAGMA secure_delete = ON;",
    )?;
    // 番号を使うのは、空のDBに初めの形を作るときだけ
    let mut ids = Ids::new(SystemSource);
    bring_up(&mut conn, forms(), &mut ids, |_, _| Ok(()))?;
    Ok(conn)
}

/// 捨てると、広げたDBを消す
pub(crate) struct Plain(pub(crate) PathBuf);

impl Drop for Plain {
    fn drop(&mut self) {
        // 消せなくても、次に鍵を取って開いたときに消える
        let _ = fs::remove_file(&self.0);
    }
}

impl Backup {
    /// これから作る控えの番号。試験で、置く先をふさぐ
    #[cfg(test)]
    pub(crate) fn id(&self) -> &str {
        &self.info.id
    }

    /// 写し終えて、確かめ、控えとして数えられる形で置く。作れなければ、書きかけを残さない。
    /// 残すと、空きが足りないときに、試すたびに増える
    pub fn finish(mut self) -> Result<BackupInfo, StoreError> {
        let made = self.place();
        if made.is_err() {
            self.throw_away();
        }
        made
    }

    /// 記録の名前が付いていれば、控えとしてそろっているので、残す。消せないものは、次に開いたときに消える
    fn throw_away(&self) {
        let (body, record) = (
            self.files.of(&self.info.id, BODY),
            self.files.of(&self.info.id, RECORD),
        );
        if record.is_file() {
            return;
        }
        let parts = [sealed::unfinished(&body), sealed::unfinished(&record)];
        for one in parts.iter().chain([&body]) {
            let _ = fs::remove_file(one);
        }
    }

    fn place(&mut self) -> Result<BackupInfo, StoreError> {
        let id = self.info.id.clone();
        let plain = Plain(self.files.of(&id, UNFINISHED));
        self.copy(&plain.0)?;
        #[cfg(test)]
        crate::stop::at("backup:copied");

        let (body, record) = (self.files.of(&id, BODY), self.files.of(&id, RECORD));
        let unfinished = sealed::unfinished(&body);
        self.info.digest = pack(&plain.0, &unfinished)?;
        self.info.bytes = fs::metadata(&unfinished)?.len();
        #[cfg(test)]
        crate::stop::at("backup:packed");

        let ready = sealed::prepare(&record, &self.info)?;
        self.files.sync()?;
        fs::rename(&unfinished, &body)?;
        self.files.sync()?;
        #[cfg(test)]
        crate::stop::at("backup:placed");
        fs::rename(ready, &record)?;
        self.files.sync()?;
        Ok(self.info.clone())
    }

    /// 一つのファイルに写し、開けることを確かめ、件数などを数える
    fn copy(&mut self, to: &Path) -> Result<(), StoreError> {
        let create = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
        let mut copy = connect(to, create)?;
        // 途中で落ちたら捨てるので、書いている間はディスクを待たない
        copy.execute_batch("PRAGMA synchronous = OFF")?;
        rusqlite::backup::Backup::new(&self.source, &mut copy)?.run_to_completion(
            4096,
            Duration::ZERO,
            None,
        )?;
        // WALのままだと、中身が二つのファイルに分かれ得る
        let mode: String = copy.query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))?;
        if mode != "delete" || !whole(&copy) {
            return Err(BackupFault::NotOpen.into());
        }
        self.info.counts = counts(&copy)?;
        self.info.results = used_results(&copy)?;
        self.info.attachments = used_attachments(&copy)?;
        copy.close().map_err(|(_, error)| error)?;
        Ok(())
    }
}

/// 圧縮して書き、読み直して、同じ中身に戻ることを確かめる。圧縮したファイルの照合値を返す
fn pack(plain: &Path, to: &Path) -> Result<String, StoreError> {
    let mut read = Hashing(io::sink(), Sha256::new());
    let file = Hashing(File::create(to)?, Sha256::new());
    let mut packed = GzEncoder::new(file, Compression::default());
    let mut from = File::open(plain)?;
    let mut part = vec![0; 1 << 16];
    loop {
        let size = from.read(&mut part)?;
        if size == 0 {
            break;
        }
        read.write_all(&part[..size])?;
        packed.write_all(&part[..size])?;
    }
    let Hashing(file, hash) = packed.finish()?;
    file.sync_all()?;
    drop(file);
    let digest = digest::hex(&hash.finalize());

    let mut again = Hashing(io::sink(), Sha256::new());
    let mut packed = HashingRead(File::open(to)?, Sha256::new());
    io::copy(&mut GzDecoder::new(&mut packed), &mut again)?;
    let same = again.1.finalize() == read.1.finalize();
    if !same || digest::hex(&packed.1.finalize()) != digest {
        return Err(BackupFault::Changed.into());
    }
    Ok(digest)
}

/// 読みながら、照合値も計算する
struct HashingRead<R>(R, Sha256);

impl<R: Read> Read for HashingRead<R> {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let size = self.0.read(bytes)?;
        self.1.update(&bytes[..size]);
        Ok(size)
    }
}

/// [`Writer::backup_asked`] の答え
pub enum BackupAsked {
    /// これから写し終える（[`Backup::finish`]）
    New(Box<Backup>),
    /// 同じ操作IDで、前に作ってある
    Before(Box<BackupInfo>),
}

/// 控えの確かめと掃除をする口。残っている間は、鍵を放さない
pub struct Backups(ResultStore);

/// 壊れて読めなくなり、控えから戻すときに移したDB
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrokenDb {
    /// 移した時に付けた番号
    pub id: String,
    pub bytes: u64,
}

const BROKEN: &str = "broken-";

/// 壊れたDBを移す先
pub(crate) fn broken_folder(root: &DataRoot, id: impl std::fmt::Display) -> PathBuf {
    root.sky().join(format!("{BROKEN}{id}"))
}

/// 壊れて移したDBの一覧。古い順。鍵は要らない
pub fn broken_dbs(root: &DataRoot) -> Result<Vec<BrokenDb>, StoreError> {
    let folders = match fs::read_dir(root.sky()) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(vec![]),
        folders => folders?,
    };
    let mut found = vec![];
    for folder in folders {
        let folder = folder?;
        let name = folder.file_name();
        let id = name.to_str().and_then(|name| name.strip_prefix(BROKEN));
        let Some(id) = id.filter(|id| id.parse::<Ulid>().is_ok()) else {
            continue;
        };
        let mut bytes = 0;
        let mut empty = true;
        for file in fs::read_dir(folder.path())? {
            bytes += file?.metadata()?.len();
            empty = false;
        }
        // 移し始める前に止まった。何も入っていない
        if empty {
            continue;
        }
        let id = id.to_owned();
        found.push(BrokenDb { id, bytes });
    }
    found.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(found)
}

impl Backups {
    /// 今ある控えの一覧。古い順
    pub fn list(&self) -> Result<Vec<Listed>, StoreError> {
        Files::new(self.0.root()).list()
    }

    /// 壊れて移したDBを消す。中身を取り出せるかもしれないので、利用者が選んだときだけ呼ぶ
    pub fn remove_broken(&self, id: Ulid) -> Result<(), StoreError> {
        match fs::remove_dir_all(broken_folder(self.0.root(), id)) {
            Err(error) if error.kind() == ErrorKind::NotFound => Err(StoreError::NoBackup),
            removed => Ok(removed?),
        }
    }

    /// 使えない控えを消す。直せるかもしれないので、利用者が選んだときだけ呼ぶ。使える控えは断る
    pub fn remove_unusable(&self, id: Ulid) -> Result<(), StoreError> {
        let _sweeping = self.0.start_sweeping()?;
        let files = Files::new(self.0.root());
        if files.find(id)?.is_ok() {
            return Err(StoreError::BackupUsable);
        }
        // 途中で落ちても、使えない控えのまま残るので、もう一度消せる
        for kind in [BODY, RECORD] {
            match fs::remove_file(files.of(id, kind)) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
                _ => {}
            }
        }
        files.sync()
    }

    /// `set` の組に、ほかの製品の控えを足す。もう取れているものは替えない。消去と掃除の間は断る。重ねて呼ばない
    pub fn join(&self, set: &str, one: SetMember) -> Result<BackupInfo, StoreError> {
        // 消去は、この記録も書き直す
        let _working = self.0.start_working()?;
        let files = Files::new(self.0.root());
        let id = set.parse().map_err(|_| StoreError::NoBackup)?;
        let mut info = files.record(id)?.ok_or(StoreError::NoBackup)?;
        let mut before = info.together.iter();
        if before.any(|had| had.product == one.product && had.backup.is_some()) {
            return Ok(info);
        }
        info.together.retain(|had| had.product != one.product);
        info.together.push(one);
        sealed::write(&files.of(&info.id, RECORD), &info)?;
        Ok(info)
    }

    /// 控えを広げて開き、記録と比べる。使えれば、欠けているか、中身の壊れている結果の数を返す。
    /// 結果が欠けていても、控えからは戻せる
    pub fn verify(&self, id: Ulid) -> Result<usize, StoreError> {
        let files = Files::new(self.0.root());
        // 掃除に消されないように、控えを作るときと同じ印を立てる
        let _working = self.0.start_working()?;
        let info = files.find(id)??;
        let plain = Plain(files.of(id, &format!("check.{UNFINISHED}")));
        files.unpack(&info, &plain.0)?;
        let mut lost = 0;
        for one in &info.results {
            let digest = digest::from_hex(one).ok_or(BackupFault::Differs)?;
            lost += usize::from(self.0.files().read(&digest).is_err());
        }
        Ok(lost)
    }

    /// 期限の過ぎた控えと、どこからも使われていない結果を消す。新しい控えを作り終えた後に呼ぶ。
    /// `day_of` は、記録にある時刻（UTC）を、PCの時刻の暦の日にする
    pub fn tidy(&self, today: Day, day_of: impl Fn(&str) -> Day) -> Result<Tidied, StoreError> {
        let files = Files::new(self.0.root());
        let _sweeping = self.0.start_sweeping()?;
        let mut tidied = Tidied::default();
        let mut good = BTreeMap::new();
        for one in files.list()? {
            // 壊れた控えを「残す1個」に数えて、読めるものを消さないように、最後まで読んで確かめる
            match files.check(one.id)? {
                Ok(info) => _ = good.insert(one.id, info),
                Err(fault) => tidied.unusable.push((one.id, fault)),
            }
        }
        let aged: Vec<Aged> = good
            .iter()
            .map(|(id, info)| Aged {
                id: *id,
                day: day_of(&info.at),
                short: matches!(
                    info.reason,
                    BackupReason::BeforeForm | BackupReason::BeforeRestore
                ),
            })
            .collect();
        for id in to_remove(&aged, today) {
            // 名前を変えた時点で、控えとして数えなくなる
            fs::rename(files.of(id, RECORD), files.of(id, REMOVED))?;
            files.sync()?;
            #[cfg(test)]
            crate::stop::at("tidy:removed");
            files.finish_removing(id)?;
            good.remove(&id);
            tidied.removed.push(id);
        }
        tidied.broken = broken_dbs(self.0.root())?;
        if tidied.unusable.is_empty() && tidied.broken.is_empty() {
            let kept: Vec<_> = good
                .values()
                .map(|info| (info.series.clone(), info.mark))
                .collect();
            tidied.marks = forget_old(self.0.root(), self.0.marks_lock(), &kept)?;
            let mut used: HashSet<String> =
                good.into_values().flat_map(|info| info.results).collect();
            used.extend(used_results(&connect_to_read(&self.0.root().db())?)?);
            tidied.results = self.0.sweep(&used)?;
        }
        Ok(tidied)
    }
}
