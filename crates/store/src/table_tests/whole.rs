//! 設計にある正しい操作が、すべて保存できること。守りが、正しい操作まで断らないことを見る。
//!
//! 保存の順番は、`acz-rules` が返す順番に合わせてある。

use super::{COMPLETE, Db, RECEIVE, SEND, message};

fn of(update: &str, thread: &str, number: u32) -> String {
    format!("{update} WHERE thread_id = '#{thread}' AND number = {number}")
}

fn open(thread: &str, number: u32) -> String {
    format!(
        "INSERT INTO turns (thread_id, number, state, created_at)
         VALUES ('#{thread}', {number}, 'waiting', '@1')"
    )
}

/// `columns` と `values` で列を足した入力
fn input(id: &str, thread: &str, turn: u32, kind: &str, columns: &str, values: &str) -> String {
    format!(
        "INSERT INTO turn_inputs (id, thread_id, turn, kind, created_at{columns})
         VALUES ('#{id}', '#{thread}', {turn}, '{kind}', '@5'{values})"
    )
}

fn mail(id: &str, to: &str, turn: u32, kind: &str, from: &str, message: &str) -> String {
    let columns = ", from_thread, message_id, written_turn, written_reads";
    input(
        id,
        to,
        turn,
        kind,
        columns,
        &format!(", '#{from}', '#{message}', 1, 0"),
    )
}

fn once(all: &[&str]) -> String {
    format!("BEGIN; {}; COMMIT", all.join("; "))
}

const PREPARE: &str = "UPDATE turns SET prep_id = '#p1'";
const CLEAR: &str = "UPDATE turns SET prep_id = NULL";
const RETURN: &str =
    "UPDATE turns SET state = 'waiting', returned = 1, sent_at = NULL, tokens = NULL,
         answer_order = NULL, included = NULL";
const UNKNOWN: &str = "UPDATE turns SET state = 'unknown'";

fn stopped(why: &str) -> String {
    format!("UPDATE turns SET state = 'interrupted', why = '{why}', ended_at = '@6'")
}

/// T1〜T8、T10、T11
#[test]
fn a_turn_is_sent_returned_lost_and_sent_again() {
    let db = Db::new();
    db.accept(&once(&[
        &open("a", 1),
        &input("i", "a", 1, "user", ", body", ", '入力'"),
    ]));
    db.accept(&of(PREPARE, "a", 1));
    let give = |position: u32| {
        format!(
            "INSERT INTO given_items (thread_id, turn, position, how, ref)
             VALUES ('#a', 1, {position}, 'given', 'wmh:task/1')"
        )
    };
    db.accept(&once(&[&of(SEND, "a", 1), &give(1)]));
    // T8。渡したものの一覧は残し、次は続きの番号から足す
    db.accept(&of(RETURN, "a", 1));
    db.accept(&of(PREPARE, "a", 1));
    db.refuse("ACZ-24", &once(&[&of(SEND, "a", 1), &give(1)]));
    db.accept(&once(&[&of(SEND, "a", 1), &give(2)]));
    // T10、T11
    db.accept(&of(UNKNOWN, "a", 1));
    let again = input("r", "a", 2, "user", ", body, resent_from", ", '入力', '#i'");
    db.accept(&once(&[
        &of(&stopped("decided"), "a", 1),
        &open("a", 2),
        &again,
    ]));
    db.accept(&of(SEND, "a", 2));
    // 受領の知らせを逃しても、番号が合えば、受領と完了を同時に付ける
    db.accept(&once(&[&of(RECEIVE, "a", 2), &of(COMPLETE, "a", 2)]));
}

