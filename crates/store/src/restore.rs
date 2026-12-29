//! 控えから戻す（docs/DETAIL.md 11章「ACZを戻すとき」）。
//!
//! 直すのは今のDBではなく、控えを広げた写し。全部直してから、一度で書き戻す。そのため、どこで落ちても、
//! 今のDBのままか、戻し終わったDBかのどちらかになる。段は六つ：
//!
//! 1. 鍵を取り、控えを確かめ、広げる。
//! 2. 今のDBと、`backup/` の印を読む。どちらからも、控えの後のことが分からなければ、止める。
//! 3. 写しを直す：厳しくしたこと、消したことと消去の記録、Session、許し、番号、待ちの入力、全Threadの停止、世代。
//! 4. 今のDBが読めれば、その控えを取る。
//! 5. この操作の番号と、新しい上限と、印に揃っていなかった厳しさを、`backup/` に書く。
//! 6. 書き戻す。今のDBが読めれば、SQLiteの控えの機能で、一つのトランザクションにする。読めなければ、
//!    壊れたファイルを `broken-<番号>/` へ移し、写しを置く。移した後に落ちると、開く口は `Damaged` で
//!    断るので、もう一度戻す。番号は、5で書いた上限の次から続く。

mod peer_history;
pub use peer_history::{peer_place, peer_restores};

use std::fs::{self, File};
use std::io::ErrorKind;
use std::path::PathBuf;
use std::sync::Arc;

use acz_os_platform::FileLock;
use acz_rules::{Ceiling, Numbers, NumbersRefusal, extend_ceiling, numbers_after_restore};
use rusqlite::backup::{Backup as Copying, StepResult};
use rusqlite::{Connection, OpenFlags, params};
use serde::{Deserialize, Serialize};

use crate::StoreError;
use crate::backup::{
    self, BackupInfo, BackupReason, Files, Plain, begin, broken_folder, newest, position, whole,
};
use crate::config::DataRoot;
use crate::db::{
    beside, bring_up, connect, connect_to_read, examine, forms, generation, lock, newest_id,
    prepare_to_write,
};
use crate::id::{Ids, Source, Ulid};
use crate::ledger::{Ceilings, Ledger, Outside, Saved, copied};
use crate::note::{RESTORED, RestoreNote};
use crate::once::{self, RestoredBefore};
use crate::reapply::{Fix, Reapplied};
use crate::redact::unfinished;
use crate::results::{ResultStore, Results};
use crate::sealed::UNFINISHED;

/// どの控えから戻すか
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreFrom {
    /// `backup/` にある控え
    Here(Ulid),
    /// ほかの場所へ写した控え。記録と本体を、同じフォルダに置く
    Folder(PathBuf, Ulid),
}

/// 戻す操作
#[derive(Debug, Clone, Copy)]
pub struct Restoring<'a> {
    /// 送り直されても、一度だけ行うための番号
    pub op: Ulid,
    pub from: &'a RestoreFrom,
    /// 戻す前の控えの作り手
    pub by: Option<&'a str>,
    /// 控えの後に厳しくしたことと消したことが、すべては分からなくても続けるか
    pub accept_loss: bool,
}

/// [`restore`] の答え
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreDone {
    First(Box<Restored>),
    /// 同じ操作IDで、前に戻してある。何も変えていない
    Again(RestoredBefore),
}

/// 今のDBだけでは、控えの後のことが分からないわけ
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum DataLack {
    #[error("今のデータがない")]
    Missing,
    #[error("今のデータを読めない")]
    Unreadable,
    #[error("今のデータが、手で古いものに替えられたおそれがある")]
    Old,
    #[error("今のデータは、この控えを取った後に、控えから戻したもの")]
    RestoredSince,
}

/// 控えの後の印が、揃っているとは言えないわけ
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum MarksLack {
    #[error("印のファイルがない")]
    Missing,
    #[error("印のファイルが壊れている")]
    Broken,
    #[error("印のファイルが、途中までしかない")]
    Short,
    #[error("この控えの後に、印を書き始め直している")]
    Renewed,
    #[error("ほかの場所で作った控え")]
    OtherPlace,
    #[error("印が、この場所で書き続けてきたものか分からない")]
    PlaceUnknown,
}

/// 控えの後に厳しくしたことと消したことが、すべては分からないわけ。二つが重なったときだけ起こる
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[error("{data}。{marks}")]
pub struct Unsure {
    pub data: DataLack,
    pub marks: MarksLack,
}

