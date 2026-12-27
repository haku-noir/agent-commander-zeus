//! DBを開く二つの口と、接続の決まり（docs/DETAIL.md 11章の鍵、3章）。

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use acz_os_platform::{FileLock, PlatformError};
use rusqlite::config::DbConfig;
use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior, ffi};

use crate::config::DataRoot;
use crate::id::{Ids, Source, Ulid};
use crate::ledger::Ledger;
use crate::results::{ResultStore, Results};
use crate::turns::ValueFiles;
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

/// この版の、データの形の番号。形を変えるたびに1つ上がる
pub fn data_form() -> u32 {
    FORMS.len() as u32
}

/// この版の形
#[cfg(not(test))]
pub(crate) fn forms() -> &'static [&'static str] {
    FORMS
}

#[cfg(test)]
thread_local!(static OTHER_FORMS: std::cell::Cell<Option<&'static [&'static str]>> =
    const { std::cell::Cell::new(None) });

#[cfg(test)]
pub(crate) fn forms() -> &'static [&'static str] {
    OTHER_FORMS.get().unwrap_or(FORMS)
}

/// 試験のために、このスレッドの形を替える。前の版と、後の版の代わりにする
#[cfg(test)]
pub(crate) fn use_forms(forms: Option<&'static [&'static str]>) {
    OTHER_FORMS.set(forms);
}

/// ACZのDBであることを示す印（`ACZ1`）
pub(crate) const APPLICATION: i64 = 0x4143_5A31;
/// SQLiteの鍵を待つ上限。書き手は一つなので、待つのは控えや後始末と重なったときだけ
const SQLITE_WAIT: Duration = Duration::from_secs(5);
/// 使い回す文の数。あふれると、書くたびに、表のトリガーごと作り直す
const STATEMENTS: usize = 128;
/// 3.51.3。前の版には、複数の接続が同時に書くとDBが壊れることがある
const OLDEST_SQLITE: i32 = 3_051_003;

/// 書く口。`sky/lock` を持ち、捨てると放す
pub struct Writer {
    // 並びの順に捨てられる。接続を閉じてから、鍵を放す
    pub(crate) conn: Connection,
    pub(crate) ids: Ids,
    pub(crate) ledger: Ledger,
    // 鍵は、結果を置く口と一緒に持つ。口が残っている間は、ほかのプロセスが開けない
    pub(crate) results: ResultStore,
    pub(crate) value_files: ValueFiles,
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
    ledger: &'w mut Ledger,
    pub(crate) results: &'w Results,
    pub(crate) value_files: &'w ValueFiles,
}

impl Writer {
    /// 新しいデータを作る。既にあれば断る。開く口と分けるのは、場所の書き間違いで、
    /// 空のデータから始めないため。
    ///
    /// 別の名前で作り終えてから、名前を変える。本来の名前のDBは、いつも作り終えたものなので、
    /// 作りかけと、中身が失われたものを取り違えない
    pub fn create(
        root: &DataRoot,
        source: impl Source + Send + 'static,
    ) -> Result<Self, StoreError> {
        std::fs::create_dir_all(root.sky())?;
        let lock = lock(root)?;
        match examine(root) {
            Err(StoreError::Missing) => {}
            Ok(_) | Err(StoreError::TooNew { .. }) => return Err(StoreError::AlreadyExists),
            Err(error) => return Err(error),
        }
        let mut ids = Ids::new(source);
        build(&root.db(), &mut ids)?;
        acz_os_platform::sync_dir(&root.sky())?;
        #[cfg(test)]
        crate::stop::at("create:placed");
        Self::start(root, lock, ids)
    }

    /// 今あるデータを開く。鍵を取れなければ、待たずに `Busy`
    pub fn open(root: &DataRoot, source: impl Source + Send + 'static) -> Result<Self, StoreError> {
        // フォルダがなければ、鍵のファイルも作らない
        if !root.sky().try_exists()? {
            return Err(StoreError::Missing);
        }
        let lock = lock(root)?;
        crate::restore::clear_unfinished(root)?;
        examine(root)?;
        Self::start(root, lock, Ids::new(source))
    }

