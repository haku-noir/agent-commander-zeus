//! DBと操作IDの試験。データはすべて一時フォルダに置く。
//!
//! `ACZ-` の番号は、docs/DETAIL.md 14章の決まり。

use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::str::FromStr;

use acz_fake_provider::harness::Folder;
use rusqlite::Connection;
use serde_json::{Value, json};

use crate::db::{FORMS, bring_up, check_sqlite};
use crate::id::{Ids, rfc3339};
use crate::stop::{REACHED, STOP_AT};
use crate::{
    Applied, DataRoot, IdError, Item, Operation, Reader, RestoreDone, RestoreFrom, Restored,
    Restoring, Source, StoreError, SystemSource, Ulid, WriteTx, Writer,
};

mod ahead;
mod asked;
mod backup;
mod broken;
mod earlier;
mod elsewhere;
mod export;
mod keep;
mod ledger;
mod redact;
mod resend;
mod restore;
mod results;
mod retold;
mod told;
mod turns;
mod warded;

const OP: &str = "01JZZZZZZZ0000000000000001";
const THREAD: &str = "acz:thread/01JZZZZZZZ000000000000000A";

/// 決めた時刻と乱数を順に返す。尽きたら、最後の時刻を返し続ける
struct Fixed(VecDeque<u64>, u8);

impl Source for Fixed {
    fn now_ms(&mut self) -> u64 {
        if self.0.len() > 1 {
            self.0.pop_front().unwrap()
        } else {
            self.0[0]
        }
    }

    fn random(&mut self) -> Result<[u8; 10], IdError> {
        Ok([self.1; 10])
    }
}

fn fixed() -> Fixed {
    Fixed([1_900_000_000_000].into(), 7)
}

struct Place {
    root: DataRoot,
    /// 開いたまま残した接続があれば、消せずに試験が落ちる
    _dir: Folder,
}

fn empty() -> Place {
    let dir = Folder::new();
    let root = DataRoot::new(dir.path().join("cosmos")).unwrap();
    Place { root, _dir: dir }
}

/// 作り終えたデータ。変更の代わりに書く表 `sample` を足してある
fn made() -> Place {
    let place = empty();
    drop(Writer::create(&place.root, SystemSource).unwrap());
    place.raw("CREATE TABLE sample (op TEXT NOT NULL, part INTEGER NOT NULL) STRICT");
    place
}

impl Place {
    /// 部品を通さない接続。鍵も取らない
    fn direct(&self) -> Connection {
        let conn = Connection::open(self.root.db()).unwrap();
        conn.busy_timeout(std::time::Duration::ZERO).unwrap();
        conn
    }

    fn raw(&self, sql: &str) {
        self.direct().execute_batch(sql).unwrap();
    }

    fn count(&self, table: &str) -> i64 {
        let sql = format!("SELECT count(*) FROM {table}");
        self.direct().query_row(&sql, [], |row| row.get(0)).unwrap()
    }

    fn open(&self) -> Result<Writer, StoreError> {
        Writer::open(&self.root, SystemSource)
    }
}

/// 新しい操作IDで、控えから戻す
fn restore(
    root: &DataRoot,
    source: impl Source + Send + 'static,
    from: &RestoreFrom,
    by: Option<&str>,
    accept_loss: bool,
) -> Result<Restored, StoreError> {
    let wish = Restoring {
        op: Ids::new(SystemSource).next().unwrap(),
        from,
        by,
        accept_loss,
    };
    match crate::restore(root, source, &wish)? {
        RestoreDone::First(done) => Ok(*done),
        RestoreDone::Again(before) => panic!("{before:?}"),
    }
}

fn code<T>(result: Result<T, StoreError>) -> &'static str {
    result.err().expect("断られるはず").code()
}

fn operation(input: &Value) -> Operation<'_> {
    Operation {
        id: OP.parse().unwrap(),
        name: "send",
        caller: THREAD,
        input,
    }
}

fn item(created: bool) -> Vec<Item> {
    vec![Item {
        reference: "acz:message/01JZZZZZZZ000000000000000B".into(),
        state: Some("open".into()),
        version: None,
        rev: Some(1),
        created,
    }]
}

