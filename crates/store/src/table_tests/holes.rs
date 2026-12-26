//! 元に戻せない誤り。判断を間違えて書いても、DBが断ること。
//!
//! 二度届く、入力が消える、送れない内容が送れるように見える、前の会話を続ける、の四つを見る。

use super::{COMPLETE, Db, RECEIVE, SEND, message};

const INTERRUPT: &str = "UPDATE turns SET state = 'interrupted', why = 'failed', ended_at = '@4'";

const RETURN: &str =
    "UPDATE turns SET state = 'waiting', returned = 1, sent_at = NULL, tokens = NULL,
         answer_order = NULL, included = NULL";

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
        "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, delivery, token, steer_state,
             created_at)
         VALUES ('#{id}', '#a', {turn}, 'user', '差し込み', 'steer', 't', '{state}', '@5')"
    )
}

fn change(id: &str, set: &str) -> String {
    format!("UPDATE turn_inputs SET {set} WHERE id = '#{id}'")
}

fn to_waiting(turn: u32) -> String {
    format!("turn = {turn}, delivery = 'with_turn', token = NULL, steer_state = NULL")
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
        db.refuse("ACZ-2", &change(id, "token = 'other'"));
        db.refuse("ACZ-2", &change(id, &to_waiting(1)));
        db.refuse("ACZ-2", &change(id, &to_waiting(2)));
        db.refuse("ACZ-2", &change(id, "turn = 2"));
    }
    // 送り直しは、不明にしたものだけ
    db.accept(&steer("s3", 1, "saving"));
    db.refuse("ACZ-2", &change("s3", "steer_state = 'resent'"));
    db.refuse(
        "ACZ-2",
        &change("s3", "steer_state = 'read', token = 'other'"),
    );
    db.accept(&change("s3", "steer_state = 'unknown'"));
    db.refuse("ACZ-2", &change("s3", "steer_state = 'saving'"));
    // 一緒に送った入力を、差し込みだったことにして移すこともできない
    let disguised = "delivery = 'steer', token = 't', steer_state = 'saving', carried = 1";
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
    let numbered = to_waiting(2).replace("token = NULL, ", "");
    db.refuse("ACZ-2", &change("s1", &numbered));
    // 一緒に送った入力は、応答中のTurnから待ちへ戻せない
    db.refuse("ACZ-2", &change("ia1", "turn = 2"));
    db.accept(&change("s1", &to_waiting(2)));

    // 途中で終わったTurnの差し込みは、届いたかもしれない
    db.accept(&steer("s2", 1, "saving"));
    db.accept(&on(INTERRUPT, 1));
    db.refuse("ACZ-2", &change("s2", &to_waiting(2)));
}

/// 読まれなかった差し込みをまとめた、送信済みのTurn（T6）
fn carried(number: u32, tokens: &str) -> String {
    format!(
        "INSERT INTO turns (thread_id, number, state, created_at, sent_at, tokens, answer_order)
         VALUES ('#a', {number}, 'sent', '@6', '@6', '{tokens}', {number} * 10)"
    )
}

/// ACZ-2：送信済みの新しいTurnへ移せるのは、完了したTurnの、読まれなかった差し込みだけ。番号は残す
#[test]
fn only_an_unread_steer_is_carried_over() {
    let db = Db::new();
    db.answering("a", 1);
    db.accept(&steer("cut", 1, "saving"));
    db.accept(&on(INTERRUPT, 1));
    db.answering("a", 2);
    db.accept(&steer("read", 2, "saving"));
    db.accept(&steer("left", 2, "saving"));
    db.accept(&change("read", "steer_state = 'read'"));
    db.accept(&on(COMPLETE, 2));
    db.accept(&carried(3, "[\"t\"]"));
    let carry = "turn = 3, delivery = 'with_turn', steer_state = NULL, carried = 0";
    db.refuse("ACZ-2", &change("cut", carry));
    db.refuse("ACZ-2", &change("read", carry));
    db.refuse("ACZ-2", &change("left", "turn = 3"));
    db.refuse("ACZ-2", &change("left", &format!("{carry}, token = NULL")));
    db.refuse(
        "ACZ-2",
        &change("left", &format!("{carry}, token = 'other'")),
    );
    db.accept(&change("left", carry));

    // 受領した後のTurnには、もう入れない
    db.accept(&on(COMPLETE, 3).replace("SET", "SET received_at = '@6',"));
    db.answering("a", 4);
    db.accept(&steer("late", 4, "saving"));
    db.accept(&on(COMPLETE, 4));
    db.accept(&carried(5, "[\"t\"]"));
    db.accept(&on(RECEIVE, 5));
    db.refuse("ACZ-2", &change("late", &carry.replace('3', "5")));
}

