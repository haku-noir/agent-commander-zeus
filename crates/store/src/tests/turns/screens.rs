//! 画面の口が使う、一括の再開、保管、使用量の合計の試験。

use super::*;
use crate::{Applied, ArchiveError, NoteBy, Operation, Seen, Total};

fn request(n: u128, name: &'static str, input: &'static serde_json::Value) -> Operation<'static> {
    Operation {
        id: Ulid::from_number(1 << 100 | n),
        name,
        caller: "acz:browser/1",
        input,
    }
}

fn nothing() -> &'static serde_json::Value {
    &serde_json::Value::Null
}

fn resumable(place: &Place) -> Vec<ThreadId> {
    let found = Reader::open(&place.root).unwrap().resumable().unwrap();
    found.into_iter().map(|one| one.thread).collect()
}

fn cut_by(writer: &mut Writer, who: ThreadId, cause: Cause) {
    say(writer, who, "始めて");
    let token = answering(writer, who);
    op(writer, who, Op::Interrupt { token, cause });
}

/// Aが受領の後に失敗で中断し、`then` をした後、再開の対象か
fn resumable_after(then: impl FnOnce(&Place, &mut Writer)) -> bool {
    let place = talk();
    let mut writer = place.open().unwrap();
    cut_by(&mut writer, A, Cause::Failed);
    assert_eq!(resumable(&place), [A]);
    then(&place, &mut writer);
    resumable(&place) == [A]
}

/// 止めている理由も、届いたか分からないものもない、受領の後の中断だけが対象
#[test]
fn only_a_cut_with_no_other_reason_to_wait_can_be_resumed() {
    for cause in [Cause::Safety, Cause::ProcessExit] {
        let place = talk();
        cut_by(&mut place.open().unwrap(), A, cause);
        assert_eq!(resumable(&place), [A], "{cause:?}");
    }

    // 利用上限は、止める理由を外しても入れない
    let place = talk();
    let mut writer = place.open().unwrap();
    cut_by(&mut writer, A, Cause::UsageLimit { until: None });
    assert_eq!(resumable(&place), []);
    let (hold, by) = (Hold::UsageLimit { until: None }, ReleasedBy::User);
    op(&mut writer, A, Op::Release { hold, by });
    assert_eq!(resumable(&place), []);

    // 利用者が止めたものも同じ
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    answering(&mut writer, A);
    let (by, unwritten) = (Stopper::User, None);
    op(&mut writer, A, Op::Stop { by, unwritten });
    assert_eq!(resumable(&place), []);
    let (hold, by) = (Hold::Stopped(Stopper::User), ReleasedBy::User);
    op(&mut writer, A, Op::Release { hold, by });
    assert_eq!(resumable(&place), []);

    // 起動の後に、送っていたものが中断したら対象。受領していなければ不明で、対象でない
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    answering(&mut writer, A);
    say(&mut writer, B, "始めて");
    send(&mut writer, B);
    restart(&mut writer);
    assert_eq!(resumable(&place), [A]);

    for hold in [Hold::Frozen, Hold::Recovery, Hold::ConfirmSend] {
        let still = resumable_after(|_, writer| {
            op(writer, A, Op::Hold(hold));
        });
        assert!(!still, "{hold:?}");
    }
    // 次の入力が待っている
    assert!(!resumable_after(|_, writer| say(writer, A, "次")));
    // 別の会話が続きをしている
    assert!(!resumable_after(|place, _| place.raw(
        "UPDATE threads SET continued_by = printf('%026d', 2) WHERE id = printf('%026d', 1)"
    )));
}

#[test]
fn a_cut_with_a_steer_of_unknown_fate_is_left_to_the_user() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let token = answering(&mut writer, A);
    let input = Input::new(InputId(new_id(&mut writer)), Source::User);
    let content = Content {
        body: Some("追加".into()),
        ..Content::default()
    };
    let with = With {
        input: Some(content),
        ..With::default()
    };
    let steer = Op::Steer {
        input,
        token: Token(new_id(&mut writer)),
        supported: true,
    };
    run(&mut writer, Ask::Op(A, steer), &with).unwrap();
    let cause = Cause::ProcessExit;
    op(&mut writer, A, Op::Interrupt { token, cause });
    assert_eq!(
        place.one("SELECT steer_state FROM turn_inputs WHERE steer_state IS NOT NULL"),
        "unknown"
    );
    assert_eq!(resumable(&place), []);
}

