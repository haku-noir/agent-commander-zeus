//! 会話とやり取り。

use super::{COMPLETE, Db, RECEIVE, SEND, message};

const PREPARE: &str = "UPDATE turns SET prep_id = '#x'";
const INTERRUPT: &str = "UPDATE turns SET state = 'interrupted', why = 'failed', ended_at = '@4'";
const UNKNOWN: &str = "UPDATE turns SET state = 'unknown'";
const RETURN: &str =
    "UPDATE turns SET state = 'waiting', returned = 1, sent_at = NULL, tokens = NULL,
         answer_order = NULL, included = NULL";

/// `更新 WHERE Thread aのその番号`
fn at(update: &str, number: u32) -> String {
    format!("{update} WHERE thread_id = '#a' AND number = {number}")
}

fn turn(number: u32, state: &str, columns: &str, values: &str) -> String {
    format!(
        "INSERT OR REPLACE INTO turns (thread_id, number, state, created_at{columns})
         VALUES ('#a', {number}, '{state}', '@1'{values})"
    )
}

/// 自分から始まる応答（T14）と同じ形
fn sent(number: u32) -> String {
    turn(
        number,
        "sent",
        ", sent_at, received_at, tokens, answer_order, included",
        ", '@2', '@2', '[\"y\"]', 99, '[]'",
    )
}

// ---- Thread、担当、Session ----

/// ACZ-6、ACZ-16
#[test]
fn a_thread_stays_and_keeps_its_origin() {
    let db = Db::new();
    db.completed("a", 1);
    db.accept(
        "INSERT INTO threads (id, workspace_id, profile_id, started_by, ai, created_at)
         VALUES ('#d', '#w', '#p', '#a', '{\"all\":\"deny\"}', '@1')",
    );
    db.accept(
        "INSERT INTO threads (id, workspace_id, profile_id, forked_from, forked_turn, ai, created_at)
         VALUES ('#e', '#w', '#p', '#a', 1, '{\"all\":\"deny\"}', '@1')",
    );
    db.refuse_all(&[
        ("ACZ-6", "DELETE FROM threads WHERE id = '#c'"),
        (
            "置き換えられない",
            "INSERT OR REPLACE INTO threads (id, workspace_id, profile_id, ai, created_at)
             VALUES ('#d', '#w', '#p', '{\"all\":\"allow\"}', '@1')",
        ),
        ("ACZ-16", "UPDATE threads SET started_by = NULL WHERE id = '#d'"),
        ("ACZ-16", "UPDATE threads SET started_by = '#b' WHERE id = '#c'"),
        ("ACZ-16", "UPDATE threads SET forked_turn = NULL, forked_from = NULL WHERE id = '#e'"),
        ("deleted_has_no_title", "UPDATE threads SET deleted_at = '@2' WHERE id = '#a'"),
        ("CHECK", "UPDATE threads SET ai = '{}'"),
        ("CHECK", "UPDATE threads SET ai = '{\"all\":\"maybe\"}'"),
        ("CHECK", "UPDATE threads SET ai = 'allow'"),
        (
            "FOREIGN KEY",
            "INSERT INTO threads (id, workspace_id, profile_id, forked_from, forked_turn, ai, created_at)
             VALUES ('#f', '#w', '#p', '#a', 9, '{\"all\":\"deny\"}', '@1')",
        ),
    ]);
    db.accept("UPDATE threads SET deleted_at = '@2', title = NULL WHERE id = '#a'");
}

/// ACZ-37
#[test]
fn an_actor_is_in_one_thread_and_never_replaced() {
    let db = Db::new();
    let attach = |thread: &str, actor: &str| {
        format!("INSERT OR REPLACE INTO thread_actors VALUES ('#{thread}', '{actor}', '@1', NULL)")
    };
    db.accept(&attach("a", "wmh:actor/1"));
    db.accept(&attach("b", "wmh:actor/2"));
    db.refuse("ACZ-37", &attach("c", "wmh:actor/1"));
    db.refuse("ACZ-37", &attach("a", "wmh:actor/3"));
    db.refuse_all(&[
        (
            "ACZ-37",
            "UPDATE thread_actors SET actor = 'wmh:actor/3' WHERE thread_id = '#a'",
        ),
        (
            "ACZ-37",
            "UPDATE OR REPLACE thread_actors SET actor = 'wmh:actor/2' WHERE thread_id = '#a'",
        ),
        (
            "ACZ-37",
            "UPDATE thread_actors SET thread_id = '#c' WHERE thread_id = '#a'",
        ),
        ("ACZ-37", "DELETE FROM thread_actors"),
    ]);

    // 外せば、別のThreadで続けられる。その間は、前のThreadに付け直せない
    let detach = |thread: &str, at: &str| {
        format!(
            "UPDATE OR REPLACE thread_actors SET detached_at = {at} WHERE thread_id = '#{thread}'"
        )
    };
    db.accept(&detach("a", "'@2'"));
    db.accept(&attach("c", "wmh:actor/1"));
    db.refuse("ACZ-37", &detach("a", "NULL"));
    db.accept(&detach("c", "'@3'"));
    db.accept(&detach("a", "NULL"));

    // トリガーがなくても、一意の索引が守る
    db.accept("DROP TRIGGER thread_actors_insert; DROP TRIGGER thread_actors_update");
    db.refuse(
        "UNIQUE",
        "UPDATE thread_actors SET actor = 'wmh:actor/2' WHERE thread_id = '#a'",
    );
}