/// ACZ-2：番号の合わないTurnへは移せない。完了の知らせと照らし合わせられなくなる
#[test]
fn a_carried_input_matches_a_token_of_its_turn() {
    let db = Db::new();
    db.answering("a", 1);
    db.accept(&steer("s", 1, "saving"));
    db.accept(&on(COMPLETE, 1));
    db.accept(&carried(2, "[\"other\"]"));
    let carry = "turn = 2, delivery = 'with_turn', steer_state = NULL, carried = 0";
    db.refuse("ACZ-2", &change("s", carry));

    // ほかの入力の番号に替えることもできない
    let db = Db::new();
    db.answering("a", 1);
    db.accept(&steer("s", 1, "saving"));
    db.accept(&on(COMPLETE, 1));
    db.accept(&carried(2, "[\"t\", \"u\"]"));
    db.refuse("ACZ-2", &change("s", &format!("{carry}, token = 'u'")));
    db.accept(&change("s", carry));
}

/// T5：まとめたTurnの一部だけが受領されたら、残りは、そのTurnへの「差し込み中」になる。
/// 受領した後と、普通のTurnでは、この書き換えはできない（ACZ-2）
#[test]
fn only_an_unreceived_part_of_a_carried_turn_becomes_a_steer() {
    let db = Db::new();
    let token = |id: &str| steer(id, 1, "saving").replace("'t'", &format!("'{id}'"));
    db.answering("a", 1);
    ["s1", "s2"].iter().for_each(|id| db.accept(&token(id)));
    db.accept(&on(COMPLETE, 1));
    db.accept(&carried(2, "[\"s1\", \"s2\"]"));
    for id in ["s1", "s2"] {
        db.accept(&change(
            id,
            "turn = 2, delivery = 'with_turn', steer_state = NULL, carried = 0",
        ));
    }
    let back = "delivery = 'steer', steer_state = 'saving', carried = 1";
    db.refuse("ACZ-2", &change("s2", &back.replace("saving", "read")));
    // 引き継いだ残りか、新しく差し込んだものかを、取り違えない
    let fresh = "delivery = 'steer', steer_state = 'saving'";
    db.refuse("ACZ-2", &change("s2", fresh));
    db.refuse("ACZ-2", &change("s2", &format!("{back}, token = 's1'")));
    db.refuse("ACZ-2", &change("s2", &format!("{back}, turn = 1")));
    // 残りを変えないまま受領すると、読まれていない入力が、読まれたように見える（ACZ-3）
    let received = on(&format!("{RECEIVE}, tokens = '[\"s1\"]'"), 2);
    db.refuse("received_one_token", &on(RECEIVE, 2));
    db.refuse("ACZ-3", &received);
    db.accept(&change("s2", back));
    db.refuse("ACZ-2", &change("s2", "carried = 0"));
    db.refuse(
        "ACZ-2",
        &change("s2", "steer_state = 'unknown', carried = 0"),
    );
    db.accept(&received);
    // 受領した入力は、受領していない形に戻らない
    db.refuse("ACZ-2", &change("s1", back));

    // まとめていないTurnの入力は、番号を付けても差し込みにならない
    db.accept(&change("s2", "steer_state = 'read'"));
    db.accept(&on(COMPLETE, 2));
    db.waiting("a", 3);
    db.refuse("ACZ-2", &change("ia3", "token = 'x'"));
    let numbered = put("n", 3).replace("body,", "body, token,");
    db.refuse("ACZ-3", &numbered.replace("'入力',", "'入力', 'x',"));
    db.accept(&on(SEND, 3));
    db.refuse("ACZ-2", &change("ia3", &format!("{back}, token = 'x'")));
}