/// T6、T13。差し込みが断られる、読まれずに終わる、一部だけ読まれる、分からなくなる
#[test]
fn a_steered_input_takes_every_path_of_the_design() {
    let db = Db::new();
    db.answering("a", 1);
    let steer = |id: &str, turn: u32| {
        let columns = ", body, delivery, token, steer_state";
        input(
            id,
            "a",
            turn,
            "user",
            columns,
            &format!(", 'x', 'steer', '{id}', 'saving'"),
        )
    };
    let set = |id: &str, set: &str| format!("UPDATE turn_inputs SET {set} WHERE id = '#{id}'");
    for id in ["s1", "s2", "s3", "s4"] {
        db.accept(&steer(id, 1));
    }
    let waiting = "delivery = 'with_turn', token = NULL, steer_state = NULL";
    db.accept(&once(&[
        &open("a", 2),
        &set("s1", &format!("turn = 2, {waiting}")),
    ]));

    // 読まれなかった二つをまとめた、送信済みのTurn
    let carried = |number: u32, tokens: &str| {
        format!(
            "INSERT INTO turns (thread_id, number, state, created_at, sent_at, tokens, answer_order, included)
             VALUES ('#a', {number}, 'sent', '@6', '@6', '{tokens}', {number}, '[[1,1]]')"
        )
    };
    let into = |number: u32| {
        format!("turn = {number}, delivery = 'with_turn', steer_state = NULL, carried = 0")
    };
    db.accept(&once(&[
        &set("s2", "steer_state = 'read'"),
        &of(COMPLETE, "a", 1),
        &carried(3, "[\"s3\", \"s4\"]"),
        &set("s3", &into(3)),
        &set("s4", &into(3)),
    ]));
    // T5。一つだけが受領されたので、残りは「差し込み中」になる
    db.accept(&once(&[
        &set(
            "s4",
            "delivery = 'steer', steer_state = 'saving', carried = 1",
        ),
        &of(&format!("{RECEIVE}, tokens = '[\"s3\"]'"), "a", 3),
    ]));
    // それも読まれないまま終わったので、もう一度、新しいTurnへ移す
    db.accept(&once(&[
        &of(COMPLETE, "a", 3),
        &carried(4, "[\"s4\"]"),
        &set("s4", &into(4)),
    ]));
    // まとめたTurnが、何も出さずに終わって待ちに戻る（T8）。取り下げもできる
    db.accept(&once(&[&of(RETURN, "a", 4), &set("s4", "token = NULL")]));
    db.accept(&set("s4", "withdrawn_at = '@7'"));
    db.accept(&of(&stopped("withdrawn"), "a", 4));

    // 返事がなく、不明にする。後から番号が来れば読まれたとし、来なければ送り直せる
    db.accept(&of(SEND, "a", 2));
    db.accept(&of(RECEIVE, "a", 2));
    for id in ["u1", "u2"] {
        db.accept(&steer(id, 2));
    }
    db.accept(&once(&[
        &set("u1", "steer_state = 'unknown'"),
        &set("u2", "steer_state = 'unknown'"),
        &of(&stopped("server_crash"), "a", 2),
    ]));
    db.accept(&set("u1", "steer_state = 'read'"));
    let again = input("r", "a", 5, "user", ", body, resent_from", ", 'x', '#u2'");
    db.accept(&once(&[
        &set("u2", "steer_state = 'resent'"),
        &open("a", 5),
        &again,
    ]));
}

/// T5、T6。まとめたTurnの一部が、受領の知らせのないまま、または受領した後に終わる。
/// 規則の `MarkReceived` の `rest` は、残りの入力を変えてから、Turnを受領する順で保存する
#[test]
fn a_part_of_a_carried_turn_is_received() {
    let set = |id: &str, set: &str| format!("UPDATE turn_inputs SET {set} WHERE id = '#{id}'");
    let rest = "delivery = 'steer', steer_state = 'saving', carried = 1";
    let read = "steer_state = 'read'";
    let into = |number: u32| {
        format!("turn = {number}, delivery = 'with_turn', steer_state = NULL, carried = 0")
    };
    let carried = |number: u32, tokens: &str| {
        format!(
            "INSERT INTO turns (thread_id, number, state, created_at, sent_at, tokens, answer_order, included)
             VALUES ('#a', {number}, 'sent', '@6', '@6', '{tokens}', {number}, '[[1,{}]]')",
            number - 1
        )
    };
    let three = || {
        let db = Db::new();
        db.answering("a", 1);
        for id in ["s1", "s2", "s3"] {
            let columns = ", body, delivery, token, steer_state";
            let values = format!(", 'x', 'steer', '{id}', 'saving'");
            db.accept(&input(id, "a", 1, "user", columns, &values));
        }
        db.accept(&once(&[
            &of(COMPLETE, "a", 1),
            &carried(2, "[\"s1\", \"s2\", \"s3\"]"),
            &set("s1", &into(2)),
            &set("s2", &into(2)),
            &set("s3", &into(2)),
        ]));
        db
    };
    let receive = |token: &str| of(&format!("{RECEIVE}, tokens = '[\"{token}\"]'"), "a", 2);

    // 知らせのないまま、二つ分の番号だけで完了した。残りの一つは、次のTurnへ移る
    let db = three();
    db.accept(&once(&[
        &set("s2", rest),
        &set("s3", rest),
        &receive("s1"),
        &set("s2", read),
        &of(COMPLETE, "a", 2),
        &carried(3, "[\"s3\"]"),
        &set("s3", &into(3)),
    ]));

    // 先頭でない番号が先に受領され、残りは分からないまま中断した
    let db = three();
    db.accept(&once(&[&set("s1", rest), &set("s3", rest), &receive("s2")]));
    db.accept(&set("s3", read));
    db.accept(&once(&[
        &set("s1", "steer_state = 'unknown'"),
        &of(&stopped("failed"), "a", 2),
    ]));

    // どれも受領されないまま落ちた
    let db = three();
    db.accept(&of(UNKNOWN, "a", 2));
    db.accept(&of(&stopped("decided"), "a", 2));
}