#[test]
fn a_thread_has_one_running_session() {
    let db = Db::new();
    let add = |id: &str, thread: &str, own: &str, pid: &str| {
        format!(
            "INSERT OR REPLACE INTO sessions
                 (id, thread_id, provider, provider_session_id, workspace_id, pid, pid_started, created_at)
             VALUES ('#{id}', '#{thread}', 'claude', {own}, '#w', {pid}, {pid}, '@1')"
        )
    };
    db.accept(&add("s1", "a", "'p1'", "10"));
    db.accept(&add("s2", "a", "NULL", "NULL"));
    db.accept(&add("s3", "b", "NULL", "10"));
    db.refuse("もうある", &add("s4", "a", "NULL", "11"));
    db.refuse("もうある", &add("s4", "c", "'p1'", "NULL"));
    db.refuse("もうある", &add("s1", "a", "NULL", "NULL"));
    db.refuse_all(&[
        (
            "もうある",
            "UPDATE OR REPLACE sessions SET pid = 11, pid_started = 11 WHERE id = '#s2'",
        ),
        (
            "もうある",
            "UPDATE OR REPLACE sessions SET provider_session_id = 'p1' WHERE id = '#s2'",
        ),
        (
            "process_is_whole",
            "UPDATE sessions SET pid_started = NULL WHERE id = '#s1'",
        ),
        (
            "end_has_reason",
            "UPDATE sessions SET ended_at = '@2' WHERE id = '#s2'",
        ),
        (
            "ended_has_no_process",
            "UPDATE sessions SET ended_at = '@2', end_reason = 'x' WHERE id = '#s1'",
        ),
        ("消せない", "DELETE FROM sessions"),
    ]);
    // ACZ-43：終わったSessionは、もう動かせない
    db.accept("UPDATE sessions SET ended_at = '@2', end_reason = 'restored' WHERE id = '#s2'");
    db.refuse_all(&[
        (
            "ACZ-43",
            "UPDATE sessions SET ended_at = NULL, end_reason = NULL WHERE id = '#s2'",
        ),
        (
            "ACZ-43",
            "UPDATE sessions SET ended_at = NULL, end_reason = NULL, pid = NULL WHERE id = '#s2'",
        ),
    ]);
}

// ---- Turn ----

/// ACZ-4
#[test]
fn a_thread_has_at_most_one_sent_turn() {
    let db = Db::new();
    db.answering("a", 1);
    db.waiting("a", 2);
    db.answering("b", 1);
    db.refuse("ACZ-4", &at(SEND, 2));
    db.refuse(
        "ACZ-4",
        &at(&SEND.replace("UPDATE", "UPDATE OR REPLACE"), 2),
    );
    db.refuse("ACZ-4", &at(PREPARE, 2));
    db.refuse("ACZ-4", &sent(3));

    // トリガーがなくても、一意の索引が守る
    db.accept("DROP TRIGGER turns_insert_active; DROP TRIGGER turns_update_active");
    db.refuse("UNIQUE", &at(SEND, 2));
    db.refuse("UNIQUE", &sent(3).replace("OR REPLACE", ""));
}

#[test]
fn only_one_turn_is_prepared_and_only_while_waiting() {
    let db = Db::new();
    db.waiting("a", 1);
    db.waiting("a", 2);
    db.accept(&at(PREPARE, 1));
    db.refuse("ACZ-4", &at(PREPARE, 2));
    // 自分から始まる応答（T14）は、準備を外してから入れる
    db.refuse("ACZ-4", &sent(3));
    db.accept(&at("UPDATE turns SET prep_id = NULL", 1));
    db.accept(&sent(3));
    db.refuse(
        "only_waiting_prepares",
        &at("UPDATE turns SET prep_id = '#x'", 3),
    );
}

/// ACZ-6
#[test]
fn turn_numbers_are_never_used_again() {
    let db = Db::new();
    db.waiting("a", 1);
    db.waiting("a", 3);
    for number in [0, 1, 2, 3] {
        db.refuse("ACZ-6", &turn(number, "waiting", "", ""));
    }
    db.refuse_all(&[
        ("ACZ-6", "UPDATE turns SET number = 9 WHERE number = 3"),
        (
            "ACZ-6",
            "UPDATE OR REPLACE turns SET number = 1 WHERE number = 3",
        ),
        (
            "ACZ-6",
            "UPDATE turns SET thread_id = '#b' WHERE number = 3",
        ),
        ("ACZ-6", "DELETE FROM turns WHERE number = 3"),
    ]);
}

/// ACZ-42
#[test]
fn lost_numbers_are_never_used_again() {
    let db = Db::new();
    db.waiting("a", 2);
    let lose = |first: u32, last: u32| {
        format!("INSERT OR REPLACE INTO lost_turns VALUES ('#a', {first}, {last}, '@1')")
    };
    db.refuse("ACZ-42", &lose(2, 5));
    db.refuse("ACZ-42", &lose(1, 1));
    db.refuse("CHECK", &lose(4, 3));
    db.accept(&lose(3, 5));
    // 同じ控えから二度戻しても、範囲は重ならない
    db.refuse("ACZ-42", &lose(3, 9));
    db.refuse("ACZ-42", &lose(5, 9));
    db.accept(&lose(6, 8));
    db.refuse("ACZ-6", &turn(8, "waiting", "", ""));
    db.accept(&turn(9, "waiting", "", ""));
    // 送らないまま入力を外したTurnの番号だけは、後からでも失われたものにできる。戻した控えで待ちだった
    // 番号は、控えの後に使われたかもしれないため
    db.completed("b", 1);
    db.waiting("b", 2);
    db.waiting("b", 3);
    let lose_b = |first: u32, last: u32| lose(first, last).replace("'#a'", "'#b'");
    db.refuse("ACZ-42", &lose_b(1, 1));
    db.refuse("ACZ-42", &lose_b(2, 2));
    db.accept("UPDATE turn_inputs SET withdrawn_at = '@6' WHERE id = '#ib2'");
    db.accept("UPDATE turns SET state = 'interrupted', why = 'withdrawn', ended_at = '@6' WHERE thread_id = '#b' AND number = 2");
    db.refuse("ACZ-42", &lose_b(2, 3));
    db.accept(&lose_b(2, 2));
    db.refuse("ACZ-42", &lose_b(2, 2));
    db.accept(&lose_b(4, 6));
    db.refuse("ACZ-42", "UPDATE lost_turns SET last = 4");
    db.refuse("ACZ-42", "DELETE FROM lost_turns");
}