/// 二つの行を書く変更。片方だけが残れば、途中までの保存だと分かる
fn two_rows(tx: &mut WriteTx<'_>, op: &str) -> Result<Vec<Item>, StoreError> {
    for part in 0..2 {
        let insert = "INSERT INTO sample (op, part) VALUES (?1, ?2)";
        tx.conn().execute(insert, (op, part))?;
    }
    Ok(item(true))
}

fn send(writer: &mut Writer, input: &Value) -> Result<Applied, StoreError> {
    writer.apply(&operation(input), |tx| two_rows(tx, OP))
}

// ---- IDと時刻 ----

#[test]
fn ids_are_upper_case_ulids_and_read_back() {
    let mut ids = Ids::new(Fixed([1_469_918_176_385].into(), 0));
    let id = ids.next().unwrap();
    assert_eq!(id.to_string(), "01ARYZ6S410000000000000000");
    assert_eq!(Ulid::from_str(&id.to_string()).unwrap(), id);
    let largest = "7ZZZZZZZZZZZZZZZZZZZZZZZZZ";
    assert_eq!(Ulid::from_str(largest).unwrap().to_string(), largest);
    for bad in [
        "",
        "01aryz6s410000000000000000",
        "01ARYZ6S41000000000000000",
        "01ARYZ6S4100000000000000000",
        "81ARYZ6S410000000000000000",
        "01ARYZ6S41000000000000000U",
        "01ARYZ6S4100000000000000é",
    ] {
        assert!(Ulid::from_str(bad).is_err(), "{bad}");
    }
}

#[test]
fn ids_increase_within_a_millisecond_and_when_the_clock_goes_back() {
    let mut ids = Ids::new(Fixed([5, 5, 5, 3, 6, 6].into(), 0xFF));
    let made: Vec<String> = (0..6).map(|_| ids.next().unwrap().to_string()).collect();
    assert!(made.is_sorted_by(|a, b| a < b), "{made:?}");
}

/// 起動し直した後に時計が戻っていても、前に作ったIDより大きい
#[test]
fn ids_go_on_after_a_restart() {
    let place = made();
    let insert = "INSERT INTO usage_records (id, thread_id, turn, provider, at)
                  VALUES (?1, 'x', 1, 'x', 'x')";
    let mut before = None;
    for ms in [1_900_000_000_000, 1_899_999_999_000, 1_800_000_000_000] {
        let mut writer = Writer::open(&place.root, Fixed([ms].into(), 7)).unwrap();
        let id = writer
            .change(|tx| Ok::<_, StoreError>(tx.new_id()?))
            .unwrap();
        assert!(before < Some(id), "{before:?} {id}");
        before = Some(id);
        drop(writer);
        let conn = place.direct();
        conn.pragma_update(None, "foreign_keys", false).unwrap();
        conn.execute(insert, [id.to_string()]).unwrap();
    }
}

/// IDの列を持つ表を足したら、開くときに見る一覧にも足す
#[test]
fn every_table_with_ids_is_looked_at() {
    let place = made();
    let sql = "SELECT s.name FROM sqlite_schema AS s, pragma_table_info(s.name) AS c
               WHERE s.type = 'table' AND c.name = 'id' AND c.type = 'TEXT'
               AND s.name <> 'repositories' ORDER BY s.name";
    let conn = place.direct();
    let mut found = conn.prepare(sql).unwrap();
    let found = found.query_map([], |row| row.get(0)).unwrap();
    let found: Vec<String> = found.map(Result::unwrap).collect();
    let mut listed = crate::db::ID_TABLES.to_vec();
    listed.sort_unstable();
    assert_eq!(found, listed);
}

#[test]
fn times_are_written_in_utc() {
    for (ms, text) in [
        (0, "1970-01-01T00:00:00.000Z"),
        (951_782_400_000, "2000-02-29T00:00:00.000Z"),
        (1_709_251_199_999, "2024-02-29T23:59:59.999Z"),
        (1_709_251_200_000, "2024-03-01T00:00:00.000Z"),
        (1_735_689_599_001, "2024-12-31T23:59:59.001Z"),
        (4_107_542_400_000, "2100-03-01T00:00:00.000Z"),
    ] {
        assert_eq!(rfc3339(ms), text);
    }
}

// ---- 鍵と、開く口 ----

