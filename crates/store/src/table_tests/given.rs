//! 渡したもの。

use super::Db;

fn give(position: u32, how: &str, columns: &str, values: &str) -> String {
    format!(
        "INSERT OR REPLACE INTO given_items (thread_id, turn, position, how{columns})
         VALUES ('#a', 1, {position}, '{how}'{values})"
    )
}

/// ACZ-24の土台：渡した記録が消えると、送れない内容を見落とす
#[test]
fn what_was_given_stays_on_the_list() {
    let db = Db::with_request();
    let value = ", ref, source_ai, source_checked_at, enforced_ai";
    db.accept(&give(
        1,
        "given",
        value,
        ", 'wmh:task/1', '{\"all\":\"deny\"}', '@5', '{\"all\":\"deny\"}'",
    ));
    db.accept(&give(2, "opened", ", ref", ", 'kbp:knowledge/1'"));
    db.accept(&give(3, "omitted", ", reason, count", ", '上限', 7"));
    db.refuse("ACZ-24", &give(1, "given", ", ref", ", 'wmh:task/2'"));
    db.refuse_all(&[
        ("ACZ-24", "DELETE FROM given_items"),
        (
            "ACZ-24",
            "UPDATE given_items SET ref = 'wmh:task/2' WHERE position = 1",
        ),
        (
            "ACZ-24",
            "UPDATE given_items SET how = 'omitted', reason = 'x' WHERE position = 1",
        ),
    ]);
}

/// ACZ-23、ACZ-24の土台：相手から読んだ値と、使う値は、別々に持つ
#[test]
fn a_value_read_again_does_not_replace_the_enforced_one() {
    let db = Db::with_request();
    let (allow, deny) = ("'{\"all\":\"allow\"}'", "'{\"all\":\"deny\"}'");
    let columns = ", ref, source_ai, source_checked_at, enforced_ai";
    let values = format!(", 'wmh:task/1', {deny}, '@5', {deny}");
    db.accept(&give(1, "given", columns, &values));
    let set = |set: &str| format!("UPDATE given_items SET {set}");

    // 相手が控えから戻って緩んだ値を読んでも、使う値は残る
    db.accept(&set(&format!(
        "source_ai = {allow}, source_checked_at = '@6'"
    )));
    let kept: (String, String) =
        db.0.query_row(
            "SELECT source_ai, enforced_ai FROM given_items",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(kept.0, "{\"all\":\"allow\"}");
    assert_eq!(kept.1, "{\"all\":\"deny\"}");

    // どちらも、確かめたことがない形には戻せない
    db.refuse("ACZ-24", &set("source_ai = NULL, source_checked_at = NULL"));
    db.refuse("ACZ-24", &set("enforced_ai = NULL"));
    db.refuse("source_value_has_time", &set("source_checked_at = NULL"));
    db.refuse("CHECK", &set("source_ai = '{}'"));
    db.refuse("CHECK", &set("enforced_ai = '{}'"));

    // 読んだ値があるのに、使う値を決めないままにはできない。使う値だけを厳しくすることはできる
    let read = format!(", 'x', {allow}, '@5'");
    db.refuse(
        "read_value_is_enforced",
        &give(2, "opened", ", ref, source_ai, source_checked_at", &read),
    );
    db.accept(&give(
        2,
        "opened",
        ", ref, enforced_ai",
        &format!(", 'x', {deny}"),
    ));
}

/// ACZ-18の土台：省いたものにも、理由と件数が残る
#[test]
fn an_item_says_what_it_is() {
    let db = Db::with_request();
    db.refuse("given_points_somewhere", &give(1, "given", "", ""));
    db.refuse("omitted_has_reason", &give(1, "omitted", ", ref", ", 'x'"));
    db.refuse(
        "only_omitted_is_counted",
        &give(1, "given", ", ref, count", ", 'x', 2"),
    );
    db.refuse("CHECK", &give(1, "omitted", ", reason, count", ", 'x', 0"));
    db.refuse("CHECK", &give(1, "seen", ", ref", ", 'x'"));
    db.refuse("FOREIGN KEY", &give(1, "given", ", text_id", ", '#none'"));
}

#[test]
fn a_text_without_another_original_is_kept_once() {
    let db = Db::with_request();
    let keep = |id: &str, digest: &str| {
        format!("INSERT OR REPLACE INTO given_texts VALUES ('#{id}', {digest}, '引き継ぎ', '@5')")
    };
    db.accept(&keep("t1", "zeroblob(32)"));
    db.refuse("一度だけ", &keep("t2", "zeroblob(32)"));
    db.refuse("CHECK", &keep("t2", "zeroblob(31)"));
    db.refuse("ACZ-9", "UPDATE given_texts SET text = 'x'");
    db.refuse("ACZ-9", "DELETE FROM given_texts");
    db.accept(&give(1, "given", ", text_id", ", '#t1'"));
    let gate = "INSERT INTO erase_gate DEFAULT VALUES";
    db.accept(&format!(
        "BEGIN; {gate}; UPDATE given_texts SET text = '［消去］', digest = randomblob(32);
         DELETE FROM given_items; DELETE FROM erase_gate; COMMIT"
    ));
}

#[test]
fn files_and_clearances_point_at_real_turns() {
    let db = Db::with_request();
    db.completed("a", 2);
    db.accept("INSERT INTO turn_files VALUES ('#a', 1, 'docs/plan.md')");
    db.refuse(
        "UNIQUE",
        "INSERT INTO turn_files VALUES ('#a', 1, 'docs/plan.md')",
    );
    db.refuse(
        "FOREIGN KEY",
        "INSERT INTO turn_files VALUES ('#a', 9, 'docs/plan.md')",
    );
    let clear = |first: u32, last: u32| {
        format!(
            "INSERT INTO clearances VALUES ('#k', '#a', 'codex', {first}, {last}, 'user', '@6')"
        )
    };
    db.refuse("CHECK", &clear(2, 1));
    db.refuse("FOREIGN KEY", &clear(1, 9));
    db.accept(&clear(1, 2));
}