#[test]
fn a_resume_takes_only_what_was_asked_and_is_still_there_and_only_once() {
    let place = talk();
    let mut writer = place.open().unwrap();
    for who in [A, B, ThreadId(3)] {
        cut_by(&mut writer, who, Cause::Failed);
    }
    // Bは、見た後に、次の入力が届いた
    say(&mut writer, B, "次");

    let asked = [A, B, ThreadId(9)];
    let once = request(1, "resume", nothing());
    let Applied::First(items) = writer.resume_cut(&once, &asked).unwrap() else {
        panic!("初めの操作")
    };
    let resumed: Vec<_> = items.iter().map(|item| item.reference.as_str()).collect();
    assert_eq!(resumed, ["acz:thread/00000000000000000000000001"]);
    // 見ていないCは、そのまま
    assert_eq!(resumable(&place), [ThreadId(3)]);
    let inputs = "SELECT count(*) FROM turn_inputs WHERE kind = 'resume'";
    assert_eq!(place.one(inputs), "1");

    // 送り直しは、前の結果を返し、何も足さない
    let again = writer.resume_cut(&once, &asked).unwrap();
    assert!(matches!(&again, Applied::Again(found) if *found == items));
    // 別の操作でも、待ちになったAは、もう対象でない
    let other = request(2, "resume", nothing());
    let none = writer.resume_cut(&other, &[A]).unwrap();
    assert!(matches!(none, Applied::First(found) if found.is_empty()));
    assert_eq!(place.one(inputs), "1");
}

fn seen_of(place: &Place, who: ThreadId) -> Seen {
    let found = Reader::open(&place.root).unwrap().leaving(who).unwrap();
    Seen {
        letters: found.letters.into_iter().map(|one| one.id).collect(),
        inputs: found.inputs.into_iter().collect(),
        unrecorded: found.unrecorded,
    }
}

#[test]
fn an_archive_withdraws_what_it_showed_and_refuses_what_was_not_shown() {
    let (place, token) = b_is_answering();
    let mut writer = place.open().unwrap();
    let once = request(1, "archive", nothing());

    let answering = writer.archive(&once, B, &seen_of(&place, B));
    assert!(matches!(
        answering,
        Err(ArchiveError::Turn(TurnError::Refused(
            Rule::M8,
            Refusal::StillAnswering
        )))
    ));
    complete(&mut writer, B, token);

    let found = Reader::open(&place.root).unwrap().leaving(B).unwrap();
    assert!(!found.answering);
    let [letter] = &found.letters[..] else {
        panic!("Aの依頼が一つ: {:?}", found.letters)
    };
    assert_eq!((letter.kind.as_str(), letter.mine), ("request", false));
    assert_eq!(letter.peer, "00000000000000000000000001");
    let letters = Reader::open(&place.root)
        .unwrap()
        .leaving(A)
        .unwrap()
        .letters;
    assert_eq!(
        letters.iter().map(|one| one.mine).collect::<Vec<_>>(),
        [true]
    );

    let archived = "SELECT archived_at FROM threads WHERE id = printf('%026d', 2)";
    // 依頼を見ていない
    let refused = writer.archive(&once, B, &Seen::default());
    assert!(matches!(refused, Err(ArchiveError::Grown)));
    // 見た後に、入力が足された
    let before = seen_of(&place, B);
    say(&mut writer, B, "後で");
    let refused = writer.archive(&once, B, &before);
    assert!(matches!(refused, Err(ArchiveError::Grown)));
    assert_eq!(place.one(archived), "なし");

    let seen = seen_of(&place, B);
    assert_eq!(seen.inputs.len(), 1);
    let (applied, peers) = writer.archive(&once, B, &seen).unwrap();
    assert!(matches!(applied, Applied::First(_)));
    assert_eq!(peers, [A]);
    assert_ne!(place.one(archived), "なし");
    let open = "SELECT count(*) FROM messages WHERE stage <> 'closed'";
    assert_eq!(place.one(open), "0");
    let waiting = "SELECT count(*) FROM turn_inputs AS i JOIN turns AS t
                     ON (t.thread_id, t.number) = (i.thread_id, i.turn)
                   WHERE i.withdrawn_at IS NULL AND t.state = 'waiting'
                     AND i.thread_id = printf('%026d', ";
    // Bの待ちは取り下げ、Aには知らせが届く
    assert_eq!(place.one(&format!("{waiting}2)")), "0");
    assert_eq!(place.one(&format!("{waiting}1)")), "1");

    let (again, _) = writer.archive(&once, B, &seen).unwrap();
    assert!(matches!(again, Applied::Again(_)));
    let twice = request(2, "archive", nothing());
    assert!(matches!(
        writer.archive(&twice, B, &Seen::default()),
        Err(ArchiveError::Turn(TurnError::Refused(
            Rule::M8,
            Refusal::ThreadGone
        )))
    ));
}

#[test]
fn a_decision_without_a_record_written_after_the_look_stops_the_archive() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let before = seen_of(&place, A);
    let seen = Reader::open(&place.root).unwrap().note(A).unwrap().seen;
    let edit = NoteEdit::Add(NoteLine {
        kind: NoteKind::Decided,
        text: "色は青".into(),
        about: None,
    });
    let note = request(1, "note", nothing());
    let keys = |_: &str| Vec::new();
    writer
        .change_note(&note, A, NoteBy::User, &seen, &edit, &keys)
        .unwrap();
    let once = request(2, "archive", nothing());
    let refused = writer.archive(&once, A, &before);
    assert!(matches!(refused, Err(ArchiveError::Grown)));
    let now = seen_of(&place, A);
    assert_eq!(now.unrecorded, 1);
    writer.archive(&once, A, &now).unwrap();
}