/// ACZ-55
#[test]
fn only_one_writer_can_hold_the_data_and_reading_needs_no_lock() {
    let place = made();
    let writer = place.open().unwrap();
    assert_eq!(code(place.open()), "busy");
    assert_eq!(code(Writer::create(&place.root, SystemSource)), "busy");
    let reader = Reader::open(&place.root).unwrap();
    assert_eq!(reader.generation().unwrap(), writer.generation().unwrap());
    drop(writer);
    place.open().unwrap();
}

#[test]
fn opening_a_place_without_data_makes_nothing() {
    let place = empty();
    assert_eq!(code(place.open()), "unavailable");
    assert_eq!(code(Reader::open(&place.root)), "unavailable");
    assert!(!place.root.path().exists());
}

#[test]
fn creating_twice_is_refused_and_keeps_the_data() {
    let place = made();
    let before = place.open().unwrap().generation().unwrap();
    assert_eq!(code(Writer::create(&place.root, SystemSource)), "blocked");
    assert_eq!(place.open().unwrap().generation().unwrap(), before);
}

#[test]
fn a_newer_form_is_refused_without_a_change() {
    let place = made();
    place.raw("PRAGMA user_version = 99");
    let before = fs::read(place.root.db()).unwrap();
    let newer = |error| {
        matches!(
            error,
            StoreError::TooNew {
                found: 99,
                known: 1
            }
        )
    };
    assert!(newer(place.open().err().unwrap()));
    assert!(newer(Reader::open(&place.root).err().unwrap()));
    assert_eq!(code(Writer::create(&place.root, SystemSource)), "blocked");
    assert_eq!(fs::read(place.root.db()).unwrap(), before);
    let wal = place.root.sky().join("acz.sqlite3-wal");
    assert!(fs::metadata(wal).map_or(true, |found| found.len() == 0));
}

#[test]
fn a_file_of_another_kind_is_refused_without_a_change() {
    let other = empty();
    fs::create_dir_all(other.root.sky()).unwrap();
    other.raw("CREATE TABLE theirs (x)");
    let text = empty();
    fs::create_dir_all(text.root.sky()).unwrap();
    fs::write(text.root.db(), "これはDBではない。".repeat(100)).unwrap();
    for place in [other, text] {
        let before = fs::read(place.root.db()).unwrap();
        assert_eq!(code(place.open()), "unsupported");
        assert_eq!(code(Reader::open(&place.root)), "unsupported");
        assert_eq!(
            code(Writer::create(&place.root, SystemSource)),
            "unsupported"
        );
        assert_eq!(fs::read(place.root.db()).unwrap(), before);
    }
}

#[test]
fn connections_follow_the_rules() {
    let place = made();
    let mut writer = place.open().unwrap();
    let tx = writer.begin().unwrap();
    let read = |name: &str| -> String {
        let sql = format!("SELECT CAST({name} AS TEXT) FROM pragma_{name}");
        tx.conn().query_row(&sql, [], |row| row.get(0)).unwrap()
    };
    assert_eq!(read("journal_mode"), "wal");
    assert_eq!(read("synchronous"), "2");
    assert_eq!(read("foreign_keys"), "1");
    let wait: i64 = tx
        .conn()
        .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
        .unwrap();
    assert_eq!(wait, 5000);
    // 大きな並べ替えで、OSの一時フォルダに中身を書き出さない
    let reader = crate::db::connect_to_read(&place.root.db()).unwrap();
    for conn in [tx.conn(), &reader] {
        let temp: i64 = conn
            .query_row("PRAGMA temp_store", [], |row| row.get(0))
            .unwrap();
        assert_eq!(temp, 2);
    }
    assert_eq!(code(check_sqlite(3_051_002, "3.51.2")), "unsupported");
    check_sqlite(3_051_003, "3.51.3").unwrap();
}

#[test]
fn the_right_to_write_is_taken_before_reading() {
    let place = made();
    let mut writer = place.open().unwrap();
    let tx = writer.begin().unwrap();
    // まだ何も書いていなくても、ほかの接続は書き始められない
    let other = place.direct().execute_batch("BEGIN IMMEDIATE").unwrap_err();
    assert_eq!(StoreError::from(other).code(), "busy");
    drop(tx);
    place.direct().execute_batch("BEGIN IMMEDIATE").unwrap();
}