/// ACZ-6。すべての状態の組で、設計にある変え方だけが通る
#[test]
fn states_change_only_along_the_design() {
    let completed = COMPLETE.replace("SET", "SET received_at = '@3',");
    let steps = [
        ("waiting", RETURN),
        ("sent", SEND),
        ("completed", &completed),
        ("interrupted", INTERRUPT),
        ("unknown", UNKNOWN),
    ];
    let allowed = [
        ("waiting", "sent"),
        ("sent", "waiting"),
        ("sent", "completed"),
        ("sent", "interrupted"),
        ("sent", "unknown"),
        ("unknown", "interrupted"),
    ];
    for (from, reach) in steps {
        for (to, step) in steps {
            let db = Db::new();
            db.waiting("a", 1);
            if from != "waiting" {
                db.accept(&at(SEND, 1));
            }
            if !["waiting", "sent"].contains(&from) {
                db.accept(&at(reach, 1));
            }
            if allowed.contains(&(from, to)) {
                db.accept(&at(step, 1));
            } else if (from, to) == ("waiting", "interrupted") {
                // 入力をすべて取り下げたときだけ（下の試験）
                db.refuse("state_has_its_times", &at(step, 1));
            } else if from != to {
                db.refuse("ACZ-6", &format!("UPDATE turns SET state = '{to}'"));
            }
        }
    }
}

/// ACZ-6
#[test]
fn an_ended_turn_keeps_its_ending() {
    let db = Db::new();
    db.completed("a", 1);
    db.answering("a", 2);
    db.accept(&at(INTERRUPT, 2));
    db.refuse_all(&[
        ("ACZ-6", "UPDATE turns SET ended_at = '@9'"),
        (
            "ACZ-6",
            "UPDATE turns SET received_at = '@9' WHERE number = 1",
        ),
        (
            "ACZ-6",
            "UPDATE turns SET tokens = '[\"z\"]' WHERE number = 1",
        ),
        ("ACZ-6", "UPDATE turns SET why = 'decided' WHERE number = 2"),
    ]);
    // 後から分かるものと、取り消しの印は付けられる
    db.accept("UPDATE turns SET undone = 1, actual_model = 'm', ai = '{\"all\":\"deny\"}'");
}

/// ACZ-1、ACZ-2：受領した入力は、待ちに戻して送り直せない
#[test]
fn a_received_turn_does_not_go_back() {
    let db = Db::new();
    db.answering("a", 1);
    db.refuse(
        "ACZ-6",
        &at(&RETURN.replace("SET", "SET received_at = NULL,"), 1),
    );
    db.refuse("ACZ-6", &at("UPDATE turns SET received_at = NULL", 1));
    db.refuse("CHECK", &at("UPDATE turns SET returned = 2", 1));
}

#[test]
fn a_turn_has_the_columns_its_state_needs() {
    let db = Db::new();
    db.refuse("CHECK", &turn(1, "paused", "", ""));
    db.waiting("a", 1);
    db.refuse_all(&[
        ("state_has_its_times", "UPDATE turns SET sent_at = '@2'"),
        ("state_has_its_times", "UPDATE turns SET tokens = '[\"x\"]'"),
        (
            "state_has_its_times",
            "UPDATE turns SET state = 'sent', sent_at = '@2'",
        ),
        (
            "state_has_its_times",
            "UPDATE turns SET state = 'sent', tokens = '[\"x\"]'",
        ),
        (
            "json_type(tokens)",
            "UPDATE turns SET state = 'sent', sent_at = '@2', answer_order = 1, tokens = '[]'",
        ),
        ("interrupted_has_why", "UPDATE turns SET why = 'failed'"),
        ("only_ended_is_undone", "UPDATE turns SET undone = 1"),
    ]);
    db.accept(&at(SEND, 1));
    // 受領せずに完了したことにはできない
    db.refuse("state_has_its_times", &at(COMPLETE, 1));
    db.accept(&at(RECEIVE, 1));
    db.refuse_all(&[
        ("state_has_its_times", "UPDATE turns SET state = 'unknown'"),
        (
            "interrupted_has_why",
            "UPDATE turns SET state = 'interrupted', ended_at = '@4'",
        ),
        (
            "stopper_only_when_stopped",
            "UPDATE turns SET state = 'interrupted', ended_at = '@4', why = 'failed', stopped_by = '#b'",
        ),
        (
            "state_has_its_times",
            "UPDATE turns SET state = 'interrupted', ended_at = '@4', why = 'withdrawn'",
        ),
    ]);
    db.accept(
        "UPDATE turns SET state = 'interrupted', ended_at = '@4', why = 'stopped', stopped_by = '#b'",
    );
}

