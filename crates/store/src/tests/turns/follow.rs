//! 元の値が厳しくなった分が、渡した先まで伝わり、`acz changes` に出ること（docs/DETAIL.md 9章、ACZ-22・23）。

use std::collections::BTreeMap;

use proptest::prelude::*;
use rusqlite::Connection;
use serde_json::Value;

use super::actors::seated;
use super::succeed::{self, go, stop};
use super::values::*;
use super::*;
use crate::Again;
use crate::follow::{self, Known};
use crate::values::{Computed, to_rules};
use crate::{AiValue, ChangeError, Operation};

const C: ThreadId = ThreadId(3);
const USER: &str = "wmh:actor/01QAP30VM0M9AH7HZ0YVNAG2HK";

fn change(writer: &mut Writer, sql: &str) {
    let run = |tx: &mut crate::WriteTx<'_>| Ok::<_, StoreError>(tx.conn().execute_batch(sql)?);
    writer.change(run).unwrap();
}

/// 開いた資料を読み直したら、厳しくなっていた
fn reread(writer: &mut Writer, who: ThreadId, turn: u64, ai: &str) {
    let sql = format!(
        "UPDATE given_items SET enforced_ai = '{ai}' WHERE thread_id = '{}' AND turn = {turn} AND position = 1",
        thread(who)
    );
    change(writer, &sql);
}

pub(super) fn set(writer: &mut Writer, who: ThreadId, ai: &str) -> String {
    let op = Ulid::from_number(new_id(writer));
    set_as(writer, op, who, ai)
}

/// 操作IDを決めて変える。IDを作るときにも保存するので、間に見直しを進めたくないときに使う
fn set_as(writer: &mut Writer, op: Ulid, who: ThreadId, ai: &str) -> String {
    let input = json!({ "ai": ai });
    let operation = Operation {
        id: op,
        name: "value",
        caller: "acz:browser/1",
        input: &input,
    };
    let value = ai.parse().unwrap();
    writer
        .set_thread_value(&operation, who, &value, None)
        .unwrap();
    op.to_string()
}

/// 会話から抜くTurnを決めて送り、受領まで進める。切替の後の形
pub(super) fn answering_without(writer: &mut Writer, who: ThreadId, turns: &[u64]) -> Token {
    let prep = prepare(writer, who);
    let left_out: TurnSet = turns.iter().copied().map(TurnNo).collect();
    let op = |new: &mut crate::Fresh<'_, '_>| Op::Commit {
        prep,
        token: new.token(),
        left_out,
    };
    let Answer::Changed { then, .. } = writer.turn(who, op, &With::default()).unwrap() else {
        panic!("送るはず")
    };
    let [(_, Act::Write(permit))] = &then[..] else {
        panic!("{then:?}")
    };
    let token = permit.token();
    self::op(writer, who, Op::Ack { token });
    token
}

/// 今のTurnから利用者に尋ねる。上限で断られたら `None`
fn question(writer: &mut Writer, who: ThreadId) -> Option<Ulid> {
    let id = Ulid::from_number(new_id(writer));
    let input = json!({ "ask": id.to_string() });
    let operation = Operation {
        id,
        name: "ask",
        caller: "試験",
        input: &input,
    };
    writer
        .ask_question(&operation, who, "どれにする", &[])
        .ok()?;
    let last = "SELECT max(id) FROM approvals WHERE kind = 'ask'";
    let found = |tx: &mut crate::WriteTx<'_>| {
        let id: String = tx.conn().query_row(last, [], |row| row.get(0))?;
        Ok::<_, StoreError>(id.parse().unwrap())
    };
    Some(writer.change(found).unwrap())
}

/// 知らせた変化。会話、最初のTurn、担当
fn told(place: &Place) -> Vec<(u128, i64, Option<String>)> {
    let conn = place.direct();
    let sql = "SELECT CAST(thread_id AS INTEGER), first_turn, actor FROM changes
               WHERE type = 'visibility' ORDER BY seq";
    let mut read = conn.prepare(sql).unwrap();
    let rows = read.query_map([], |row| {
        Ok((row.get::<_, i64>(0)? as u128, row.get(1)?, row.get(2)?))
    });
    rows.unwrap().map(Result::unwrap).collect()
}

pub(super) fn now(place: &Place, who: ThreadId, turn: i64) -> String {
    let conn = place.direct();
    let all = Known::read(&conn).unwrap();
    all.turn(&thread(who), turn).unwrap().to_string()
}

/// AのTurn 1が資料を読んでBに頼み、Bの応答がCに頼んだ。それぞれ、後のTurnもある
fn chain() -> Place {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    add(&mut writer, A, 1, vec![opened("wmh:task/1", Some(OPEN))]);
    let first = writer
        .thread(A)
        .unwrap()
        .unwrap()
        .sent()
        .unwrap()
        .1
        .tokens()
        .as_slice()[0];
    ask(&mut writer, A, 1, 1, B);
    let mut token = answering(&mut writer, B);
    ask(&mut writer, B, 1, 0, C);
    complete(&mut writer, B, token);
    say(&mut writer, B, "続けて");
    token = answering(&mut writer, B);
    complete(&mut writer, B, token);
    token = answering(&mut writer, C);
    complete(&mut writer, C, token);
    say(&mut writer, C, "続けて");
    token = answering(&mut writer, C);
    complete(&mut writer, C, token);
    complete(&mut writer, A, first);
    say(&mut writer, A, "続けて");
    token = answering(&mut writer, A);
    complete(&mut writer, A, token);
    drop(writer);
    assert_eq!(told(&place), []);
    place
}