/// T7。まとめたTurnが、一つも受領しないうちに中断したら、どれも不明の差し込みとして残す。一つだけでも同じ
#[test]
fn a_carried_turn_is_cut_before_it_is_received() {
    for ids in [&["s1", "s2"][..], &["s1"]] {
        let db = Db::new();
        db.answering("a", 1);
        let set = |id: &str, set: &str| format!("UPDATE turn_inputs SET {set} WHERE id = '#{id}'");
        for id in ids {
            let columns = ", body, delivery, token, steer_state";
            let values = format!(", 'x', 'steer', '{id}', 'saving'");
            db.accept(&input(id, "a", 1, "user", columns, &values));
        }
        let tokens: Vec<String> = ids.iter().map(|id| format!("\"{id}\"")).collect();
        let carried = format!(
            "INSERT INTO turns (thread_id, number, state, created_at, sent_at, tokens, answer_order, included)
             VALUES ('#a', 2, 'sent', '@6', '@6', '[{}]', 2, '[[1,1]]')",
            tokens.join(",")
        );
        let mut save = vec![of(COMPLETE, "a", 1), carried];
        save.extend(ids.iter().map(|id| {
            set(
                id,
                "turn = 2, delivery = 'with_turn', steer_state = NULL, carried = 0",
            )
        }));
        db.accept(&once(&save.iter().map(String::as_str).collect::<Vec<_>>()));

        let mut save = vec![];
        for id in ids {
            save.push(set(
                id,
                "delivery = 'steer', steer_state = 'unknown', carried = 1",
            ));
        }
        save.push(of(&stopped("failed"), "a", 2));
        db.accept(&once(&save.iter().map(String::as_str).collect::<Vec<_>>()));

        // 後から番号が来れば読まれたとし、来なければ送り直せる
        let again = input("r", "a", 3, "user", ", body, resent_from", ", 'x', '#s1'");
        db.accept(&once(&[
            &set("s1", "steer_state = 'resent'"),
            &open("a", 3),
            &again,
        ]));
        if ids.len() > 1 {
            db.accept(&set("s2", "steer_state = 'read'"));
        }
    }
}

/// T13。書いていないと分かった差し込みは、待ちへ戻る。応答中、終わった後、止めた後のどれでも起こる
#[test]
fn an_unwritten_steer_returns_to_waiting() {
    let set = |id: &str, set: &str| format!("UPDATE turn_inputs SET {set} WHERE id = '#{id}'");
    let stop = "UPDATE turns SET state = 'interrupted', why = 'stopped', ended_at = '@6'";
    for end in [None, Some(COMPLETE), Some(stop)] {
        let db = Db::new();
        db.answering("a", 1);
        for id in ["s1", "s2"] {
            let columns = ", body, delivery, token, steer_state";
            let values = format!(", 'x', 'steer', '{id}', 'saving'");
            db.accept(&input(id, "a", 1, "user", columns, &values));
            db.accept(&set(id, "steer_state = 'unknown'"));
        }
        if let Some(end) = end {
            db.accept(&of(end, "a", 1));
        }
        // 一つ目は新しい待ちのTurnへ、二つ目は今ある待ちのTurnへ
        let into = "turn = 2, delivery = 'with_turn', token = NULL, steer_state = NULL";
        db.accept(&once(&[&open("a", 2), &set("s1", into)]));
        db.accept(&set("s2", into));
        if end.is_some() {
            db.accept(&of(SEND, "a", 2));
        }
    }
}

