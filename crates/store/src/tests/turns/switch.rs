//! プロバイダを替える保存と、替えた後の確かめ（docs/DETAIL.md 9章）。

use super::*;
use crate::{Again, GivenItem, How, NewSession, NoteBy, Operation, Records, SwitchChoice};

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
    reader.switch_check(A, to, &[], vec![]).unwrap().unwrap()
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

/// Turn 1でcodexに送れないものを読んだ、claudeの会話。二番の入力が待っている
fn waiting_behind_a_secret(place: &Place, provider: &str) -> Writer {
    place.raw("UPDATE threads SET provider = 'claude'");
    let mut writer = place.open().unwrap();
    let (_, token) = answering_in_a_session(&mut writer);
    let mut item = GivenItem::new(How::Opened);
    item.reference = Some("wmh:task/1".into());
    let deny = format!(r#"{{"all":"allow","except":{{"{provider}":"deny"}}}}"#);
    item.value.enforced = Some(deny.parse().unwrap());
    let records = Records {
        given: vec![item],
        ..Records::default()
    };
    writer.record(A, TurnNo(1), &records).unwrap();
    complete(&mut writer, A, token);
    say(&mut writer, A, "二番");
    writer
}

/// 続けるSessionに送れないTurnがあれば、始めない。新しいSessionなら、抜いて続ける
#[test]
fn a_continued_session_stops_and_a_new_one_leaves_out() {
    let place = talk();
    let _writer = waiting_behind_a_secret(&place, "claude");
    let reader = Reader::open(&place.root).unwrap();
    let before = |again| {
        reader
            .before_sending(A, TurnNo(2), "claude", again, None)
            .unwrap()
    };
    for again in [Again::Changed, Again::Note] {
        let found = before(again);
        assert_eq!(
            (found.denied, found.blocked_from),
            (true, Some(TurnNo(1))),
            "{again:?}"
        );
    }
    let fresh = before(Again::All);
    assert_eq!((fresh.denied, fresh.blocked_from), (false, None));
    assert_eq!(fresh.left_out, [TurnNo(1)].into_iter().collect());

    // 会話の値で送れなければ、応答したTurnがなくても始めない
    let sql = r#"UPDATE threads SET ai = '{"all":"allow","except":{"claude":"deny"}}'"#;
    place.raw(sql);
    let found = reader
        .before_sending(B, TurnNo(1), "claude", Again::Changed, None)
        .unwrap();
    assert_eq!((found.denied, found.blocked_from), (true, None));
}

/// 利用者に尋ねずに替えるのは、上限で中断していて、送れないものが一つもなく、確かめた後に変わっていないとき
#[test]
fn a_talk_is_switched_unasked_only_when_everything_can_be_sent() {
    let place = talk();
    place.raw("UPDATE threads SET provider = 'claude'");
    let mut writer = place.open().unwrap();
    let (_, token) = answering_in_a_session(&mut writer);
    let unasked = |place: &Place| {
        let reader = Reader::open(&place.root).unwrap();
        reader.switch_unasked(A, "codex", vec![]).unwrap().unwrap()
    };
    let until = Some(Time(4_000_000_000_000));
    let cause = Cause::UsageLimit { until };
    op(&mut writer, A, Op::Interrupt { token, cause });
    let turn = TurnNo(1);
    let provider = "SELECT provider FROM threads";

    let found = unasked(&place);
    assert!(found.goes());
    // 会話の値が替える先を禁じていれば、替えない
    let ai = "UPDATE threads SET ai = '{\"all\":\"allow\"}' WHERE id LIKE '%1'";
    place.raw(&ai.replace("}'", ",\"except\":{\"codex\":\"deny\"}}'"));
    assert!(!unasked(&place).goes());
    place.raw(ai);
    // 解除の時刻を過ぎていれば、替えずに続ける
    let past = Some(Time(1));
    op(&mut writer, A, Op::MoveLimit { until: past });
    assert!(!writer.switch_for_limit(A, turn, &found).unwrap());
    op(&mut writer, A, Op::MoveLimit { until });
    // 代わりの候補に、今のプロバイダは入らない
    place.raw(
        "INSERT INTO profile_versions
         SELECT profile_id, version + 1, instructions, with_kbp,
                json_set(run, '$.others', json('[{\"provider\":\"claude\"},{\"provider\":\"codex\"}]')),
                permissions, skills, context, at
         FROM profile_versions AS p
         WHERE version = (SELECT max(version) FROM profile_versions WHERE profile_id = p.profile_id)",
    );
    assert_eq!(writer.fallbacks(A).unwrap(), ["codex"]);
    // 中断していないTurn、切った「自動で続ける」、止める理由があれば、替えない
    assert!(!writer.switch_for_limit(A, TurnNo(9), &found).unwrap());
    writer.set_auto_resume(false).unwrap();
    assert!(!writer.switch_for_limit(A, turn, &found).unwrap());
    writer.set_auto_resume(true).unwrap();
    let (hold, by) = (Hold::CannotStart, ReleasedBy::User);
    op(&mut writer, A, Op::Hold(hold));
    assert!(!writer.switch_for_limit(A, turn, &found).unwrap());
    op(&mut writer, A, Op::Release { hold, by });
    assert_eq!(place.one(provider), "claude");
    // 確かめた後に、次の入力が届いた
    say(&mut writer, A, "二番");
    assert!(!writer.switch_for_limit(A, turn, &found).unwrap());

    // 待っている入力の中に、渡せないものがあれば、替えない
    let id = MessageId(new_id(&mut writer));
    let kind = MessageKind::Notice;
    say(&mut writer, B, "調べて");
    let other = super::answering(&mut writer, B);
    let mut item = GivenItem::new(How::Opened);
    item.reference = Some("wmh:task/9".into());
    item.value.enforced = Some(r#"{"all":"allow","except":{"codex":"deny"}}"#.parse().unwrap());
    let records = Records {
        given: vec![item],
        ..Records::default()
    };
    writer.record(B, TurnNo(1), &records).unwrap();
    let mut with = letter(1, "連絡");
    with.letter.as_mut().unwrap().reads = 1;
    let send = MessageOp::Send {
        id,
        kind,
        from: B,
        to: A,
    };
    run(&mut writer, Ask::Message(send), &with).unwrap();
    complete(&mut writer, B, other);
    let with_secret = unasked(&place);
    assert!(with_secret.view.blocked.is_empty() && !with_secret.goes());
    assert!(!writer.switch_for_limit(A, turn, &with_secret).unwrap());
    assert_eq!(place.one(provider), "claude");
    // 待ちのTurnが二つあり、後の方だけが渡せないとき
    let me = Ulid::from_number(A.0);
    place.raw(&format!(
        "INSERT INTO turns (thread_id, number, state, created_at) VALUES ('{me}', 3, 'waiting', 'x');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, from_thread, message_id, written_turn,
                 written_reads, created_at)
             SELECT printf('%026d', 777), thread_id, 3, kind, from_thread, message_id, written_turn,
                 written_reads, created_at
             FROM turn_inputs WHERE thread_id = '{me}' AND kind = 'notice';
         UPDATE turn_inputs SET withdrawn_at = 'x'
             WHERE thread_id = '{me}' AND turn = 2 AND kind = 'notice'"
    ));
    let first = Reader::open(&place.root).unwrap();
    let first = first.before_sending(A, TurnNo(2), "codex", Again::All, None);
    assert!(first.unwrap().unsendable.is_empty());
    assert!(!unasked(&place).goes());

    place.raw(
        "UPDATE given_items SET enforced_ai = '{\"all\":\"allow\"}' WHERE thread_id LIKE '%2'",
    );
    let found = unasked(&place);
    assert!(found.goes(), "{:?}", found.view);
    assert!(writer.switch_for_limit(A, turn, &found).unwrap());
    assert_eq!(place.one(provider), "codex");
    let holds = "SELECT group_concat(reason) FROM thread_holds WHERE thread_id LIKE '%1'";
    assert_eq!(place.one(holds), "なし");
    let told = "SELECT group_concat(kind) FROM notifications WHERE kind = 'provider_switched'";
    assert_eq!(place.one(told), "provider_switched");
}