/// 資料が後から厳しくなると、同じ保存で、渡した先の先まで厳しくなり、会話ごとに最初のTurnを知らせる
#[test]
fn acz_22_a_stricter_source_is_told_to_everything_made_from_it() {
    let place = chain();
    follow::limit(Some(100));
    let mut writer = place.open().unwrap();
    reread(&mut writer, A, 1, NO_CODEX);
    assert_eq!(told(&place), [(1, 1, None), (2, 1, None), (3, 1, None)]);
    assert_eq!(place.count("value_moves"), 0);
    for (who, turn) in [(A, 1), (A, 2), (B, 1), (B, 2), (C, 1), (C, 2)] {
        assert_eq!(stored(&place, who, turn), NO_CODEX, "{who:?} {turn}");
    }
    let ops = "SELECT count(DISTINCT op_id) FROM changes";
    assert_eq!(place.one(ops), "1", "一つの原因は、同じ操作IDで知らせる");
    // 同じ値になっただけなら、知らせない。もう一つ厳しくなれば、また知らせる
    reread(&mut writer, A, 1, NO_CODEX);
    assert_eq!(told(&place).len(), 3);
    reread(&mut writer, A, 1, NEITHER);
    assert_eq!(told(&place).len(), 6);
    // 応答中に開いたものも、そのTurnから
    say(&mut writer, C, "もう一つ");
    answering(&mut writer, C);
    add(&mut writer, C, 3, vec![opened("wmh:task/9", Some(CLOSED))]);
    assert_eq!(told(&place)[6..], [(3, 3, None)]);
}

/// ほかの会話の応答か依頼を開いたところへも伝わる。開いた後に書いた依頼の先へも伝わる
#[test]
fn acz_22_what_was_opened_from_another_talk_is_followed() {
    for by_message in [false, true] {
        let place = a_is_answering();
        follow::limit(Some(100));
        let mut writer = place.open().unwrap();
        add(&mut writer, A, 1, vec![opened("wmh:task/1", Some(OPEN))]);
        let reference = match by_message {
            true => format!("acz:message/{}", ask(&mut writer, A, 1, 1, C)),
            false => format!("acz:thread/{}#turn=1", thread(A)),
        };
        say(&mut writer, B, "始めて");
        let token = answering(&mut writer, B);
        add(&mut writer, B, 1, vec![opened(&reference, None)]);
        ask(&mut writer, B, 1, 1, C);
        complete(&mut writer, B, token);
        let token = answering(&mut writer, C);
        complete(&mut writer, C, token);

        reread(&mut writer, A, 1, NO_CODEX);
        let kept = "SELECT enforced_ai FROM given_items WHERE ref LIKE 'acz:%'";
        assert_eq!(place.one(kept), NO_CODEX, "{reference}");
        assert_eq!(
            told(&place),
            [(1, 1, None), (2, 1, None), (3, 1, None)],
            "{reference}"
        );
        assert_eq!(stored(&place, B, 1), NO_CODEX, "{reference}");
    }
}

/// ない会話を指す参照は、元をたどれない。開いたときに確かめた値のまま使い、どこにも送れないものにはしない
#[test]
fn a_reference_to_no_talk_keeps_the_value_it_was_opened_with() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    let nowhere = format!("acz:thread/{}#turn=1", thread(ThreadId(99)));
    add(&mut writer, A, 1, vec![opened(&nowhere, Some(NO_CODEX))]);
    assert_eq!(now(&place, A, 1), NO_CODEX);
    let all = Computed::read(&place.direct()).unwrap();
    assert_eq!(all.turn(&thread(A), 1).to_string(), NO_CODEX);
}

/// 本物の「担当を続ける」を通す。続きの会話が渡された、前の会話の現在地と、前の会話で尋ねた問いの答えは、どちらも、
/// 前の会話の資料が後から厳しくなると、そのTurnから厳しくなる
#[test]
fn acz_24_the_note_and_the_answer_of_the_former_talk_are_followed() {
    let place = seated();
    follow::limit(Some(100));
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let token = answering(&mut writer, A);
    add(&mut writer, A, 1, vec![opened("wmh:task/1", Some(OPEN))]);
    let asked = question(&mut writer, A).unwrap();
    complete(&mut writer, A, token);
    place.raw(
        r#"INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at)
               VALUES (printf('%026d', 1), 1, '{"goal":[{"id":1,"text":"古い写真を並べる"}],"last":1}', 'agent',
                   1, 1, 5, 'x')"#,
    );
    stop(&mut writer);
    let new = go(&mut writer, 900, &succeed::ask(true, None)).unwrap();

    // Turn 1に現在地を渡す。Turn 2には答えだけが届き、Turn 1は会話から抜いてある
    say(&mut writer, new, "続けて");
    let reader = Reader::open(&place.root).unwrap();
    let before = reader.before_sending(new, TurnNo(1), "claude", Again::All, None);
    let given = before.unwrap().note.unwrap().given(new);
    prepare(&mut writer, new);
    let given = vec![given];
    let records = Records {
        given,
        ..Records::default()
    };
    let with = With {
        records: Some((TurnNo(1), records)),
        ..With::default()
    };
    let then = commit(&mut writer, new, &with);
    let [(_, Act::Write(permit))] = &then[..] else {
        panic!("{then:?}")
    };
    let token = permit.token();
    op(&mut writer, new, Op::Ack { token });
    complete(&mut writer, new, token);
    writer.reply_question(asked, Some("甲")).unwrap();
    let token = answering_without(&mut writer, new, &[1]);
    complete(&mut writer, new, token);
    let new = succeed::ids(new);
    let values = format!(
        "SELECT group_concat(ai, ' ') FROM (SELECT ai FROM turns WHERE thread_id = '{new}' ORDER BY number)"
    );
    assert_eq!(place.one(&values), format!("{OPEN} {OPEN}"));

    reread(&mut writer, A, 1, NO_CODEX);
    assert_eq!(place.one(&values), format!("{NO_CODEX} {NO_CODEX}"));
    let told = "SELECT group_concat(first_turn, ' ') FROM changes WHERE type = 'visibility' AND thread_id = ";
    assert_eq!(place.one(&format!("{told} '{new}'")), "1");
}