/// ACZ-3：引き継いだ入力を不明にしないまま中断すると、どれも読まれたように見える（T7）
#[test]
fn a_carried_turn_is_not_cut_while_its_inputs_look_read() {
    let db = Db::new();
    db.answering("a", 1);
    db.accept(&steer("s", 1, "saving"));
    db.accept(&on(COMPLETE, 1));
    db.accept(&carried(2, "[\"t\"]"));
    db.accept(&change(
        "s",
        "turn = 2, delivery = 'with_turn', steer_state = NULL, carried = 0",
    ));
    db.refuse("ACZ-3", &on(INTERRUPT, 2));
    let doubt = "delivery = 'steer', steer_state = 'unknown', carried = 1";
    db.refuse("ACZ-2", &change("s", &format!("{doubt}, token = 'x'")));
    db.refuse(
        "ACZ-2",
        &change("s", &doubt.replace("carried = 1", "carried = 0")),
    );
    db.accept(&change("s", doubt));
    db.accept(&on(INTERRUPT, 2));

    // 引き継いだものは、もう届いている。書いていないことはあり得ないので、待ちには戻らない
    db.waiting("a", 3);
    let back = format!("{}, carried = 0", to_waiting(3));
    db.refuse("ACZ-2", &change("s", &back));
}

/// ACZ-2：不明の差し込みが戻れるのは、準備中でない待ちのTurnだけ。番号は空ける
#[test]
fn an_unwritten_steer_returns_only_to_an_open_waiting_turn() {
    let db = Db::new();
    db.answering("a", 1);
    for id in ["s1", "s2"] {
        db.accept(&steer(id, 1, "saving"));
        db.accept(&change(id, "steer_state = 'unknown'"));
    }
    db.accept(&on(COMPLETE, 1));
    db.waiting("a", 2);
    let numbered = to_waiting(2).replace("token = NULL, ", "");
    db.refuse("ACZ-2", &change("s1", &numbered));
    db.refuse("ACZ-2", &change("s1", "turn = 2"));
    // 準備を終えた一覧にない入力が、送ったことになってしまう
    db.accept(&on("UPDATE turns SET prep_id = '#p1'", 2));
    db.refuse("ACZ-2", &change("s1", &to_waiting(2)));
    db.accept(&on("UPDATE turns SET prep_id = NULL", 2));
    db.accept(&change("s1", &to_waiting(2)));

    // まとめたTurnへは移せない。読まれなかったと確かめたものだけが移る
    db.accept(&on(SEND, 2));
    db.accept(&on(RECEIVE, 2));
    db.accept(&on(COMPLETE, 2));
    db.accept(&carried(3, "[\"t\"]"));
    let carry = "turn = 3, delivery = 'with_turn', steer_state = NULL";
    db.refuse("ACZ-2", &change("s2", carry));
}

/// ACZ-2：全部が受領されたか、届いたか分からないTurnの入力は、「差し込み中」に戻らない
#[test]
fn a_carried_input_does_not_go_back_after_the_turn_moved_on() {
    let db = Db::new();
    let into = |number: u32| {
        format!("turn = {number}, delivery = 'with_turn', steer_state = NULL, carried = 0")
    };
    let back = "delivery = 'steer', steer_state = 'saving', carried = 1";
    let received = format!("{RECEIVE}, tokens = '[\"t\"]'");
    let unknown = "UPDATE turns SET state = 'unknown'";
    for (number, next) in [(1, received.as_str()), (3, unknown)] {
        db.answering("a", number);
        let id = format!("s{number}");
        db.accept(&steer(&id, number, "saving"));
        db.accept(&on(COMPLETE, number));
        db.accept(&carried(number + 1, "[\"t\", \"u\"]"));
        db.accept(&change(&id, &into(number + 1)));
        db.accept(&on(next, number + 1));
        db.refuse("ACZ-2", &change(&id, back));
        if number == 1 {
            db.accept(&on(COMPLETE, 2));
        }
    }
}