/// ACZ-8
#[test]
fn nothing_is_sent_while_a_turn_is_unknown() {
    let db = Db::new();
    db.waiting("a", 1);
    db.accept(&at(SEND, 1));
    db.accept(&at(UNKNOWN, 1));
    db.waiting("a", 2);
    db.refuse("ACZ-8", &at(SEND, 2));
    db.accept(&at(&INTERRUPT.replace("failed", "decided"), 1));
    db.accept(&at(SEND, 2));
}

// ---- 入力 ----

/// ACZ-3
#[test]
fn an_input_belongs_to_one_turn_and_is_not_lost() {
    let db = Db::new();
    db.waiting("a", 1);
    db.waiting("a", 2);
    let put = |id: &str, turn: &str| {
        format!(
            "INSERT OR REPLACE INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
             VALUES ('#{id}', '#a', {turn}, 'user', '別の入力', '@1')"
        )
    };
    db.refuse("ACZ-3", &put("ia1", "2"));
    db.refuse("ACZ-3", &put("i9", "9"));
    db.refuse("ACZ-3", &put("i9", "NULL"));
    db.refuse_all(&[
        ("ACZ-3", "DELETE FROM turn_inputs"),
        ("ACZ-2", "UPDATE turn_inputs SET turn = 2 WHERE id = '#ia1'"),
        ("ACZ-2", "UPDATE turn_inputs SET thread_id = '#b'"),
        ("ACZ-9", "UPDATE turn_inputs SET body = '書き換え'"),
        ("ACZ-9", "UPDATE turn_inputs SET attachments = '[1]'"),
        (
            "ACZ-9",
            "UPDATE OR REPLACE turn_inputs SET id = '#ia2' WHERE id = '#ia1'",
        ),
    ]);
    // 準備中のTurnには入れない
    db.accept(&at(PREPARE, 1));
    db.refuse("準備中", &put("i9", "1"));
}

/// ACZ-2
#[test]
fn a_withdrawn_input_is_not_sent() {
    let db = Db::new();
    db.waiting("a", 1);
    let withdraw = "UPDATE turn_inputs SET withdrawn_at = '@2'";
    db.accept(withdraw);
    db.refuse("ACZ-2", "UPDATE turn_inputs SET withdrawn_at = NULL");
    db.refuse("ACZ-2", &at(SEND, 1));
    db.accept(&at(
        "UPDATE turns SET state = 'interrupted', why = 'withdrawn', ended_at = '@2'",
        1,
    ));
    // 送ると決めた後は、取り下げられない
    db.waiting("a", 2);
    db.accept(&at(SEND, 2));
    db.refuse("ACZ-2", &format!("{withdraw} WHERE turn = 2"));
}

/// ACZ-2：送り直しは、元を指す新しい入力にし、一つの入力から一度だけ
#[test]
fn an_input_is_resent_once() {
    let db = Db::new();
    db.completed("a", 1);
    db.waiting("a", 2);
    let resend = |id: &str| {
        format!(
            "INSERT OR REPLACE INTO turn_inputs (id, thread_id, turn, kind, body, resent_from, created_at)
             VALUES ('#{id}', '#a', 2, 'user', '入力', '#ia1', '@1')"
        )
    };
    db.accept(&resend("r1"));
    db.refuse("ACZ-3", &resend("r2"));
}

#[test]
fn a_turn_takes_one_request() {
    let db = Db::with_request();
    db.accept(&message("m2", "request", "c", "b", "", ""));
    db.waiting("b", 2);
    db.waiting("b", 3);
    let put = |id: &str, turn: u32, from: &str, message: &str| {
        format!(
            "INSERT OR REPLACE INTO turn_inputs
                 (id, thread_id, turn, kind, from_thread, message_id, written_turn, written_reads, created_at)
             VALUES ('#{id}', '#b', {turn}, 'request', '#{from}', '#{message}', 1, 0, '@5')"
        )
    };
    db.accept(&put("q1", 2, "a", "m"));
    db.refuse("ACZ-3", &put("q2", 2, "c", "m2"));
    db.accept(&put("q2", 3, "c", "m2"));
    // 取り下げた依頼は、数えない
    db.accept("UPDATE turn_inputs SET withdrawn_at = '@6' WHERE id = '#q2'");
    db.accept(&message("m3", "request", "c", "b", "", ""));
    db.accept(&put("q3", 3, "c", "m3"));
}

#[test]
fn an_input_names_where_it_came_from() {
    let db = Db::with_request();
    db.waiting("b", 2);
    let put = |kind: &str, columns: &str, values: &str| {
        format!(
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, created_at{columns})
             VALUES ('#x', '#b', 2, '{kind}', '@5'{values})"
        )
    };
    let (from, message) = (", from_thread", ", message_id");
    db.refuse("user_input_has_body", &put("user", "", ""));
    db.refuse("input_sender", &put("request", message, ", '#m'"));
    db.refuse("input_message", &put("request", from, ", '#a'"));
    db.refuse("input_message", &put("reminder", "", ""));
    db.refuse("input_about", &put("halted", message, ", '#m'"));
    db.refuse("input_origin", &put("wmh", "", ""));
    db.refuse("written_is_whole", &put("resume", ", written_turn", ", 1"));
    db.refuse("CHECK", &put("other", "", ""));
    db.refuse("FOREIGN KEY", &put("reminder", message, ", '#none'"));
    db.accept(&put(
        "wmh",
        ", origin_ref, body",
        ", 'wmh:question/1', '回答'",
    ));
}