/// 尋ねたTurnを会話から抜いても、答えが届いたTurnには、尋ねるまでに読んだものが伝わる。尋ねた後に開いたものは伝わらない
#[test]
fn acz_24_an_answer_is_followed_when_its_question_was_left_out() {
    let place = a_is_answering();
    follow::limit(Some(100));
    let mut writer = place.open().unwrap();
    add(&mut writer, A, 1, vec![opened("wmh:task/1", Some(OPEN))]);
    let asked = question(&mut writer, A).unwrap();
    add(&mut writer, A, 1, vec![opened("wmh:task/2", Some(OPEN))]);
    let token = writer
        .thread(A)
        .unwrap()
        .unwrap()
        .sent()
        .unwrap()
        .1
        .tokens()
        .as_slice()[0];
    complete(&mut writer, A, token);
    writer.reply_question(asked, Some("甲")).unwrap();
    let token = answering_without(&mut writer, A, &[1]);
    complete(&mut writer, A, token);
    let later = format!(
        "UPDATE given_items SET enforced_ai = '{NO_AGY}' WHERE thread_id = '{}' AND position = 2",
        thread(A)
    );
    change(&mut writer, &later);
    assert_eq!(
        (stored(&place, A, 1).as_str(), stored(&place, A, 2).as_str()),
        (NO_AGY, OPEN)
    );
    reread(&mut writer, A, 1, NO_CODEX);
    assert_eq!(stored(&place, A, 2), NO_CODEX);
    assert_eq!(told(&place), [(1, 1, None), (1, 1, None), (1, 2, None)]);
}

/// 担当を続けた後は、答えが、続きをする会話へ届く。尋ねた会話から伝わり、消した後も、確かめた値が残る
#[test]
fn an_answer_in_the_next_talk_is_followed_from_the_asker() {
    let place = a_is_answering();
    follow::limit(Some(100));
    let mut writer = place.open().unwrap();
    add(&mut writer, A, 1, vec![opened("wmh:task/1", Some(OPEN))]);
    let asked = question(&mut writer, A).unwrap();
    let token = writer
        .thread(A)
        .unwrap()
        .unwrap()
        .sent()
        .unwrap()
        .1
        .tokens()
        .as_slice()[0];
    complete(&mut writer, A, token);
    let next = format!(
        "UPDATE threads SET continued_by = '{}' WHERE id = '{}'",
        thread(B),
        thread(A)
    );
    change(&mut writer, &next);
    writer.reply_question(asked, Some("甲")).unwrap();
    let token = answering(&mut writer, B);
    complete(&mut writer, B, token);
    set(&mut writer, A, NO_AGY);
    assert_eq!(told(&place), [(1, 1, None), (2, 1, None)]);
    follow::limit(Some(0));
    reread(&mut writer, A, 1, NO_CODEX);
    writer.erase_talk(&operation(7), A, None, true).unwrap();
    let again = format!(
        "INSERT INTO value_moves (thread_id, turn) VALUES ('{}', 1) ON CONFLICT DO NOTHING",
        thread(B)
    );
    change(&mut writer, &again);
    while writer.follow_on().unwrap() {}
    assert_eq!(stored(&place, B, 1), NEITHER);
    let all = Computed::read(&place.direct()).unwrap();
    assert_eq!(all.turn(&thread(B), 1).to_string(), NEITHER);
}

/// 担当を続けた後に、前の会話で読んだ資料が厳しくなると、移した返信と依頼を読んだTurnにも伝わる。まだ何も読んでいな
/// ければ、写した現在地を、送れない相手に渡さない
#[test]
fn acz_24_what_the_former_talk_read_is_followed_in_the_next_talk() {
    #[derive(Debug, Clone, Copy, PartialEq)]
    enum Way {
        Reply,
        Request,
        Unread,
    }
    for way in [Way::Reply, Way::Request, Way::Unread] {
        let place = seated();
        place.raw(
            r#"INSERT INTO profile_versions SELECT profile_id, 3, '', '', '{}',
                   '{"instruct":["same_workspace"],"contact":["same_workspace"]}', '[]', '{}', 'x'
                   FROM profile_versions WHERE version = 2"#,
        );
        follow::limit(Some(100));
        let mut writer = place.open().unwrap();
        say(&mut writer, A, "始めて");
        let mine = answering(&mut writer, A);
        add(&mut writer, A, 1, vec![opened("wmh:task/1", Some(OPEN))]);
        if way == Way::Reply {
            let id = MessageId(number(ask(&mut writer, A, 1, 1, B).parse().unwrap()));
            let theirs = answering(&mut writer, B);
            let reply = MessageOp::Reply {
                id,
                by: B,
                answer: ReplyAs::Result,
                lacking: false,
            };
            run(&mut writer, Ask::Message(reply), &letter(1, "結果")).unwrap();
            complete(&mut writer, B, theirs);
        }
        if way == Way::Request {
            // Aに頼まれたBが、別の依頼を返してくる
            ask(&mut writer, A, 1, 1, B);
            let theirs = answering(&mut writer, B);
            ask(&mut writer, B, 1, 0, A);
            complete(&mut writer, B, theirs);
        }
        if way == Way::Unread {
            place.raw(
                r#"INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at)
                   VALUES (printf('%026d', 1), 1, '{"goal":[{"id":1,"text":"並べる"}],"last":1}', 'agent', 1, 1, 5, 'x')"#,
            );
        }
        complete(&mut writer, A, mine);
        let (by, unwritten) = (Stopper::User, None);
        op(&mut writer, A, Op::Stop { by, unwritten });
        let next = go(&mut writer, 950, &succeed::ask(true, None)).unwrap();
        let before = |to: &str| {
            let reader = Reader::open(&place.root).unwrap();
            let again = crate::Again::Note;
            reader
                .before_sending(next, TurnNo(1), to, again, None)
                .unwrap()
        };
        if way == Way::Unread {
            say(&mut writer, next, "続けて");
            assert!(before("codex").note.is_some());
            reread(&mut writer, A, 1, NO_CODEX);
            let found = before("codex");
            assert!(found.note.is_none() && found.note_withheld);
            assert!(before("claude").note.is_some());
            continue;
        }
        answering(&mut writer, next);
        let me = succeed::ids(next);
        let value = format!("SELECT ai FROM turns WHERE thread_id = '{me}' AND number = 1");
        assert_eq!(place.one(&value), OPEN, "{way:?}");
        reread(&mut writer, A, 1, NO_CODEX);
        while writer.follow_on().unwrap() {}
        assert_eq!(place.one(&value), NO_CODEX, "{way:?}");
        let told = format!(
            "SELECT group_concat(first_turn) FROM changes WHERE type = 'visibility' AND thread_id = '{me}'"
        );
        assert_eq!(place.one(&told), "1", "{way:?}");
    }
}

