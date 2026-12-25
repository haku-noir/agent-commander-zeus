//! 会話の一覧（`acz thread status`）。送れないものは、あることも、変わったことも、知らせない。

use acz_rules::Provider;

use super::*;
use crate::{Reading, StatusRow, Statuses};

const NOT_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;
const NOT_CLAUDE: &str = r#"{"all":"allow","except":{"claude":"deny"}}"#;

fn by(provider: &str) -> Reading {
    Reading::by(acz_rules::Reader::Ai(Provider(provider.into())))
}

fn list(place: &Place, provider: &str) -> Statuses {
    let reader = Reader::open(&place.root).unwrap();
    reader.statuses(A, 50, None, &by(provider)).unwrap()
}

fn ids(rows: &[StatusRow]) -> Vec<u128> {
    let ids = rows.iter().map(|row| row.id.parse::<Ulid>().unwrap());
    ids.map(number).collect()
}

/// 会話の値を決める
fn value(place: &Place, who: u128, value: &str) {
    place.raw(&format!(
        "UPDATE threads SET ai = '{value}' WHERE id = printf('%026d', {who})"
    ));
}

/// 送れない会話は件数だけ、今の値より厳しくなる会話は番号だけ。選んで開けば、厳しくなるものも返す
#[test]
fn acz_23_47_a_list_shows_only_what_does_not_tighten_the_talk() {
    let place = talk();
    let mut writer = place.open().unwrap();
    answer(&mut writer, A);
    place.raw("UPDATE threads SET title = '会話' || CAST(id AS INTEGER)");
    let all = list(&place, "claude");
    assert_eq!((ids(&all.rows).len(), all.withheld), (2, 0));
    assert_eq!(all.rows[0].relations, ["same_workspace"]);

    value(&place, 2, NOT_CODEX);
    value(&place, 3, NOT_CLAUDE);
    let all = list(&place, "claude");
    assert_eq!(ids(&all.rows), []);
    assert_eq!(all.restricted, [format!("{:026}", 2)]);
    assert_eq!((all.withheld, all.limited), (1, 0));
    // 読む相手が替われば、答えも替わる
    let all = list(&place, "codex");
    assert_eq!(
        (all.restricted, all.withheld),
        (vec![format!("{:026}", 3)], 1)
    );

    let reader = Reader::open(&place.root).unwrap();
    let one = |who: u128| reader.status(A, Ulid::from_number(who), &by("claude"));
    assert_eq!(one(2).unwrap().title.as_deref(), Some("会話2"));
    // 送れない会話は、ない会話と同じ誤り
    for who in [3, 99] {
        assert_eq!(one(who).unwrap_err().code(), "not_found");
        let claude = acz_rules::Reader::Ai(Provider("claude".into()));
        assert!(!reader.is_readable(ThreadId(who), &claude).unwrap());
    }
    // 会話の今の値が、もう同じだけ厳しければ、題を出しても変わらない
    value(&place, 1, NOT_CODEX);
    assert_eq!(ids(&list(&place, "claude").rows), [2]);
    // 残せないときは、どこにも送れるものだけ
    let untold = Reading {
        untold: true,
        ..by("claude")
    };
    let all = reader.statuses(A, 50, None, &untold).unwrap();
    assert_eq!((ids(&all.rows), all.restricted.len()), (vec![], 1));
    let one = reader.status(A, Ulid::from_number(2), &untold);
    assert_eq!(one.unwrap_err().code(), "unavailable");
}

/// 保管した会話と、消した会話は、一覧に出ず、数にも入らない。消した会話は、選んで開いても、ない
#[test]
fn archived_and_deleted_talks_are_not_listed() {
    let place = talk();
    let mut writer = place.open().unwrap();
    answer(&mut writer, A);
    let gone = |column: &str, who: u128| {
        place.raw(&format!(
            "UPDATE threads SET {column} = '2026-01-01T00:00:00.000Z' WHERE id = printf('%026d', {who})"
        ));
    };
    gone("archived_at", 2);
    gone("deleted_at", 3);
    let all = list(&place, "claude");
    assert_eq!(
        (ids(&all.rows), all.restricted.len(), all.withheld),
        (vec![], 0, 0)
    );
    let reader = Reader::open(&place.root).unwrap();
    let one = |who: u128| reader.status(A, Ulid::from_number(who), &by("claude"));
    assert!(one(2).unwrap().archived);
    assert_eq!(one(3).unwrap_err().code(), "not_found");
}

/// 入力を受けて、応答を終える
fn answer(writer: &mut Writer, who: ThreadId) {
    say(writer, who, "頼み");
    let token = answering(writer, who);
    complete(writer, who, token);
}