/// ACZ-2：まとめたTurnが待ちに戻ったら、番号を空ける（T8）
#[test]
fn a_carried_turn_can_return_to_waiting() {
    let db = Db::new();
    db.answering("a", 1);
    db.accept(&steer("s", 1, "saving"));
    db.accept(&on(COMPLETE, 1));
    db.accept(&carried(2, "[\"t\"]"));
    db.accept(&change(
        "s",
        "turn = 2, delivery = 'with_turn', steer_state = NULL, carried = 0",
    ));
    db.refuse("ACZ-2", &change("s", "token = NULL"));
    db.accept(&on(RETURN, 2));
    // 前の番号を残したまま送り直すと、前に送ったプロセスの知らせと取り違える
    db.refuse("ACZ-2", &on(SEND, 2));
    db.refuse(
        "ACZ-2",
        &change(
            "s",
            "delivery = 'steer', steer_state = 'saving', carried = 1",
        ),
    );
    db.accept(&change("s", "token = NULL"));
    db.accept(&change("s", "withdrawn_at = '@7'"));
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
    // 新しく差し込んだものを、引き継いだものとして足すこともできない
    let as_carried = steer("x", 2, "saving").replace("steer_state,", "steer_state, carried,");
    let as_carried = as_carried.replace("'saving',", "'saving', 1,");
    db.refuse("ACZ-3", &as_carried);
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
                     answer_order, included, session_id)
                 VALUES ('#a', 2, 'sent', '@1', '@1', '@1', '[1]', 1, '[]', '{other}')"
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

/// 番号の範囲の列として、形が正しくないもの。1と2だけが先に応答しているときに使う
const BAD_RANGES: [&str; 16] = [
    "[1]",
    "[[1]]",
    "[[1,2,3]]",
    "[[2,1]]",
    "[[\"1\",2]]",
    "[[1.0,2]]",
    "[[1,\"2\"]]",
    "[[1,2.0]]",
    "[null]",
    "[\"1\"]",
    // 重なる、順番が違う、続いているのに分かれている
    "[[1,2],[2,2]]",
    "[[2,2],[1,1]]",
    "[[1,1],[2,2]]",
    // ない番号、0、先に応答していない番号が、間に入る
    "[[9,9]]",
    "[[0,1]]",
    "[[1,3]]",
];

/// ACZ-24：会話に入っていたTurnと、応答した順は、送ると決めるときに決まる。後から変えると、
/// 「送れない」の引き継ぎが漏れる
#[test]
fn what_a_talk_included_is_fixed_when_sent() {
    let db = Db::new();
    db.completed("a", 1);
    db.completed("a", 2);
    ["3", "4", "5"]
        .iter()
        .for_each(|n| db.waiting("a", n.parse().unwrap()));
    // 番号4が先に応答する。3は、番号は前でも、まだ会話に入っていない
    let send = |included: &str| format!("{SEND}, included = '{included}'");
    for bad in BAD_RANGES {
        db.refuse("included", &on(&send(bad), 4));
    }
    for bad in ["{}", "[[1,2],]", "1"] {
        assert!(db.run(&on(&send(bad), 4)).is_err(), "{bad}");
    }
    db.refuse("included", &on(&send("[[4,4]]"), 4));
    db.accept(&on(&send("[[1,2]]"), 4));
    for set in ["included = '[]'", "included = NULL", "answer_order = 9"] {
        db.refuse("ACZ-24", &on(&format!("UPDATE turns SET {set}"), 4));
    }
    db.accept(&on(RECEIVE, 4));
    db.accept(&on(COMPLETE, 4));
    db.refuse("included", &on(&send("[[1,4]]"), 3));
    db.accept(&on(&send("[[1,2],[4,4]]"), 3));
    db.accept(&on(RECEIVE, 3));
    db.accept(&on(COMPLETE, 3));
    for set in ["included = '[[1,2]]'", "answer_order = 9"] {
        db.refuse("ACZ-24", &on(&format!("UPDATE turns SET {set}"), 3));
    }
    // 記録がないのは「すべて入っていた」の意味なので、後から足すと緩む
    db.refuse("ACZ-24", &on("UPDATE turns SET included = '[]'", 1));
    db.accept(&on(&send("[[1,4]]"), 5));
}