/// T7、T10、T12、T14、T15と、計画した停止の「再開」
#[test]
fn a_thread_stops_starts_and_drops_its_inputs() {
    let db = Db::new();
    db.answering("a", 1);
    db.accept(&of(&stopped("planned_stop"), "a", 1));
    let resume = input("r", "a", 2, "resume", "", "");
    db.accept(&once(&[
        &of("UPDATE turns SET resumed = 1", "a", 1),
        &open("a", 2),
        &resume,
    ]));
    db.accept(&of(PREPARE, "a", 2));
    let hold = "INSERT INTO thread_holds (thread_id, reason, at) VALUES ('#a', 'stopped', '@6')";
    db.accept(&once(&[&of(CLEAR, "a", 2), hold]));
    db.accept("DELETE FROM thread_holds");
    db.accept(&of(PREPARE, "a", 2));
    let own =
        "INSERT INTO turns (thread_id, number, state, created_at, sent_at, received_at, tokens,
                   answer_order, included)
               VALUES ('#a', 3, 'sent', '@6', '@6', '@6', '[\"own\"]', 2, '[[1,1]]')";
    db.accept(&once(&[&of(CLEAR, "a", 2), own]));
    db.accept(&of(COMPLETE, "a", 3));
    db.accept(&of(PREPARE, "a", 2));
    let drop = "UPDATE turn_inputs SET withdrawn_at = '@7' WHERE id = '#r'";
    db.accept(&once(&[
        drop,
        &of(CLEAR, "a", 2),
        &of(&stopped("withdrawn"), "a", 2),
    ]));
}

/// M1〜M8と、送らないと決めた返信
#[test]
fn messages_take_every_path_of_the_design() {
    let db = Db::new();
    ["a", "b"].iter().for_each(|thread| db.completed(thread, 1));
    db.accept(&once(&[&open("a", 2), &open("b", 2)]));
    db.accept(&once(&[
        &message("m", "request", "a", "b", ", confirm", ", 1"),
        &mail("i", "b", 2, "request", "a", "m"),
    ]));
    let set = |set: &str| format!("UPDATE messages SET {set} WHERE id = '#m'");
    for (id, from, to, how, update) in [
        ("q", "b", "a", "question", "stage = 'asked'"),
        (
            "n",
            "a",
            "b",
            "answer",
            "stage = 'open', confirmed_at = '@6'",
        ),
        ("k", "b", "a", "accept", "accepted_at = '@7'"),
    ] {
        let columns = ", reply_to, reply_as";
        let reply = message(id, "reply", from, to, columns, &format!(", '#m', '{how}'"));
        db.accept(&once(&[
            &set(update),
            &reply,
            &mail(id, to, 2, "reply", from, id),
        ]));
    }
    // M5、M3、M4
    db.accept(&of(SEND, "b", 2));
    let about = |id: &str, to: &str, turn: u32, kind: &str| {
        input(id, to, turn, kind, ", message_id", ", '#m'")
    };
    let halted = input(
        "h",
        "a",
        2,
        "halted",
        ", message_id, about_turn",
        ", '#m', 2",
    );
    db.accept(&once(&[
        &of(&stopped("failed"), "b", 2),
        &set("halted_turn = 2"),
        &halted,
    ]));
    db.accept(&set("halted_turn = NULL"));
    db.accept(&once(&[
        &set("reminded_at = '@8'"),
        &open("b", 3),
        &about("e", "b", 3, "reminder"),
    ]));
    db.accept(&once(&[
        &set("silence_told_at = '@9'"),
        &about("s", "a", 2, "silent"),
    ]));
    // 返信を送らないと決めた。中身の代わりに、届けられなかったことを届ける
    db.accept(&once(&[
        "UPDATE turn_inputs SET withdrawn_at = '@9' WHERE id = '#k'",
        &about("d", "a", 2, "undelivered"),
    ]));
    // M6、M8
    db.accept(&once(&[
        &mail("w", "b", 3, "withdrawn", "a", "m"),
        &set("stage = 'closed', ending = 'withdrawn', closed_at = '@9'"),
    ]));
    db.accept(&once(&[
        &message("m2", "question", "a", "b", "", ""),
        &mail("i2", "b", 3, "question", "a", "m2"),
    ]));
    db.accept(&once(&[
        "UPDATE turn_inputs SET withdrawn_at = '@9' WHERE id = '#i2'",
        "UPDATE messages SET stage = 'closed', ending = 'user_dropped', closed_at = '@9' WHERE id = '#m2'",
        &input("c", "a", 2, "closed", ", message_id", ", '#m2'"),
    ]));
}