/// ACZ-9：外部キーを切った別の道具が、消去の口を開けたままにしても、開くと閉まる
#[test]
fn an_erase_gate_left_open_is_closed() {
    let place = made();
    place.raw("PRAGMA foreign_keys = OFF; INSERT INTO erase_gate DEFAULT VALUES");
    assert_eq!(place.count("erase_gate"), 1);
    place.open().unwrap();
    assert_eq!(place.count("erase_gate"), 0);
}

// ---- DBの形を変える ----

const SECOND: &str = "CREATE TABLE added (x INTEGER) STRICT; INSERT INTO added VALUES (1);";

fn version(conn: &Connection) -> i64 {
    conn.pragma_query_value(None, "user_version", |row| row.get(0))
        .unwrap()
}

#[test]
fn a_backup_is_made_before_the_form_changes() {
    let place = made();
    let (mut conn, mut ids) = (place.direct(), Ids::new(fixed()));
    let forms = [FORMS[0], SECOND];

    // 控えを作れなければ、形を変えない
    let refused = bring_up(&mut conn, &forms, &mut ids, |_, _| Err(StoreError::Busy));
    assert_eq!(code(refused), "busy");
    assert_eq!(version(&conn), 1);

    // 控えを作るときは、まだ前の形
    let mut seen = None;
    bring_up(&mut conn, &forms, &mut ids, |conn, _| {
        seen = Some(version(conn));
        Ok(())
    })
    .unwrap();
    assert_eq!((seen, version(&conn)), (Some(1), 2));
    assert_eq!(place.count("added"), 1);

    // もう足りているなら、何もしない
    bring_up(&mut conn, &forms, &mut ids, |_, _| panic!("控えは要らない")).unwrap();
    assert_eq!(place.count("added"), 1);
}

#[test]
fn a_form_that_fails_leaves_the_former_one() {
    let place = made();
    let mut conn = place.direct();
    let forms = [FORMS[0], SECOND, "CREATE TABLE meta (x INTEGER)"];
    let failed = bring_up(&mut conn, &forms, &mut Ids::new(fixed()), |_, _| Ok(()));
    assert_eq!(code(failed), "internal");
    assert_eq!(version(&conn), 1);
    let added = "SELECT count(*) FROM sqlite_schema WHERE name = 'added'";
    let found: i64 = conn.query_row(added, [], |row| row.get(0)).unwrap();
    assert_eq!(found, 0);
}

// ---- 操作ID ----

/// ACZ-56
#[test]
fn the_same_operation_returns_the_first_result_without_a_change() {
    let place = made();
    let mut writer = place.open().unwrap();
    let input = json!({"to": "B", "text": "写真の日付を読む"});
    assert_eq!(
        send(&mut writer, &input).unwrap(),
        Applied::First(item(true))
    );
    drop(writer);

    // 起動し直した後も同じ。内容の項目の順番は問わない
    let mut writer = place.open().unwrap();
    let input = json!({"text": "写真の日付を読む", "to": "B"});
    let again = writer.apply(&operation(&input), |_| -> Result<_, StoreError> {
        panic!("もう一度は行わない")
    });
    assert_eq!(again.unwrap(), Applied::Again(item(true)));
    assert_eq!((place.count("sample"), place.count("requests")), (2, 1));
}

/// ACZ-56
#[test]
fn a_different_content_under_the_same_id_is_refused() {
    let place = made();
    let mut writer = place.open().unwrap();
    let input = json!({"to": "B"});
    send(&mut writer, &input).unwrap();
    let other = json!({"to": "C"});
    let different = [
        operation(&other),
        Operation {
            name: "reply",
            ..operation(&input)
        },
        Operation {
            caller: "acz:thread/01JZZZZZZZ000000000000000Z",
            ..operation(&input)
        },
    ];
    for operation in &different {
        let result = writer.apply(operation, |tx| two_rows(tx, OP));
        assert_eq!(code(result), "op_mismatch");
    }
    assert_eq!((place.count("sample"), place.count("requests")), (2, 1));
}

