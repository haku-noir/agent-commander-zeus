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
        "INSERT INTO feed_positions VALUES ('wmh', 'inputs', 'g:1', '@1', NULL);
         INSERT INTO feed_positions VALUES ('wmh', 'visibility', 'g:5', '@1', NULL)",
    );
    db.refuse(
        "UNIQUE",
        "INSERT INTO feed_positions VALUES ('wmh', 'inputs', 'g:2', '@1', NULL)",
    );
    db.refuse(
        "CHECK",
        "INSERT INTO feed_positions VALUES ('wmh', 'other', 'g:2', '@1', NULL)",
    );
    // 位置を取っていないことがあるのは、値のための読み方だけ
    db.refuse(
        "CHECK",
        "INSERT INTO feed_positions VALUES ('kbp', 'inputs', NULL, '@1', NULL)",
    );
    db.accept("INSERT INTO feed_positions VALUES ('kbp', 'visibility', NULL, '@1', NULL)");
}

#[test]
fn changes_for_other_products_only_grow() {
    let db = Db::with_request();
    let add = |seq: &str, kind: &str, turn: &str| {
        format!(
            "INSERT OR REPLACE INTO changes (seq, type, thread_id, first_turn, op_id, at)
             VALUES ({seq}, '{kind}', '#a', {turn}, 'op', '@6')"
        )
    };
    db.accept(&add("NULL", "visibility", "1"));
    db.accept(&add("NULL", "redacted", "1"));
    db.accept(&add("NULL", "lost", "NULL"));
    // 最後の1行も、置き換えられない
    db.refuse("追記だけ", &add("3", "visibility", "1"));
    db.refuse("追記だけ", &add("2", "visibility", "1"));
    db.accept(&add("9", "visibility", "1"));
    db.refuse("追記だけ", &add("8", "visibility", "1"));
    db.refuse("番号がない", &add("NULL", "visibility", "NULL"));
    db.refuse("lost_has_no_turn", &add("NULL", "lost", "1"));
    let gone = |kind: &str, turn: &str| add("NULL", kind, turn).replace("#a", "#zz");
    db.refuse("会話がない", &gone("redacted", "NULL"));
    // 控えから戻すときは、もうない会話とTurnの分も、番号を付けずに書ける
    let open = |sql: String| {
        format!(
            "BEGIN; INSERT INTO erase_gate DEFAULT VALUES; {sql}; DELETE FROM erase_gate; COMMIT"
        )
    };
    db.accept(&open(add("NULL", "visibility", "NULL")));
    db.accept(&open(gone("redacted", "NULL")));
    db.accept(&open(gone("visibility", "NULL")));
    db.refuse("会話がない", &open(gone("lost", "NULL")));
    db.refuse("会話がない", &open(gone("redacted", "1")));
    db.refuse("追記だけ", "UPDATE changes SET first_turn = 1");
    db.refuse("追記だけ", "DELETE FROM changes");
}

/// ACZ-50の土台。待っている対象が消えると、待つ間に催促し、控えから戻った相手も読み直さない
#[test]
fn an_awaited_target_is_kept_until_it_ends() {
    let db = Db::new();
    let wait = |id: &str, thread: &str, target: &str| {
        format!(
            "INSERT OR REPLACE INTO awaited VALUES ('#{id}', '#{thread}', '{target}', '@1', NULL)"
        )
    };
    let question = "wmh:question/1";
    db.accept(&wait("w1", "a", question));
    db.accept(&wait("w2", "b", question));
    for (id, target) in [
        ("w3", "wmh:report/1"),
        ("w4", "wmh:goal/1"),
        ("w5", "wmh:task/1"),
        ("w6", "kbp:proposal/1"),
    ] {
        db.accept(&wait(id, "a", target));
    }
    db.refuse("もう待っている", &wait("w9", "a", question));
    db.refuse("もう待っている", &wait("w1", "c", "wmh:question/2"));
    db.refuse(
        "もう待っている",
        "UPDATE OR REPLACE awaited SET thread_id = '#a' WHERE id = '#w2'",
    );
    // 版や箇所を付けると、同じ対象を二つに数える
    for mark in ["64", "35"] {
        // 64は「@」、35は「#」
        let marked = wait("w9", "a", &format!("wmh:question/1' || char({mark}) || '2"));
        db.refuse("CHECK", &marked);
    }
    for bad in [
        "wmh:question/",
        "wmh:report/",
        "wmh:goal/",
        "wmh:task/",
        "kbp:proposal/",
        "wmh:proposal/1",
        "kbp:question/1",
        "acz:thread/1",
        "",
    ] {
        db.refuse("CHECK", &wait("w9", "a", bad));
    }
    for set in [
        "target_ref = 'wmh:question/2'",
        "asked_at = '@0'",
        "id = '#w9'",
    ] {
        db.refuse(
            "変えられず",
            &format!("UPDATE awaited SET {set} WHERE id = '#w1'"),
        );
    }
    db.refuse("消せない", "DELETE FROM awaited");

    // 担当が移れば移せる。終わったら動かせず、もう一度尋ねるときは新しい行にする
    db.accept("UPDATE awaited SET thread_id = '#c' WHERE id = '#w1'");
    db.accept("UPDATE awaited SET ended_at = '@2' WHERE id = '#w1'");
    for set in ["ended_at = NULL", "ended_at = '@3'", "thread_id = '#a'"] {
        db.refuse(
            "変えられず",
            &format!("UPDATE awaited SET {set} WHERE id = '#w1'"),
        );
    }
    db.accept(&wait("w7", "c", question));

    // トリガーがなくても、一意の索引が守る
    db.accept("DROP TRIGGER awaited_insert");
    db.refuse(
        "UNIQUE",
        &wait("w8", "c", question).replace("OR REPLACE", ""),
    );
}
