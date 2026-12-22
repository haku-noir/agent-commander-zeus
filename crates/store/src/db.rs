//! DBを開く二つの口と、接続の決まり（docs/DETAIL.md 11章の鍵、3章）。

use std::path::Path;
use std::time::Duration;

use acz_os_platform::{FileLock, PlatformError};
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use crate::config::DataRoot;
use crate::id::{Ids, Source, Ulid};
use crate::results::Results;
use crate::{IdError, StoreError};

/// DBの形。並びの番号（1から）が、DBに残す形の版になる。配った形は書き換えず、後ろに足す
pub(crate) const FORMS: &[&str] = &[concat!(
    include_str!("form1/1-base.sql"),
    include_str!("form1/2-places.sql"),
    include_str!("form1/3-talk.sql"),
    include_str!("form1/4-given.sql"),
    include_str!("form1/5-permits.sql"),
    include_str!("form1/6-outside.sql"),
    include_str!("form1/7-records.sql"),
)];
/// ACZのDBであることを示す印（`ACZ1`）
const APPLICATION: i64 = 0x4143_5A31;
/// SQLiteの鍵を待つ上限。書き手は一つなので、待つのは控えや後始末と重なったときだけ
const SQLITE_WAIT: Duration = Duration::from_secs(5);
/// 3.51.3。前の版には、複数の接続が同時に書くとDBが壊れることがある
const OLDEST_SQLITE: i32 = 3_051_003;

/// 書く口。`sky/lock` を持ち、捨てると放す
pub struct Writer {
    // 並びの順に捨てられる。接続を閉じてから、鍵を放す
    pub(crate) conn: Connection,
    ids: Ids,
    pub(crate) results: Results,
    _lock: FileLock,
}

/// 読むだけの口。鍵を取らず、書いている間も読める
pub struct Reader {
    pub(crate) conn: Connection,
    pub(crate) results: Results,
}

/// 一つのトランザクション。確定しなければ、何も残らない
pub struct WriteTx<'w> {
    tx: Transaction<'w>,
    ids: &'w mut Ids,
    pub(crate) results: &'w Results,
}

impl Writer {
    /// 新しいデータを作る。既にあれば断る。開く口と分けるのは、場所の書き間違いで、
    /// 空のデータから始めないため
    pub fn create(
        root: &DataRoot,
        source: impl Source + Send + 'static,
    ) -> Result<Self, StoreError> {
        std::fs::create_dir_all(root.sky())?;
        let lock = lock(root)?;
        match examine(&root.db()) {
            // 作る途中で止まったものは、続きから作る
            Err(StoreError::Missing) => {}
            Ok(_) | Err(StoreError::TooNew { .. }) => return Err(StoreError::AlreadyExists),
            Err(error) => return Err(error),
        }
        Self::start(root, lock, OpenFlags::SQLITE_OPEN_CREATE, source)
    }

    /// 今あるデータを開く。鍵を取れなければ、待たずに `Busy`
    pub fn open(root: &DataRoot, source: impl Source + Send + 'static) -> Result<Self, StoreError> {
        // フォルダがなければ、鍵のファイルも作らない
        if !root.sky().try_exists()? {
            return Err(StoreError::Missing);
        }
        let lock = lock(root)?;
        examine(&root.db())?;
        Self::start(root, lock, OpenFlags::empty(), source)
    }

    fn start(
        root: &DataRoot,
        lock: FileLock,
        create: OpenFlags,
        source: impl Source + Send + 'static,
    ) -> Result<Self, StoreError> {
        let mut conn = connect(&root.db(), OpenFlags::SQLITE_OPEN_READ_WRITE | create)?;
        prepare_to_write(&conn)?;
        let mut ids = Ids::new(source);
        bring_up(&mut conn, FORMS, &mut ids, back_up)?;
        // 外部キーを切った別の道具が開けたままにしていても、ここで閉める
        conn.execute("DELETE FROM erase_gate", [])?;
        let results = Results::new(root);
        results.clear_unfinished()?;
        Ok(Self {
            conn,
            ids,
            results,
            _lock: lock,
        })
    }

    /// 書く権利を取ってから、読んで変える。先に読むと、読んだ後に変わったものへ書き得る
    pub(crate) fn begin(&mut self) -> Result<WriteTx<'_>, StoreError> {
        Ok(WriteTx {
            tx: immediate(&mut self.conn)?,
            ids: &mut self.ids,
            results: &self.results,
        })
    }

    /// 関係する変更を、一度に保存する。`change` が断れば、何も残さない。
    /// 送り直され得る操作には `apply` を使う
    pub fn change<T, E: From<StoreError>>(
        &mut self,
        change: impl FnOnce(&mut WriteTx<'_>) -> Result<T, E>,
    ) -> Result<T, E> {
        let mut tx = self.begin()?;
        let done = change(&mut tx)?;
        #[cfg(test)]
        crate::stop::at("change:done");
        tx.commit()?;
        Ok(done)
    }

    /// DBの世代
    pub fn generation(&self) -> Result<Ulid, StoreError> {
        generation(&self.conn)
    }
}

