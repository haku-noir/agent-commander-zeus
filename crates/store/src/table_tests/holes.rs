//! 元に戻せない誤り。判断を間違えて書いても、DBが断ること。
//!
//! 二度届く、入力が消える、送れない内容が送れるように見える、前の会話を続ける、の四つを見る。

use super::{COMPLETE, Db, RECEIVE, SEND, message};

const INTERRUPT: &str = "UPDATE turns SET state = 'interrupted', why = 'failed', ended_at = '@4'";

fn on(update: &str, number: u32) -> String {
    format!("{update} WHERE thread_id = '#a' AND number = {number}")
}

fn put(id: &str, turn: u32) -> String {
    format!(
        "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
         VALUES ('#{id}', '#a', {turn}, 'user', '入力', '@5')"
    )
}

fn steer(id: &str, turn: u32, state: &str) -> String {
    format!(
        "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, delivery, steer_token, steer_state,
             created_at)
         VALUES ('#{id}', '#a', {turn}, 'user', '差し込み', 'steer', 't', '{state}', '@5')"
    )
}

fn change(id: &str, set: &str) -> String {
    format!("UPDATE turn_inputs SET {set} WHERE id = '#{id}'")
}

fn to_waiting(turn: u32) -> String {
    format!("turn = {turn}, delivery = 'with_turn', steer_token = NULL, steer_state = NULL")
}

/// ACZ-2：読まれた差し込みと、送り直した差し込みは終わり。待ちに移すと、二度届く
#[test]
fn a_settled_steer_never_moves_again() {
    let db = Db::new();
    db.answering("a", 1);
    db.waiting("a", 2);
    for (id, states) in [("s1", &["read"][..]), ("s2", &["unknown", "resent"])] {
        db.accept(&steer(id, 1, "saving"));
        for state in states {
            db.accept(&change(id, &format!("steer_state = '{state}'")));
        }
        for state in ["saving", "read", "unknown", "resent"] {
            if Some(&state) != states.last() {
                db.refuse("ACZ-2", &change(id, &format!("steer_state = '{state}'")));
            }
        }
        db.refuse("ACZ-2", &change(id, "steer_token = 'other'"));
        db.refuse("ACZ-2", &change(id, &to_waiting(1)));
        db.refuse("ACZ-2", &change(id, &to_waiting(2)));
        db.refuse("ACZ-2", &change(id, "turn = 2"));
    }
    // 送り直しは、不明にしたものだけ。不明のまま移すこともできない
    db.accept(&steer("s3", 1, "saving"));
    db.refuse("ACZ-2", &change("s3", "steer_state = 'resent'"));
    db.refuse(
        "ACZ-2",
        &change("s3", "steer_state = 'read', steer_token = 'other'"),
    );
    db.accept(&change("s3", "steer_state = 'unknown'"));
    db.refuse("ACZ-2", &change("s3", "steer_state = 'saving'"));
    db.refuse("ACZ-2", &change("s3", &to_waiting(2)));
    // 一緒に送った入力を、差し込みだったことにして移すこともできない
    let disguised = "delivery = 'steer', steer_token = 't', steer_state = 'saving'";
    db.refuse("ACZ-2", &change("ia1", disguised));
}

/// ACZ-2：断られた差し込みは待ちへ、読まれずに終わった差し込みは送信済みの新しいTurnへだけ移せる
#[test]
fn an_unread_steer_moves_only_where_it_is_not_sent_twice() {
    let db = Db::new();
    db.answering("a", 1);
    db.waiting("a", 2);
    db.accept(&steer("s1", 1, "saving"));
    db.refuse("ACZ-2", &change("s1", "turn = 2"));
    db.refuse("ACZ-2", &change("s1", &to_waiting(1)));
    db.accept(&change("s1", &to_waiting(2)));

    // 途中で終わったTurnの差し込みは、届いたかもしれない
    db.accept(&steer("s2", 1, "saving"));
    db.accept(&on(INTERRUPT, 1));
    db.refuse("ACZ-2", &change("s2", &to_waiting(2)));
}