/// ACZ-23の土台：待っている入力とTaskの参照も、相手から読んだ値と、使う値を分けて持つ
#[test]
fn values_of_answers_and_tasks_are_kept_in_two() {
    let db = Db::with_request();
    db.waiting("a", 2);
    db.accept(
        "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, origin_ref, created_at)
         VALUES ('#o', '#a', 2, 'wmh', '回答', 'wmh:question/1', '@5')",
    );
    db.keeps_two_values("turn_inputs", "id = '#o'");
    let task = ", task_ref, task_version";
    db.accept(&message(
        "k",
        "request",
        "a",
        "b",
        task,
        ", 'wmh:task/1', 2",
    ));
    db.keeps_two_values("messages", "id = '#k'");

    // 参照がなければ、値も持たない
    let value = "SET enforced_ai = '{\"all\":\"deny\"}'";
    db.refuse(
        "value_has_ref",
        &format!("UPDATE turn_inputs {value} WHERE id = '#ia2'"),
    );
    db.refuse(
        "value_has_ref",
        &format!("UPDATE messages {value} WHERE id = '#m'"),
    );
    let read = "source_ai = '{\"all\":\"deny\"}', source_checked_at = '@5'";
    db.refuse(
        "read_value_is_enforced",
        &format!("UPDATE messages SET {read} WHERE id = '#m'"),
    );
}

// ---- 止めている理由 ----

#[test]
fn a_thread_is_held_once_for_each_reason_and_peer() {
    let db = Db::new();
    let hold = |reason: &str, peer: &str, until: &str, tries: &str| {
        format!(
            "INSERT INTO thread_holds VALUES ('#a', '{reason}', {peer}, {until}, {tries}, '@1')"
        )
    };
    let none = "NULL";
    for (reason, peer, until, tries) in [
        ("stopped", none, none, none),
        ("stopped", "'#b'", none, none),
        ("round_trip", "'#b'", none, none),
        ("round_trip", "'#c'", none, none),
        ("usage_limit", none, none, none),
        ("materials", none, "'@2'", "1"),
        ("recovery", none, none, none),
        ("confirm_send", none, none, none),
        ("too_large", none, none, none),
        ("cannot_start", none, none, none),
        ("frozen", none, none, none),
        ("actor_pending", none, none, none),
    ] {
        db.accept(&hold(reason, peer, until, tries));
        db.refuse("UNIQUE", &hold(reason, peer, until, tries));
    }
    db.accept("DELETE FROM thread_holds");
    db.refuse("hold_peer", &hold("round_trip", none, none, none));
    db.refuse("hold_peer", &hold("frozen", "'#b'", none, none));
    db.refuse("hold_peer", &hold("actor_pending", "'#b'", none, none));
    db.refuse("hold_until", &hold("actor_pending", none, "'@2'", none));
    db.refuse("hold_tries", &hold("actor_pending", none, none, "1"));
    db.refuse("hold_until", &hold("materials", none, none, "1"));
    db.refuse("hold_until", &hold("frozen", none, "'@2'", none));
    db.refuse("hold_tries", &hold("materials", none, "'@2'", none));
    // 不明のTurnから分かるので、置かない
    db.refuse("CHECK", &hold("undecided", none, none, none));
}

// ---- 依頼、質問、連絡 ----

#[test]
fn a_message_has_a_stage_its_kind_allows() {
    let db = Db::with_request();
    db.accept(&message("q", "question", "a", "b", "", ""));
    db.accept(&message("n", "notice", "a", "b", "", ""));
    db.refuse(
        "to_another_thread",
        &message("x", "notice", "a", "a", "", ""),
    );
    db.refuse(
        "only_request_is_accepted",
        &message("x", "question", "a", "b", ", confirm", ", 1"),
    );
    db.refuse(
        "task_has_version",
        &message("x", "request", "a", "b", ", task_ref", ", 'wmh:task/1'"),
    );
    let set = |id: &str, set: &str| format!("UPDATE messages SET {set} WHERE id = '#{id}'");
    let end = |ending: &str| format!("stage = 'closed', closed_at = '@6', ending = '{ending}'");
    db.refuse("stage_fits_kind", &set("m", &end("answer")));
    db.refuse("stage_fits_kind", &set("m", &end("notice")));
    db.refuse("stage_fits_kind", &set("q", &end("result")));
    db.refuse("stage_fits_kind", &set("q", "stage = 'asked'"));
    db.refuse("only_request_is_accepted", &set("q", "accepted_at = '@6'"));
    db.refuse("closed_is_whole", &set("m", "stage = 'closed'"));
    db.refuse("closed_is_whole", &set("m", "ending = 'result'"));
    db.refuse("remind_before_silence", &set("m", "silence_told_at = '@6'"));

    // 番を持つ側は、段階から決まる
    let holder = |id: &str| -> Option<String> {
        let sql = super::fill(&format!("SELECT holder FROM messages WHERE id = '#{id}'"));
        db.0.query_row(&sql, [], |row| row.get(0)).unwrap()
    };
    assert_eq!(holder("m"), Some(super::fill("#b")));
    db.accept(&set("m", "stage = 'asked'"));
    assert_eq!(holder("m"), Some(super::fill("#a")));
    db.accept(&set("m", "accepted_at = '@6', stage = 'open'"));
    db.accept(&set("m", &end("result")));
    assert_eq!(holder("m"), None);
    // 終わったら、開き直せない
    db.refuse(
        "終わった段階",
        &set("m", "stage = 'open', closed_at = NULL, ending = NULL"),
    );
    db.refuse("終わった段階", &set("m", "ending = 'declined'"));
}