/// 知らされなかった値は、0にしない。一つでも分かれば、その分の和
#[test]
fn usage_is_summed_by_talk_provider_and_day_without_inventing_zeros() {
    let place = talk();
    // Aは、claudeで二つ。一つは二行。Bは、codexで一つは値なし、一つは出力だけ分からない。Cは、消した会話
    place.raw(
        "INSERT INTO sessions (id, thread_id, provider, workspace_id, created_at)
             SELECT printf('%026d', value), printf('%026d', value),
                    iif(value = 2, 'codex', 'claude'), printf('%026d', 1), 'x'
             FROM json_each('[1,2,3]');
         INSERT INTO turns (thread_id, number, state, created_at, sent_at, received_at, ended_at,
             tokens, answer_order, included, ai, session_id)
         SELECT printf('%026d', t), n, 'completed', 'x', 'x', 'x', at,
             json_array(printf('%026d', t * 10 + n)), n, '[]', '{\"all\":\"allow\"}',
             printf('%026d', t)
         FROM (SELECT 1 AS t, 1 AS n, '2026-01-02T03:00:00.000Z' AS at
               UNION ALL SELECT 1, 2, '2026-01-20T03:00:00.000Z'
               UNION ALL SELECT 2, 1, '2026-01-02T03:00:00.000Z'
               UNION ALL SELECT 2, 2, '2026-01-20T03:00:00.000Z'
               UNION ALL SELECT 3, 1, '2026-01-20T03:00:00.000Z');
         INSERT INTO usage_records (id, thread_id, turn, provider, input_tokens, cached_tokens,
             output_tokens, at)
         VALUES (printf('%026d', 1), printf('%026d', 1), 1, 'claude', 10, NULL, 1,
                 '2026-01-02T03:00:00.000Z'),
                (printf('%026d', 2), printf('%026d', 1), 1, 'claude', 5, NULL, 2,
                 '2026-01-02T03:00:00.000Z'),
                (printf('%026d', 3), printf('%026d', 1), 2, 'claude', 100, 7, 3,
                 '2026-01-20T03:00:00.000Z'),
                (printf('%026d', 4), printf('%026d', 2), 2, 'codex', 1000, NULL, NULL,
                 '2026-01-20T03:00:00.000Z'),
                (printf('%026d', 5), printf('%026d', 3), 1, 'claude', 20, 0, 30,
                 '2026-01-20T03:00:00.000Z');
         UPDATE threads SET deleted_at = 'x' WHERE id = printf('%026d', 3);",
    );
    let totals = Reader::open(&place.root).unwrap().usage_totals().unwrap();
    let total = |responses, unknown, input, cached, output| Total {
        responses,
        unknown,
        input_tokens: input,
        cached_tokens: cached,
        output_tokens: output,
    };
    let threads: Vec<_> = totals.threads.into_values().collect();
    assert_eq!(
        threads,
        [
            total(2, 0, Some(115), Some(7), Some(6)),
            total(2, 2, Some(1000), None, None),
        ]
    );
    assert_eq!(
        totals.providers["claude"],
        total(3, 0, Some(135), Some(7), Some(36))
    );
    assert_eq!(
        totals.providers["codex"],
        total(2, 2, Some(1000), None, None)
    );
    let day = |at| totals.days[&crate::local_day(at).to_string()].clone();
    assert_eq!(
        day("2026-01-02T03:00:00.000Z"),
        total(2, 1, Some(15), None, Some(3))
    );
    assert_eq!(
        day("2026-01-20T03:00:00.000Z"),
        total(3, 1, Some(1120), Some(7), Some(33))
    );
}

