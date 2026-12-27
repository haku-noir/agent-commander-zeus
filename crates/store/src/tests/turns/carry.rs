//! 担当を移した後、前の会話に残った利用者の入力を、続きの会話へ送る（7章）。

use super::actors::asked;
use super::attached::{PNG, add};
use super::succeed::{ask, go, half_done, ids};
use super::*;
use crate::{AiValue, Applied};

const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;

/// 残っている利用者の入力の番号を、送る順に
fn left(place: &Place, who: ThreadId) -> Vec<InputId> {
    let sql = format!(
        "SELECT ifnull(group_concat(id, ' '), '') FROM (SELECT i.id FROM turn_inputs AS i
         JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
         WHERE i.thread_id = '{}' AND t.state = 'waiting' AND i.kind = 'user' AND i.approval_id IS NULL
             AND i.withdrawn_at IS NULL ORDER BY i.turn, i.id)",
        ids(who)
    );
    let all = place.one(&sql);
    let number = |id: &str| InputId(id.parse::<Ulid>().unwrap().number());
    all.split_whitespace().map(number).collect()
}

fn bodies(place: &Place, who: ThreadId) -> String {
    place.one(&format!(
        "SELECT ifnull(group_concat(body, '|'), '') FROM (SELECT i.body FROM turn_inputs AS i
         JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
         WHERE i.thread_id = '{}' AND t.state = 'waiting' AND i.kind = 'user' AND i.approval_id IS NULL
             AND i.withdrawn_at IS NULL ORDER BY i.turn, i.id)",
        ids(who)
    ))
}

fn stop(writer: &mut Writer, who: ThreadId) {
    let by = Stopper::User;
    let unwritten = None;
    op(writer, who, Op::Stop { by, unwritten });
}

/// 添付の付いた入力を足して、止め直す
fn say_with(writer: &mut Writer, who: ThreadId, body: &str, file: Ulid) {
    let input = Input::new(InputId(new_id(writer)), Source::User);
    let content = Content {
        body: Some(body.into()),
        attachments: vec![file],
        ..Content::default()
    };
    let with = With {
        input: Some(content),
        ..With::default()
    };
    let duplicate = false;
    run(writer, Ask::Op(who, Op::Arrive { input, duplicate }), &with).unwrap();
    stop(writer, who);
}

fn value(writer: &mut Writer, number: u128, who: ThreadId, value: &str) {
    let value: AiValue = value.parse().unwrap();
    writer
        .set_thread_value(&asked(number), who, &value, None)
        .unwrap();
}

/// ACZ-37：残った入力は、送る順のまま、添付ごと、続きの会話へ一度だけ移る。続きの会話で添付を読める
#[test]
fn acz_37_the_inputs_left_behind_are_sent_on_in_the_order_they_came() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    let file = add(&place, &mut writer, 790, A, "a.png", PNG).unwrap().id;
    say_with(&mut writer, A, "これも見て", file);
    let new = go(&mut writer, 800, &ask(true, None)).unwrap();
    let inputs = left(&place, A);
    assert_eq!(inputs.len(), 2);

    let done = writer.carry(&asked(801), A, &inputs).unwrap();
    assert!(matches!(done, Applied::First(_)));
    assert_eq!(bodies(&place, A), "");
    assert_eq!(bodies(&place, new), "それと、もう一つ|これも見て");
    let moved = format!(
        "SELECT count(*) FROM turn_inputs AS n JOIN turn_inputs AS o ON o.id = n.moved_from
         WHERE n.thread_id = '{}' AND o.thread_id = '{}' AND n.kind = 'user' AND o.withdrawn_at IS NOT NULL
             AND n.body = o.body AND n.attachments = o.attachments",
        ids(new),
        ids(A)
    );
    assert_eq!(place.one(&moved), "2");

    let rows = place.one("SELECT count(*) FROM turn_inputs");
    let again = writer.carry(&asked(801), A, &inputs).unwrap();
    assert!(matches!(again, Applied::Again(_)));
    assert_eq!(place.one("SELECT count(*) FROM turn_inputs"), rows);

    // 送れば、道具が添付を読める
    answering(&mut writer, new);
    let reader = Reader::open(&place.root).unwrap();
    let all = reader.readable_attachments(new, "claude", &|_| true);
    assert_eq!(all.unwrap(), [file]);
}

/// ACZ-23：前の会話が、続きの会話より厳しくなっていれば、何も移さない。続きの会話を同じだけ厳しくすれば移せる
#[test]
fn acz_23_inputs_are_not_carried_where_the_former_talk_may_no_longer_go() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    let new = go(&mut writer, 800, &ask(true, None)).unwrap();
    let inputs = left(&place, A);
    value(&mut writer, 810, A, NO_CODEX);
    let why = writer.carry(&asked(801), A, &inputs).unwrap_err();
    assert!(why.to_string().contains("厳しい"), "{why}");
    assert_eq!(left(&place, A), inputs);
    assert_eq!(bodies(&place, new), "");

    value(&mut writer, 811, new, NO_CODEX);
    writer.carry(&asked(801), A, &inputs).unwrap();
    assert_eq!(bodies(&place, new), "それと、もう一つ");
}

/// ACZ-37：続きがさらに続いていれば、今の先へ移す。続きのない会話、保管した先、もう残っていない入力は断る
#[test]
fn acz_37_inputs_are_carried_only_to_where_the_talk_is_now() {
    let place = half_done();
    let mut writer = place.open().unwrap();
    let inputs = left(&place, A);
    let why = writer.carry(&asked(801), A, &inputs).unwrap_err();
    assert!(why.to_string().contains("続きがない"), "{why}");
    let second = go(&mut writer, 800, &ask(true, None)).unwrap();
    stop(&mut writer, second);
    let mut next = ask(true, None);
    next.from = second;
    let third = go(&mut writer, 802, &next).unwrap();

    place.raw(&format!(
        "UPDATE threads SET archived_at = 'x' WHERE id = '{}'",
        ids(third)
    ));
    let why = writer.carry(&asked(803), A, &inputs).unwrap_err();
    assert!(why.to_string().contains("保管"), "{why}");
    assert_eq!(left(&place, A), inputs);
    place.raw(&format!(
        "UPDATE threads SET archived_at = NULL WHERE id = '{}'",
        ids(third)
    ));

    writer.carry(&asked(804), A, &inputs).unwrap();
    assert_eq!(bodies(&place, third), "それと、もう一つ");
    assert_eq!(bodies(&place, second), "");
    // 移した後の番号は、もう残っていない
    let why = writer.carry(&asked(805), A, &inputs).unwrap_err();
    assert!(matches!(why, crate::ChangeError::Stale), "{why}");
}