/// 同じ担当を、新しいThreadで続ける（7章）。宛先と、まだ送っていない入力を移す
#[test]
fn an_actor_goes_on_in_a_new_thread() {
    let db = Db::new();
    ["a", "b"].iter().for_each(|thread| db.completed(thread, 1));
    db.accept("INSERT INTO thread_actors VALUES ('#b', 'wmh:actor/1', '@1', NULL)");
    let answer = input(
        "o",
        "b",
        2,
        "wmh",
        ", body, origin_ref",
        ", '回答', 'wmh:question/1'",
    );
    db.accept(&once(&[
        &open("b", 2),
        &message("m", "request", "a", "b", "", ""),
        &mail("i", "b", 2, "request", "a", "m"),
        &answer,
    ]));
    // 前のThreadでは取り下げ、移した先の新しい入力が、元を指す
    let moved = |id: &str, from: &str| {
        format!(
            "INSERT INTO turn_inputs (id, thread_id, turn, kind, body, from_thread, message_id, origin_ref,
                 written_turn, written_reads, resent_from, moved_from, created_at)
             SELECT '#{id}', '#c', 1, kind, body, from_thread, message_id, origin_ref, written_turn,
                 written_reads, resent_from, id, created_at FROM turn_inputs WHERE id = '#{from}'"
        )
    };
    db.accept(&once(&[
        "UPDATE thread_actors SET detached_at = '@6' WHERE thread_id = '#b'",
        "UPDATE threads SET continued_by = '#c' WHERE id = '#b'",
        "INSERT INTO thread_actors VALUES ('#c', 'wmh:actor/1', '@6', NULL)",
        "UPDATE messages SET to_thread = '#c', reminded_at = NULL WHERE id = '#m'",
        "UPDATE turn_inputs SET withdrawn_at = '@6' WHERE turn = 2",
        &of(&stopped("withdrawn"), "b", 2),
        &open("c", 1),
        &moved("i2", "i"),
        &moved("o2", "o"),
    ]));
    db.completed_as_is("c", 1);
    let columns = ", reply_to, reply_as";
    db.accept(&message(
        "r",
        "reply",
        "c",
        "a",
        columns,
        ", '#m', 'result'",
    ));
    let done =
        "UPDATE messages SET stage = 'closed', ending = 'result', closed_at = '@7' WHERE id = '#m'";
    db.accept(done);
    // 終わった依頼の宛先と返信先は、変えられない
    for column in ["to_thread", "reply_thread"] {
        db.refuse(
            "ACZ-9",
            &format!("UPDATE messages SET {column} = '#b' WHERE id = '#m'"),
        );
    }
}

