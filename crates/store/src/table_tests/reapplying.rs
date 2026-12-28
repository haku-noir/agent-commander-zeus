//! 控えから戻すときの、消したことの当て直し（ACZ-44、ACZ-46）。すべての列に秘密を入れて見る。

use std::collections::BTreeSet;

use serde_json::Value;

use super::erasing::{ERASABLE, SECRET, filled, put_triggers_back, rows};
use super::{Db, fill};
use crate::SystemSource;
use crate::id::Ids;
use crate::marks::{ERASED, Mark};
use crate::reapply::{Fix, Fixed, erase_talk};

/// 消せる列の、すべてに秘密の入ったDB
fn full_of_secrets() -> Db {
    let db = filled();
    for (table, column, value) in ERASABLE {
        let sql = format!(
            "UPDATE {table} SET {column} = ?1 WHERE {}",
            rows(table, column)
        );
        db.0.execute(&fill(&sql), [value]).unwrap();
    }
    put_triggers_back(&db);
    db
}

/// `marks` だけから当て直す
fn reapply(db: &Db, marks: &[Mark]) -> Fixed {
    let mut ids = Ids::new(SystemSource);
    let tx = db.0.unchecked_transaction().unwrap();
    tx.execute("INSERT INTO erase_gate DEFAULT VALUES", [])
        .unwrap();
    let mut fix = Fix {
        copy: &tx,
        ids: &mut ids,
        at: &fill("@9"),
        now: false,
        seen: false,
        newest: None,
        unsure: false,
        direct: false,
        fixed: Fixed::default(),
        again: Default::default(),
        unfinished: Default::default(),
        notices: vec![],
    };
    fix.reapply(marks).unwrap();
    let fixed = fix.fixed;
    tx.execute("DELETE FROM erase_gate", []).unwrap();
    tx.commit().unwrap();
    fixed
}

/// 秘密の入った行を、印の形で指す
fn places(db: &Db, whole: bool) -> Vec<Mark> {
    let mut marks = vec![];
    for (table, keys, columns) in ERASED {
        for column in *columns {
            let list: Vec<_> = keys.iter().map(|key| format!("quote({key})")).collect();
            let list = if list.is_empty() {
                "NULL".into()
            } else {
                list.join(" || ',' || ")
            };
            let sql = format!("SELECT {list} FROM {table} WHERE {column} LIKE '%{SECRET}%'");
            let mut read = db.0.prepare(&sql).unwrap();
            let found = read
                .query_map([], |row| row.get::<_, Option<String>>(0))
                .unwrap();
            for row in found {
                let row = row.unwrap().map(|row| {
                    let sql = format!("SELECT json_array({row})");
                    let json: String = db.0.query_row(&sql, [], |row| row.get(0)).unwrap();
                    serde_json::from_str::<Vec<Value>>(&json).unwrap()
                });
                marks.push(Mark::Erased {
                    table: (*table).to_owned(),
                    row,
                    columns: if whole {
                        vec![]
                    } else {
                        vec![(*column).to_owned()]
                    },
                });
            }
        }
    }
    marks
}

fn left(db: &Db) -> Vec<String> {
    let all = db.dump().into_iter();
    all.filter(|row| row.contains(SECRET)).collect()
}

