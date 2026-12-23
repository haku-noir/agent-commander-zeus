//! 書き出しに、列の漏れがないこと。

use std::collections::BTreeSet;

use super::Db;
use crate::export::{EXPORTED, LEFT_OUT};

/// 書き出すとも、書き出さない訳があるとも決めていない列
fn undecided(db: &Db) -> Vec<String> {
    let sql =
        "SELECT s.name || '.' || c.name FROM sqlite_schema AS s, pragma_table_xinfo(s.name) AS c
         WHERE s.type = 'table' AND s.name NOT LIKE 'sqlite_%' AND c.hidden = 0";
    let mut all = db.0.prepare(sql).unwrap();
    let all = all.query_map([], |row| row.get::<_, String>(0)).unwrap();
    let all: BTreeSet<String> = all.map(Result::unwrap).collect();
    let exported = EXPORTED.iter().map(|kind| (kind.table, kind.columns));
    let left = LEFT_OUT
        .iter()
        .map(|(_, table, columns)| (*table, *columns));
    let mut listed = vec![];
    for (table, columns) in exported.chain(left) {
        let columns = columns.split_whitespace();
        listed.extend(columns.map(|column| format!("{table}.{column}")));
    }
    let set: BTreeSet<String> = listed.iter().cloned().collect();
    assert_eq!(set.len(), listed.len(), "二度書いた列がある");
    let gone: Vec<_> = set.difference(&all).collect();
    assert!(gone.is_empty(), "もうない列: {gone:?}");
    all.difference(&set).cloned().collect()
}

/// どの列も、書き出すか、書き出さない訳があるかのどちらかにする。表か列を足して、どちらにも書かなければ、
/// ここで落ちる
#[test]
fn every_column_is_exported_or_has_a_reason_not_to() {
    assert_eq!(undecided(&Db::new()), [""; 0]);
}

/// 列を足すと、値の決まった列でも気づく
#[test]
fn an_added_column_is_noticed() {
    let db = Db::new();
    db.accept(
        "ALTER TABLE turns ADD COLUMN cut TEXT CHECK (cut IN ('safety'));
         ALTER TABLE turns ADD COLUMN unsure TEXT; CREATE TABLE more (x INTEGER) STRICT",
    );
    assert_eq!(undecided(&db), ["more.x", "turns.cut", "turns.unsure"]);
}

/// 鍵の照合値、ブラウザの鍵の照合値、一時の番号は出さない
#[test]
fn keys_and_passing_numbers_stay_inside() {
    for (table, column) in [
        ("browsers", "key_digest"),
        ("requests", "digest"),
        ("turns", "prep_id"),
        ("turns", "tokens"),
        ("turn_inputs", "token"),
        ("sessions", "pid"),
    ] {
        let mut out = EXPORTED.iter().filter(|kind| kind.table == table);
        assert!(!out.any(|kind| kind.columns.split_whitespace().any(|one| one == column)));
    }
}