/// ACZ-46、ACZ-56：秘密を消して照合値がなくなっても、もう一度は行わず、最初の結果を返す
#[test]
fn an_operation_without_its_digest_is_still_done_once() {
    let place = made();
    let mut writer = place.open().unwrap();
    send(&mut writer, &json!({"text": "秘密"})).unwrap();
    let erase = "BEGIN; INSERT INTO erase_gate DEFAULT VALUES; UPDATE requests SET digest = NULL;
                 DELETE FROM erase_gate; COMMIT";
    place.raw(erase);
    let again = send(&mut writer, &json!({"text": "別の内容"})).unwrap();
    assert_eq!(again, Applied::Again(item(true)));
    assert_eq!((place.count("sample"), place.count("requests")), (2, 1));
}

/// ACZ-56
#[test]
fn a_refused_operation_leaves_nothing_and_can_be_sent_again() {
    let place = made();
    let mut writer = place.open().unwrap();
    let input = json!({});
    let refused = writer.apply(&operation(&input), |tx| {
        two_rows(tx, OP)?;
        Err(StoreError::Busy)
    });
    assert_eq!(code(refused), "busy");
    assert_eq!((place.count("sample"), place.count("requests")), (0, 0));
    // 直せば、違う内容でも同じIDで送れる
    let fixed = json!({"fixed": true});
    assert!(matches!(send(&mut writer, &fixed), Ok(Applied::First(_))));
}

#[test]
fn ids_and_times_of_a_change_come_from_the_given_source() {
    let place = made();
    let mut writer = Writer::open(&place.root, fixed()).unwrap();
    let mut made = vec![];
    writer
        .apply(&operation(&json!({})), |tx| -> Result<_, StoreError> {
            made.extend([tx.new_id()?, tx.new_id()?]);
            Ok(vec![])
        })
        .unwrap();
    assert!(made[0] < made[1]);
    let at: String = place
        .direct()
        .query_row("SELECT at FROM requests", [], |row| row.get(0))
        .unwrap();
    assert_eq!(at, rfc3339(1_900_000_000_000));
}

/// ACZ-56
#[test]
fn recorded_operations_cannot_be_changed_by_plain_sql() {
    let place = made();
    send(&mut place.open().unwrap(), &json!({})).unwrap();
    let before = dump(&place);
    let row = |op: &str, digest: &str, result: &str| {
        format!("INTO requests VALUES ('{op}', 'send', {digest}, '{result}', 'now')")
    };
    let digest = "zeroblob(32)";
    let new = "01JZZZZZZZ0000000000000002";
    for sql in [
        "UPDATE requests SET result = '[]'".into(),
        "UPDATE OR REPLACE requests SET digest = zeroblob(32)".into(),
        "DELETE FROM requests".into(),
        format!("INSERT {}", row(OP, digest, "[]")),
        format!("INSERT OR REPLACE {}", row(OP, digest, "[]")),
        format!("INSERT {}", row("short", digest, "[]")),
        format!("INSERT {}", row(new, "zeroblob(31)", "[]")),
        format!("INSERT {}", row(new, "NULL", "[]")),
        format!("INSERT {}", row(new, digest, "not json")),
        format!("INSERT INTO meta VALUES (2, '{new}')"),
        "UPDATE meta SET generation = 'x'".into(),
    ] {
        assert!(place.direct().execute_batch(&sql).is_err(), "{sql}");
        assert_eq!(dump(&place), before, "{sql}");
    }
    // 形の正しい行は入る。上の行が、ほかの理由で断られていないことを示す
    place.raw(&format!("INSERT {}", row(new, digest, "[]")));
}

fn dump(place: &Place) -> Vec<String> {
    let conn = place.direct();
    let sql = "SELECT op_id || hex(digest) || result FROM requests
               UNION ALL SELECT id || generation FROM meta";
    let mut rows = conn.prepare(sql).unwrap();
    let all = rows.query_map([], |row| row.get(0)).unwrap();
    all.map(Result::unwrap).collect()
}

// ---- 別のプロセス ----

const ACT: &str = "ACZ_STORE_TEST_ACT";
const ROOT: &str = "ACZ_STORE_TEST_ROOT";