/// 列ごとの印でも、行ごとの印でも、戻した控えのどこにも残らない。制約も破らない
#[test]
fn every_marked_place_is_erased_from_the_backup() {
    for whole in [false, true] {
        let db = full_of_secrets();
        let marks = places(&db, whole);
        let tables: BTreeSet<_> = marks
            .iter()
            .map(|mark| match mark {
                Mark::Erased { table, .. } => table.clone(),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(
            tables.len(),
            ERASED.len() - 1,
            "照合値だけの requests のほかは、すべて"
        );
        let fixed = reapply(&db, &marks);
        assert_eq!(left(&db), Vec::<String>::new(), "行ごと: {whole}");
        assert!(!fixed.reapplied.is_empty());
        let broken: i64 =
            db.0.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(broken, 0);
        // もう一度当てても、変わらない
        let before = db.dump().len();
        reapply(&db, &marks);
        assert_eq!((left(&db).len(), db.dump().len()), (0, before));
    }
}

/// 照合値は、すべての操作から消す。ない行と、知らない表の印は、何もしない
#[test]
fn a_mark_without_its_row_does_nothing() {
    let db = full_of_secrets();
    let digest = Mark::Erased {
        table: "requests".into(),
        row: None,
        columns: vec!["digest".into()],
    };
    let nowhere = |table: &str| Mark::Erased {
        table: table.into(),
        row: Some(vec!["none".into()]),
        columns: vec![],
    };
    let ai = "{\"all\":\"deny\"}".parse().unwrap();
    let value = Mark::Value {
        table: "threads".into(),
        row: vec!["none".into()],
        ai,
    };
    let gone = Mark::Gone {
        thread: "none".into(),
    };
    let before = db.dump();
    assert!(
        reapply(&db, &[nowhere("events"), nowhere("later"), value, gone])
            .reapplied
            .is_empty()
    );
    assert_eq!(db.dump(), before);
    assert_eq!(reapply(&db, &[digest]).reapplied.len(), 1);
    let left: i64 =
        db.0.query_row(
            "SELECT count(*) FROM requests WHERE digest IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(left, 0);
}

/// 二つの印が別々のプロバイダを止めていたら、どちらにも送れない
#[test]
fn values_from_several_marks_are_combined() {
    let db = Db::new();
    let value = |ai: &str| Mark::Value {
        table: "threads".into(),
        row: vec![fill("#a").into()],
        ai: ai.parse().unwrap(),
    };
    let codex = r#"{"all":"allow","except":{"codex":"deny"}}"#;
    let agy = r#"{"all":"allow","except":{"agy":"deny"}}"#;
    reapply(&db, &[value(codex), value(agy)]);
    let read = || -> String {
        let sql = fill("SELECT ai FROM threads WHERE id = '#a'");
        db.0.query_row(&sql, [], |row| row.get(0)).unwrap()
    };
    let both = r#"{"all":"allow","except":{"agy":"deny","codex":"deny"}}"#;
    assert_eq!(read(), both);
    // 一括で止めると、そろって送れない
    reapply(&db, &[value(r#"{"all":"deny","except":{"agy":"allow"}}"#)]);
    assert_eq!(read(), r#"{"all":"deny"}"#);
}

/// ほかの会話も使っている文は、残す
#[test]
fn a_text_shared_with_another_talk_stays() {
    let db = Db::with_request();
    db.accept(
        "INSERT INTO given_texts VALUES ('#g1', randomblob(32), '共通', '@1'), ('#g2', randomblob(32), 'aだけ', '@1');
         INSERT INTO given_items (thread_id, turn, position, how, text_id)
             VALUES ('#a', 1, 1, 'given', '#g1'), ('#a', 1, 2, 'given', '#g2'), ('#b', 1, 1, 'given', '#g1')",
    );
    let thread = fill("#a");
    reapply(&db, &[Mark::Gone { thread }]);
    let sql = "SELECT group_concat(text) FROM given_texts";
    let left: String = db.0.query_row(sql, [], |row| row.get(0)).unwrap();
    assert_eq!(left, "共通");
}

/// 会話を消すと、その会話の行に、中身が残らない。相手の会話に残るもの（送った依頼）は、そのまま
#[test]
fn a_deleted_talk_leaves_only_numbers_and_times() {
    let db = full_of_secrets();
    db.accept("BEGIN; INSERT INTO erase_gate DEFAULT VALUES; UPDATE turn_inputs SET body = '秘密'; DELETE FROM erase_gate; COMMIT");
    let sql = "SELECT s.name FROM sqlite_schema AS s, pragma_table_xinfo(s.name) AS c
               WHERE s.type = 'table' AND c.name = 'thread_id' ORDER BY s.name";
    let mut tables = db.0.prepare(sql).unwrap();
    let tables: Vec<String> = tables
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    drop(db.0.execute_batch("BEGIN; INSERT INTO erase_gate DEFAULT VALUES"));
    for thread in ["a", "b", "c"] {
        erase_talk(&db.0, &fill(&format!("#{thread}")), &fill("@9")).unwrap();
    }
    db.0.execute_batch("DELETE FROM erase_gate; COMMIT")
        .unwrap();
    for table in tables {
        let sql = format!("SELECT * FROM {table} WHERE thread_id IS NOT NULL");
        let mut read = db.0.prepare(&sql).unwrap();
        let width = read.column_count();
        let mut found = read.query([]).unwrap();
        while let Some(row) = found.next().unwrap() {
            let cells: Vec<_> = (0..width).map(|at| row.get_ref_unwrap(at)).collect();
            assert!(
                !format!("{table} {cells:?}").contains(SECRET),
                "{table}: {cells:?}"
            );
        }
    }
    let titles: i64 =
        db.0.query_row(
            "SELECT count(*) FROM threads WHERE title IS NOT NULL OR deleted_at IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(titles, 0);
}