impl Reader {
    pub fn open(root: &DataRoot) -> Result<Self, StoreError> {
        let form = examine(&root.db())?;
        if (form as usize) < FORMS.len() {
            return Err(StoreError::OldForm);
        }
        let conn = connect(&root.db(), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        let results = Results::new(root);
        Ok(Self { conn, results })
    }

    /// DBの世代
    pub fn generation(&self) -> Result<Ulid, StoreError> {
        generation(&self.conn)
    }
}

impl WriteTx<'_> {
    /// 新しいID。前に作ったものより大きい
    pub fn new_id(&mut self) -> Result<Ulid, IdError> {
        self.ids.next()
    }

    /// 今の時刻
    pub fn now(&mut self) -> String {
        self.ids.now()
    }

    pub(crate) fn conn(&self) -> &Connection {
        &self.tx
    }

    pub(crate) fn commit(self) -> Result<(), StoreError> {
        Ok(self.tx.commit()?)
    }
}

fn immediate(conn: &mut Connection) -> Result<Transaction<'_>, StoreError> {
    Ok(conn.transaction_with_behavior(TransactionBehavior::Immediate)?)
}

fn lock(root: &DataRoot) -> Result<FileLock, StoreError> {
    FileLock::try_acquire(&root.lock()).map_err(|error| match error {
        PlatformError::LockHeld => StoreError::Busy,
        PlatformError::Io(error) => StoreError::Io(error),
        other => StoreError::Io(std::io::Error::other(other)),
    })
}

fn connect(db: &Path, flags: OpenFlags) -> Result<Connection, StoreError> {
    check_sqlite(rusqlite::version_number(), rusqlite::version())?;
    let conn = Connection::open_with_flags(db, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(SQLITE_WAIT)?;
    Ok(conn)
}

pub(crate) fn check_sqlite(number: i32, name: &str) -> Result<(), StoreError> {
    if number < OLDEST_SQLITE {
        return Err(StoreError::OldSqlite(name.to_owned()));
    }
    Ok(())
}

fn prepare_to_write(conn: &Connection) -> Result<(), StoreError> {
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if mode != "wal" {
        return Err(StoreError::NoWal);
    }
    #[cfg(test)]
    crate::stop::at("create:wal");
    // FULLは、確定のたびにディスクまで届ける。電源が落ちても、返事をした操作は残る
    conn.execute_batch("PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON;")?;
    Ok(())
}

/// DBの形の版を、読むだけの接続で調べる。扱えないDBを、開いただけで変えないため
fn examine(db: &Path) -> Result<u32, StoreError> {
    if !db.try_exists()? {
        return Err(StoreError::Missing);
    }
    let conn = connect(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (application, form, objects): (i64, u32, i64) = conn.query_row(
        "SELECT (SELECT application_id FROM pragma_application_id),
                (SELECT user_version FROM pragma_user_version),
                (SELECT count(*) FROM sqlite_schema)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    )?;
    let known = FORMS.len() as u32;
    match (application, form) {
        // 作り始めて、中身を確定する前に止まったもの
        (0, 0) if objects == 0 => Err(StoreError::Missing),
        (APPLICATION, 1..) if form > known => Err(StoreError::TooNew { found: form, known }),
        (APPLICATION, 1..) => Ok(form),
        _ => Err(StoreError::NotAcz),
    }
}

/// 足りない形を、一つのトランザクションで順に足す。今あるDBなら、先に `back_up` を呼び、
/// 控えを作れなければ何も変えない
pub(crate) fn bring_up(
    conn: &mut Connection,
    forms: &[&str],
    ids: &mut Ids,
    back_up: impl FnOnce(&Connection) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let from: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let from = from as usize;
    if from >= forms.len() {
        return Ok(());
    }
    if from > 0 {
        back_up(conn)?;
    }
    let tx = immediate(conn)?;
    for form in &forms[from..] {
        tx.execute_batch(form)?;
    }
    if from == 0 {
        let insert = "INSERT INTO meta (id, generation) VALUES (1, ?1)";
        tx.execute(insert, [ids.next()?.to_string()])?;
    }
    tx.pragma_update(None, "application_id", APPLICATION)?;
    tx.pragma_update(None, "user_version", forms.len() as i64)?;
    #[cfg(test)]
    crate::stop::at("create:built");
    tx.commit()?;
    #[cfg(test)]
    crate::stop::at("create:committed");
    Ok(())
}

/// DBの形を変える前の控え。控えを作る部品ができるまでは断る。控えなしで形を変えないため。
/// 今は形が一つなので、呼ばれない
fn back_up(_: &Connection) -> Result<(), StoreError> {
    Err(StoreError::OldForm)
}

fn generation(conn: &Connection) -> Result<Ulid, StoreError> {
    let text: String = conn.query_row("SELECT generation FROM meta", [], |row| row.get(0))?;
    Ok(text.parse()?)
}