/// ACZ-24：自分から始まる応答（T14）も、会話に入っていたTurnを必ず書く
#[test]
fn a_self_started_answer_records_its_talk() {
    let db = Db::new();
    db.completed("a", 1);
    db.completed("a", 2);
    db.waiting("a", 3);
    let own = |included: &str, order: &str| {
        format!(
            "INSERT INTO turns (thread_id, number, state, created_at, sent_at, received_at, tokens,
                 answer_order, included)
             VALUES ('#a', 4, 'sent', '@6', '@6', '@6', '[1]', {order}, {included})"
        )
    };
    for bad in BAD_RANGES {
        db.refuse("included", &own(&format!("'{bad}'"), "3"));
    }
    db.refuse("included", &own("'[[1,4]]'", "3"));
    db.refuse("ACZ-24", &own("NULL", "3"));
    db.refuse("ACZ-24", &own("'[]'", "2"));
    db.refuse("state_has_its_times", &own("'[]'", "NULL"));
    db.accept(&own("'[[1,2]]'", "3"));
}

/// 応答した順は、Threadごとに増える。待ちに戻して送り直すと、新しい順になる
#[test]
fn the_order_of_answers_only_grows() {
    let db = Db::new();
    db.waiting("a", 1);
    db.waiting("a", 2);
    db.refuse(
        "state_has_its_times",
        &on("UPDATE turns SET answer_order = 1", 1),
    );
    db.refuse(
        "state_has_its_times",
        &on("UPDATE turns SET included = '[]'", 1),
    );
    let send = |order: &str| {
        format!(
            "UPDATE turns SET state = 'sent', sent_at = '@2', tokens = '[1]', answer_order = {order}"
        )
    };
    db.refuse("state_has_its_times", &on(&send("NULL"), 1));
    db.refuse("CHECK", &on(&send("0"), 1));
    db.accept(&on(&send("5"), 1));
    db.refuse(
        "state_has_its_times",
        &on(
            "UPDATE turns SET state = 'waiting', sent_at = NULL, tokens = NULL",
            1,
        ),
    );
    db.accept(&on(RETURN, 1));
    db.accept(&on(&send("6"), 2));
    db.accept(&on(INTERRUPT, 2));
    db.refuse("ACZ-24", &on(&send("5"), 1));
    db.refuse(
        "ACZ-24",
        &on(&send("6"), 1).replace("UPDATE", "UPDATE OR REPLACE"),
    );
    db.accept(&on(&send("7"), 1));
    // 別のThreadの順とは関係がない
    db.waiting("b", 1);
    db.accept(&format!("{} WHERE thread_id = '#b'", send("1")));
}

/// 計画した停止を続けた印は、戻せない。戻すと、起動のたびに「再開」が作られる
#[test]
fn a_planned_stop_is_resumed_once() {
    let db = Db::new();
    db.answering("a", 1);
    db.answering("b", 1);
    db.refuse(
        "resumed_after_a_stop",
        &on("UPDATE turns SET resumed = 1", 1),
    );
    db.accept(&INTERRUPT.replace("failed", "planned_stop"));
    db.accept(&on("UPDATE turns SET resumed = 1", 1));
    db.refuse("ACZ-2", &on("UPDATE turns SET resumed = 0", 1));
    // 利用上限の続きも同じ
    let db = Db::new();
    db.answering("a", 1);
    db.accept(&INTERRUPT.replace("failed", "usage_limit"));
    db.accept(&on("UPDATE turns SET resumed = 1", 1));
    db.refuse("ACZ-2", &on("UPDATE turns SET resumed = 0", 1));
}