/// `cargo test --release -p acz-store -- --ignored --nocapture usage_of_many`
#[test]
#[ignore = "時間を測るだけ"]
fn usage_of_many_responses_is_summed_within_a_second() {
    let place = long_talk(50_000);
    place.raw(
        "INSERT INTO usage_records (id, thread_id, turn, provider, input_tokens, cached_tokens,
             output_tokens, at)
         SELECT printf('%026d', number), thread_id, number, 'claude', 1, 1, 1,
                '2026-01-02T03:00:00.000Z' FROM turns;",
    );
    let reader = Reader::open(&place.root).unwrap();
    for round in 0..3 {
        let start = std::time::Instant::now();
        let totals = reader.usage_totals().unwrap();
        let ms = start.elapsed().as_secs_f64() * 1000.0;
        println!("{round}: {ms:.0} ms");
        assert_eq!(totals.providers["claude"].responses, 50_000);
        assert!(ms < 1000.0, "{ms}");
    }
}

/// 保管と一緒に、担当を「活動の終わり」にする操作を残す。保管が断られれば、残さない。その担当は、もう選べない
#[test]
fn an_actor_is_retired_together_with_the_archive() {
    let place = super::actors::seated();
    let mut writer = place.open().unwrap();
    let actor = place.one("SELECT actor FROM thread_actors WHERE thread_id = printf('%026d', 1)");
    let with = |writer: &mut Writer, n, seen: &Seen| {
        let retire = crate::Retire {
            position: Some("g:7".into()),
        };
        writer.archive_with(&request(n, "archive", nothing()), A, seen, Some(&retire))
    };
    let sent = "SELECT group_concat(command || (input ->> '$.ref') || (input ->> '$.position')) FROM outbox";
    say(&mut writer, A, "まだ送っていない");
    let refused = with(&mut writer, 1, &Seen::default());
    assert!(matches!(refused, Err(ArchiveError::Grown)), "{refused:?}");
    assert_eq!(place.one(sent), "なし");
    let seen = seen_of(&place, A);
    with(&mut writer, 1, &seen).unwrap();
    assert_eq!(place.one(sent), format!("actor edit{actor}g:7"));
    let free = || {
        let all = Reader::open(&place.root).unwrap().free_actors().unwrap();
        all.iter().any(|one| one.actor == actor)
    };
    assert!(!free());
    // 送っている途中のものは、WMHがまだ活動中と答えても、選べない
    let revived = std::collections::BTreeSet::from([actor.clone()]);
    let still = Reader::open(&place.root)
        .unwrap()
        .free_actors_with(&revived);
    assert!(still.unwrap().iter().all(|one| one.actor != actor));
    // 断られたら、また選べる
    let op = Reader::open(&place.root).unwrap().to_decide("wmh").unwrap()[0].op;
    let refused = crate::Decided::Refused {
        code: "blocked".into(),
        message: "わけ".into(),
    };
    writer.decided(op, &refused, true).unwrap();
    assert!(free());
}