/// ACZ-2：送信済みの新しいTurnへ移せるのは、完了したTurnの、読まれなかった差し込みだけ
#[test]
fn only_an_unread_steer_is_carried_over() {
    let db = Db::new();
    let sent = |number: u32| {
        format!(
            "INSERT INTO turns (thread_id, number, state, created_at, sent_at, tokens)
             VALUES ('#a', {number}, 'sent', '@6', '@6', '[\"t\"]')"
        )
    };
    db.answering("a", 1);
    db.accept(&steer("cut", 1, "saving"));
    db.accept(&on(INTERRUPT, 1));
    db.answering("a", 2);
    db.accept(&steer("read", 2, "saving"));
    db.accept(&steer("left", 2, "saving"));
    db.accept(&change("read", "steer_state = 'read'"));
    db.accept(&on(COMPLETE, 2));
    db.accept(&sent(3));
    db.refuse("ACZ-2", &change("cut", "turn = 3"));
    db.refuse("ACZ-2", &change("read", "turn = 3"));
    db.accept(&change("left", "turn = 3"));

    // 読まれたものは、Turnが待ちに戻っても、一緒に送る入力には戻らない
    db.accept(&change("left", "steer_state = 'read'"));
    db.accept(&on(
        "UPDATE turns SET state = 'waiting', returned = 1, sent_at = NULL, tokens = NULL",
        3,
    ));
    db.refuse("ACZ-2", &change("left", &to_waiting(3)));
}

/// ACZ-3：終わったTurnに入れた入力は、送られないまま消えたのと同じ
#[test]
fn nothing_is_put_into_a_turn_that_is_not_waiting() {
    let db = Db::new();
    db.completed("a", 1);
    db.answering("a", 2);
    db.refuse("ACZ-3", &put("x", 1));
    db.refuse("ACZ-3", &put("x", 2));
    db.refuse("ACZ-3", &steer("x", 1, "saving"));
    // 受領の知らせがまだない間は、差し込めない
    db.waiting("b", 1);
    db.accept(&format!("{SEND} WHERE thread_id = '#b'"));
    db.refuse("ACZ-3", &steer("x", 1, "saving").replace("'#a'", "'#b'"));
    // 結果の決まった差し込みとして足すこともできない
    db.refuse("ACZ-3", &steer("x", 2, "read"));
    db.accept(&steer("s", 2, "saving"));
    db.accept(&on(COMPLETE, 2));
    db.refuse("ACZ-2", &change("s", "turn = 1"));
    db.refuse("ACZ-2", &change("s", &to_waiting(1)));
}

/// ACZ-3
#[test]
fn a_turn_is_not_closed_as_withdrawn_while_an_input_remains() {
    let db = Db::new();
    db.waiting("a", 1);
    db.accept(&put("x", 1));
    let close = on(
        "UPDATE turns SET state = 'interrupted', why = 'withdrawn', ended_at = '@6'",
        1,
    );
    db.refuse("ACZ-3", &close);
    db.accept(&change("x", "withdrawn_at = '@6'"));
    db.refuse("ACZ-3", &close);
    db.accept(&change("ia1", "withdrawn_at = '@6'"));
    db.accept(&close);
}