/// わけは、終わらせるのと同じ保存でだけ書ける
#[test]
fn an_end_note_is_written_with_the_end_and_stays() {
    let db = Db::new();
    db.answering("a", 1);
    let note = |note: &str| on(&format!("UPDATE turns SET end_note = '{note}'"), 1);
    db.refuse("note_after_the_end", &note("まだ"));
    let end = |note: &str| format!("{INTERRUPT}, end_note = {note}");
    db.refuse("note_after_the_end", &end("''"));
    db.refuse("note_after_the_end", &end("printf('%2049d', 1)"));
    db.accept(&end("printf('%2048d', 1)"));
    db.refuse("ACZ-6", &note("別のわけ"));
    db.refuse("ACZ-6", &on("UPDATE turns SET end_note = NULL", 1));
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

/// ACZ-13：会話に残る催促がある間は、印を戻さない。その催促を読んだTurnが取り消されたら、戻せる
#[test]
fn a_reminder_mark_stays_while_the_reminder_is_in_the_talk() {
    let db = Db::with_request();
    let clear = "UPDATE messages SET reminded_at = NULL WHERE id = '#m'";
    let turn = "WHERE thread_id = '#b' AND number = 2";
    db.accept("UPDATE messages SET reminded_at = '@6' WHERE id = '#m'");
    db.waiting("b", 2);
    db.accept(
        "INSERT INTO turn_inputs (id, thread_id, turn, kind, message_id, created_at)
         VALUES ('#r', '#b', 2, 'reminder', '#m', '@5')",
    );
    db.refuse("ACZ-13", clear);
    for step in [SEND, RECEIVE, COMPLETE] {
        db.accept(&format!("{step} {turn}"));
    }
    db.refuse("ACZ-13", clear);
    db.accept(&format!("UPDATE turns SET undone = 1 {turn}"));
    db.accept(clear);
}

/// ACZ-29：済んだ操作は、相手の履歴から消えたと分かったときだけ、送り直せる
#[test]
fn a_finished_operation_is_not_sent_again() {
    let db = Db::new();
    db.accept(
        "INSERT INTO outbox VALUES ('#o', 'wmh', 'x', '{\"a\":1}', 'x', NULL, 'done', '{}', '@1', '@2')",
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
    db.completed("a", 2);
    db.completed("a", 3);
    let add = |turns: &str| {
        format!(
            "INSERT OR REPLACE INTO clearances (id, thread_id, provider, turns, denials, actor, at)
             VALUES ('#k', '#a', 'codex', '{turns}', '[]', 'user', '@6')"
        )
    };
    db.waiting("a", 4);
    for bad in BAD_RANGES.iter().filter(|bad| **bad != "[[1,3]]") {
        db.refuse("clearances: turns", &add(bad));
    }
    // まだ送っていないTurnは、見て許すことができない
    db.refuse("clearances: turns", &add("[[1,4]]"));
    for bad in ["[]", "{}", "1", "[[1,1],]"] {
        assert!(db.run(&add(bad)).is_err(), "{bad}");
    }
    // 番号の続きでなくてよい
    db.accept(&add("[[1,1],[3,3]]"));
    db.refuse("ACZ-24", &add("[[1,1]]"));
    db.refuse("ACZ-24", "UPDATE clearances SET provider = 'agy'");
    db.refuse("ACZ-24", "UPDATE clearances SET turns = '[[1,3]]'");
    db.refuse("ACZ-24", "UPDATE clearances SET denials = '[1]'");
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
    // 版や箇所を付けると、同じ知らせを二つに数える。64は「@」
    let marked = add("ruling").replace("question/1'", "question/1' || char(64) || '2'");
    db.refuse("CHECK", &marked);
    db.refuse(
        "CHECK",
        &add("ruling").replace("wmh:question/1", "wmh:doc/1"),
    );
}

/// ACZ-30：届ける相手のThreadがなく、利用者にだけ示した知らせも、一度だけ
#[test]
fn a_ruling_shown_only_to_the_user_is_shown_once() {
    let db = Db::new();
    let add = |to: &str, about: &str| {
        format!(
            "INSERT OR REPLACE INTO delivered (op_id, target_ref, thread_id, about, at)
             VALUES ('op', 'wmh:question/1', {to}, '{about}', '@1')"
        )
    };
    db.accept(&add("NULL", "ruling"));
    db.refuse("ACZ-30", &add("NULL", "ruling"));
    // 担当が戻ってThreadに届けるのは、別の知らせ
    db.accept(&add("'#a'", "ruling"));
    db.accept(&add("NULL", "vanished"));
    db.refuse("ACZ-30", "UPDATE delivered SET thread_id = '#b'");

    // トリガーがなくても、一意の索引が守る
    db.accept("DROP TRIGGER delivered_once");
    let plain = add("NULL", "ruling").replace("OR REPLACE", "");
    db.refuse("UNIQUE", &plain);
}

/// 続きをする新しいThreadは、一度だけ決まり、輪にも、合流にもならない。
/// 間違うと、届いていない判断が、届けたものとして数えられる（ACZ-48の土台）
#[test]
fn a_thread_is_continued_once_and_never_in_a_ring() {
    let db = Db::new();
    db.accept(
        "INSERT INTO threads (id, workspace_id, profile_id, ai, created_at)
         VALUES ('#d', '#w', '#p', '{\"all\":\"allow\"}', '@1')",
    );
    let go = |from: &str, to: &str| {
        format!("UPDATE OR REPLACE threads SET continued_by = {to} WHERE id = '#{from}'")
    };
    db.refuse("続き", &go("a", "'#a'"));
    db.accept(&go("a", "'#b'"));
    db.refuse("続き", &go("a", "'#c'"));
    db.refuse("続き", &go("a", "NULL"));
    db.refuse("続き", &go("b", "'#a'"));
    // 二つのThreadの続きを、一つのThreadがすることはない
    db.refuse("続き", &go("c", "'#b'"));
    db.accept(&go("b", "'#c'"));
    db.refuse("続き", &go("c", "'#a'"));
    db.refuse("続き", &go("c", "'#b'"));
    db.refuse("FOREIGN KEY", &go("c", "'#none'"));
    db.accept(&go("c", "'#d'"));
    // 作るときに付けることもできない。先に続く相手が決まっていることはない
    db.refuse(
        "続き",
        "INSERT INTO threads (id, workspace_id, profile_id, ai, created_at, continued_by)
         VALUES ('#e', '#w', '#p', '{\"all\":\"allow\"}', '@1', '#d')",
    );
}

/// ACZ-2、ACZ-3：別のThreadへ移した入力は、送り直しとは分ける。移せるのは、取り下げたものだけで、一度だけ
#[test]
fn an_input_is_moved_to_another_thread_once() {
    let db = Db::new();
    db.waiting("a", 1);
    db.waiting("b", 1);
    let moved = |id: &str, thread: &str, resent: &str| {
        format!(
            "INSERT OR REPLACE INTO turn_inputs
                 (id, thread_id, turn, kind, body, moved_from, resent_from, created_at)
             VALUES ('#{id}', '#{thread}', 1, 'user', '入力', '#ia1', {resent}, '@5')"
        )
    };
    db.refuse("ACZ-2", &moved("m1", "b", "NULL"));
    db.accept("UPDATE turn_inputs SET withdrawn_at = '@6' WHERE id = '#ia1'");
    db.refuse("ACZ-2", &moved("m1", "b", "'#ib1'"));
    db.accept(&moved("m1", "b", "NULL"));
    db.refuse("ACZ-3", &moved("m2", "b", "NULL"));
    db.refuse("ACZ-9", &change("m1", "moved_from = NULL"));

    // 送り直しだった入力を移しても、元が読まれたかもしれないことは残る
    db.accept(
        "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, resent_from, created_at)
         VALUES ('#r', '#b', 1, 'user', '入力', '#ib1', '@5')",
    );
    db.accept(&change("r", "withdrawn_at = '@6'"));
    db.waiting("c", 1);
    let again = moved("m3", "c", "NULL").replace("'#ia1'", "'#r'");
    db.refuse("ACZ-2", &again);
    db.accept(&again.replace("NULL", "'#ib1'"));
    // 送り直しそのものは、やはり一度だけ
    db.refuse(
        "ACZ-3",
        "INSERT OR REPLACE INTO turn_inputs (id, thread_id, turn, kind, body, resent_from, created_at)
         VALUES ('#r2', '#b', 1, 'user', '入力', '#ib1', '@5')",
    );
}
