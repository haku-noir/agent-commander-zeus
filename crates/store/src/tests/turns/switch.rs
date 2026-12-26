//! プロバイダを替える保存と、替えた後の確かめ（docs/DETAIL.md 9章）。

use super::*;
use crate::{Again, NewSession, NoteBy, Operation, SwitchChoice};

fn operation_at(number: u128) -> Operation<'static> {
    static INPUT: serde_json::Value = serde_json::Value::Null;
    Operation {
        id: Ulid::from_number(number),
        name: "switch",
        caller: "acz:browser/1",
        input: &INPUT,
    }
}

/// Aが、claudeのSessionで応答中
fn answering_in_a_session(writer: &mut Writer) -> (Ulid, Token) {
    let new = NewSession {
        thread: A,
        provider: "claude".into(),
        name: Some("n1".into()),
        workspace: Ulid::from_number(1),
        profile: None,
        shared: None,
        local: None,
    };
    let session = writer.start_session(&new).unwrap();
    say(writer, A, "始めて");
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
    (session, token)
}

fn found(place: &Place, to: &str) -> crate::Switching {
    let reader = Reader::open(&place.root).unwrap();
    reader.switch_check(A, to, &[]).unwrap().unwrap()
}

/// 上限で中断したTurnは、替えると「再開」の入力が一度だけできる。同じプロバイダのままなら、できない
#[test]
fn a_limited_turn_goes_on_once_when_the_provider_is_switched() {
    let place = talk();
    let mut writer = place.open().unwrap();
    place.raw("UPDATE threads SET provider = 'claude'");
    let (_, token) = answering_in_a_session(&mut writer);
    let until = Some(Time(4_000_000_000_000));
    let cause = Cause::UsageLimit { until };
    op(&mut writer, A, Op::Interrupt { token, cause });
    let inputs = "SELECT count(*) FROM turn_inputs";
    let holds = "SELECT group_concat(reason) FROM thread_holds";

    let same = found(&place, "claude");
    let go = SwitchChoice::Go;
    writer
        .switch_provider(&operation_at(800), A, go, &same.view.check, Some(&same))
        .unwrap();
    assert_eq!(
        (place.one(inputs), place.one(holds)),
        ("1".into(), "usage_limit".into())
    );

    let other = found(&place, "codex");
    for _ in 0..2 {
        writer
            .switch_provider(&operation_at(801), A, go, &other.view.check, Some(&other))
            .unwrap();
        assert_eq!(
            (place.one(inputs), place.one(holds)),
            ("2".into(), "なし".into())
        );
    }
}

/// 利用者が直した版でも、元のTurnが今のプロバイダに送れなければ、同じ続きに添えない
#[test]
fn a_note_edited_by_the_user_is_checked_before_it_is_added() {
    for denied in [false, true] {
        let place = talk();
        let mut writer = place.open().unwrap();
        let (session, token) = answering_in_a_session(&mut writer);
        let mut item = GivenItem::new(crate::How::Opened);
        item.reference = Some("wmh:task/1".into());
        let value = match denied {
            true => r#"{"all":"allow","except":{"claude":"deny"}}"#,
            false => r#"{"all":"allow"}"#,
        };
        item.value.enforced = Some(value.parse().unwrap());
        let records = Records {
            given: vec![item],
            ..Records::default()
        };
        writer.record(A, TurnNo(1), &records).unwrap();
        for (number, by, words) in [(810, NoteBy::Agent, "一"), (811, NoteBy::User, "二")] {
            let seen = Reader::open(&place.root).unwrap().note(A).unwrap().seen;
            let edit = NoteEdit::Add(NoteLine {
                kind: NoteKind::Next,
                text: words.into(),
                about: None,
            });
            writer
                .change_note(&operation_at(number), A, by, &seen, &edit, &|_| vec![])
                .unwrap();
        }
        complete(&mut writer, A, token);
        say(&mut writer, A, "続き");
        let reader = Reader::open(&place.root).unwrap();
        let before = reader
            .before_sending(A, TurnNo(2), "claude", Again::Changed, Some(session))
            .unwrap();
        assert_eq!(before.note.is_none(), denied);
        assert_eq!(before.note_withheld, denied);
    }
}

/// 戻るSessionには、離れていた間のTurnだけを渡す。替えた後で送れなくなったTurnがあれば、黙って抜かずに止める
#[test]
fn what_became_unsendable_while_away_stops_the_return() {
    let place = talk();
    place.raw("UPDATE threads SET provider = 'claude'");
    let mut writer = place.open().unwrap();
    let (first, token) = answering_in_a_session(&mut writer);
    complete(&mut writer, A, token);
    let other = NewSession {
        thread: A,
        provider: "codex".into(),
        name: Some("n2".into()),
        workspace: Ulid::from_number(1),
        profile: None,
        shared: None,
        local: None,
    };
    let other = writer.start_session(&other).unwrap();
    say(&mut writer, A, "二番");
    prepare(&mut writer, A);
    let sending = SendWith {
        session: Some(other),
        ..SendWith::default()
    };
    let with = With {
        sending: Some(sending),
        ..With::default()
    };
    let then = commit(&mut writer, A, &with);
    let [(_, Act::Write(permit))] = &then[..] else {
        panic!("書く権利が出ない: {then:?}")
    };
    let token = permit.token();
    op(&mut writer, A, Op::Ack { token });
    complete(&mut writer, A, token);
    say(&mut writer, A, "三番");

    let back = || {
        let reader = Reader::open(&place.root).unwrap();
        reader
            .before_sending(A, TurnNo(3), "claude", Again::Changed, Some(first))
            .unwrap()
    };
    let before = back();
    assert!(before.back && !before.denied);
    let given: Vec<u64> = before.talk.unwrap().turns.iter().map(|t| t.no.0).collect();
    assert_eq!(given, [2]);

    let mut item = GivenItem::new(crate::How::Opened);
    item.reference = Some("wmh:task/1".into());
    let value = r#"{"all":"allow","except":{"claude":"deny"}}"#;
    item.value.enforced = Some(value.parse().unwrap());
    let records = Records {
        given: vec![item],
        ..Records::default()
    };
    writer.record(A, TurnNo(2), &records).unwrap();
    assert!(back().denied);
}

/// 会話の値そのものが送れないプロバイダには、選んでも替えられない
#[test]
fn a_thread_that_cannot_be_sent_is_not_switched() {
    let place = talk();
    place.raw(
        "UPDATE threads SET provider = 'claude',
                ai = '{\"all\":\"allow\",\"except\":{\"codex\":\"deny\"}}'",
    );
    let mut writer = place.open().unwrap();
    let found = found(&place, "codex");
    assert!(found.view.thread_denied);
    for (number, choice) in [(820, SwitchChoice::Go), (821, SwitchChoice::Cut)] {
        let done = writer.switch_provider(
            &operation_at(number),
            A,
            choice,
            &found.view.check,
            Some(&found),
        );
        assert!(matches!(done, Err(crate::ChangeError::Denied)), "{done:?}");
    }
    assert_eq!(
        place.one("SELECT provider FROM threads WHERE left_out IS NULL LIMIT 1"),
        "claude"
    );
}