/// 引き継ぎ文は、自分の会話を参照で指す。抜いたTurnを指していても伝わり、会話自身の値は、緩めれば戻る
#[test]
fn a_talk_that_points_at_itself_is_followed_and_still_loosens() {
    let place = a_is_answering();
    follow::limit(Some(100));
    let mut writer = place.open().unwrap();
    add(&mut writer, A, 1, vec![opened("wmh:task/1", Some(OPEN))]);
    let token = writer
        .thread(A)
        .unwrap()
        .unwrap()
        .sent()
        .unwrap()
        .1
        .tokens()
        .as_slice()[0];
    complete(&mut writer, A, token);
    set(&mut writer, A, NO_AGY);
    say(&mut writer, A, "続けて");
    let token = answering_without(&mut writer, A, &[1]);
    let me = format!("acz:thread/{}#turn=1-1", thread(A));
    add(&mut writer, A, 2, vec![opened(&me, None)]);
    complete(&mut writer, A, token);
    assert_eq!(
        (stored(&place, A, 2).as_str(), now(&place, A, 2).as_str()),
        (OPEN, NO_AGY)
    );
    set(&mut writer, A, OPEN);
    assert_eq!(now(&place, A, 2), OPEN);
    reread(&mut writer, A, 1, NO_CODEX);
    assert_eq!(stored(&place, A, 2), NO_CODEX);
}

/// 渡した先が送れなくなったら、利用者が前に見て許した範囲は、効かない。残りがある間も、会話の今の値は緩くない
#[test]
fn what_a_person_allowed_stops_holding_when_its_source_gets_stricter() {
    let place = chain();
    // 何も禁じられていないときに見て許した、という行
    place.raw(&format!(
        "INSERT INTO clearances (id, thread_id, provider, turns, denials, actor, at)
             VALUES ('{:026}', '{}', 'codex', '[[1,2]]', '[]', '{USER}', 'x')",
        7,
        thread(C)
    ));
    let held_back = |to: &str| {
        let values = Computed::read(&place.direct()).unwrap();
        let found = values.check(C, to, &Default::default()).unwrap();
        !found.blocked().is_empty()
    };
    let mut writer = place.open().unwrap();
    follow::limit(Some(1));
    reread(&mut writer, A, 1, NO_AGY);
    let reader = Reader::open(&place.root).unwrap();
    assert_eq!(reader.value_now(C).unwrap().to_string(), NO_AGY);
    while writer.follow_on().unwrap() {}
    assert!(!held_back("codex") && held_back("agy"));
    reread(&mut writer, A, 1, NEITHER);
    while writer.follow_on().unwrap() {}
    assert!(held_back("codex"));
    let kept = "SELECT count(*) FROM clearances WHERE ended_at IS NULL";
    assert_eq!(place.one(kept), "1", "行は残り、効かないだけ");
}

/// 渡した先を見ている途中で上限になっても、続きのTurnから見る
#[test]
fn the_receivers_of_later_turns_are_not_forgotten() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    ask(&mut writer, A, 1, 0, B);
    let token = writer
        .thread(A)
        .unwrap()
        .unwrap()
        .sent()
        .unwrap()
        .1
        .tokens()
        .as_slice()[0];
    complete(&mut writer, A, token);
    say(&mut writer, A, "続けて");
    let token = answering(&mut writer, A);
    ask(&mut writer, A, 2, 0, C);
    complete(&mut writer, A, token);
    for who in [B, C] {
        let token = answering(&mut writer, who);
        complete(&mut writer, who, token);
    }
    // 初めから上限を超えていても、一つは進む
    follow::limit(Some(0));
    set(&mut writer, A, NO_CODEX);
    assert_eq!(told(&place), [(1, 1, None)]);
    assert_ne!(place.count("value_moves"), 0);
    while writer.follow_on().unwrap() {}
    assert_eq!(told(&place), [(1, 1, None), (2, 1, None), (3, 1, None)]);
}