#[test]
fn understanding_is_confirmed_before_the_work() {
    let db = Db::with_request();
    db.accept(&message("k", "request", "a", "b", ", confirm", ", 1"));
    let set = |set: &str| format!("UPDATE messages SET {set} WHERE id = '#k'");
    let done = "stage = 'closed', closed_at = '@7', ending = 'result'";
    db.refuse("confirm_comes_first", &set("accepted_at = '@6'"));
    db.refuse("confirm_comes_first", &set(done));
    db.accept(&set("confirmed_at = '@6'"));
    db.accept(&set("accepted_at = '@7'"));
    db.accept(&set(done));
}

/// 補足は、Taskの参照を付けた依頼で4 KBまで
#[test]
fn a_note_beside_a_task_is_short() {
    let db = Db::with_request();
    let task = ", task_ref, task_version";
    let sized = |bytes: usize, columns: &str, values: &str| {
        message("x", "request", "a", "b", columns, values)
            .replace("'本文'", &format!("'{}'", "x".repeat(bytes)))
    };
    db.refuse(
        "task_note_is_short",
        &sized(4097, task, ", 'wmh:task/1', 1"),
    );
    db.accept(&sized(4096, task, ", 'wmh:task/1', 1"));
    db.accept(&sized(4097, "", "").replace("'#x'", "'#y'"));
}

/// 返信を受けるThreadは、初めは書いたThreadで、宛先とは別になる
#[test]
fn an_answer_goes_first_to_the_writer() {
    let db = Db::with_request();
    let other = message("x", "request", "a", "b", "", "").replace("1, '#a', '#b'", "1, '#c', '#b'");
    db.refuse("初めの返信先", &other);
    let missing =
        message("x", "request", "a", "b", "", "").replace("1, '#a', '#b'", "1, NULL, '#b'");
    db.refuse("初めの返信先", &missing);
    db.refuse(
        "to_another_thread",
        "UPDATE messages SET reply_thread = '#b'",
    );
    db.refuse("to_another_thread", "UPDATE messages SET to_thread = '#a'");
    db.refuse("FOREIGN KEY", "UPDATE messages SET reply_thread = '#none'");
}

/// ACZ-9。約束でも、メッセージは書き換わらない
#[test]
fn a_sent_message_never_changes() {
    let db = Db::with_request();
    db.refuse_all(&[
        ("ACZ-9", "UPDATE messages SET body = '別の本文'"),
        ("ACZ-9", "UPDATE messages SET written_reads = 5"),
        ("ACZ-9", "DELETE FROM messages"),
    ]);
    let replace = message("m", "request", "a", "c", "", "").replace("INSERT", "INSERT OR REPLACE");
    db.refuse("置き換えられない", &replace);
}

#[test]
fn a_reply_points_at_a_request_or_a_question() {
    let db = Db::with_request();
    let reply = |id: &str, target: &str| {
        let values = format!(", '#{target}', 'result'");
        message(id, "reply", "b", "a", ", reply_to, reply_as", &values)
    };
    db.accept(&reply("r", "m"));
    db.refuse("返信の先", &reply("x", "r"));
    db.refuse("返信の先", &reply("x", "none"));
    let whole = "reply_is_whole";
    db.refuse(
        whole,
        &message("x", "reply", "b", "a", ", reply_to", ", '#m'"),
    );
    db.refuse(
        whole,
        &message("x", "notice", "b", "a", ", reply_to", ", '#m'"),
    );
    db.refuse(
        whole,
        &message("x", "notice", "b", "a", ", reply_as", ", 'result'"),
    );
}

/// 往復の数は、向きによらず一組に一つ（ACZ-14の土台）
#[test]
fn a_pair_is_counted_in_one_place() {
    let db = Db::new();
    db.accept("INSERT INTO thread_pairs VALUES ('#a', '#b', 3)");
    db.refuse(
        "pair_in_order",
        "INSERT INTO thread_pairs VALUES ('#b', '#a', 1)",
    );
    db.refuse(
        "pair_in_order",
        "INSERT INTO thread_pairs VALUES ('#a', '#a', 1)",
    );
    db.refuse("UNIQUE", "INSERT INTO thread_pairs VALUES ('#a', '#b', 1)");
    db.refuse("CHECK", "UPDATE thread_pairs SET count = -1");
}

// ---- 記録と現在地 ----

const SAY: &str = "INSERT INTO events (id, thread_id, turn, kind, at, text)";

