//! 利用者が見て渡してよいと許した範囲（docs/DETAIL.md 9章「プロバイダを替えるとき」）。

use super::*;
use crate::values::Computed;
use crate::{Again, How, NewSession, Operation, SwitchChoice, Switching};

fn operation_at(number: u128) -> Operation<'static> {
    static INPUT: serde_json::Value = serde_json::Value::Null;
    Operation {
        id: Ulid::from_number(number),
        name: "switch",
        caller: "acz:browser/1",
        input: &INPUT,
    }
}

/// `provider` の新しいSessionで、次のTurnを応答中にする
fn answering(writer: &mut Writer, provider: &str, words: &str) -> Token {
    let new = NewSession {
        thread: A,
        provider: provider.into(),
        name: Some(words.into()),
        workspace: Ulid::from_number(1),
        profile: None,
        shared: None,
        local: None,
    };
    let session = writer.start_session(&new).unwrap();
    say(writer, A, words);
    prepare(writer, A);
    let sending = SendWith {
        session: Some(session),
        ..SendWith::default()
    };
    let with = With {
        sending: Some(sending),
        ..With::default()
    };
    let then = commit(writer, A, &with);
    let [(_, Act::Write(permit))] = &then[..] else {
        panic!("書く権利が出ない: {then:?}")
    };
    let token = permit.token();
    op(writer, A, Op::Ack { token });
    token
}