/// 依頼に付いたTaskの値と、待っている間に届いた資料の値が変わったときも、受け手のTurnから知らせる
#[test]
fn a_stricter_task_of_a_request_is_told_from_the_receiver() {
    let place = a_is_answering();
    follow::limit(Some(100));
    let mut writer = place.open().unwrap();
    let mut with = letter(1, "依頼");
    let one = with.letter.as_mut().unwrap();
    one.task = Some(("wmh:task/1".into(), 1));
    one.value.enforced = Some(OPEN.parse().unwrap());
    let id = MessageId(new_id(&mut writer));
    let kind = MessageKind::Request { confirm: false };
    let (from, to) = (A, B);
    let send = MessageOp::Send { id, kind, from, to };
    run(&mut writer, Ask::Message(send), &with).unwrap();
    let token = answering(&mut writer, B);
    complete(&mut writer, B, token);
    let sql = format!("UPDATE messages SET enforced_ai = '{NO_CODEX}'");
    change(&mut writer, &sql);
    assert_eq!(told(&place), [(2, 1, None)], "書いた側の値は変わらない");
    assert_eq!(now(&place, B, 1), NO_CODEX);

    arrive(&mut writer, B, Some(OPEN));
    let token = answering(&mut writer, B);
    complete(&mut writer, B, token);
    let sql =
        format!("UPDATE turn_inputs SET enforced_ai = '{NEITHER}' WHERE origin_ref IS NOT NULL");
    change(&mut writer, &sql);
    assert_eq!(told(&place)[1..], [(2, 2, None)]);
}

/// 利用者の値、使うときの値、読んだものだけの値
fn parts(place: &Place, who: ThreadId) -> [String; 3] {
    let value = Reader::open(&place.root).unwrap().thread_value(who);
    let value = value.unwrap().unwrap();
    [value.own, value.whole, value.others].map(|one| one.to_string())
}

/// ほかの画面で厳しくした後に、前に見た値のまま緩めようとすれば、何も変えない
#[test]
fn acz_27_a_talk_is_not_changed_from_a_value_that_is_no_longer_so() {
    let place = talk();
    let mut writer = place.open().unwrap();
    set(&mut writer, A, NO_CODEX);
    let input = json!({ "ai": OPEN, "seen": OPEN });
    let operation = Operation {
        id: Ulid::from_number(900),
        name: "value",
        caller: "acz:browser/1",
        input: &input,
    };
    let open: AiValue = OPEN.parse().unwrap();
    let told = writer.set_thread_value(&operation, A, &open, Some(&open));
    assert!(matches!(told, Err(ChangeError::Stale)), "{told:?}");
    assert_eq!(parts(&place, A)[0], NO_CODEX);
}

/// 利用者が会話の値を変える。厳しくすれば、すぐ渡した先へ。緩めても、読んだ資料と、もう渡した先は緩まない
#[test]
fn a_person_tightens_and_loosens_a_talk() {
    let place = chain();
    follow::limit(Some(100));
    place.raw(&format!(
        "INSERT INTO settings VALUES ('user_actor', '\"{USER}\"', 'x')"
    ));
    let mut writer = place.open().unwrap();
    let op = set(&mut writer, B, NO_AGY);
    let mine = Some(USER.to_owned());
    assert_eq!(told(&place), [(2, 1, mine), (3, 1, None)]);
    let ops = format!("SELECT count(*) FROM changes WHERE op_id = '{op}'");
    assert_eq!(place.one(&ops), "2");
    assert_eq!(now(&place, B, 1), NO_AGY);
    assert_eq!(now(&place, C, 2), NO_AGY);
    assert_eq!(now(&place, A, 2), OPEN, "元の側は変わらない");
    assert_eq!(parts(&place, B), [NO_AGY, NO_AGY, OPEN]);

    reread(&mut writer, A, 1, NO_CODEX);
    let before = told(&place).len();
    let op = set(&mut writer, B, OPEN);
    let mine = Some(USER.to_owned());
    assert_eq!(
        told(&place)[before..],
        [(2, 1, mine)],
        "渡した先は緩まないので、知らせない"
    );
    let last = "SELECT op_id FROM changes ORDER BY seq DESC LIMIT 1";
    assert_eq!(place.one(last), op);
    assert_eq!(now(&place, B, 1), NO_CODEX, "読んだものの分は残る");
    assert_eq!(now(&place, C, 2), NEITHER, "もう渡した先は緩まない");
    assert_eq!(parts(&place, B), [OPEN, NO_CODEX, NO_CODEX]);
    // 読んだものが前から禁じているプロバイダだけなら、使うときの値は、厳しくしても、緩めても、変わっていない
    set(&mut writer, B, NO_CODEX);
    set(&mut writer, B, OPEN);
    assert_eq!(told(&place).len(), before + 1);
}

/// 値の変わらないTurnは数えない。一部で厳しくなり、一部で緩んだ形も、1行で知らせる
#[test]
fn a_change_of_a_talk_is_told_from_the_first_turn_that_differs() {
    let place = talk();
    follow::limit(Some(100));
    let mut writer = place.open().unwrap();
    for (ai, turn) in [(NO_CODEX, 1), (OPEN, 2)] {
        arrive(&mut writer, A, Some(ai));
        // 2つ目は、1つ目を会話から抜いて送る
        let token = match turn {
            1 => answering(&mut writer, A),
            _ => answering_without(&mut writer, A, &[1]),
        };
        complete(&mut writer, A, token);
    }
    // Turn 1は、前からcodexに送れない
    set(&mut writer, A, NO_CODEX);
    set(&mut writer, A, NO_AGY);
    set(&mut writer, A, NO_CODEX);
    set(&mut writer, A, OPEN);
    let first: Vec<i64> = told(&place).iter().map(|one| one.1).collect();
    assert_eq!(first, [2, 1, 1, 2]);
}