/// 戻す前の、今のDBの様子
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Database {
    Readable,
    Broken,
    Missing,
}

/// 戻した結果。利用者に示すものを、すべて持つ。同じ中身を、戻したDBの `notifications` にも残す
/// （[`RestoreNote`]）。試したとき（[`rehearse_restore`]）は、`generation` が空で、`previous` は `None`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Restored {
    pub backup: BackupInfo,
    /// 新しい世代と、`acz changes` の位置
    pub generation: String,
    pub position: u64,
    /// 当て直したもの。後で緩めたものも、厳しいまま戻っていることがある
    pub reapplied: Vec<Reapplied>,
    /// 控えの後に変わっていたことしか分からない設定の表
    pub changed: Vec<String>,
    /// 公開の区分とpushの方針を、選び直すリポジトリ
    pub repositories: Vec<String>,
    /// 失われた番号。使わないまま飛ばしたものも含む
    pub lost_turns: Vec<LostTurns>,
    /// 控えの後に作った会話。戻すと残らない。今のDBが読めなければ、分からないので空
    pub lost_threads: Vec<String>,
    /// 戻す前のDB
    pub database: Database,
    /// 全文のファイルが欠けている、ツールの結果
    pub lost_results: Vec<LostResult>,
    /// 番号を、前のDBから引き継げず、上限か、時刻から決めた数の先まで飛ばした
    pub skipped: bool,
    /// 控えの後に厳しくしたことと消したことが、すべては分からないまま戻した
    pub accepted_loss: bool,
    /// そのわけ
    pub unsure: Option<Unsure>,
    /// 戻す前のDB
    pub previous: Previous,
    /// 戻す前のDBにあった、動いているはずのプロセスの番号と開始時刻。戻したDBには残らない
    pub processes: Vec<(u32, i64)>,
}

