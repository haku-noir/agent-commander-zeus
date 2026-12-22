//! 記録と設定。

use super::Db;

/// ACZ-54：置けるのは、鍵の照合値の形だけ
#[test]
fn a_browser_leaves_only_a_digest() {
    let db = Db::new();
    let add = |id: &str, digest: &str| {
        format!("INSERT INTO browsers VALUES ('#{id}', '机のPC', {digest}, '@1', '@1')")
    };
    db.accept(&add("b1", "zeroblob(32)"));
    db.refuse("UNIQUE", &add("b2", "zeroblob(32)"));
    db.refuse("CHECK", &add("b2", "x'00'"));
    db.refuse("cannot store TEXT", &add("b2", "'文字列の鍵'"));
    db.accept("DELETE FROM browsers");
}

/// ACZ-20：分からない量は、0ではなくNULLで残せる
#[test]
fn unknown_usage_is_not_zero() {
    let db = Db::with_request();
    db.accept(
        "INSERT INTO usage_records (id, thread_id, turn, provider, output_tokens, at)
         VALUES ('#u', '#a', 1, 'agy', 5, '@5')",
    );
    let input: Option<i64> =
        db.0.query_row("SELECT input_tokens FROM usage_records", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(input, None);
    db.refuse("CHECK", "UPDATE usage_records SET input_tokens = -1");
}

/// 待ちの輪の知らせ（M7）は、同じ輪で一度だけ
#[test]
fn some_notices_are_given_once() {
    let db = Db::new();
    let add = |id: &str, once: &str| {
        format!(
            "INSERT INTO notifications VALUES ('#{id}', 'cycle', '#a', '本文', {once}, '@1', NULL)"
        )
    };
    db.accept(&add("n1", "'輪1'"));
    db.refuse("UNIQUE", &add("n2", "'輪1'"));
    db.accept(&add("n2", "NULL"));
    db.accept(&add("n3", "NULL"));
}

#[test]
fn attachments_and_settings_have_a_form() {
    let db = Db::new();
    db.accept(
        "INSERT INTO attachments VALUES ('#k', '#a', '図.png', 'image/png', 10, zeroblob(32), '@1');
         INSERT INTO settings VALUES ('approval_mode', '\"default\"', '@1')",
    );
    db.refuse_all(&[
        ("CHECK", "UPDATE attachments SET digest = zeroblob(3)"),
        ("CHECK", "UPDATE attachments SET bytes = -1"),
        ("CHECK", "UPDATE settings SET value = 'default'"),
        (
            "UNIQUE",
            "INSERT INTO settings VALUES ('approval_mode', '1', '@1')",
        ),
    ]);
}
