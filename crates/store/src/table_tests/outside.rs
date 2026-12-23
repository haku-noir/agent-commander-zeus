//! WMHとKBPとのやり取りと、ほかの製品に知らせる変化。

use super::Db;

/// ACZ-29
#[test]
fn an_operation_on_screen_keeps_its_id_and_content() {
    let db = Db::new();
    let add = |id: &str, state: &str| {
        format!(
            "INSERT OR REPLACE INTO outbox VALUES ('#{id}', 'wmh', 'question answer', '{{\"x\":1}}',
                 'wmh:actor/1', '#a', '{state}', NULL, '@1', NULL)"
        )
    };
    db.accept(&add("o", "pending"));
    db.refuse("ACZ-29", &add("o", "pending"));
    db.refuse("finished_has_result", &add("o2", "done"));
    db.refuse("CHECK", &add("o2", "pending").replace("'wmh'", "'acz'"));
    db.refuse_all(&[
        ("ACZ-29", "UPDATE outbox SET input = '{\"x\":2}'"),
        ("ACZ-29", "UPDATE outbox SET command = 'task accept'"),
        ("ACZ-29", "UPDATE outbox SET op_id = '#o3'"),
        ("ACZ-29", "DELETE FROM outbox"),
        (
            "pending_is_unfinished",
            "UPDATE outbox SET finished_at = '@2'",
        ),
    ]);
    db.accept("UPDATE outbox SET state = 'done', result = '{}', finished_at = '@2'");
    // 相手を控えから戻して無くなったら、同じ操作IDで送り直せる
    db.accept("UPDATE outbox SET state = 'missing'");
    db.accept("UPDATE outbox SET state = 'pending', finished_at = NULL");
}

/// ACZ-30
#[test]
fn a_decision_is_delivered_to_a_thread_once() {
    let db = Db::new();
    let add = |thread: &str| {
        format!(
            "INSERT OR REPLACE INTO delivered VALUES ('op', 'wmh:question/1', '#{thread}', 'ruling', '@1')"
        )
    };
    db.accept(&add("a"));
    db.accept(&add("b"));
    db.refuse("ACZ-30", &add("a"));
    db.refuse("ACZ-30", "UPDATE delivered SET op_id = 'other'");
    db.refuse("ACZ-30", "DELETE FROM delivered");
    // トリガーがなくても、主キーが守る
    db.accept("DROP TRIGGER delivered_once");
    db.refuse("UNIQUE", &add("a").replace("OR REPLACE", ""));
}

#[test]
fn positions_are_kept_for_each_way_of_reading() {
    let db = Db::new();
    db.accept(
        "INSERT INTO feed_positions VALUES ('wmh', 'inputs', 'g:1', '@1');
         INSERT INTO feed_positions VALUES ('wmh', 'visibility', 'g:5', '@1')",
    );
    db.refuse(
        "UNIQUE",
        "INSERT INTO feed_positions VALUES ('wmh', 'inputs', 'g:2', '@1')",
    );
    db.refuse(
        "CHECK",
        "INSERT INTO feed_positions VALUES ('wmh', 'other', 'g:2', '@1')",
    );
}

#[test]
fn changes_for_other_products_only_grow() {
    let db = Db::with_request();
    let add = |seq: &str, kind: &str, turn: &str, places: &str| {
        format!(
            "INSERT OR REPLACE INTO changes (seq, type, thread_id, first_turn, op_id, places, at)
             VALUES ({seq}, '{kind}', '#a', {turn}, 'op', {places}, '@6')"
        )
    };
    db.accept(&add("NULL", "visibility", "1", "NULL"));
    db.accept(&add("NULL", "redacted", "1", "'[\"events:1\"]'"));
    db.accept(&add("NULL", "lost", "NULL", "NULL"));
    // 最後の1行も、置き換えられない
    db.refuse("追記だけ", &add("3", "visibility", "1", "NULL"));
    db.refuse("追記だけ", &add("2", "visibility", "1", "NULL"));
    db.accept(&add("9", "visibility", "1", "NULL"));
    db.refuse("追記だけ", &add("8", "visibility", "1", "NULL"));
    db.refuse(
        "change_has_turn",
        &add("NULL", "visibility", "NULL", "NULL"),
    );
    db.refuse("change_has_turn", &add("NULL", "lost", "1", "NULL"));
    db.refuse("redacted_has_places", &add("NULL", "redacted", "1", "NULL"));
    db.refuse("追記だけ", "UPDATE changes SET first_turn = 1");
    db.refuse("追記だけ", "DELETE FROM changes");
}