    fn start(root: &DataRoot, lock: FileLock, mut ids: Ids) -> Result<Self, StoreError> {
        let mut conn = connect(&root.db(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        prepare_to_write(&conn)?;
        let results = ResultStore::open(root, lock)?;
        crate::backup::clear_unfinished(root)?;
        crate::attachments::clear_uploading(root)?;
        bring_up(&mut conn, forms(), &mut ids, |_, ids| {
            crate::backup::before_form(&results, ids).map(|_| ())
        })?;
        // 外部キーを切った別の道具が開けたままにしていても、ここで閉める
        conn.execute("DELETE FROM erase_gate", [])?;
        conn.execute("DELETE FROM fork_gate", [])?;
        ids.start_after(newest_id(&conn)?);
        // 同じ番号の控えを上書きしない
        ids.start_after(crate::backup::newest(root)?);
        let kept = crate::backup::Files::new(root).records()?;
        let marks = results.marks_lock().clone();
        let ledger = Ledger::open(root, marks, &mut conn, &mut ids, &kept)?;
        crate::redact::finish_on_open(root, &conn)?;
        crate::once::settle(root, &conn)?;
        Ok(Self {
            conn,
            ids,
            ledger,
            results,
            value_files: ValueFiles::new(root),
        })
    }

    /// 書く権利を取ってから、読んで変える。先に読むと、読んだ後に変わったものへ書き得る
    pub(crate) fn begin(&mut self) -> Result<WriteTx<'_>, StoreError> {
        self.ledger.ready(&mut self.conn, &mut self.ids)?;
        Ok(WriteTx {
            tx: immediate(&mut self.conn)?,
            ids: &mut self.ids,
            ledger: &mut self.ledger,
            results: self.results.files(),
            value_files: &self.value_files,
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
        #[cfg(test)]
        crate::stop::at("change:committed");
        Ok(done)
    }

    /// 値の見直しの残りを、一回分だけ進める。まだ残っていれば真。鍵を放してから、もう一度呼ぶ
    pub fn follow_on(&mut self) -> Result<bool, StoreError> {
        if !crate::follow::is_left(&self.conn)? {
            return Ok(false);
        }
        self.begin()?.commit()?;
        crate::follow::is_left(&self.conn)
    }

    /// 大きなツールの結果を置く口。`Writer` とは別に持てるので、置く間も、ほかの会話を保存できる。
    /// この口が残っている間は、`Writer` を捨てても、鍵を放さない
    pub fn result_store(&self) -> ResultStore {
        self.results.clone()
    }

    /// DBの世代
    pub fn generation(&self) -> Result<Ulid, StoreError> {
        generation(&self.conn)
    }
}

impl Reader {
    pub fn open(root: &DataRoot) -> Result<Self, StoreError> {
        let form = examine(root).map_err(|error| match error {
            // 壊れたDBを移してから、写しを置くまでの間は、DBがない
            StoreError::Missing | StoreError::Damaged | StoreError::CannotRead(_)
                if crate::restore::is_going(root) =>
            {
                StoreError::Restoring
            }
            error => error,
        })?;
        if (form as usize) < forms().len() {
            return Err(StoreError::OldForm);
        }
        let conn = connect_to_read(&root.db())?;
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

    /// 値が厳しくなった分を、渡した先の終わりまで伝える。元を消す前に使う
    pub(crate) fn follow_all(&mut self) -> Result<(), StoreError> {
        crate::follow::settle(&self.tx, self.ids, true)
    }

    /// 変更を確定する、ただ一つの所。確定する前に、値が厳しくなった分を渡した先へ伝え、上限と印を `backup/` に書く
    pub(crate) fn commit(self) -> Result<(), StoreError> {
        crate::follow::settle(&self.tx, self.ids, false)?;
        self.ledger.before_commit(&self.tx, self.ids)?;
        self.tx.commit()?;
        self.ledger.committed();
        Ok(())
    }
}

fn immediate(conn: &mut Connection) -> Result<Transaction<'_>, StoreError> {
    Ok(conn.transaction_with_behavior(TransactionBehavior::Immediate)?)
}

pub(crate) fn lock(root: &DataRoot) -> Result<FileLock, StoreError> {
    FileLock::try_acquire(&root.lock()).map_err(|error| match error {
        PlatformError::LockHeld => StoreError::Busy,
        PlatformError::Io(error) => StoreError::Io(error),
        other => StoreError::Io(std::io::Error::other(other)),
    })
}

pub(crate) fn connect(db: &Path, flags: OpenFlags) -> Result<Connection, StoreError> {
    check_sqlite(rusqlite::version_number(), rusqlite::version())?;
    let conn = Connection::open_with_flags(db, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    conn.busy_timeout(SQLITE_WAIT)?;
    conn.set_prepared_statement_cache_capacity(STATEMENTS);
    // 大きな並べ替えや詰め直しで、OSの一時フォルダに、会話の中身を書き出させない
    conn.execute_batch("PRAGMA temp_store = MEMORY")?;
    Ok(conn)
}

/// 読むだけの接続。閉じるときも、WALを本体へ移さず、消さない
pub(crate) fn connect_to_read(db: &Path) -> Result<Connection, StoreError> {
    let conn = connect(db, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    Ok(conn)
}

/// `db` の隣の、SQLiteが使うファイル
pub(crate) fn beside(db: &Path, suffix: &str) -> PathBuf {
    let mut name = db.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

/// 新しいDBを、別の名前で作り終えてから `db` に置く。鍵を取り、`db` がないと確かめてから呼ぶ
fn build(db: &Path, ids: &mut Ids) -> Result<(), StoreError> {
    let unfinished = beside(db, ".new");
    // 前の回が途中で止まったもの。作り終えたと答えたことはないので、消してよい
    for suffix in ["", "-wal", "-shm", "-journal"] {
        match std::fs::remove_file(beside(&unfinished, suffix)) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error.into()),
            _ => {}
        }
    }
    let create = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_CREATE;
    let mut conn = connect(&unfinished, create)?;
    prepare_to_write(&conn)?;
    bring_up(&mut conn, forms(), ids, |_, _| Ok(()))?;
    // 名前を変えるのは本体だけなので、先にWALの中身をすべて移す
    let left: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
    if left != 0 {
        return Err(StoreError::Busy);
    }
    conn.close().map_err(|(_, error)| error)?;
    #[cfg(test)]
    crate::stop::at("create:closed");
    std::fs::rename(&unfinished, db)?;
    Ok(())
}

pub(crate) fn check_sqlite(number: i32, name: &str) -> Result<(), StoreError> {
    if number < OLDEST_SQLITE {
        return Err(StoreError::OldSqlite(name.to_owned()));
    }
    Ok(())
}

pub(crate) fn prepare_to_write(conn: &Connection) -> Result<(), StoreError> {
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if mode != "wal" {
        return Err(StoreError::NoWal);
    }
    #[cfg(test)]
    crate::stop::at("create:wal");
    // FULLは、確定のたびにディスクまで届ける。電源が落ちても、返事をした操作は残る
    // secure_deleteは、消した所を0で埋める。なければ、消した文字列が、空いた所に残る
    conn.execute_batch(
        "PRAGMA synchronous = FULL; PRAGMA foreign_keys = ON; PRAGMA secure_delete = ON;",
    )?;
    Ok(())
}

/// DBの形の版を、読むだけの接続で調べる。扱えないDBを、開いただけで変えないため。
///
/// 「まだない」と答えるのは、本体も、復旧用のファイルの中身も、DBの外に置いたものもないときだけ。
/// 本体が空だったり、表が見えなかったりすれば、中身が失われたおそれがあるので、作り直させない
pub(crate) fn examine(root: &DataRoot) -> Result<u32, StoreError> {
    let db = &root.db();
    // 開けないだけのものを、壊れたとは見なさない。SQLiteの誤りからは、見分けられない
    let remains = |path: &Path| match std::fs::File::open(path).and_then(|file| file.metadata()) {
        Ok(found) if found.is_file() => Ok(Some(found.len())),
        Ok(_) => Err(StoreError::CannotRead(ErrorKind::IsADirectory.into())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(StoreError::CannotRead(error)),
    };
    // 本体が空だと、SQLiteは開いただけで復旧用のファイルを消すことがあるので、先に見る
    match remains(db)? {
        Some(1..) => _ = remains(&beside(db, "-wal"))?,
        Some(0) => return Err(StoreError::Damaged),
        None => {
            for suffix in ["-wal", "-journal"] {
                if remains(&beside(db, suffix))?.is_some_and(|size| size > 0) {
                    return Err(StoreError::Damaged);
                }
            }
            for folder in ["results", "backup", "attachments"] {
                let left = match std::fs::read_dir(root.sky().join(folder)) {
                    Err(error) if error.kind() == ErrorKind::NotFound => false,
                    found => found?.next().is_some(),
                };
                if left {
                    return Err(StoreError::Damaged);
                }
            }
            return Err(StoreError::Missing);
        }
    }
    let conn = connect_to_read(db)?;
    let found = conn.query_row(
        "SELECT (SELECT application_id FROM pragma_application_id),
                (SELECT user_version FROM pragma_user_version),
                (SELECT count(*) FROM sqlite_schema)",
        [],
        |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
    );
    let (application, form, objects): (i64, u32, i64) = match found {
        // 巻き戻しの要るジャーナルが残っている。ACZはWALだけを使うので、ACZのものではない
        Err(rusqlite::Error::SqliteFailure(error, _))
            if error.extended_code.get() == ffi::SQLITE_READONLY_ROLLBACK =>
        {
            return Err(StoreError::NotAcz);
        }
        found => found?,
    };
    let known = forms().len() as u32;
    match (application, form) {
        (APPLICATION, 1..) if form > known => Err(StoreError::TooNew { found: form, known }),
        (APPLICATION, 1..) => Ok(form),
        (0, 0) if objects == 0 => Err(StoreError::Damaged),
        _ => Err(StoreError::NotAcz),
    }
}

/// 足りない形を、一つのトランザクションで順に足す。今あるDBなら、先に `back_up` を呼び、
/// 控えを作れなければ何も変えない
pub(crate) fn bring_up(
    conn: &mut Connection,
    forms: &[&str],
    ids: &mut Ids,
    back_up: impl FnOnce(&Connection, &mut Ids) -> Result<(), StoreError>,
) -> Result<(), StoreError> {
    let from: u32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let from = from as usize;
    if from >= forms.len() {
        return Ok(());
    }
    if from > 0 {
        back_up(conn, ids)?;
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

/// `WriteTx::new_id` で作るIDを持つ表
pub(crate) const ID_TABLES: &[&str] = &[
    "workspaces",
    "profiles",
    "threads",
    "sessions",
    "messages",
    "turn_inputs",
    "events",
    "given_texts",
    "clearances",
    "push_grants",
    "approvals",
    "scan_words",
    "awaited",
    "unsure_refs",
    "browsers",
    "usage_records",
    "notifications",
    "attachments",
];

/// これまでに作った、最も大きいID。時計が戻っていても、次のIDを、これより大きくするために使う
pub(crate) fn newest_id(conn: &Connection) -> Result<Option<Ulid>, StoreError> {
    let mut newest = Some(generation(conn)?);
    for table in ID_TABLES {
        let sql = format!("SELECT max(id) FROM {table}");
        let found: Option<String> = conn.query_row(&sql, [], |row| row.get(0))?;
        // ACZの作った形でないIDは、順番に関わらない
        newest = newest.max(found.and_then(|id| id.parse().ok()));
    }
    Ok(newest)
}

pub(crate) fn generation(conn: &Connection) -> Result<Ulid, StoreError> {
    let text: String = conn.query_row("SELECT generation FROM meta", [], |row| row.get(0))?;
    Ok(text.parse()?)
}