fn denies(provider: &str) -> String {
    format!(r#"{{"all":"allow","except":{{"{provider}":"deny"}}}}"#)
}

/// `turn` で、`denied` に送れないものか、どこにも送れるものを開く
fn read(writer: &mut Writer, turn: u64, reference: &str, denied: Option<&str>) {
    let mut item = GivenItem::new(How::Opened);
    item.reference = Some(reference.into());
    let value = denied.map_or_else(|| r#"{"all":"allow"}"#.into(), denies);
    item.value.enforced = Some(value.parse().unwrap());
    let records = Records {
        given: vec![item],
        ..Records::default()
    };
    writer.record(A, TurnNo(turn), &records).unwrap();
}

/// 同じ会話のTurnを指すものを渡す。値は、指すTurnから写される
fn refer(writer: &mut Writer, turn: u64, of: &str) {
    let mut item = GivenItem::new(How::Given);
    item.reference = Some(format!("acz:thread/{}#turn={of}", Ulid::from_number(A.0)));
    let records = Records {
        given: vec![item],
        ..Records::default()
    };
    writer.record(A, TurnNo(turn), &records).unwrap();
}

fn found(place: &Place, to: &str, allow: &[u64]) -> Switching {
    let reader = Reader::open(&place.root).unwrap();
    reader.switch_check(A, to, allow).unwrap().unwrap()
}

fn blocked(place: &Place) -> Vec<u64> {
    found(place, "codex", &[]).view.blocked
}

/// `allow` を見て許して、codexに替える
fn allow(writer: &mut Writer, place: &Place, number: u128, turns: &[u64]) {
    let found = found(place, "codex", turns);
    assert_eq!(found.view.allow, turns);
    assert!(found.view.blocked.is_empty(), "{:?}", found.view.blocked);
    let check = &found.view.check;
    for _ in 0..2 {
        writer
            .switch_provider(
                &operation_at(number),
                A,
                SwitchChoice::Go,
                check,
                Some(&found),
            )
            .unwrap();
    }
}

fn active(place: &Place) -> String {
    place.one("SELECT count(*) FROM clearances WHERE ended_at IS NULL")
}

fn last_end(place: &Place) -> String {
    place.one("SELECT ifnull(end_reason, '') FROM clearances ORDER BY id DESC LIMIT 1")
}

fn give(place: &Place, turn: u64, reads: i64, to: ThreadId) -> acz_rules::CanGive {
    let all = Computed::read(&place.direct()).unwrap();
    let me = Ulid::from_number(A.0).to_string();
    all.can_give_written(&me, turn.cast_signed(), Some(reads), to, "codex")
}

/// claudeのTurn 1で、codexに送れないものを読んだ会話
fn restricted(place: &Place) -> Writer {
    place.raw("UPDATE threads SET provider = 'claude'");
    let mut writer = place.open().unwrap();
    let token = answering(&mut writer, "claude", "一番");
    read(&mut writer, 1, "wmh:task/1", Some("codex"));
    complete(&mut writer, A, token);
    writer
}

/// 許して替えた後は、渡し直せて、その続きのTurnも送れる
#[test]
fn acz_24_what_was_allowed_is_given_and_stays_sendable() {
    let place = talk();
    let mut writer = restricted(&place);
    assert_eq!(blocked(&place), [1]);
    // 送れないTurnでないものは、選んでも許さない
    assert!(found(&place, "codex", &[7, 99]).view.allow.is_empty());
    allow(&mut writer, &place, 900, &[1]);
    assert_eq!(active(&place), "1");
    let kept = "SELECT provider || ' ' || turns || ' ' || actor FROM clearances";
    assert_eq!(place.one(kept), "codex [[1,1]] acz:browser/1");
    assert!(blocked(&place).is_empty());

    // 新しいSessionに、許したTurnも渡し直す
    let reader = Reader::open(&place.root).unwrap();
    let before = reader
        .before_sending(A, TurnNo(2), "codex", Again::All, None)
        .unwrap();
    assert!(before.left_out.is_empty() && !before.denied);
    let talk = before.talk.unwrap();
    assert!(talk.withheld.is_empty());
    let given: Vec<u64> = talk.turns.iter().map(|t| t.no.0).collect();
    assert_eq!(given, [1]);
    drop(reader);

    for (turn, words) in [(2, "二番"), (3, "三番")] {
        let token = answering(&mut writer, "codex", words);
        // 渡し直したものの行には、指すTurnの値が写る
        refer(&mut writer, turn, "1");
        complete(&mut writer, A, token);
        assert!(blocked(&place).is_empty(), "{turn}");
    }
    // 保存する値は、許しで変わらない
    let stored = "SELECT json_extract(ai, '$.except.codex') FROM turns WHERE number = 3";
    assert_eq!(place.one(stored), "deny");
    // 許しは、ほかの会話への依頼や返信には効かない
    assert_eq!(give(&place, 1, 1, A), acz_rules::CanGive::Yes);
    assert_eq!(give(&place, 1, 1, B), acz_rules::CanGive::No);
    assert_eq!(give(&place, 3, 1, B), acz_rules::CanGive::No);
}

/// 許した後に読んだ、別の送れないものは、止まる
#[test]
fn acz_24_what_was_read_after_allowing_is_still_stopped() {
    let place = talk();
    let mut writer = restricted(&place);
    allow(&mut writer, &place, 900, &[1]);
    let token = answering(&mut writer, "codex", "二番");
    read(&mut writer, 2, "wmh:task/2", Some("codex"));
    complete(&mut writer, A, token);
    assert_eq!(blocked(&place), [2]);
    assert_eq!(active(&place), "1");
    assert_eq!(give(&place, 2, 1, B), acz_rules::CanGive::No);
}

/// 許した範囲の内容の元が新しく送れなくなったら、許しは終わり、次が止まる。緩めただけでは終わらない
#[test]
fn acz_24_a_clearance_ends_when_what_was_seen_is_newly_denied() {
    let place = talk();
    let mut writer = restricted(&place);
    allow(&mut writer, &place, 900, &[1]);
    let token = answering(&mut writer, "codex", "二番");
    complete(&mut writer, A, token);
    let set = |ai: &str| place.raw(&format!("UPDATE threads SET ai = '{ai}'"));

    // ほかのプロバイダに送れなくしても、緩めても、終わらない
    set(&denies("agy"));
    set(r#"{"all":"allow"}"#);
    read(&mut writer, 1, "wmh:task/2", Some("agy"));
    read(&mut writer, 1, "wmh:task/3", None);
    // 許した範囲より後に応答したTurnで読んだものは、範囲に届かない
    read(&mut writer, 2, "wmh:task/4", Some("codex"));
    assert_eq!(active(&place), "1");

    // 許したTurnで、利用者の見ていない送れないものを読んだ
    read(&mut writer, 1, "wmh:task/5", Some("codex"));
    assert_eq!(
        (active(&place), last_end(&place)),
        ("0".into(), "元が厳しくなった".into())
    );
    assert_eq!(blocked(&place), [1, 2]);

    allow(&mut writer, &place, 901, &[1, 2]);
    set(&denies("codex"));
    assert_eq!(
        (active(&place), last_end(&place)),
        ("0".into(), "会話の値が厳しくなった".into())
    );
    set(r#"{"all":"allow"}"#);
    assert_eq!(active(&place), "0", "緩めても、終えた許しは戻らない");
    assert_eq!(blocked(&place), [1, 2]);

    allow(&mut writer, &place, 902, &[1, 2]);
    assert_eq!(active(&place), "1");
    writer
        .erase_talk(&operation_at(903), A, None, true)
        .unwrap();
    assert_eq!(
        place.one("SELECT count(*) FROM clearances"),
        "0",
        "許しの行も残らない"
    );
}

/// 渡したものの元が後から厳しくなって、保存したTurnの値が変わったときも、そのTurn以後を許した分は終わる
#[test]
fn acz_24_a_tightened_turn_ends_the_clearance_of_the_turns_after_it() {
    let place = talk();
    place.raw("UPDATE threads SET provider = 'claude'");
    let mut writer = place.open().unwrap();
    let token = answering(&mut writer, "claude", "一番");
    read(&mut writer, 1, "wmh:task/1", None);
    complete(&mut writer, A, token);
    let token = answering(&mut writer, "claude", "二番");
    read(&mut writer, 2, "wmh:task/2", Some("codex"));
    complete(&mut writer, A, token);
    // 今のままで送れるTurnは、選んでも許さない
    assert_eq!(found(&place, "codex", &[1, 2]).view.allow, [2]);
    allow(&mut writer, &place, 900, &[2]);

    let tightened = writer.change(|tx| {
        let sql = "UPDATE given_items SET enforced_ai = ?1 WHERE turn = 1";
        tx.conn().execute(sql, [denies("codex")])?;
        let me = Ulid::from_number(A.0).to_string();
        crate::values::sent(tx.conn(), &me, 1)
    });
    tightened.unwrap();
    assert_eq!(
        (active(&place), last_end(&place)),
        ("0".into(), "元が厳しくなった".into())
    );
    assert_eq!(blocked(&place), [1, 2]);
}