/// 子プロセスの中身。親が指示を渡したときだけ働く
#[test]
#[expect(clippy::disallowed_methods, reason = "親の試験からの指示")]
fn child() {
    let Ok(act) = std::env::var(ACT) else { return };
    let root = DataRoot::new(std::env::var(ROOT).unwrap().into()).unwrap();
    match act.as_str() {
        "create" => drop(Writer::create(&root, SystemSource).unwrap()),
        "send" => {
            let mut writer = Writer::open(&root, SystemSource).unwrap();
            send(&mut writer, &json!({})).unwrap();
        }
        "result" => {
            let mut writer = Writer::open(&root, SystemSource).unwrap();
            results::save(&mut writer, &results::long()).unwrap();
        }
        "mark" => {
            let mut writer = Writer::open(&root, SystemSource).unwrap();
            ledger::tighten_and_send(&mut writer).unwrap();
        }
        "marks" => ledger::keep_changing(&root),
        "backup" => {
            let mut writer = Writer::open(&root, SystemSource).unwrap();
            backup::take(&mut writer);
        }
        "restore-last" => {
            restore::last(&root).unwrap();
        }
        "restore" => {
            restore::again(&root, false).unwrap();
        }
        "redact" => redact::again(&root, false),
        "erase-talk" => turns::erase_b(&root),
        "export" => export::to_side(&root),
        "tidy" => {
            let writer = Writer::open(&root, SystemSource).unwrap();
            backup::tidy(&writer, "2040-01-01");
        }
        "results" => {
            let mut writer = Writer::open(&root, SystemSource).unwrap();
            let mut ids = Ids::new(SystemSource);
            loop {
                let text = format!("{}{}", ids.next().unwrap(), results::long());
                println!("\n{}", results::save(&mut writer, &text).unwrap());
            }
        }
        "message" => {
            let mut writer = Writer::open(&root, SystemSource).unwrap();
            turns::send_once(&mut writer).unwrap();
        }
        "restart" => {
            let mut writer = Writer::open(&root, SystemSource).unwrap();
            turns::restart(&mut writer);
        }
        "make-actor" => {
            turns::make_actor(&mut Writer::open(&root, SystemSource).unwrap());
        }
        "keep-actor" => {
            turns::keep_actor(&mut Writer::open(&root, SystemSource).unwrap());
        }
        "answer-actor" => {
            turns::answer_actor(&mut Writer::open(&root, SystemSource).unwrap());
        }
        "allow_push" => turns::allow_push(&mut Writer::open(&root, SystemSource).unwrap()),
        "end_push" => turns::end_push(&mut Writer::open(&root, SystemSource).unwrap()),
        // 開けたら持ち続け、開けなければ、断られた記号を出す
        "hold-new" => hold(Writer::create(&root, SystemSource)),
        "hold" => hold(Writer::open(&root, SystemSource)),
        "stream" => {
            let mut writer = Writer::open(&root, SystemSource).unwrap();
            let mut ids = Ids::new(SystemSource);
            loop {
                let (id, input) = (ids.next().unwrap(), json!({}));
                let operation = Operation {
                    id,
                    ..operation(&input)
                };
                writer
                    .apply(&operation, |tx| two_rows(tx, &id.to_string()))
                    .unwrap();
                println!("\n{id}");
            }
        }
        other => panic!("知らない指示: {other}"),
    }
}

fn hold(opened: Result<Writer, StoreError>) {
    match opened {
        Ok(_writer) => {
            println!("\n{REACHED}");
            loop {
                std::thread::park();
            }
        }
        Err(error) => println!("\n{}", error.code()),
    }
}

/// 動いている子プロセス。捨てると強制終了する
struct Running(Child, BufReader<ChildStdout>);

