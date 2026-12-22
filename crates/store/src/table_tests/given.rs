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
    let value = ", ref, ai, checked_at";
    db.accept(&give(
        1,
        "given",
        value,
        ", 'wmh:task/1', '{\"all\":\"deny\"}', '@5'",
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
        (
            "ACZ-24",
            "UPDATE given_items SET ai = NULL, checked_at = NULL WHERE position = 1",
        ),
        (
            "value_has_time",
            "UPDATE given_items SET ai = '{\"all\":\"allow\"}' WHERE position = 2",
        ),
        (
            "CHECK",
            "UPDATE given_items SET ai = '{}' WHERE position = 1",
        ),
    ]);
    // 確かめ直した値は入れられる
    db.accept(
        "UPDATE given_items SET ai = '{\"all\":\"allow\"}', checked_at = '@6', title = '題'
         WHERE position < 3",
    );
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