/// ACZ-43
#[test]
fn an_ended_session_is_never_used_again() {
    let db = Db::new();
    let session = |id: &str, thread: &str, own: &str| {
        format!(
            "INSERT INTO sessions (id, thread_id, provider, provider_session_id, workspace_id, created_at)
             VALUES ('#{id}', '#{thread}', 'claude', {own}, '#w', '@1')"
        )
    };
    db.accept(&session("s1", "a", "'p1'"));
    db.accept(&session("s2", "a", "'p2'"));
    db.accept(&session("s3", "b", "NULL"));
    db.accept("UPDATE sessions SET ended_at = '@2', end_reason = 'restored' WHERE id = '#s1'");
    for set in [
        "provider_session_id = NULL",
        "needs_context = 0",
        "end_reason = 'other'",
        "ended_at = NULL, end_reason = NULL",
        "shared_version = 3",
    ] {
        db.refuse(
            "ACZ-43",
            &format!("UPDATE sessions SET {set} WHERE id = '#s1'"),
        );
    }
    db.refuse("もうある", &session("s4", "a", "'p1'"));

    // 送るTurnが使えるのは、同じThreadの、終わっていないSessionだけ
    db.waiting("a", 1);
    for other in ["#s1", "#s3"] {
        let set = format!("session_id = '{other}'");
        db.refuse("ACZ-43", &on(&format!("UPDATE turns SET {set}"), 1));
        db.refuse("ACZ-43", &on(&format!("{SEND}, {set}"), 1));
        db.refuse(
            "ACZ-43",
            &format!(
                "INSERT INTO turns (thread_id, number, state, created_at, sent_at, received_at, tokens,
                     session_id)
                 VALUES ('#a', 2, 'sent', '@1', '@1', '@1', '[1]', '{other}')"
            ),
        );
    }
    db.accept(&on("UPDATE turns SET session_id = '#s2'", 1));
    // 準備の間に終わったSessionでは、送れない
    db.accept("UPDATE sessions SET ended_at = '@2', end_reason = 'x' WHERE id = '#s2'");
    db.refuse("ACZ-43", &on(SEND, 1));
    db.accept(&on(&format!("{SEND}, session_id = NULL"), 1));
}

/// Sessionを終わりにしても、使っていたTurnの続きは保存できる
#[test]
fn a_turn_ends_normally_after_its_session_ended() {
    let db = Db::new();
    db.accept(
        "INSERT INTO sessions (id, thread_id, provider, workspace_id, created_at)
         VALUES ('#s', '#a', 'claude', '#w', '@1')",
    );
    db.waiting("a", 1);
    db.accept(&on(&format!("{SEND}, session_id = '#s'"), 1));
    db.accept(&on(RECEIVE, 1));
    db.accept("UPDATE sessions SET ended_at = '@2', end_reason = 'x'");
    db.accept(&on(COMPLETE, 1));
}

