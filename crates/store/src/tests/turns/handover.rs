//! 送る前の確かめと、渡し直す材料（docs/DETAIL.md 8章「続き」「新しいSessionで続けるとき」）。

use super::*;
use crate::{Again, Before};

fn before(place: &Place, turn: u64, again: Again) -> Before {
    let reader = Reader::open(&place.root).unwrap();
    reader
        .before_sending(A, TurnNo(turn), "claude", again, None)
        .unwrap()
}

/// 渡す会話を、Turn、話した人、文の並びにする
fn told(before: &Before) -> Vec<(u64, bool, String)> {
    let talk = before.talk.as_ref().unwrap();
    let all = talk.turns.iter().flat_map(|turn| {
        let said = turn.said.iter();
        said.map(|said| (turn.no.0, said.by == Speaker::User, said.text.clone()))
    });
    all.collect()
}

fn unsure(writer: &mut Writer, resend: bool) {
    writer.restart(RestartKind::Normal).unwrap();
    let target = ResolveTarget::Turn(TurnNo(1));
    op(writer, A, Op::Resolve { target, resend });
}

/// 受領を確かめていないTurnは、利用者が「届いたものとする」と決めたら読まれたもの、送り直すと決めたら読まれて
/// いないものとして扱う
#[test]
fn what_the_user_decides_tells_whether_a_turn_was_read() {
    for resend in [false, true] {
        let place = talk();
        let mut writer = place.open().unwrap();
        say(&mut writer, A, "一");
        send(&mut writer, A);
        unsure(&mut writer, resend);
        let before = before(&place, 2, Again::All);
        assert_eq!(before.talk.is_none(), resend);
        if !resend {
            assert_eq!(told(&before), [(1, true, "一".into())]);
        }
    }
}

/// 分けて保存した文章は、一つの返答に戻す。間に道具があれば、分ける
#[test]
fn an_answer_saved_in_pieces_is_one_answer() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    let event = |kind: &str, text: Option<&str>| Event::Said {
        kind: kind.into(),
        text: text.map(Into::into),
        data: None,
    };
    for events in [
        vec![event("agent", Some("前"))],
        vec![event("agent", Some("半。")), event("tool_call", None)],
        vec![event("agent", Some("後半。"))],
    ] {
        let records = Records {
            events,
            ..Records::default()
        };
        writer.record(A, TurnNo(1), &records).unwrap();
    }
    let before = before(&place, 2, Again::All);
    let agent = |text: &str| (1, false, text.to_string());
    assert_eq!(
        told(&before),
        [(1, true, "始めて".into()), agent("前半。"), agent("後半。")]
    );
    let turn = &before.talk.unwrap().turns[0];
    assert_eq!((turn.tools, turn.began.is_some()), (1, true));
}

const HOLDS: &str = "SELECT group_concat(reason) FROM thread_holds";