impl Restored {
    /// DBの外の記録に残す形。消した行のキーには、場所などの文章が入ることがあり、そこには秘密の消去が
    /// 届かないので、残さない
    pub(crate) fn to_record(&self) -> Self {
        let mut kept = self.clone();
        for one in &mut kept.reapplied {
            if let Reapplied::Erased { row, .. } = one {
                row.clear();
            }
        }
        kept
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LostTurns {
    pub thread: String,
    pub first: u64,
    pub last: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LostResult {
    pub thread: String,
    pub turn: u64,
    pub event: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Previous {
    /// 取っておいた控えの番号
    Backup(String),
    /// 読めなかったので、移した。`BrokenDb` の番号
    Broken(String),
    /// DBがなかった
    None,
}

/// 今のDB
enum Current {
    Readable(Box<(Connection, Ledger)>),
    Unreadable,
    None,
}

/// 広げた写しの名前
fn unpacked(root: &DataRoot) -> PathBuf {
    root.sky().join(format!("restore.{UNFINISHED}"))
}

/// 戻している途中か、途中で止まったままか
pub(crate) fn is_going(root: &DataRoot) -> bool {
    unpacked(root).exists()
}

/// 試すときに広げる写し。名前を分けて、読む口に「戻している途中」と言わせない
fn tried(root: &DataRoot) -> PathBuf {
    root.sky().join(format!("try-restore.{UNFINISHED}"))
}

/// 途中で止まって残った、広げた写しを消す。鍵を取った後に呼ぶ
pub(crate) fn clear_unfinished(root: &DataRoot) -> Result<(), StoreError> {
    for plain in [unpacked(root), tried(root)] {
        for suffix in ["", "-wal", "-shm", "-journal"] {
            match fs::remove_file(beside(&plain, suffix)) {
                Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
                _ => {}
            }
        }
    }
    Ok(())
}

/// 戻し終えるまで持つ鍵。3製品を順に戻す間、サーバーを始めさせない
pub struct RestoreHold {
    root: DataRoot,
    lock: Arc<FileLock>,
}

impl RestoreHold {
    /// サーバーか、ほかの操作が動いていれば [`StoreError::Busy`]
    pub fn take(root: &DataRoot) -> Result<Self, StoreError> {
        fs::create_dir_all(root.backup())?;
        Ok(Self {
            root: root.clone(),
            lock: lock(root)?.into(),
        })
    }

    /// 控えから戻す
    pub fn restore(
        &self,
        source: impl Source + Send + 'static,
        wish: &Restoring<'_>,
    ) -> Result<RestoreDone, StoreError> {
        carry_out(self, source, wish, false).map_err(contradicted)
    }

    /// 戻すと何が起きるかを、何も変えずに調べる。分からないことがあっても断らず、`unsure` に示す。
    /// 同じ操作IDで戻し終えていれば、[`RestoreDone::Again`]
    pub fn rehearse(
        &self,
        source: impl Source + Send + 'static,
        wish: &Restoring<'_>,
    ) -> Result<RestoreDone, StoreError> {
        carry_out(self, source, wish, true).map_err(contradicted)
    }
}

/// 直しているのは控えの写しなので、DBの決まりに反したら、当て直し方の誤り。空きや権限のせいにしない
fn contradicted(error: StoreError) -> StoreError {
    match &error {
        StoreError::Sql(sql)
            if sql.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation) =>
        {
            StoreError::Contradicted(error.sort())
        }
        _ => error,
    }
}

/// 控えの記録。本体は確かめない。組の中身を、戻す前に知るために使う
pub fn backup_record(root: &DataRoot, from: &RestoreFrom) -> Result<BackupInfo, StoreError> {
    let (files, id) = files_of(root, from);
    let mut all = files.list()?.into_iter();
    let found = all.find(|one| one.id == id).ok_or(StoreError::NoBackup)?;
    Ok(found.info?)
}

fn files_of(root: &DataRoot, from: &RestoreFrom) -> (Files, Ulid) {
    match from {
        RestoreFrom::Here(id) => (Files::new(root), *id),
        RestoreFrom::Folder(folder, id) => (Files::at(folder.clone()), *id),
    }
}

/// 控えから戻す。ACZを止めてから、利用者が端末で行う
pub fn restore(
    root: &DataRoot,
    source: impl Source + Send + 'static,
    wish: &Restoring<'_>,
) -> Result<RestoreDone, StoreError> {
    RestoreHold::take(root)?.restore(source, wish)
}

/// [`RestoreHold::rehearse`]
pub fn rehearse_restore(
    root: &DataRoot,
    source: impl Source + Send + 'static,
    wish: &Restoring<'_>,
) -> Result<RestoreDone, StoreError> {
    RestoreHold::take(root)?.rehearse(source, wish)
}

fn carry_out(
    hold: &RestoreHold,
    source: impl Source + Send + 'static,
    wish: &Restoring<'_>,
    dry: bool,
) -> Result<RestoreDone, StoreError> {
    let Restoring {
        op,
        from,
        by,
        accept_loss,
    } = *wish;
    let root = &hold.root;
    // 1
    clear_unfinished(root)?;
    backup::clear_unfinished(root)?;
    if let Ok(conn) = examine(root).and_then(|_| connect_to_read(&root.db())) {
        // 世代も読めないほど壊れていれば、終わったかを決めないまま続ける
        let _ = once::settle(root, &conn);
    }
    if let Some(before) = once::before(root, wish)? {
        return Ok(RestoreDone::Again(before));
    }
    let mut ids = Ids::new(source);
    let (files, id) = files_of(root, from);
    let info = files.find(id)??;
    let known = forms().len() as u32;
    if info.form > known {
        let found = info.form;
        return Err(StoreError::TooNew { found, known });
    }
    let results = ResultStore::open(root, Arc::clone(&hold.lock))?;
    let plain = Plain(if dry { tried(root) } else { unpacked(root) });
    files.unpack(&info, &plain.0)?;
    #[cfg(test)]
    crate::stop::at("restore:unpacked");

    // 2
    let mut kept = Files::new(root).records()?;
    let current = open_current(root, &results, &mut ids, &kept)?;
    kept.push(info.clone());
    let outside = Outside::read(root, &kept)?;
    let mut copy = connect(&plain.0, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    // 落ちたら捨てる写しなので、ディスクを待たない。直し終えてから、まとめて届ける
    copy.execute_batch(
        "PRAGMA journal_mode = MEMORY; PRAGMA synchronous = OFF; PRAGMA foreign_keys = ON;
         PRAGMA secure_delete = ON;",
    )?;
    bring_up(&mut copy, forms(), &mut ids, |_, _| Ok(()))?;
    ids.start_after(newest_id(&copy)?);
    ids.start_after(newest(root)?);
    let mut processes = vec![];
    let (mut now, mut direct, mut newest) = (false, false, None);
    if let Current::Readable(open) = &current {
        let (conn, ledger) = &**open;
        let sql = "SELECT 1 FROM requests WHERE op_id = ?1";
        if conn.prepare(sql)?.exists([op.to_string()])? {
            return Err(StoreError::OpMismatch);
        }
        newest = newest_id(conn)?;
        ids.start_after(newest);
        processes = running(conn)?;
        now = ledger.latest();
        direct = now && generation(conn)?.to_string() == info.generation;
        copy.execute(
            "ATTACH ?1 AS now",
            [root.db().to_str().ok_or(StoreError::NotRestored(
                "データの場所の名前を、文字として読めない",
            ))?],
        )?;
    }
    let same_place = outside.place() == Some(&info.place);
    let lack = outside.lack(&info);
    let covered = lack.is_none();
    let data = match &current {
        Current::None => DataLack::Missing,
        Current::Unreadable => DataLack::Unreadable,
        Current::Readable(_) if !now => DataLack::Old,
        Current::Readable(_) => DataLack::RestoredSince,
    };
    let unsure = lack.filter(|_| !direct).map(|marks| Unsure { data, marks });
    if let Some(unsure) = unsure.filter(|_| !accept_loss && !dry) {
        return Err(StoreError::LossNotAccepted(unsure));
    }
    let marks = outside.marks(&info);

    // 3
    let at = ids.now();
    let tx = copy.transaction()?;
    tx.execute("INSERT INTO erase_gate DEFAULT VALUES", [])?;
    let waiting = waiting(&tx)?;
    let mut fix = Fix {
        copy: &tx,
        ids: &mut ids,
        at: &at,
        now,
        // 印が揃っていれば、古いDBから分かることは、すべて入っている
        seen: now || (matches!(current, Current::Readable(..)) && !covered),
        newest,
        direct,
        unsure: unsure.is_some(),
        fixed: Default::default(),
        again: Default::default(),
        unfinished: unfinished(root)?,
        notices: vec![],
    };
    fix.reapply(&marks)?;
    fix.stop_everything()?;
    let mut numbering = Numbering {
        outside: &outside,
        foreign: !same_place,
        info: &info,
        at: &at,
        readable: matches!(current, Current::Readable(..)),
        now: now && !outside.guessed(),
        ceilings: outside.ceilings(),
        skipped: false,
    };
    numbering.turns(&mut fix, &waiting)?;
    let position = numbering.revisions(&tx)?;
    if let Some(last) = fix.tell_others(&marks)? {
        Numbering::extend(&mut numbering.ceilings.numbers, last)?;
    }
    let (ceilings, skipped) = (numbering.ceilings, numbering.skipped);
    let mut fixed = fix.fixed;
    let mut restored = Restored {
        backup: info,
        generation: String::new(),
        position,
        reapplied: std::mem::take(&mut fixed.reapplied).into_iter().collect(),
        changed: std::mem::take(&mut fixed.changed).into_iter().collect(),
        repositories: std::mem::take(&mut fixed.repositories)
            .into_iter()
            .collect(),
        lost_turns: lost_turns(&tx, &at)?,
        lost_threads: match current {
            Current::Readable(_) => lost_threads(&tx)?,
            _ => vec![],
        },
        database: match current {
            Current::Readable(_) => Database::Readable,
            Current::Unreadable => Database::Broken,
            Current::None => Database::Missing,
        },
        lost_results: lost_results(&tx, results.files())?,
        skipped,
        accepted_loss: unsure.is_some() && !dry,
        unsure,
        previous: Previous::None,
        processes,
    };
    if dry {
        drop(tx);
        return Ok(RestoreDone::First(Box::new(restored)));
    }

    let (mut ledger, conn) = match current {
        Current::Readable(open) => (open.1, Some(open.0)),
        Current::Unreadable | Current::None => {
            let lock = results.marks_lock().clone();
            (Ledger::without_db(root, lock, &outside, &mut ids)?, None)
        }
    };
    // 印が揃っていなかったら、今のDBから読んだ厳しさを書き足す。次に戻すときは、今のDBが読めないかもしれない
    let missing = if conn.is_some() && !covered {
        fixed.marks
    } else {
        fixed.spread
    };
    let planned = ledger.plan(&outside, !missing.is_empty(), &mut ids)?;
    let generation = ids.next()?.to_string();
    tx.execute(
        // 控えを取ったときの実行係は、もう動いていない
        "UPDATE meta SET generation = ?1, run_started_at = NULL, run_ended_at = NULL, crashed_at = NULL",
        [&generation],
    )?;
    let saved = Saved {
        series: Some(planned.series.clone()),
        mark: planned.mark,
        ceilings,
    };
    saved.write(&tx)?;
    restored.generation = generation;
    // 返事が届く前に止まっても、分からないまま戻したことなどを、後で示せるようにする
    tx.execute(
        "INSERT INTO notifications (id, kind, body, once, at) VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            ids.next()?.to_string(),
            RESTORED,
            serde_json::to_string(&RestoreNote::new(&restored))?,
            format!("{RESTORED}:{}", restored.generation),
            at,
        ],
    )?;
    tx.execute("DELETE FROM erase_gate", [])?;
    tx.commit()?;
    if conn.is_some() {
        copy.execute("DETACH now", [])?;
    }
    if copy.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(StoreError::Contradicted("foreign_key_check".into()));
    }
    if !whole(&copy) {
        return Err(StoreError::NotRestored(
            "直した後の写しが、正しい形にならない",
        ));
    }
    copy.close().map_err(|(_, error)| error)?;
    File::options().write(true).open(&plain.0)?.sync_all()?;
    #[cfg(test)]
    crate::stop::at("restore:fixed");

    // 4
    let previous = if conn.is_some() {
        let (id, at) = (ids.next()?, ids.now());
        let place = ledger.place();
        let made = begin(&results, place, id, at, by, BackupReason::BeforeRestore)?.finish()?;
        Some(Previous::Backup(made.id))
    } else {
        None
    };
    #[cfg(test)]
    crate::stop::at("restore:kept");

    // 5
    // 壊れたファイルを移す先は、記録に残せるように、先に決める
    let moved = ids.next()?;
    restored.previous = match &previous {
        Some(previous) => previous.clone(),
        None if has_files(root)? => Previous::Broken(moved.to_string()),
        None => Previous::None,
    };
    let record = RestoredBefore {
        op: op.to_string(),
        backup: restored.backup.id.clone(),
        generation: restored.generation.clone(),
        position: restored.position,
        at: at.clone(),
        result: Some(Box::new(restored.to_record())),
    };
    once::begin(root, wish, record)?;
    ledger.before_restore(outside, &planned, ceilings, missing, &at)?;
    #[cfg(test)]
    crate::stop::at("restore:noted");

    // 6
    restored.previous = match (previous, conn) {
        (Some(previous), conn) => {
            drop(conn);
            write_back(root, &plain)?;
            previous
        }
        (None, _) => replace(root, &plain, moved)?,
    };
    #[cfg(test)]
    crate::stop::at("restore:done");
    // 消せなくても、残ったTurnの値が、余分に厳しくなるだけ
    crate::turns::clear_value_files(root);
    // 書けなくても、戻し終えている。終わったことは、次に開いたときに、世代から分かる
    let _ = once::finish(root, &restored.generation);
    Ok(RestoreDone::First(Box::new(restored)))
}

/// DBのファイルが、一つでもあるか
fn has_files(root: &DataRoot) -> Result<bool, StoreError> {
    for suffix in ["", "-wal", "-shm", "-journal"] {
        if beside(&root.db(), suffix).try_exists()? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// 今のDBにあって、控えにない会話
fn lost_threads(conn: &Connection) -> Result<Vec<String>, StoreError> {
    let sql =
        "SELECT id FROM now.threads WHERE id NOT IN (SELECT id FROM main.threads) ORDER BY id";
    let mut read = conn.prepare(sql)?;
    let found = read.query_map([], |row| row.get(0))?;
    Ok(found.collect::<Result<_, _>>()?)
}

/// 今のDBを開く。壊れているものは、開けないものとして扱う。ほかの製品のDBなら、触らずに断る
fn open_current(
    root: &DataRoot,
    results: &ResultStore,
    ids: &mut Ids,
    kept: &[BackupInfo],
) -> Result<Current, StoreError> {
    let known = forms().len();
    match examine(root) {
        // 形を変える前の控えは、開くときに取る。先に一度開いてもらう
        Ok(form) if (form as usize) < known => return Err(StoreError::OldForm),
        Ok(_) => {}
        Err(StoreError::Missing) => return Ok(Current::None),
        Err(StoreError::Damaged | StoreError::Sql(_)) => return Ok(Current::Unreadable),
        Err(StoreError::NotAcz) if !of_another(root) => return Ok(Current::Unreadable),
        Err(error) => return Err(error),
    }
    if !whole(&connect_to_read(&root.db())?) {
        return Ok(Current::Unreadable);
    }
    let mut conn = connect(&root.db(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    prepare_to_write(&conn)?;
    conn.execute("DELETE FROM erase_gate", [])?;
    let ledger = Ledger::open(root, results.marks_lock().clone(), &mut conn, ids, kept)?;
    Ok(Current::Readable(Box::new((conn, ledger))))
}

/// 表を読めるのに、ACZの印がない
fn of_another(root: &DataRoot) -> bool {
    let read = connect_to_read(&root.db()).and_then(|conn| {
        let sql = "SELECT count(*) FROM sqlite_schema";
        Ok(conn.query_row(sql, [], |row| row.get::<_, i64>(0))?)
    });
    !matches!(read, Err(StoreError::NotAcz | StoreError::Sql(_)))
        || beside(&root.db(), "-journal").exists()
}

fn running(conn: &Connection) -> Result<Vec<(u32, i64)>, StoreError> {
    let mut read = conn.prepare("SELECT pid, pid_started FROM sessions WHERE pid IS NOT NULL")?;
    let found = read.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(found.collect::<Result<_, _>>()?)
}

/// 控えで待ちだったTurn。Threadと番号の順
fn waiting(conn: &Connection) -> Result<Vec<(String, u64)>, StoreError> {
    let sql =
        "SELECT thread_id, number FROM turns WHERE state = 'waiting' ORDER BY thread_id, number";
    let mut read = conn.prepare(sql)?;
    let found = read.query_map([], |row| Ok((row.get(0)?, row.get::<_, i64>(1)? as u64)))?;
    Ok(found.collect::<Result<_, _>>()?)
}

fn lost_turns(conn: &Connection, at: &str) -> Result<Vec<LostTurns>, StoreError> {
    let sql =
        "SELECT thread_id, first, last FROM lost_turns WHERE at = ?1 ORDER BY thread_id, first";
    let mut read = conn.prepare(sql)?;
    let found = read.query_map([at], |row| {
        Ok(LostTurns {
            thread: row.get(0)?,
            first: row.get::<_, i64>(1)? as u64,
            last: row.get::<_, i64>(2)? as u64,
        })
    })?;
    Ok(found.collect::<Result<_, _>>()?)
}

fn lost_results(conn: &Connection, results: &Results) -> Result<Vec<LostResult>, StoreError> {
    let sql = "SELECT thread_id, turn, id, result_digest FROM events
               WHERE result_digest IS NOT NULL ORDER BY seq";
    let mut read = conn.prepare(sql)?;
    let mut rows = read.query([])?;
    let mut lost = vec![];
    while let Some(row) = rows.next()? {
        let digest: [u8; 32] = row.get(3)?;
        if !results.path(&digest).try_exists()? {
            lost.push(LostResult {
                thread: row.get(0)?,
                turn: row.get::<_, i64>(1)? as u64,
                event: row.get(2)?,
            });
        }
    }
    Ok(lost)
}

/// 番号を使い回さないように決める（手順の2、ACZ-42）。計算は `acz-rules`
struct Numbering<'a> {
    outside: &'a Outside,
    /// 控えが、ほかの場所で作られた。その場所で使った番号は、上限に入っていない
    foreign: bool,
    info: &'a BackupInfo,
    at: &'a str,
    /// 今のDBが読める
    readable: bool,
    /// 今のDBが最新で、上限とも合う。最後の番号をそのまま引き継げる
    now: bool,
    ceilings: Ceilings,
    skipped: bool,
}

impl Numbering<'_> {
    /// 次に付ける番号と、失われた範囲。上限は、`ceilings` に反映する
    fn next(
        &mut self,
        in_backup: u64,
        before: Option<u64>,
        of: fn(Ceilings) -> u64,
        to: fn(&mut Ceilings) -> &mut u64,
    ) -> Result<(u64, Option<(u64, u64)>), StoreError> {
        let copied = || Some(copied(of(self.info.ceilings), &self.info.at, self.at));
        let own = match before {
            // 最新のDBの最後の番号が分かっているので、上限の先まで飛ばさない
            Some(_) if self.now => None,
            _ => self.outside.ceiling(of, self.at),
        };
        let mut candidates: Vec<(Option<u64>, Option<Ceiling>)> = vec![];
        if before.is_some() || own.is_some() {
            candidates.push((before, own));
        }
        // この場所で使い続けてきた上限か、最新のDBの番号がなければ、時刻から決める
        let sure = match own {
            Some(ceiling) => matches!(ceiling, Ceiling::Here(_)),
            None => before.is_some() && self.now,
        };
        if self.foreign || !sure {
            candidates.push((None, copied()));
        }
        self.skipped |= candidates.iter().any(|(_, ceiling)| ceiling.is_some());
        let mut found: Option<acz_rules::Restored> = None;
        for (before, ceiling) in candidates {
            let one = numbers_after_restore(Numbers {
                in_backup,
                before,
                ceiling,
            });
            let one = one.map_err(|refused| match refused {
                NumbersRefusal::Clock => StoreError::ClockBehind,
                NumbersRefusal::Exhausted | NumbersRefusal::Unknown => StoreError::NumbersUsedUp,
            })?;
            if found.is_none_or(|found| found.next < one.next) {
                found = Some(one);
            }
        }
        let found = found.expect("候補は、必ず一つはある");
        let ceiling = to(&mut self.ceilings);
        *ceiling = found.ceiling.max(*ceiling);
        Ok((found.next, found.lost))
    }

    /// 使うと決めた番号まで、上限を伸ばす
    fn extend(ceiling: &mut u64, upto: u64) -> Result<(), StoreError> {
        match extend_ceiling(upto, Some(*ceiling)) {
            Ok(next) => *ceiling = next.unwrap_or(*ceiling),
            Err(_) => return Err(StoreError::NumbersUsedUp),
        }
        Ok(())
    }

    /// Threadごとに失われた範囲を記録し、待ちの入力を新しいTurnへ移す
    fn turns(&mut self, fix: &mut Fix<'_>, waiting: &[(String, u64)]) -> Result<(), StoreError> {
        let last = |db: &str| {
            format!(
                "SELECT max(ifnull((SELECT max(number) FROM {db}.turns WHERE thread_id = t.id), 0),
                            ifnull((SELECT max(last) FROM {db}.lost_turns WHERE thread_id = t.id), 0))
                 FROM {db}.threads AS t WHERE t.id = ?1"
            )
        };
        let mut read = fix.copy.prepare("SELECT id FROM threads ORDER BY id")?;
        let threads = read.query_map([], |row| row.get(0))?;
        let threads: Vec<String> = threads.collect::<Result<_, _>>()?;
        for thread in threads {
            let number = |db: &str| -> Result<Option<u64>, StoreError> {
                let mut read = fix.copy.prepare_cached(&last(db))?;
                let mut rows = read.query([&thread])?;
                let found = rows.next()?.map(|row| row.get::<_, i64>(0)).transpose()?;
                Ok(found.map(|n| n as u64))
            };
            let in_backup = number("main")?.unwrap_or(0);
            let before = if self.readable { number("now")? } else { None };
            let (mut next, lost) =
                self.next(in_backup, before, |all| all.turns, |all| &mut all.turns)?;
            if let Some((first, last)) = lost {
                fix.lose(&thread, first, last)?;
            }
            // 新しいTurnのうち、最後のもの
            let mut open = None;
            // 消した会話の待ちは、もう閉じてあり、移す入力もない。番号も失われていないので、消した時の値を返せる
            let gone = "SELECT 1 FROM threads WHERE id = ?1 AND deleted_at IS NOT NULL";
            let gone = fix.copy.prepare_cached(gone)?.exists([&thread])?;
            let mine = waiting.iter().filter(|(of, _)| *of == thread && !gone);
            for (_, from) in mine {
                if fix.move_waiting(&thread, *from, next)? {
                    open = Some(next);
                    next += 1;
                }
            }
            // 巻き戻しを当て直して届け直すもの。移した待ちの後ろに置く
            next = fix.deliver_again(&thread, next)?;
            let notices = std::mem::take(&mut fix.notices);
            let (mine, others) = notices.into_iter().partition(|(to, _)| *to == thread);
            fix.notices = others;
            let mine: Vec<(String, String)> = mine;
            let sql = "SELECT 1 FROM threads WHERE id = ?1 AND deleted_at IS NULL AND archived_at IS NULL";
            if !mine.is_empty() && fix.copy.prepare_cached(sql)?.exists([&thread])? {
                let turn = match open {
                    Some(turn) => turn,
                    None => {
                        fix.open_turn(&thread, next)?;
                        next += 1;
                        next - 1
                    }
                };
                for (_, message) in mine {
                    fix.tell_closed(&thread, turn, &message)?;
                }
            }
            Self::extend(&mut self.ceilings.turns, next - 1)?;
        }
        Ok(())
    }

    /// 更新番号を、前に使ったものより大きくする。画面が前の番号で変えようとしたら、合わなくなる
    fn revisions(&mut self, conn: &Connection) -> Result<u64, StoreError> {
        const TABLES: [&str; 4] = ["threads", "workspaces", "profiles", "messages"];
        let last = |db: &str| -> Result<u64, StoreError> {
            let mut last = if db == "main" {
                position(conn)?
            } else {
                let sql =
                    "SELECT ifnull(max(seq), 0) FROM now.sqlite_sequence WHERE name = 'changes'";
                conn.query_row(sql, [], |row| row.get::<_, i64>(0))? as u64
            };
            for table in TABLES {
                let sql = format!("SELECT ifnull(max(rev), 0) FROM {db}.{table}");
                last = last.max(conn.query_row(&sql, [], |row| row.get::<_, i64>(0))? as u64);
            }
            Ok(last)
        };
        let in_backup = last("main")?;
        let before = self.readable.then(|| last("now")).transpose()?;
        let (next, _) = self.next(in_backup, before, |all| all.numbers, |all| &mut all.numbers)?;
        for table in TABLES {
            conn.execute(&format!("UPDATE main.{table} SET rev = ?1"), [next as i64])?;
        }
        let sql = "UPDATE main.sqlite_sequence SET seq = ?1 WHERE name = 'changes'";
        if conn.execute(sql, [next as i64])? == 0 {
            let sql = "INSERT INTO main.sqlite_sequence (name, seq) VALUES ('changes', ?1)";
            conn.execute(sql, [next as i64])?;
        }
        Self::extend(&mut self.ceilings.numbers, next)?;
        Ok(next)
    }
}

/// 一度に書き戻すページの数。試験では、途中で止められるように少なくする
const STEP: i32 = if cfg!(test) { 16 } else { 4096 };

/// 今のDBへ、一つのトランザクションで書き戻す（6a）
fn write_back(root: &DataRoot, plain: &Plain) -> Result<(), StoreError> {
    let from = connect_to_read(&plain.0)?;
    let mut to = connect(&root.db(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    prepare_to_write(&to)?;
    let copying = Copying::new(&from, &mut to)?;
    loop {
        let step = copying.step(STEP)?;
        #[cfg(test)]
        crate::stop::at("restore:copying");
        match step {
            StepResult::Done => break,
            StepResult::More => {}
            _ => return Err(StoreError::Busy),
        }
    }
    drop(copying);
    // 大きくなった書き込みの記録を、本体へ移して空にする。できなくても、中身は正しい
    let _ = to.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    Ok(())
}

/// 壊れたファイルを移し、写しを置く（6b）。本体が先。先にWALを移して落ちると、確定した変更の欠けたDBが、
/// 正しく見えてしまう
fn replace(root: &DataRoot, plain: &Plain, id: Ulid) -> Result<Previous, StoreError> {
    let db = root.db();
    let folder = broken_folder(root, id);
    let mut previous = Previous::None;
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let from = beside(&db, suffix);
        if !from.try_exists()? {
            continue;
        }
        fs::create_dir_all(&folder)?;
        let to = folder.join(from.file_name().expect("DBの名前"));
        fs::rename(&from, to).map_err(|error| {
            // 何も移していなければ、空のフォルダを残さない
            let _ = fs::remove_dir(&folder);
            if acz_os_platform::is_in_use(&error) {
                StoreError::InUse
            } else {
                StoreError::Io(error)
            }
        })?;
        acz_os_platform::sync_dir(&folder)?;
        acz_os_platform::sync_dir(&root.sky())?;
        previous = Previous::Broken(id.to_string());
        #[cfg(test)]
        crate::stop::at("restore:moved");
    }
    #[cfg(test)]
    crate::stop::at("restore:cleared");
    fs::rename(&plain.0, &db)?;
    acz_os_platform::sync_dir(&root.sky())?;
    Ok(previous)
}