impl Running {
    fn start(place: &Place, act: &str, stop_at: &str) -> Self {
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "tests::child", "--nocapture"])
            .env(ACT, act)
            .env(ROOT, place.root.path())
            .env(STOP_AT, stop_at)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Self(child, out)
    }

    /// `wanted` に合う行まで読む。出さずに終われば、試験を落とす
    fn wait_for(&mut self, wanted: impl Fn(&str) -> bool) -> String {
        for line in self.1.by_ref().lines() {
            let line = line.unwrap();
            if wanted(&line) {
                return line;
            }
        }
        panic!("子プロセスが、合図を出さずに終わった");
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn stopped(place: &Place, act: &str, stop_at: &str) -> Running {
    let mut running = Running::start(place, act, stop_at);
    running.wait_for(|line| line == REACHED);
    running
}

/// ACZ-56。ACZ-11の土台でもある
#[test]
fn an_operation_cut_off_by_a_kill_is_saved_whole_or_not_at_all() {
    for (point, saved) in [
        ("apply:begun", false),
        ("apply:changed", false),
        ("apply:recorded", false),
        ("apply:committed", true),
    ] {
        let place = made();
        drop(stopped(&place, "send", point));

        // 読むだけの口は、落ちた直後でも開ける
        Reader::open(&place.root).unwrap().generation().unwrap();
        let mut writer = place.open().unwrap();
        let rows = (place.count("sample"), place.count("requests"));
        assert_eq!(rows, if saved { (2, 1) } else { (0, 0) }, "{point}");

        // 同じ操作IDで送り直すと、どこで落ちても一度だけになり、同じ結果が返る
        let resent = send(&mut writer, &json!({})).unwrap();
        let wanted = if saved {
            Applied::Again
        } else {
            Applied::First
        };
        assert_eq!(resent, wanted(item(true)), "{point}");
        let rows = (place.count("sample"), place.count("requests"));
        assert_eq!(rows, (2, 1), "{point}");
    }
}

#[test]
fn creation_cut_off_by_a_kill_can_be_started_again() {
    for (point, saved) in [
        ("create:wal", false),
        ("create:built", false),
        ("create:committed", false),
        ("create:closed", false),
        ("create:placed", true),
    ] {
        let place = empty();
        drop(stopped(&place, "create", point));
        if saved {
            assert_eq!(code(Writer::create(&place.root, SystemSource)), "blocked");
        } else {
            assert_eq!(code(place.open()), "unavailable", "{point}");
            assert_eq!(code(Reader::open(&place.root)), "unavailable", "{point}");
            Writer::create(&place.root, SystemSource).unwrap();
        }
        place.open().unwrap().generation().unwrap();
    }
}

/// ACZ-56
#[test]
fn every_answered_operation_survives_a_kill_at_any_moment() {
    let place = made();
    let mut answered = vec![];
    for round in 0..5 {
        let mut running = Running::start(&place, "stream", "");
        for _ in 0..=round * 3 {
            answered.push(running.wait_for(|line| line.parse::<Ulid>().is_ok()));
        }
        drop(running);
        place.open().unwrap();
        let conn = place.direct();
        for op in &answered {
            let sql = "SELECT count(*) FROM requests WHERE op_id = ?1";
            let found: i64 = conn.query_row(sql, [op], |row| row.get(0)).unwrap();
            assert_eq!(found, 1, "{op}");
        }
        // 返事の前に落ちたものも、全部残るか、何も残らないか
        let halves = "SELECT count(*) FROM (SELECT op FROM sample GROUP BY op HAVING count(*) <> 2
                      UNION ALL SELECT op FROM sample WHERE op NOT IN (SELECT op_id FROM requests)
                      UNION ALL SELECT op_id FROM requests WHERE op_id NOT IN (SELECT op FROM sample))";
        let found: i64 = conn.query_row(halves, [], |row| row.get(0)).unwrap();
        assert_eq!(found, 0);
    }
}

/// ACZ-55
#[test]
fn of_processes_opening_together_only_one_gets_the_data() {
    for (place, act) in [(made(), "hold"), (empty(), "hold-new")] {
        let mut all: Vec<Running> = (0..4).map(|_| Running::start(&place, act, "")).collect();
        let answers: Vec<String> = all
            .iter_mut()
            .map(|one| one.wait_for(|line| line == REACHED || line == "busy"))
            .collect();
        let got = answers.iter().filter(|line| *line == REACHED).count();
        assert_eq!(got, 1, "{act}: {answers:?}");
        // 持ち主が落ちると、OSが鍵を外す
        drop(all);
        place.open().unwrap();
    }
}

#[test]
fn reading_goes_on_while_another_process_writes() {
    let place = made();
    let reader = Reader::open(&place.root).unwrap();
    let before = reader.generation().unwrap();
    let running = stopped(&place, "send", "apply:recorded");
    // 前から開いていた口も、新しく開いた口も、待たずに、確定した内容だけを読む
    assert_eq!(reader.generation().unwrap(), before);
    let opened = Reader::open(&place.root).unwrap();
    assert_eq!(opened.generation().unwrap(), before);
    assert_eq!((place.count("sample"), place.count("requests")), (0, 0));
    assert_eq!(code(place.open()), "busy");
    drop(running);
}