/// 厳しくした分が、渡した先に届き切らないうちに緩めても、渡した先を読んだ相手に、厳しすぎる値が残らない
#[test]
fn loosening_waits_for_what_is_left_to_follow() {
    let place = chain();
    let mut writer = place.open().unwrap();
    let ops = [(); 2].map(|()| Ulid::from_number(new_id(&mut writer)));
    follow::limit(Some(0));
    set_as(&mut writer, ops[0], A, NO_CODEX);
    assert_eq!(
        (now(&place, B, 1).as_str(), stored(&place, B, 1).as_str()),
        (NO_CODEX, OPEN)
    );
    set_as(&mut writer, ops[1], A, OPEN);
    while writer.follow_on().unwrap() {}
    let talks: Vec<u128> = told(&place).iter().map(|one| one.0).collect();
    assert!([2, 3].iter().all(|who| talks.contains(who)), "{talks:?}");
    assert_eq!(
        (now(&place, A, 1).as_str(), now(&place, C, 2).as_str()),
        (OPEN, NO_CODEX)
    );
}

/// 上限で止まっても、落ちても、残りは分かる。続けると、抜けなく伝わる。残りがある間も、緩い値を答えない
#[test]
fn what_is_left_is_followed_after_a_stop() {
    let place = chain();
    follow::limit(Some(1));
    let mut writer = place.open().unwrap();
    reread(&mut writer, A, 1, NO_CODEX);
    assert_eq!(
        told(&place),
        [(1, 1, None)],
        "変えた会話は、同じ保存で知らせる"
    );
    let mut rounds = 0;
    loop {
        assert_eq!(
            now(&place, C, 2),
            NO_CODEX,
            "伝え終えていなくても、元までたどる"
        );
        // 落ちて、開き直す
        drop(writer);
        writer = place.open().unwrap();
        rounds += 1;
        if !writer.follow_on().unwrap() {
            break;
        }
    }
    follow::limit(None);
    assert!(rounds > 3, "{rounds}");
    let talks: Vec<u128> = told(&place).iter().map(|one| one.0).collect();
    assert!([1, 2, 3].iter().all(|who| talks.contains(who)), "{talks:?}");
    assert_eq!(stored(&place, C, 2), NO_CODEX);
}

/// 会話を消しても、渡した先は、最後に確かめた値のまま。消す前に、残っていた見直しを終える
#[test]
fn erasing_a_talk_keeps_what_was_known_of_it() {
    let place = chain();
    let mut writer = place.open().unwrap();
    follow::limit(Some(1));
    reread(&mut writer, A, 1, NO_CODEX);
    let op = operation(7);
    writer.erase_talk(&op, A, None, true).unwrap();
    follow::limit(None);
    while writer.follow_on().unwrap() {}
    for (who, turn) in [(B, 1), (B, 2), (C, 2)] {
        assert_eq!(now(&place, who, turn), NO_CODEX, "{who:?} {turn}");
    }
    // 後で合わせ直しても、たどれないからといって、閉じない
    let again = format!(
        "INSERT INTO value_moves (thread_id, turn) VALUES ('{}', 1)",
        thread(B)
    );
    change(&mut writer, &again);
    assert_eq!(stored(&place, B, 1), NO_CODEX);
    let conn = place.direct();
    let all = Computed::read(&conn).unwrap();
    assert_eq!(all.turn(&thread(C), 2).to_string(), NO_CODEX);
}

fn operation(number: u128) -> Operation<'static> {
    static INPUT: Value = Value::Null;
    Operation {
        id: Ulid::from_number(number),
        name: "erase",
        caller: "acz:browser/1",
        input: &INPUT,
    }
}

/// KBPのように、変化だけを頼りに、Turnごとの値を覚える側
#[derive(Default)]
struct Watcher {
    seq: i64,
    known: BTreeMap<(String, i64), AiValue>,
}