/// ACZ-9
#[test]
fn the_record_of_a_talk_only_grows() {
    let db = Db::with_request();
    db.accept(&format!(
        "{SAY} VALUES ('#e1', '#a', 1, 'agent', '@5', '返答')"
    ));
    db.accept(&format!(
        "{SAY} VALUES ('#e2', '#a', 1, 'agent', '@5', '返答')"
    ));
    db.accept(
        "INSERT INTO events (seq, id, thread_id, turn, kind, at)
         VALUES (9, '#e9', '#a', 1, 'agent', '@5')",
    );
    let or_replace = SAY.replace("INSERT", "INSERT OR REPLACE");
    db.refuse_all(&[
        ("ACZ-9", "UPDATE events SET text = '書き換え'"),
        (
            "ACZ-9",
            "UPDATE OR REPLACE events SET seq = 1 WHERE seq = 2",
        ),
        ("ACZ-9", "DELETE FROM events"),
        ("ACZ-9", "DELETE FROM events WHERE seq = 2"),
        (
            "ACZ-9",
            &format!("{or_replace} VALUES ('#e1', '#a', 1, 'agent', '@5', 'x')"),
        ),
        (
            "ACZ-9",
            "INSERT OR REPLACE INTO events (seq, id, thread_id, turn, kind, at)
             VALUES (2, '#e3', '#a', 1, 'agent', '@5')",
        ),
        // 前へ差し挟むこともできない
        (
            "ACZ-9",
            "INSERT INTO events (seq, id, thread_id, turn, kind, at)
             VALUES (8, '#e3', '#a', 1, 'agent', '@5')",
        ),
        (
            "FOREIGN KEY",
            &format!("{SAY} VALUES ('#e3', '#a', 7, 'agent', '@5', 'x')"),
        ),
        (
            "NOT NULL",
            &format!("{SAY} VALUES ('#e3', '#a', NULL, 'agent', '@5', 'x')"),
        ),
    ]);
}

/// 分岐の口は、作ったばかりの分岐した会話にだけ開けられて、開けたまま確定できない。開けている間も、番号と入力の
/// 決まりが外れるのは、その会話だけ
#[test]
fn ended_turns_are_copied_only_through_the_gate_of_a_fork() {
    let db = Db::new();
    db.completed("a", 1);
    db.completed("a", 3);
    db.accept(
        "INSERT INTO threads (id, workspace_id, profile_id, forked_from, forked_turn, ai, created_at)
         VALUES ('#f', '#w', '#p', '#a', 1, '{\"all\":\"allow\"}', '@9')",
    );
    let open =
        |thread: &str| format!("INSERT INTO fork_gate (id, thread_id) VALUES (1, '#{thread}')");
    let ended = |thread: &str, number: u32, order: u32| {
        format!(
            "INSERT INTO turns (thread_id, number, state, created_at, sent_at, received_at, ended_at,
                 answer_order, included)
             VALUES ('#{thread}', {number}, 'completed', '@1', '@1', '@1', '@1', {order}, '[]')"
        )
    };
    let said = |thread: &str| {
        format!(
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, created_at)
             VALUES ('#x', '#{thread}', 2, 'user', 'x', '@5')"
        )
    };
    let gated = |sql: &str| format!("BEGIN; {}; {sql}; DELETE FROM fork_gate; COMMIT", open("f"));
    db.refuse("ACZ-16", &open("a"));
    db.refuse("FOREIGN KEY", &open("f"));
    db.refuse("CHECK", "INSERT INTO fork_gate VALUES (1, '#f', 1)");

    // 番号を戻すことと、終わったTurnに入力を入れることは、口がなければできない
    db.accept(&gated(&ended("f", 3, 1)));
    db.refuse("ACZ-16", &open("f"));
    db.refuse("ACZ-6", &ended("f", 2, 2));
    db.accept("DELETE FROM fork_gate");
    let fresh = "INSERT INTO threads (id, workspace_id, profile_id, forked_from, forked_turn, ai, created_at)
         VALUES ('#g', '#w', '#p', '#a', 1, '{\"all\":\"allow\"}', '@9')";
    let other = format!(
        "{fresh}; {}; {}; {}",
        open("g"),
        ended("g", 3, 1),
        ended("g", 2, 2)
    );
    db.accept(&format!(
        "BEGIN; {other}; {}; DELETE FROM fork_gate; COMMIT",
        said("g")
    ));
    db.accept(
        "INSERT INTO threads (id, workspace_id, profile_id, forked_from, forked_turn, ai, created_at)
         VALUES ('#h', '#w', '#p', '#a', 1, '{\"all\":\"allow\"}', '@9')",
    );
    for (code, sql) in [("ACZ-6", ended("a", 2, 3)), ("ACZ-3", said("a"))] {
        db.refuse(
            code,
            &format!("BEGIN; {}; {sql}; DELETE FROM fork_gate; COMMIT", open("h")),
        );
    }
}

/// ACZ-9の例外。口を開けた間だけ、文を消せる
#[test]
fn records_are_erased_only_through_the_gate() {
    let db = Db::with_request();
    db.accept(&format!(
        "{SAY} VALUES ('#e1', '#a', 1, 'agent', '@5', '秘密')"
    ));
    db.accept(&format!(
        "{SAY} VALUES ('#e2', '#a', 1, 'agent', '@5', '秘密')"
    ));
    db.accept("INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at) VALUES ('#a', 1, '{\"x\":\"秘密\"}', 'agent', 1, 0, 1, '@5')");
    let open = "BEGIN; INSERT INTO erase_gate DEFAULT VALUES";
    let close = "DELETE FROM erase_gate; COMMIT";
    let erase = "UPDATE events SET text = '［消去］'; UPDATE messages SET body = '［消去］';
                 UPDATE turn_inputs SET body = '［消去］'; UPDATE notes SET content = '{}'";

    // 閉め忘れると確定できず、何も変わらない
    db.refuse("FOREIGN KEY", &format!("{open}; {erase}; COMMIT"));
    db.refuse("FOREIGN KEY", "INSERT INTO erase_gate DEFAULT VALUES");
    // 参照の先を作って、開けたままにすることもできない
    db.refuse("CHECK", "INSERT INTO erase_gate VALUES (2, 2)");
    db.refuse("CHECK", "INSERT INTO erase_gate VALUES (1, 1)");
    // 開けていても、消してよいのは文だけ
    for sql in [
        "UPDATE events SET turn = 2",
        "UPDATE events SET kind = 'user'",
        "UPDATE messages SET from_thread = '#c'",
        "UPDATE turn_inputs SET kind = 'resume'",
        "UPDATE notes SET version = 2",
        "DELETE FROM messages",
        "DELETE FROM turns",
    ] {
        db.refuse("ACZ-", &format!("{open}; {sql}; {close}"));
    }

    db.accept(&format!("{open}; {erase}; {close}"));
    assert!(!db.dump().join("\n").contains("秘密"));
    db.refuse("ACZ-9", "UPDATE events SET text = 'x'");

    // 会話を消す。消した後の番号も、前より大きい
    db.accept(&format!(
        "{open}; DELETE FROM events; DELETE FROM turn_inputs; DELETE FROM notes; {close}"
    ));
    db.accept(&format!(
        "{SAY} VALUES ('#e3', '#a', 1, 'agent', '@5', 'x')"
    ));
    let seq: i64 =
        db.0.query_row("SELECT seq FROM events", [], |row| row.get(0))
            .unwrap();
    assert_eq!(seq, 3);
}