/// 「上限に収まらない」は、大きさに関わる設定が変わったときに、関わる会話だけで、一度外れる
#[test]
fn a_talk_too_large_is_tried_again_only_when_something_changed() {
    use crate::{NoteBy, ProfileChange, ThreadChange};
    use acz_rules::{NoteEdit, NoteKind, NoteLine};
    let place = talk();
    let mut writer = place.open().unwrap();
    let mut next = 700;
    type Change = fn(&mut Writer, u128, &str, &Place);
    let shared: Change = |writer, at, text, place| {
        let seen = Reader::open(&place.root)
            .unwrap()
            .instructions(None)
            .unwrap()
            .seen;
        writer
            .change_instructions(&operation_at(at), None, &seen, text)
            .unwrap();
    };
    let local: Change = |writer, at, text, place| {
        let work = Some(Ulid::from_number(1));
        let seen = Reader::open(&place.root)
            .unwrap()
            .instructions(work)
            .unwrap()
            .seen;
        writer
            .change_instructions(&operation_at(at), work, &seen, text)
            .unwrap();
    };
    let profile: Change = |writer, at, text, place| {
        let one = Ulid::from_number(1);
        let rev = Reader::open(&place.root)
            .unwrap()
            .profile(one)
            .unwrap()
            .unwrap()
            .rev;
        let change = ProfileChange {
            instructions: Some(text.into()),
            ..ProfileChange::default()
        };
        writer
            .change_profile(&operation_at(at), one, rev, &change)
            .unwrap();
    };
    let note: Change = |writer, at, text, place| {
        let seen = Reader::open(&place.root).unwrap().note(A).unwrap().seen;
        let line = NoteLine {
            kind: NoteKind::Next,
            text: text.into(),
            about: None,
        };
        let edit = NoteEdit::Set(vec![(None, line)]);
        writer
            .change_note(
                &operation_at(at),
                A,
                NoteBy::User,
                &seen,
                &edit,
                &|_| vec![],
            )
            .unwrap();
    };
    let provider: Change = |writer, at, text, _| {
        let change = ThreadChange {
            provider: Some(text.into()),
            ..ThreadChange::default()
        };
        writer.change_thread(&operation_at(at), A, &change).unwrap();
    };
    for (what, change, texts) in [
        ("全体の指示", shared, ["一", "二"]),
        ("作業場所の指示", local, ["一", "二"]),
        ("Profile", profile, ["一", "二"]),
        ("現在地", note, ["一", "二"]),
        ("プロバイダ", provider, ["codex", "agy"]),
    ] {
        next += 2;
        change(&mut writer, next, texts[0], &place);
        op(&mut writer, A, Op::Hold(Hold::TooLarge));
        // 中身が同じなら、もう一度試しても同じ
        if what != "現在地" {
            change(&mut writer, next + 1, texts[0], &place);
            assert_eq!(place.one(HOLDS), "too_large", "{what}");
        }
        next += 2;
        change(&mut writer, next, texts[1], &place);
        assert_eq!(place.one(HOLDS), "なし", "{what}");
    }
    // ほかの会話の現在地では、外れない
    op(&mut writer, B, Op::Hold(Hold::TooLarge));
    note(&mut writer, next + 5, "三", &place);
    assert_eq!(place.one(HOLDS), "too_large");
}

fn operation_at(number: u128) -> crate::Operation<'static> {
    static INPUT: serde_json::Value = serde_json::Value::Null;
    crate::Operation {
        id: Ulid::from_number(number),
        name: "make",
        caller: "acz:browser/1",
        input: &INPUT,
    }
}

/// 反映していない会話の量。頼んだTurnが読まれたら、その後の分だけを数える
#[test]
fn what_was_said_since_the_note_was_asked_for_is_counted() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    let count = |place: &Place| Reader::open(&place.root).unwrap().unreflected(A).unwrap();
    let said = |writer: &mut Writer, turn, given| {
        let records = Records {
            events: vec![Event::Said {
                kind: "agent".into(),
                text: Some("a".repeat(100)),
                data: None,
            }],
            given,
            ..Records::default()
        };
        writer.record(A, TurnNo(turn), &records).unwrap();
    };
    let first = "始めて".len();
    assert_eq!(count(&place), 0);
    said(&mut writer, 1, vec![]);
    assert_eq!(count(&place), first + 100);
    let token = place.one("SELECT tokens ->> 0 FROM turns");
    complete(&mut writer, A, Token(number(token.parse().unwrap())));
    say(&mut writer, A, "続き");
    send(&mut writer, A);
    let asked = GivenItem::from_acz("頼む".into()).asks_for_note();
    said(&mut writer, 2, vec![asked]);
    // 読まれるまでは、頼んでいないのと同じ
    assert_eq!(count(&place), first + 100 + "続き".len() + 100);
    let token = place.one("SELECT tokens ->> 0 FROM turns WHERE number = 2");
    op(
        &mut writer,
        A,
        Op::Ack {
            token: Token(number(token.parse().unwrap())),
        },
    );
    assert_eq!(count(&place), 0);
    said(&mut writer, 2, vec![]);
    assert_eq!(count(&place), "続き".len() + 100);
}

/// 渡した文の全体は、秘密を消す対象に入っている
#[test]
fn a_secret_is_erased_from_the_whole_text_that_was_given() {
    const KEY: &str = "架空の合言葉-7291";
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    let text = format!("## 続き：これまでの会話（履歴）\n[Turn 1 利用者]\n{KEY} を使う\n");
    let records = Records {
        given: vec![GivenItem::from_acz(text)],
        ..Records::default()
    };
    writer.record(A, TurnNo(1), &records).unwrap();
    let kept = "SELECT text FROM given_texts";
    assert!(place.one(kept).contains(KEY));
    let wish = crate::tests::redact::wish(KEY);
    writer.redact(wish).unwrap().done();
    let left = place.one(kept);
    assert!(!left.contains(KEY) && left.contains("を使う"), "{left}");
}