/// 送れないものが届き、取り下げられても、並びと時刻は動かない。送れるものでは動く
#[test]
fn what_cannot_be_sent_does_not_move_the_order_or_the_time() {
    let place = talk();
    // 土台の会話の時刻は、仮の文字で、どの時刻よりも後ろに並ぶ。本物の時刻の会話を足して、そちらを見る
    place.raw(
        "INSERT INTO threads (id, workspace_id, profile_id, ai, created_at)
             SELECT printf('%026d', value), printf('%026d', 1), printf('%026d', 1), '{\"all\":\"allow\"}',
                    '2020-01-01T00:00:00.000Z' FROM json_each('[4,5]')",
    );
    value(&place, 2, NOT_CLAUDE);
    value(&place, 3, NOT_CLAUDE);
    let (four, five) = (ThreadId(4), ThreadId(5));
    let mut writer = place.open().unwrap();
    // 同じミリ秒に重ならないように、時計が進むのを待つ
    let tick = |writer: &mut Writer| {
        let now = writer.now().unwrap();
        while writer.now().unwrap() == now {}
    };
    for who in [five, A, four] {
        answer(&mut writer, who);
        tick(&mut writer);
    }
    let before = list(&place, "claude");
    assert_eq!(ids(&before.rows), [4, 5], "最後に動いた順");

    // Aは、Claudeに送れないものを読んだ。そこから4へ届いた連絡も、送れない
    say(&mut writer, A, "続き");
    answering(&mut writer, A);
    let opened = GivenItem {
        reference: Some("wmh:task/1".into()),
        value: crate::Checked {
            source: None,
            enforced: Some(NOT_CLAUDE.parse().unwrap()),
        },
        ..GivenItem::new(How::Opened)
    };
    let records = Records {
        given: vec![opened],
        ..Records::default()
    };
    writer.record(A, TurnNo(2), &records).unwrap();
    let mut words = letter(2, "送れない質問");
    words.letter.as_mut().unwrap().reads = 1;
    let id = new_id(&mut writer);
    let ask = MessageOp::Send {
        id: MessageId(id),
        kind: MessageKind::Question,
        from: A,
        to: four,
    };
    writer.message(|_| ask, &words).unwrap();
    let all = list(&place, "claude");
    assert_eq!(
        (ids(&all.rows), all.withheld),
        (vec![5], 3),
        "待っている間は、4も送れない"
    );
    let withdraw = MessageOp::Withdraw {
        id: MessageId(id),
        by: A,
    };
    writer.message(|_| withdraw, &With::default()).unwrap();
    let after = list(&place, "claude");
    let times = |all: &Statuses| -> Vec<_> { all.rows.iter().map(|r| r.at.clone()).collect() };
    assert_eq!(ids(&after.rows), [4, 5]);
    assert_eq!(times(&after), times(&before));

    tick(&mut writer);
    say(&mut writer, five, "動く");
    let moved = list(&place, "claude");
    assert_eq!(ids(&moved.rows), [5, 4]);
    assert!(moved.rows[0].waiting && !moved.rows[1].waiting);
    assert!(times(&moved)[0] > times(&before)[0]);
}

/// 続きは、送れるものだけを数えて返す。続きの位置に、出していない番号は使えない
#[test]
fn pages_count_only_what_is_shown() {
    let place = talk();
    place.raw(
        "INSERT INTO threads (id, workspace_id, profile_id, ai, created_at)
             SELECT printf('%026d', value), printf('%026d', 1), printf('%026d', 1), '{\"all\":\"allow\"}', 'x'
             FROM json_each('[4,5,6]')",
    );
    value(&place, 5, NOT_CLAUDE);
    let reader = Reader::open(&place.root).unwrap();
    let page = |after: Option<u128>| {
        let after = after.map(Ulid::from_number);
        reader.statuses(A, 2, after, &by("claude"))
    };
    let first = page(None).unwrap();
    assert_eq!((ids(&first.rows), first.limited), (vec![6, 4], 2));
    assert_eq!(first.next, Some(format!("{:026}", 4)));
    let last = page(Some(4)).unwrap();
    assert_eq!(
        (ids(&last.rows), last.limited, last.next),
        (vec![3, 2], 0, None)
    );
    // 送れない番号と、ない番号は、同じ答え
    let wrong = |after| page(Some(after)).unwrap_err().to_string();
    assert_eq!(wrong(5), wrong(99));
}

/// 途中で終わったTurnで書いたものを、番号だけで並べる
#[test]
fn what_an_answer_sent_is_listed_without_its_words() {
    let place = talk();
    let mut writer = place.open().unwrap();
    for who in [A, B] {
        say(&mut writer, who, "頼み");
        answering(&mut writer, who);
    }
    let send = |writer: &mut Writer, from, to, kind| {
        let id = MessageId(new_id(writer));
        let op = MessageOp::Send { id, kind, from, to };
        writer.message(|_| op, &letter(1, "本文")).unwrap();
        id
    };
    let request = MessageKind::Request { confirm: false };
    let mine = send(&mut writer, A, B, request);
    let its = send(&mut writer, B, A, MessageKind::Question);
    let token = match writer.thread(A).unwrap().unwrap().sent() {
        Some((_, Sent::Received { tokens, .. })) => tokens.as_slice()[0],
        other => panic!("{other:?}"),
    };
    complete(&mut writer, A, token);
    let token = answering(&mut writer, A);
    let reply = MessageOp::Reply {
        id: its,
        by: A,
        answer: ReplyAs::Answer,
        lacking: false,
    };
    writer.message(|_| reply, &letter(2, "答え")).unwrap();
    let withdraw = MessageOp::Withdraw { id: mine, by: A };
    writer.message(|_| withdraw, &With::default()).unwrap();
    complete(&mut writer, A, token);

    let reader = Reader::open(&place.root).unwrap();
    let of = |turn| {
        let all = reader.letters_of(A, TurnNo(turn)).unwrap().into_iter();
        all.map(|one| (one.message, one.kind, one.reply_as, one.withdrawn))
            .collect::<Vec<_>>()
    };
    let ulid = |id: MessageId| Ulid::from_number(id.0).to_string();
    assert_eq!(of(1), [(ulid(mine), "request".into(), None, true)]);
    assert_eq!(
        of(2),
        [(ulid(its), "reply".into(), Some("answer".into()), false)]
    );
}