#[test]
fn a_large_result_is_whole_or_absent() {
    let db = Db::with_request();
    let add = |kind: &str, text: &str, head: &str, tail: &str, size: &str, digest: &str| {
        format!(
            "INSERT INTO events (id, thread_id, turn, kind, at, text, result_head, result_tail,
                 result_size, result_digest)
             VALUES ('#e', '#a', 1, '{kind}', '@5', {text}, {head}, {tail}, {size}, {digest})"
        )
    };
    let (none, digest, long) = ("NULL", "zeroblob(32)", format!("'{}'", "x".repeat(4097)));
    let whole = "large_result_is_whole";
    db.refuse(whole, &add("agent", none, "'h'", "'t'", "16385", digest));
    db.refuse(
        whole,
        &add("tool_result", "'x'", "'h'", "'t'", "16385", digest),
    );
    db.refuse(
        whole,
        &add("tool_result", none, none, "'t'", "16385", digest),
    );
    db.refuse(
        whole,
        &add("tool_result", none, "'h'", none, "16385", digest),
    );
    db.refuse(whole, &add("tool_result", none, "'h'", "'t'", none, digest));
    db.refuse(
        whole,
        &add("tool_result", none, "'h'", "'t'", "16384", digest),
    );
    db.refuse(
        whole,
        &add("tool_result", none, "'h'", "'t'", "16385", none),
    );
    db.refuse(
        whole,
        &add("tool_result", none, "'h'", "'t'", "16385", "zeroblob(31)"),
    );
    db.refuse(
        whole,
        &add("tool_result", none, &long, "'t'", "16385", digest),
    );
    db.refuse(
        whole,
        &add("tool_result", none, "'h'", &long, "16385", digest),
    );
    let sized = |bytes: usize| format!("'{}'", "x".repeat(bytes));
    db.refuse(
        "small_result_fits",
        &add("tool_result", &sized(16_385), none, none, none, none),
    );
    db.accept(&add("tool_result", none, "'h'", "'t'", "16385", digest));
    db.accept(&add("tool_result", &sized(16_384), none, none, none, none).replace("'#e'", "'#f'"));
}

/// ACZ-21の土台：版は増えるだけで、保存した版は変わらない
#[test]
fn a_note_keeps_its_versions() {
    let db = Db::with_request();
    let add = |version: u32, content: &str, author: &str, turn: &str| {
        format!(
            "INSERT OR REPLACE INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at)
             VALUES ('#a', {version}, '{content}', '{author}', {turn}, {turn}, 0, '@5')"
        )
    };
    db.accept(&add(1, "{}", "agent", "1"));
    db.accept(&add(2, "{}", "user", "NULL"));
    db.refuse("ACZ-21", &add(2, "{\"x\":1}", "agent", "1"));
    db.refuse("ACZ-21", &add(1, "{\"x\":1}", "agent", "1"));
    db.refuse("agent_note_has_turn", &add(3, "{}", "agent", "NULL"));
    db.refuse("CHECK", &add(3, "[]", "agent", "1"));
    let sized = |bytes: usize| format!("{{\"x\":\"{}\"}}", "x".repeat(bytes - 8));
    db.refuse("note_is_short", &add(3, &sized(32_769), "agent", "1"));
    db.accept(&add(3, &sized(32_768), "agent", "1"));
    // 利用者の版も、直す前の版の、値の元を持てる。片方だけは持てない
    db.accept(&add(4, "{}", "user", "1"));
    let half = add(5, "{}", "user", "1").replace("1, 1, 0,", "1, NULL, 0,");
    db.refuse("agent_note_has_turn", &half);
    // 値の元は、この会話のTurnか、書いた会話を挙げたTurn
    db.refuse("ACZ-24", &add(5, "{}", "agent", "77"));
    let of = |thread: &str, turn: &str| {
        let own = add(5, "{}", "agent", turn);
        let own = own.replace("reflected, at)", "reflected, at, written_thread)");
        own.replace("'@5')", &format!("'@5', {thread})"))
    };
    db.refuse("FOREIGN KEY", &of("'#b'", "77"));
    db.refuse(
        "note_of_another_has_turn",
        &of("'#b'", "NULL").replace("'agent'", "'user'"),
    );
    db.refuse("ACZ-9", "UPDATE notes SET content = '{}'");
    db.refuse("ACZ-9", "DELETE FROM notes");
}