/// 送った側の担当が移ったら、返信先と、答えを待つ対象を移す（7章）。書いた人の記録は変わらない
#[test]
fn a_sender_goes_on_in_a_new_thread() {
    let db = Db::new();
    ["a", "b"].iter().for_each(|thread| db.completed(thread, 1));
    db.accept(&once(&[
        &open("b", 2),
        &message("m", "request", "a", "b", "", ""),
        &mail("i", "b", 2, "request", "a", "m"),
    ]));
    db.accept("INSERT INTO awaited VALUES ('#w1', '#a', 'wmh:question/1', '@5', NULL)");
    let set = |set: &str| format!("UPDATE messages SET {set} WHERE id = '#m'");
    db.accept(&set("reminded_at = '@6'"));
    db.accept(&once(&[
        &set("reply_thread = '#c'"),
        "UPDATE awaited SET thread_id = '#c' WHERE id = '#w1'",
    ]));
    // 番を持つのは受け手のままなので、催促の印は戻らない
    db.refuse("ACZ-13", &set("reply_thread = '#a', reminded_at = NULL"));

    // 質問が返ると、番は移った先に来る
    db.accept(&open("c", 1));
    let columns = ", reply_to, reply_as";
    db.accept(&once(&[
        &set("stage = 'asked', reminded_at = NULL"),
        &message("q", "reply", "b", "c", columns, ", '#m', 'question'"),
        &mail("iq", "c", 1, "reply", "b", "q"),
    ]));
    let read = |column: &str| -> String {
        let sql = super::fill(&format!("SELECT {column} FROM messages WHERE id = '#m'"));
        db.0.query_row(&sql, [], |row| row.get(0)).unwrap()
    };
    assert_eq!(read("holder"), super::fill("#c"));
    assert_eq!(read("from_thread"), super::fill("#a"));
    // 移った先が、続けて答えられる
    db.completed_as_is("c", 1);
    db.accept(&message(
        "n",
        "reply",
        "c",
        "b",
        columns,
        ", '#m', 'answer'",
    ));
    db.accept(&set("stage = 'open'"));
    // もう一度移っても同じ。番を持つ側が替わったときは、印も戻る
    db.accept(&set("stage = 'asked'"));
    db.accept(&set("reminded_at = '@8'"));
    db.accept(&set("reply_thread = '#a', reminded_at = NULL"));
}

/// 分岐（4章）。終わったTurnを、同じ番号と、同じ応答した順で写す。待ちのTurnを番号の順に作ってから、
/// 応答した順に進める
#[test]
fn a_fork_copies_ended_turns_with_their_numbers_and_order() {
    let db = Db::new();
    db.completed("a", 1);
    db.waiting("a", 2);
    let own =
        "INSERT INTO turns (thread_id, number, state, created_at, sent_at, received_at, tokens,
                   answer_order, included)
               VALUES ('#a', 3, 'sent', '@6', '@6', '@6', '[\"own\"]', 2, '[[1,1]]')";
    db.accept(own);
    db.accept(&of(COMPLETE, "a", 3));
    db.accept(&of(&format!("{SEND}, included = '[[1,1],[3,3]]'"), "a", 2));
    db.accept(&of(RECEIVE, "a", 2));
    let columns = ", body, delivery, token, steer_state";
    let steer = |id: &str, thread: &str| {
        input(
            id,
            thread,
            2,
            "user",
            columns,
            ", 'x', 'steer', 't', 'saving'",
        )
    };
    db.accept(&steer("s", "a"));
    db.accept("UPDATE turn_inputs SET steer_state = 'read' WHERE id = '#s'");
    db.accept(&of(COMPLETE, "a", 2));
    db.accept(
        "INSERT INTO threads (id, workspace_id, profile_id, forked_from, forked_turn, ai, created_at)
         VALUES ('#f', '#w', '#p', '#a', 2, '{\"all\":\"allow\"}', '@9')",
    );
    let put = |number: u32| input(&format!("f{number}"), "f", number, "resume", "", "");
    let send = |order: u32, included: &str| {
        format!(
            "UPDATE turns SET state = 'sent', sent_at = '@2', tokens = '[1]', answer_order = {order},
                 included = '{included}'"
        )
    };
    db.accept(&once(&[
        &open("f", 1),
        &open("f", 2),
        &put(1),
        &put(2),
        &of(&send(1, "[]"), "f", 1),
        &of(RECEIVE, "f", 1),
        &of(COMPLETE, "f", 1),
        &own.replace("'#a'", "'#f'"),
        &of(COMPLETE, "f", 3),
        &of(&send(3, "[[1,1],[3,3]]"), "f", 2),
        &of(RECEIVE, "f", 2),
        &steer("fs", "f"),
        "UPDATE turn_inputs SET steer_state = 'read' WHERE id = '#fs'",
        &of(COMPLETE, "f", 2),
    ]));
}