/// ACZ-22、ACZ-23。値を持つすべての列で、同じ形だけを受け入れる
#[test]
fn a_value_has_one_reading() {
    let db = Db::with_request();
    db.waiting("a", 2);
    let task = ", task_ref, task_version, enforced_ai";
    let deny = "'{\"all\":\"deny\"}'";
    db.accept(&message(
        "k",
        "request",
        "a",
        "b",
        task,
        &format!(", 'wmh:task/1', 1, {deny}"),
    ));
    db.accept(&format!(
        "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, origin_ref, enforced_ai, created_at)
             VALUES ('#o', '#a', 2, 'wmh', '回答', 'wmh:question/1', {deny}, '@5');
         INSERT INTO given_items (thread_id, turn, position, how, ref, enforced_ai)
             VALUES ('#a', 1, 1, 'given', 'x', {deny});
         INSERT INTO path_rules VALUES ('k', 'x', {deny}, '@1');
         UPDATE turns SET ai = {deny}"
    ));
    let columns = [
        ("threads", "ai", "1"),
        ("turns", "ai", "1"),
        ("path_rules", "ai", "1"),
        ("messages", "enforced_ai", "id = '#k'"),
        (
            "messages",
            "source_checked_at = '@6', source_ai",
            "id = '#k'",
        ),
        ("turn_inputs", "enforced_ai", "id = '#o'"),
        (
            "turn_inputs",
            "source_checked_at = '@6', source_ai",
            "id = '#o'",
        ),
        ("given_items", "enforced_ai", "1"),
        ("given_items", "source_checked_at = '@6', source_ai", "1"),
    ];
    for (table, column, row) in columns {
        let set = |value: &str| {
            let value = value.replace('\'', "''");
            format!("UPDATE {table} SET {column} = '{value}' WHERE {row}")
        };
        db.accept(&set(r#"{"all":"deny","except":{"codex":"allow"}}"#));
        db.accept(&set(r#"{"all":"deny"}"#));
        for bad in [
            r#"{"all":"deny","except":[]}"#,
            r#"{"all":"deny","except":3}"#,
            r#"{"all":"deny","except":null}"#,
            r#"{"all":"ALLOW"}"#,
            r#"{"except":{}}"#,
            r#"["deny"]"#,
            // JSONを緩めた書き方は、Rustの側で読めない
            "{all:'deny'}",
            r#"{"all":"deny",}"#,
        ] {
            assert!(db.run(&set(bad)).is_err(), "{table}.{column}: {bad}");
        }
    }
}

/// ACZ-24：Turnの値を空に戻すと、送れない内容の印が消える
#[test]
fn a_decided_turn_value_is_not_cleared() {
    let db = Db::new();
    db.completed("a", 1);
    db.waiting("a", 2);
    db.accept("UPDATE turns SET ai = '{\"all\":\"deny\"}'");
    db.refuse("ACZ-24", &on("UPDATE turns SET ai = NULL", 1));
    db.refuse("ACZ-24", &on("UPDATE turns SET ai = NULL", 2));
}

/// ACZ-24：会話から抜いたTurnは、送ると決めるときに決まる。後から足すと、値を引き継がなくなる
#[test]
fn turns_left_out_are_fixed_when_sent() {
    let db = Db::new();
    db.completed("a", 1);
    db.completed("a", 2);
    db.waiting("a", 3);
    let left = |value: &str| format!("UPDATE turns SET left_out = '{value}'");
    let open = |value: &str| {
        format!(
            "INSERT INTO turns (thread_id, number, state, created_at, left_out)
             VALUES ('#a', 4, 'waiting', '@1', '{value}')"
        )
    };
    for bad in ["[4]", "[0]", "[\"1\"]", "[1.5]"] {
        db.refuse("left_out", &on(&left(bad), 3));
        db.refuse("left_out", &open(bad));
    }
    db.refuse("left_out", &on(&left("[3]"), 3));
    for bad in ["{}", "[1,]"] {
        db.refuse("CHECK", &on(&left(bad), 3));
        db.refuse("CHECK", &open(bad));
    }
    db.accept(&on(&format!("{SEND}, left_out = '[1, 2]'"), 3));
    db.refuse("ACZ-24", &on(&left("[1]"), 3));
    db.refuse("ACZ-24", &on(&left("[1]"), 2));
}

/// 計画した停止を続けた印は、戻せない。戻すと、起動のたびに「再開」が作られる
#[test]
fn a_planned_stop_is_resumed_once() {
    let db = Db::new();
    db.answering("a", 1);
    db.answering("b", 1);
    db.refuse(
        "resumed_after_planned_stop",
        &on("UPDATE turns SET resumed = 1", 1),
    );
    db.accept(&INTERRUPT.replace("failed", "planned_stop"));
    db.accept(&on("UPDATE turns SET resumed = 1", 1));
    db.refuse("ACZ-2", &on("UPDATE turns SET resumed = 0", 1));
}

/// ACZ-13：催促と「返信なし」の印は、番が替わったときだけ戻る
#[test]
fn reminder_marks_go_back_only_when_the_turn_passes() {
    let db = Db::with_request();
    let set = |set: &str| format!("UPDATE messages SET {set} WHERE id = '#m'");
    let clear = "reminded_at = NULL, silence_told_at = NULL";
    db.accept(&set("reminded_at = '@6'"));
    db.accept(&set("silence_told_at = '@7'"));
    db.refuse("ACZ-13", &set(clear));
    db.refuse("ACZ-13", &set("silence_told_at = NULL"));
    db.refuse("ACZ-13", &set("reminded_at = '@9'"));
    // 引き受けても番は変わらないので、印も戻らない
    db.refuse("ACZ-13", &set(&format!("accepted_at = '@8', {clear}")));
    db.accept(&set("accepted_at = '@8'"));
    db.accept(&set(&format!("stage = 'asked', {clear}")));
    db.accept(&set("reminded_at = '@9'"));
    db.accept(&set(&format!("stage = 'open', {clear}")));
}

/// ACZ-29：済んだ操作は、相手の履歴から消えたと分かったときだけ、送り直せる
#[test]
fn a_finished_operation_is_not_sent_again() {
    let db = Db::new();
    db.accept(
        "INSERT INTO outbox VALUES ('#o', 'wmh', 'x', '{}', 'x', NULL, 'done', '{}', '@1', '@2')",
    );
    for set in [
        "state = 'pending', finished_at = NULL",
        "state = 'pending', result = NULL, finished_at = NULL",
        "state = 'conflict'",
        "state = 'refused'",
        "result = '[1]'",
        "finished_at = '@9'",
    ] {
        db.refuse("ACZ-29", &format!("UPDATE outbox SET {set}"));
    }
    db.accept("UPDATE outbox SET state = 'missing'");
    db.accept("UPDATE outbox SET state = 'pending', result = NULL, finished_at = NULL");
}

/// 待ちの輪の知らせ（M7）は、消しても置き換えても、もう一度は出せない
#[test]
fn a_notice_given_once_stays() {
    let db = Db::new();
    let add = |id: &str, once: &str| {
        format!(
            "INSERT OR REPLACE INTO notifications VALUES ('#{id}', 'cycle', '#a', '本文', {once}, '@1', NULL)"
        )
    };
    db.accept(&add("n1", "'輪1'"));
    db.accept(&add("n2", "NULL"));
    db.refuse("一度だけ", &add("n3", "'輪1'"));
    db.refuse("一度だけ", &add("n1", "NULL"));
    db.refuse(
        "一度だけ",
        "UPDATE OR REPLACE notifications SET once = '輪1' WHERE id = '#n2'",
    );
    db.refuse(
        "一度だけ",
        "UPDATE notifications SET once = NULL WHERE id = '#n1'",
    );
    db.refuse("一度だけ", "DELETE FROM notifications WHERE id = '#n1'");
    db.accept("UPDATE notifications SET read_at = '@2'");
    db.accept("DELETE FROM notifications WHERE id = '#n2'");
}

/// ACZ-9：負の番号が先に入ると、その後の記録が「前に差し挟んだ」ことになって入らない
#[test]
fn records_start_from_one() {
    let db = Db::with_request();
    let event = "INSERT INTO events (seq, id, thread_id, turn, kind, at)";
    let change = "INSERT INTO changes (seq, type, thread_id, first_turn, op_id, at)";
    for seq in ["-1", "0"] {
        db.refuse(
            "CHECK",
            &format!("{event} VALUES ({seq}, '#e', '#a', 1, 'x', '@1')"),
        );
        db.refuse(
            "CHECK",
            &format!("{change} VALUES ({seq}, 'visibility', '#a', 1, 'op', '@1')"),
        );
    }
    db.accept(&format!("{event} VALUES (NULL, '#e', '#a', 1, 'x', '@1')"));
    db.accept(&format!(
        "{change} VALUES (NULL, 'visibility', '#a', 1, 'op', '@1')"
    ));
}

/// ACZ-24：許しは消さずに、効かなくなったと残す。戻すことはできない
#[test]
fn a_clearance_ends_but_stays() {
    let db = Db::with_request();
    let add = "INSERT OR REPLACE INTO clearances
                   (id, thread_id, provider, first_turn, last_turn, actor, at)
               VALUES ('#k', '#a', 'codex', 1, 1, 'user', '@6')";
    db.accept(add);
    db.refuse("ACZ-24", add);
    db.refuse("ACZ-24", "UPDATE clearances SET provider = 'agy'");
    db.refuse("ACZ-24", "UPDATE clearances SET last_turn = 2");
    db.refuse(
        "clearance_end_has_reason",
        "UPDATE clearances SET ended_at = '@7'",
    );
    db.refuse("ACZ-24", "DELETE FROM clearances");
    db.accept("UPDATE clearances SET ended_at = '@7', end_reason = '元が厳しくなった'");
    db.refuse(
        "ACZ-24",
        "UPDATE clearances SET ended_at = NULL, end_reason = NULL",
    );
}

/// ACZ-30：決まったことと、それが履歴から消えたことは、別の知らせとして一度ずつ届く
#[test]
fn a_ruling_and_its_loss_are_told_once_each() {
    let db = Db::new();
    let add = |about: &str| {
        format!(
            "INSERT OR REPLACE INTO delivered (op_id, target_ref, thread_id, about, at)
             VALUES ('op', 'wmh:question/1', '#a', '{about}', '@1')"
        )
    };
    for about in ["ruling", "vanished"] {
        db.accept(&add(about));
        db.refuse("ACZ-30", &add(about));
    }
    db.refuse("CHECK", &add("other"));
}