impl Watcher {
    fn look(&mut self, conn: &Connection) {
        let all = Known::read(conn).unwrap();
        let sql = "SELECT seq, type, thread_id, ifnull(first_turn, 0) FROM changes WHERE seq > ?1 ORDER BY seq";
        let mut read = conn.prepare(sql).unwrap();
        let rows = read.query_map([self.seq], |row| {
            Ok((
                row.get(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
            ))
        });
        for row in rows.unwrap() {
            let (seq, kind, thread, first) = row.unwrap();
            self.seq = seq;
            self.known
                .retain(|(of, turn), _| *of != thread || *turn < first);
            assert!(["visibility", "lost"].contains(&&*kind));
        }
        let sql = "SELECT thread_id, number FROM turns JOIN threads ON id = thread_id
                   WHERE answer_order IS NOT NULL AND deleted_at IS NULL";
        let mut read = conn.prepare(sql).unwrap();
        let rows = read
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        for (thread, turn) in rows.map(Result::<(String, i64), _>::unwrap) {
            let value = || all.turn(&thread, turn).unwrap();
            self.known
                .entry((thread.clone(), turn))
                .or_insert_with(value);
        }
    }

    /// 覚えている値が、今の値と違うところ。緩くても、厳しすぎてもいけない
    fn wrong(&self, conn: &Connection) -> Vec<(String, i64)> {
        let all = Computed::read(conn).unwrap();
        let wrong = self
            .known
            .iter()
            .filter(|((thread, turn), kept)| to_rules(kept) != to_rules(&all.turn(thread, *turn)));
        wrong.map(|(at, _)| at.clone()).collect()
    }
}

#[derive(Clone, Copy, Debug)]
enum Step {
    Arrive(usize),
    Open(usize),
    OpenTurn(usize, u64),
    OpenMessage(usize),
    Ask(usize, u64),
    Next,
    /// 前のTurnを一つ抜いて送る
    NextWithout(u64),
    Question,
    Reply(usize),
    /// 開いた資料か、届いた資料を読み直した
    Reread(u64, usize),
    Input(usize),
    Set(usize),
    Look,
    /// 残りを、一回分だけ
    Follow,
    Erase,
}

fn steps() -> impl Strategy<Value = Vec<(usize, Step)>> {
    let ai = 0..5_usize;
    let step = prop_oneof![
        3 => ai.clone().prop_map(Step::Arrive),
        3 => ai.clone().prop_map(Step::Open),
        2 => (0..3_usize, 1..5_u64).prop_map(|(who, turn)| Step::OpenTurn(who, turn)),
        2 => (0..8_usize).prop_map(Step::OpenMessage),
        5 => (0..3_usize, 0..4_u64).prop_map(|(to, reads)| Step::Ask(to, reads)),
        8 => Just(Step::Next),
        3 => (1..4_u64).prop_map(Step::NextWithout),
        2 => Just(Step::Question),
        3 => (0..4_usize).prop_map(Step::Reply),
        3 => (1..5_u64, ai.clone()).prop_map(|(turn, ai)| Step::Reread(turn, ai)),
        1 => ai.clone().prop_map(Step::Input),
        2 => ai.prop_map(Step::Set),
        3 => Just(Step::Look),
        2 => Just(Step::Follow),
        1 => Just(Step::Erase),
    ];
    prop::collection::vec((0..3_usize, step), 1..60)
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 48, failure_persistence: None, ..ProptestConfig::default() })]

    /// 渡した先だけをたどって保存した値は、全部の会話をたどった値と同じ。変化だけを頼りに値を覚える側に、緩い値も、厳しすぎる値も
    /// 残らない
    #[test]
    fn acz_22_following_ends_where_the_whole_record_does(steps in steps(), limit in 0..6_usize) {
        let place = talk();
        let mut writer = place.open().unwrap();
        follow::limit(Some(limit));
        let conn = place.direct();
        let all = [A, B, C];
        let values = [OPEN, NO_AGY, NO_CODEX, NEITHER, CLOSED];
        let count = |sql: String| conn.query_row(&sql, [], |row| row.get::<_, i64>(0)).unwrap().cast_unsigned();
        let mut messages: Vec<String> = vec![];
        let mut questions: Vec<Ulid> = vec![];
        let mut watcher = Watcher::default();
        for (n, (who, step)) in steps.into_iter().enumerate() {
            let me = all[who];
            let there = |who: ThreadId| count(format!("SELECT deleted_at IS NULL FROM threads WHERE id = '{}'", thread(who))) == 1;
            if !there(me) {
                continue;
            }
            let talk = writer.thread(me).unwrap().unwrap();
            let sent = talk.sent().map(|(no, sent)| (no.0, sent.tokens().as_slice()[0]));
            match (step, sent) {
                (Step::Arrive(ai), _) => arrive(&mut writer, me, Some(values[ai])),
                (Step::Next, None) => {
                    if writer.startable().unwrap().ready.iter().any(|(ready, _)| *ready == me) {
                        answering(&mut writer, me);
                    }
                }
                (Step::NextWithout(turn), None) => {
                    let sent = format!("SELECT count(*) FROM turns WHERE answer_order NOTNULL AND thread_id = '{}' AND number = {turn}", thread(me));
                    let ready = writer.startable().unwrap().ready.iter().any(|(ready, _)| *ready == me);
                    if ready && count(sent) == 1 {
                        answering_without(&mut writer, me, &[turn]);
                    }
                }
                (Step::Next | Step::NextWithout(_), Some((_, token))) => complete(&mut writer, me, token),
                (Step::Question, Some(_)) => questions.extend(question(&mut writer, me)),
                (Step::Reply(n), _) => if let Some(id) = questions.get(n) {
                    writer.reply_question(*id, Some("甲")).unwrap();
                },
                (Step::Reread(turn, ai), _) => {
                    let sql = format!("SELECT enforced_ai FROM given_items WHERE thread_id = '{}' AND turn = {turn} AND position = 1", thread(me));
                    if let Ok(old) = conn.query_row(&sql, [], |row| row.get::<_, AiValue>(0)) {
                        let new = old.strictest(&values[ai].parse().unwrap()).to_string();
                        reread(&mut writer, me, turn, &new);
                    }
                }
                (Step::Input(ai), _) => {
                    // 届いた資料のうち、いちばん新しいもの
                    let sql = format!("SELECT id FROM turn_inputs WHERE thread_id = '{}' AND origin_ref IS NOT NULL ORDER BY id DESC", thread(me));
                    if let Ok(id) = conn.query_row(&sql, [], |row| row.get::<_, String>(0)) {
                        let old = conn.query_row("SELECT enforced_ai FROM turn_inputs WHERE id = ?1", [&id], |row| row.get::<_, AiValue>(0)).unwrap();
                        let new = old.strictest(&values[ai].parse().unwrap());
                        change(&mut writer, &format!("UPDATE turn_inputs SET enforced_ai = '{new}' WHERE id = '{id}'"));
                    }
                }
                (Step::Set(ai), _) => _ = set(&mut writer, me, values[ai]),
                (Step::Look, _) => watcher.look(&conn),
                (Step::Follow, _) => _ = writer.follow_on().unwrap(),
                (Step::Erase, None) => _ = writer.erase_talk(&operation(n as u128 + 1), me, None, true).unwrap(),
                (Step::Erase, _) | (_, None) => continue,
                (Step::Open(ai), Some((no, _))) => add(&mut writer, me, no, vec![opened("wmh:task/1", Some(values[ai]))]),
                (Step::OpenTurn(of, turn), Some((no, _))) => {
                    let of = thread(all[of]);
                    let done = format!("SELECT count(*) FROM turns WHERE answer_order NOTNULL AND thread_id = '{of}' AND number = {turn}");
                    if count(done) == 1 {
                        add(&mut writer, me, no, vec![opened(&format!("acz:thread/{of}#turn={turn}"), None)]);
                    }
                }
                (Step::OpenMessage(n), Some((no, _))) => if let Some(id) = messages.get(n) {
                    add(&mut writer, me, no, vec![opened(&format!("acz:message/{id}"), None)]);
                },
                (Step::Ask(to, reads), Some((no, _))) => if to != who && there(all[to]) {
                    let known = count(format!("SELECT count(*) FROM given_items WHERE thread_id = '{}' AND turn = {no}", thread(me)));
                    messages.push(ask(&mut writer, me, no, reads.min(known), all[to]));
                },
            }
        }
        while writer.follow_on().unwrap() {}
        follow::limit(None);
        let (known, whole) = (Known::read(&conn).unwrap(), Computed::read(&conn).unwrap());
        let mut read = conn.prepare("SELECT thread_id, number FROM turns").unwrap();
        let rows = read.query_map([], |row| Ok((row.get(0)?, row.get(1)?))).unwrap();
        for (thread, turn) in rows.map(Result::<(String, i64), _>::unwrap) {
            prop_assert_eq!(known.turn(&thread, turn).unwrap(), whole.turn(&thread, turn), "{} {}", thread, turn);
        }
        for who in all {
            let who = thread(who);
            prop_assert_eq!(known.thread(&who).unwrap(), whole.thread(&who), "{}", who);
        }
        for id in &messages {
            prop_assert_eq!(known.message(id).unwrap(), whole.message(id), "{}", id);
        }
        // 最後の変化まで読めば、覚えている値は、今の値と同じ
        watcher.look(&conn);
        prop_assert_eq!(watcher.wrong(&conn), vec![]);
    }
}

/// 会話1,000本に、20 Turnずつ。値を変えた保存と、続きの一回分の時間を測る。
/// `cargo test --release -p acz-store -- --ignored --nocapture how_long_following`
#[test]
#[ignore = "時間を測るだけ"]
fn how_long_following_takes() {
    let letters = |last: u32, from: &str, to: &str| {
        // `n.i` 番目の会話の組。Turn 1から、相手のTurn 1へ
        format!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {last})
             INSERT INTO messages (id, kind, from_thread, from_turn, reply_thread, to_thread, body, written_reads,
                 stage, ending, created_at, closed_at)
             SELECT printf('9%025d', i), 'notice', printf('%026d', {from}), 1, printf('%026d', {from}),
                 printf('%026d', {to}), 'x', 0, 'closed', 'notice', 'x', 'x' FROM n;
             INSERT INTO turn_inputs (id, thread_id, turn, kind, from_thread, message_id, created_at)
             SELECT '8' || substr(id, 2), to_thread, 1, 'notice', from_thread, id, 'x' FROM messages;"
        )
    };
    for (name, who, rows) in [
        ("下流なし", 100, String::new()),
        ("下流が10", 100, letters(10, "100", "i + 200")),
        ("一つから全部へ", 1, letters(999, "1", "i + 9")),
        ("全部が一列", 10, letters(998, "i + 9", "i + 10")),
    ] {
        let place = long_talk(20);
        many_talks(&place);
        if !rows.is_empty() {
            fill(&place, &rows);
        }
        // `ThreadId` の数と、会話のIDの字は、10からは違う
        let lead = format!("{who:026}");
        let who = ThreadId(lead.parse::<Ulid>().unwrap().number());
        let mut writer = place.open().unwrap();
        // 比べるための、値に関わらない保存
        let mut plain = vec![];
        for n in 0..21 {
            let sql = format!(
                "UPDATE threads SET title = 'x{n}' WHERE id = '{}'",
                thread(A)
            );
            plain.push(took(&mut || change(&mut writer, &sql)));
        }
        let first = took(&mut || _ = set(&mut writer, who, NO_CODEX));
        let mut more = vec![];
        let mut left = true;
        while left {
            more.push(took(&mut || left = writer.follow_on().unwrap()));
        }
        let whole: f64 = more.iter().sum();
        println!(
            "{name}: ふつうの保存 {}、値を変えた保存 {first:.1} ms、続き {}回（{}）で {whole:.0} ms、知らせ {}件",
            spread(&mut plain),
            more.len(),
            spread(&mut more),
            told(&place).len()
        );
        let conn = place.direct();
        let mut stored = vec![];
        for _ in 0..5 {
            stored.push(took(&mut || {
                _ = Known::read(&conn).unwrap().thread(&lead).unwrap()
            }));
        }
        let all = took(&mut || _ = Known::whole(&conn).unwrap().thread(&lead).unwrap());
        println!(
            "  会話の値を読む: 保存した値から {}、全部をたどる {all:.0} ms",
            spread(&mut stored)
        );
    }
    // 一つの会話が、とても長いとき。初めのTurnの資料が、厳しくなる
    let place = long_talk(20_000);
    let mut writer = place.open().unwrap();
    let sql = "UPDATE turns SET ai = '{\"all\":\"deny\"}', ai_start = '{\"all\":\"deny\"}' WHERE number = 1 AND thread_id = '00000000000000000000000001'";
    let first = took(&mut || change(&mut writer, sql));
    let (mut rounds, mut most) = (0, 0.0_f64);
    loop {
        let mut left = false;
        most = most.max(took(&mut || left = writer.follow_on().unwrap()));
        rounds += 1;
        if !left {
            break;
        }
    }
    println!(
        "一つの会話に 20,000 Turn: 値を変えた保存 {first:.1} ms、続き {rounds}回（最も長いもの {most:.1} ms）"
    );
}

/// 真ん中と、最も長いもの
fn spread(all: &mut [f64]) -> String {
    all.sort_by(f64::total_cmp);
    let over = all.iter().filter(|one| **one > 50.0).count();
    let (middle, most) = (all[all.len() / 2], all[all.len() - 1]);
    format!("真ん中 {middle:.1} ms、最長 {most:.1} ms、50 ms超え {over}回")
}

fn took(work: &mut dyn FnMut()) -> f64 {
    let start = std::time::Instant::now();
    work();
    start.elapsed().as_secs_f64() * 1000.0
}
