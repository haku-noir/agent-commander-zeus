//! 巻き戻し（T16）の保存（docs/DETAIL.md）。

use super::actors::seated;
use super::succeed;
use super::*;
use crate::tests::redact::{holding, wish};
use crate::tests::restore;
use crate::turns::whole_board;
use crate::{
    Again, Arrival, BackupReason, ChangeError, FeedSave, Moved, NoteBy, Operation, Reading,
    Reapplied, RestoreFrom, RewindRehearsal, SentPush,
};

const C: ThreadId = ThreadId(3);

pub(super) fn operation_at(number: u128) -> Operation<'static> {
    static INPUT: serde_json::Value = serde_json::Value::Null;
    Operation {
        id: Ulid::from_number(number),
        name: "rewind",
        caller: "acz:browser/1",
        input: &INPUT,
    }
}

fn message(writer: &mut Writer, turn: u64, from: ThreadId, to: ThreadId, kind: MessageKind) {
    let send = |new: &mut crate::Fresh<'_, '_>| MessageOp::Send {
        id: new.message(),
        kind,
        from,
        to,
    };
    writer.message(send, &letter(turn, "中身")).unwrap();
}

const REQUEST: MessageKind = MessageKind::Request { confirm: false };

/// Aは一つ目を終え、二つ目でBの依頼を読んで、Cに依頼と知らせを出して終えた。二つ目は、問いの答えを
/// 待っている。Aには、Sessionが一つある
fn worked() -> (Place, Writer) {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "一");
    let token = answering(&mut writer, A);
    complete(&mut writer, A, token);
    say(&mut writer, B, "頼む");
    let token = answering(&mut writer, B);
    message(&mut writer, 1, B, A, REQUEST);
    complete(&mut writer, B, token);
    let token = answering(&mut writer, A);
    message(&mut writer, 2, A, C, REQUEST);
    message(&mut writer, 2, A, C, MessageKind::Notice);
    complete(&mut writer, A, token);
    place.raw(
        "INSERT INTO sessions (id, thread_id, provider, workspace_id, created_at, pid, pid_started)
             VALUES (printf('%026d', 8), printf('%026d', 1), 'claude', printf('%026d', 1), 'x', 1, 1);
         INSERT INTO approvals (id, thread_id, turn, kind, subject, state, created_at)
             VALUES (printf('%026d', 9), printf('%026d', 1), 2, 'ask', '{}', 'waiting', 'x');",
    );
    (place, writer)
}

fn rewind(writer: &mut Writer, number: u128, to: u64) -> Result<(), ChangeError> {
    let operation = operation_at(number);
    writer.rewind(&operation, A, TurnNo(to), None).map(drop)
}

const TURNS: &str = "SELECT group_concat(substr(thread_id, 26) || ':' || number || state
                         || iif(undone, 'x', ''), ' ')
                     FROM (SELECT * FROM turns ORDER BY thread_id, number)";

/// ACZ-10：取り消したTurnで読んだ依頼は、もう一度届く。出して読まれていないものは取り下げ、答えの
/// 待ちと、プロバイダのSessionは終える
#[test]
fn what_the_undone_turn_read_comes_again_and_what_it_sent_unread_is_called_off() {
    let (place, mut writer) = worked();
    rewind(&mut writer, 900, 1).unwrap();
    assert_eq!(
        place.one(TURNS),
        "1:1completed 1:2completedx 1:3waiting 2:1completed 3:1interrupted"
    );
    let resent =
        "SELECT count(*) FROM turn_inputs AS i JOIN turn_inputs AS o ON o.id = i.resent_from
                  WHERE i.turn = 3 AND o.turn = 2 AND i.message_id = o.message_id
                      AND i.kind = 'request'";
    assert_eq!(place.one(resent), "1");
    let letters = "SELECT group_concat(substr(to_thread, 26) || kind || stage, ' ')
                   FROM (SELECT * FROM messages ORDER BY id)";
    assert_eq!(
        place.one(letters),
        "1requestopen 3requestclosed 3noticeclosed"
    );
    let unread = "SELECT count(*) FROM turn_inputs
                  WHERE thread_id = printf('%026d', 3) AND withdrawn_at IS NULL";
    assert_eq!(place.one(unread), "0");
    let left = "SELECT (SELECT state FROM approvals) || (SELECT end_reason FROM sessions)
                    || (SELECT ifnull(pid, 'なし') FROM sessions)
                    || (SELECT group_concat(reason) FROM thread_holds)";
    assert_eq!(place.one(left), "withdrawn巻き戻したなしstopped");
    whole_board(&place.direct());

    // 同じ操作IDは、一度だけ
    rewind(&mut writer, 900, 1).unwrap();
    let again = "SELECT count(*) FROM turns WHERE thread_id = printf('%026d', 1)";
    assert_eq!(place.one(again), "3");
}

/// 相手が読んだものは、取り下げない
#[test]
fn what_was_read_by_the_other_side_stays() {
    let (place, mut writer) = worked();
    let token = answering(&mut writer, C);
    complete(&mut writer, C, token);
    rewind(&mut writer, 900, 1).unwrap();
    let letters = "SELECT group_concat(stage, ' ') FROM (SELECT * FROM messages ORDER BY id)";
    assert_eq!(place.one(letters), "open open closed");
}

/// 戻れないときは、何も変えない
#[test]
fn a_refused_rewind_changes_nothing() {
    let (place, mut writer) = worked();
    let everything =
        "SELECT (SELECT count(*) FROM turns WHERE undone) || (SELECT state FROM approvals)
                          || (SELECT count(ended_at) FROM sessions)";
    let refused = rewind(&mut writer, 901, 2);
    let nothing = matches!(
        refused,
        Err(ChangeError::Store(TurnError::Refused(
            Rule::T16,
            Refusal::NothingToRewind
        )))
    );
    assert!(nothing, "{refused:?}");

    place.raw(
        "INSERT INTO repositories (id) VALUES ('r');
         INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote,
                 deletes_ref, findings, send_state, created_at, decided_at)
             VALUES (printf('%026d', 10), printf('%026d', 1), 2, 'push', '{}', 'allowed', 'r', 'o',
                 1, '[]', 'sending', 'x', 'x');",
    );
    let refused = rewind(&mut writer, 902, 1);
    assert!(
        matches!(refused, Err(ChangeError::Blocked(why)) if why.contains("push")),
        "{refused:?}"
    );
    place.raw(
        "UPDATE approvals SET send_state = 'sent' WHERE kind = 'push';
         UPDATE threads SET continued_by = printf('%026d', 3) WHERE id = printf('%026d', 1);",
    );
    let refused = rewind(&mut writer, 903, 1);
    assert!(
        matches!(refused, Err(ChangeError::Blocked(why)) if why.contains("担当")),
        "{refused:?}"
    );
    let ask = "SELECT (SELECT count(*) FROM turns WHERE undone)
                   || (SELECT state FROM approvals WHERE kind = 'ask')";
    assert_eq!(place.one(ask), "0waiting");
    assert!(place.one(everything).starts_with('0'));
}

fn note(writer: &mut Writer, place: &Place, number: u128, by: NoteBy, words: &str) {
    let seen = Reader::open(&place.root).unwrap().note(A).unwrap().seen;
    let edit = NoteEdit::Add(NoteLine {
        kind: NoteKind::Next,
        text: words.into(),
        about: None,
    });
    let operation = operation_at(number);
    writer
        .change_note(&operation, A, by, &seen, &edit, &|_| vec![])
        .unwrap();
}

/// 今の現在地の版と、その項目の数
fn shown(place: &Place) -> (i64, usize) {
    let note = Reader::open(&place.root).unwrap().note(A).unwrap();
    (note.version, note.items.values().map(Vec::len).sum())
}

/// 取り消したTurnで書いた版は、今の現在地にしない。利用者が後で直した版も、元の版の中身が混ざるので、同じ。
/// 前の版としては読め、次に直すと、残った版に足す
#[test]
fn a_note_written_in_an_undone_turn_is_not_used() {
    let place = talk();
    let mut writer = place.open().unwrap();
    for (number, words) in [(910, "一"), (911, "二")] {
        say(&mut writer, A, words);
        let token = answering(&mut writer, A);
        note(&mut writer, &place, number, NoteBy::Agent, words);
        complete(&mut writer, A, token);
    }
    note(&mut writer, &place, 912, NoteBy::User, "利用者");
    assert_eq!(shown(&place), (3, 3));
    let seen = writer.preview_rewind(A, TurnNo(1)).unwrap();
    assert_eq!((seen.note, seen.note_after), ((3, 3), (1, 1)));
    rewind(&mut writer, 900, 1).unwrap();
    assert_eq!(shown(&place), (1, 1));
    let reader = Reader::open(&place.root).unwrap();
    assert_eq!(reader.note_versions(A, 10).unwrap().len(), 3);
    assert!(reader.note_at(A, 3).unwrap().is_some());
    note(&mut writer, &place, 913, NoteBy::User, "直す");
    assert_eq!(shown(&place), (4, 2));
}

/// ACZ-44：控えの後の巻き戻しは、戻すと当て直す。取り消すだけでなく、届け直すものと、取り下げるものも。
/// 控えの後のTurnまで含めて巻き戻していても、番号は使い回さない
#[test]
fn a_rewind_after_the_backup_is_done_again() {
    for broken in [false, true] {
        let (place, mut writer) = worked();
        let backup = writer.start_backup(None, BackupReason::Daily);
        let backup = backup.unwrap().finish().unwrap();
        writer.ids.start_after(Some(backup.id.parse().unwrap()));
        rewind(&mut writer, 900, 1).unwrap();
        let hold = Hold::Stopped(Stopper::User);
        let by = ReleasedBy::User;
        op(&mut writer, A, Op::Release { hold, by });
        let token = answering(&mut writer, A);
        complete(&mut writer, A, token);
        say(&mut writer, A, "二");
        let token = answering(&mut writer, A);
        complete(&mut writer, A, token);
        rewind(&mut writer, 901, 3).unwrap();
        drop(writer);
        if broken {
            // 今のDBが読めなければ、印だけで当て直す
            let mut bytes = std::fs::read(place.root.db()).unwrap();
            bytes[..3000].fill(9);
            std::fs::write(place.root.db(), bytes).unwrap();
        }

        let from = RestoreFrom::Here(backup.id.parse().unwrap());
        let done = restore(&place.root, SystemSource, &from, None, false).unwrap();
        let rewound = Reapplied::Rewound {
            thread: Ulid::from_number(1).to_string(),
            turns: vec![2],
        };
        assert!(done.reapplied.contains(&rewound), "{:?}", done.reapplied);
        let conn = place.direct();
        whole_board(&conn);
        let undone = "SELECT group_concat(number) FROM turns WHERE undone = 1";
        assert_eq!(place.one(undone), "2");
        // 届け直した依頼は、使った番号より後のTurnに入る
        let again =
            "SELECT count(*) FROM turn_inputs AS i JOIN turn_inputs AS o ON o.id = i.resent_from
                     JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
                     WHERE o.turn = 2 AND i.turn > 4 AND i.kind = 'request'
                         AND i.withdrawn_at IS NULL AND t.state = 'waiting'";
        assert_eq!(place.one(again), "1");
        let letters = "SELECT group_concat(substr(to_thread, 26) || kind || stage, ' ')
                       FROM (SELECT * FROM messages ORDER BY id)";
        assert_eq!(
            place.one(letters),
            "1requestopen 3requestclosed 3noticeclosed"
        );
        let unread = "SELECT count(*) FROM turn_inputs
                      WHERE thread_id = printf('%026d', 3) AND withdrawn_at IS NULL";
        assert_eq!(place.one(unread), "0");
    }
}

/// 会話を読むと、取り消したTurnには取り消しの印が付く。要点と、発言の両方で
#[test]
fn reading_the_talk_shows_what_was_undone() {
    let (place, mut writer) = worked();
    rewind(&mut writer, 900, 1).unwrap();
    let reader = Reader::open(&place.root).unwrap();
    let claude = acz_rules::Reader::Ai(Provider("claude".into()));
    let reading = Reading::by(claude);
    let range = format!("acz:thread/{:026}#turn=1-3", 1);
    let outline = reader
        .resolve(std::slice::from_ref(&range), &reading)
        .unwrap();
    let turns = outline.data["items"][0]["turns"].as_array().unwrap();
    let undone: Vec<_> = turns.iter().map(|turn| turn["undone"].as_bool()).collect();
    assert_eq!(undone, [Some(false), Some(true), Some(false)]);

    let read = reader.read_thread(&range, None, None, &reading).unwrap();
    let turns = read.data["turns"].as_array().unwrap();
    let marks: Vec<_> = turns.iter().map(|turn| turn["status"].as_str()).collect();
    assert_eq!(marks, [Some("ok"), Some("undone"), Some("ok")]);
}

/// 取り消したTurnの文も、秘密の消去の対象のまま
#[test]
fn what_was_undone_is_still_erased() {
    const SECRET: &str = "hunter2-rewound-secret";
    let place = talk();
    let mut writer = place.open().unwrap();
    for words in ["一", SECRET] {
        say(&mut writer, A, words);
        let token = answering(&mut writer, A);
        complete(&mut writer, A, token);
    }
    rewind(&mut writer, 900, 1).unwrap();
    assert!(!holding(&place.root, SECRET).is_empty());
    writer.redact(wish(SECRET)).unwrap().done();
    assert_eq!(holding(&place.root, SECRET), Vec::<String>::new());
}

/// 問い `number` への答えが届く
fn answered(writer: &mut Writer, number: u128) {
    let input = Input::new(InputId(new_id(writer)), Source::User);
    let content = Content {
        body: Some("はい".into()),
        ask: Some(Ulid::from_number(number)),
        ..Content::default()
    };
    let with = With {
        input: Some(content),
        ..With::default()
    };
    let duplicate = false;
    run(writer, Ask::Op(A, Op::Arrive { input, duplicate }), &with).unwrap();
}

/// 届いた返信と問いの答えは、依頼か問いが取り消さないTurnで出たものなら、もう一度届ける。取り消すTurnで
/// 出したものの返信と答えは、届けない。まだ待っている答えも、取り下げる
#[test]
fn a_reply_and_an_answer_follow_where_they_were_asked() {
    for asked_in_undone in [false, true] {
        let place = talk();
        let mut writer = place.open().unwrap();
        let asking = if asked_in_undone { 2 } else { 1 };
        for turn in [1, 2] {
            say(&mut writer, A, "続き");
            let token = answering(&mut writer, A);
            if turn == asking {
                message(&mut writer, turn, A, B, REQUEST);
                place.raw(&format!(
                    "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, created_at,
                             decided_at)
                         VALUES (printf('%026d', 9), printf('%026d', 1), {turn}, 'ask', '{{}}',
                             'allowed', 'x', 'x')"
                ));
            }
            complete(&mut writer, A, token);
        }
        let token = answering(&mut writer, B);
        let id = place.one("SELECT id FROM messages");
        let id = MessageId(number(id.parse().unwrap()));
        let answer = ReplyAs::Result;
        let lacking = false;
        let reply = |_: &mut crate::Fresh<'_, '_>| MessageOp::Reply {
            id,
            by: B,
            answer,
            lacking,
        };
        writer.message(reply, &letter(1, "結果")).unwrap();
        complete(&mut writer, B, token);
        answered(&mut writer, 9);
        let token = answering(&mut writer, A);
        complete(&mut writer, A, token);
        answered(&mut writer, 9);
        rewind(&mut writer, 900, 1).unwrap();
        let again = "SELECT ifnull(group_concat(kind, ' '), '')
                     FROM (SELECT kind FROM turn_inputs
                           WHERE resent_from IS NOT NULL ORDER BY kind)";
        let waiting = "SELECT count(*) FROM turn_inputs AS i
                       JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
                       WHERE i.thread_id = printf('%026d', 1) AND t.state = 'waiting'
                           AND i.withdrawn_at IS NULL AND i.resent_from IS NULL";
        let expected = if asked_in_undone {
            ("", "0")
        } else {
            ("reply user", "1")
        };
        assert_eq!(
            (place.one(again).as_str(), place.one(waiting).as_str()),
            expected,
            "{asked_in_undone}"
        );
        whole_board(&place.direct());
    }
}

/// 断られた依頼の知らせは、依頼を出した所が残るなら、もう一度届ける。出した所を取り消すなら、届けない
#[test]
fn a_closed_notice_follows_where_the_request_was_sent() {
    for sent_in_undone in [false, true] {
        let place = talk();
        let mut writer = place.open().unwrap();
        let sending = if sent_in_undone { 2 } else { 1 };
        for turn in [1, 2] {
            say(&mut writer, A, "続き");
            let token = answering(&mut writer, A);
            if turn == sending {
                message(&mut writer, turn, A, B, REQUEST);
            }
            complete(&mut writer, A, token);
        }
        // Bの利用者が、読まれる前の依頼を、待ちから外す
        let input = place.one("SELECT id FROM turn_inputs WHERE thread_id = printf('%026d', 2)");
        let input = InputId(number(input.parse().unwrap()));
        let by = Withdrawer::User;
        op(&mut writer, B, Op::Withdraw { input, by });
        let token = answering(&mut writer, A);
        complete(&mut writer, A, token);
        rewind(&mut writer, 900, 1).unwrap();
        let again = "SELECT count(*) FROM turn_inputs
                     WHERE kind = 'closed' AND resent_from IS NOT NULL";
        let expected = if sent_in_undone { "0" } else { "1" };
        assert_eq!(place.one(again), expected, "{sent_in_undone}");
    }
}

/// 相手が読んだかもしれないもの（送り直すと決めたTurnの依頼）は、取り下げない
#[test]
fn what_the_other_side_may_have_read_is_not_called_off() {
    let (place, mut writer) = worked();
    send(&mut writer, C);
    writer.restart(RestartKind::Normal).unwrap();
    let target = ResolveTarget::Turn(TurnNo(1));
    let resend = true;
    op(&mut writer, C, Op::Resolve { target, resend });
    rewind(&mut writer, 900, 1).unwrap();
    let letters = "SELECT group_concat(stage, ' ') FROM (SELECT * FROM messages ORDER BY id)";
    assert_eq!(place.one(letters), "open open closed");
    let waiting = "SELECT count(*) FROM turn_inputs AS i
                   JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
                   WHERE i.thread_id = printf('%026d', 3) AND t.state = 'waiting'
                       AND i.withdrawn_at IS NULL";
    assert_eq!(place.one(waiting), "2");
}

/// ACZ-44：控えの時点で待っていた、取り消すTurnの問いへの答えは、当て直しでも取り下げる
#[test]
fn a_rewind_done_again_withdraws_what_was_waiting() {
    for broken in [false, true] {
        let (place, mut writer) = worked();
        place.raw("UPDATE approvals SET state = 'allowed', decided_at = 'x'");
        answered(&mut writer, 9);
        let backup = writer.start_backup(None, BackupReason::Daily);
        let backup = backup.unwrap().finish().unwrap();
        writer.ids.start_after(Some(backup.id.parse().unwrap()));
        rewind(&mut writer, 900, 1).unwrap();
        drop(writer);
        if broken {
            let mut bytes = std::fs::read(place.root.db()).unwrap();
            bytes[..3000].fill(9);
            std::fs::write(place.root.db(), bytes).unwrap();
        }

        let from = RestoreFrom::Here(backup.id.parse().unwrap());
        restore(&place.root, SystemSource, &from, None, false).unwrap();
        whole_board(&place.direct());
        let answers = "SELECT count(*) FROM turn_inputs
                       WHERE approval_id IS NOT NULL AND withdrawn_at IS NULL";
        assert_eq!(place.one(answers), "0", "{broken}");
    }
}

/// 利用上限で終わるTurnを一つ作る
fn limited(writer: &mut Writer) {
    say(writer, A, "始めて");
    let token = answering(writer, A);
    let until = Some(Time(1));
    let cause = Cause::UsageLimit { until };
    op(writer, A, Op::Interrupt { token, cause });
}

/// 再開と、利用上限の続きは、取り消したTurnを見ない
#[test]
fn going_on_does_not_look_at_undone_turns() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "一");
    let token = answering(&mut writer, A);
    complete(&mut writer, A, token);
    say(&mut writer, A, "二");
    answering(&mut writer, A);
    writer.restart(RestartKind::Normal).unwrap();
    let cut = || {
        Reader::open(&place.root)
            .unwrap()
            .resumable()
            .unwrap()
            .len()
    };
    assert_eq!(cut(), 1);
    rewind(&mut writer, 900, 1).unwrap();
    assert_eq!(cut(), 0);

    limited(&mut writer);
    assert_eq!(writer.limited().unwrap()[0].in_a_row, 1);
    rewind(&mut writer, 901, 1).unwrap();
    assert_eq!(writer.limited().unwrap(), []);
    // 取り消した上限は、続けて上限になった回数に数えない
    let hold = Hold::UsageLimit {
        until: Some(Time(1)),
    };
    let by = ReleasedBy::User;
    op(&mut writer, A, Op::Release { hold, by });
    limited(&mut writer);
    assert_eq!(writer.limited().unwrap()[0].in_a_row, 1);
}

/// 渡す前の確かめが選ぶ、現在地の版
fn handed(place: &Place, turn: u64, again: Again) -> Option<crate::turns::NoteToGive> {
    let reader = Reader::open(&place.root).unwrap();
    let before = reader.before_sending(A, TurnNo(turn), "claude", again, None);
    before.unwrap().note
}

fn goal(writer: &mut Writer, place: &Place, number: u128, words: &str) {
    let seen = Reader::open(&place.root).unwrap().note(A).unwrap().seen;
    let edit = NoteEdit::Add(NoteLine {
        kind: NoteKind::Goal,
        text: words.into(),
        about: None,
    });
    let operation = operation_at(number);
    writer
        .change_note(&operation, A, NoteBy::Agent, &seen, &edit, &|_| vec![])
        .unwrap();
}

fn said(writer: &mut Writer, turn: u64) {
    let records = Records {
        events: vec![Event::Said {
            kind: "agent".into(),
            text: Some("a".repeat(100)),
            data: None,
        }],
        ..Records::default()
    };
    writer.record(A, TurnNo(turn), &records).unwrap();
}

/// 取り消したTurnで書いた版は、次に渡さず、一覧の要点に出さず、反映した位置にも、続きの会話にも使わない
#[test]
fn an_undone_note_version_is_left_everywhere() {
    let place = seated();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "一");
    let token = answering(&mut writer, A);
    note(&mut writer, &place, 910, NoteBy::Agent, "一");
    said(&mut writer, 1);
    complete(&mut writer, A, token);
    say(&mut writer, A, "二");
    let token = answering(&mut writer, A);
    said(&mut writer, 2);
    goal(&mut writer, &place, 911, "二の目的");
    complete(&mut writer, A, token);
    rewind(&mut writer, 900, 1).unwrap();

    let reader = Reader::open(&place.root).unwrap();
    let claude = acz_rules::Reader::Ai(Provider("claude".into()));
    let talk = format!("acz:thread/{:026}", 1);
    let opened = reader
        .resolve(std::slice::from_ref(&talk), &Reading::by(claude))
        .unwrap();
    let summary = &opened.data["items"][0]["summary"];
    assert_eq!(summary.as_str(), None, "{summary}");
    assert_eq!(reader.unreflected(A).unwrap(), "一".len() + 100);
    drop(reader);

    say(&mut writer, A, "三");
    assert_eq!(handed(&place, 3, Again::All).unwrap().version, 1);

    succeed::stop(&mut writer);
    let new = succeed::go(&mut writer, 920, &succeed::ask(true, None)).unwrap();
    let note = Reader::open(&place.root).unwrap().note(new).unwrap();
    assert_eq!(note.items.values().map(Vec::len).sum::<usize>(), 1);
}

/// 取り消したTurnにだけ渡した、利用者の直した版は、まだ渡していないものとして扱う
#[test]
fn a_note_given_only_in_an_undone_turn_is_given_again() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "一");
    let token = answering(&mut writer, A);
    complete(&mut writer, A, token);
    note(&mut writer, &place, 910, NoteBy::User, "利用者");
    say(&mut writer, A, "二");
    let given = vec![handed(&place, 2, Again::Changed).unwrap().given(A)];
    let token = answering(&mut writer, A);
    let records = Records {
        given,
        ..Records::default()
    };
    writer.record(A, TurnNo(2), &records).unwrap();
    complete(&mut writer, A, token);
    say(&mut writer, A, "三");
    assert!(handed(&place, 3, Again::Changed).is_none());
    // 戻すと、二つ目に渡した分は、渡していないことになる
    rewind(&mut writer, 900, 1).unwrap();
    assert!(handed(&place, 3, Again::Changed).is_some());
}

/// 前に見る答えは、行うことと同じで、何も変えない。見た後に変わっていたら、行わない
#[test]
fn what_is_seen_beforehand_is_what_is_done() {
    let (place, mut writer) = worked();
    let before = place.one(TURNS);
    let seen = writer.preview_rewind(A, TurnNo(1)).unwrap();
    assert_eq!(place.one(TURNS), before, "見ただけでは変えない");
    let kinds = |moved: &[Moved]| {
        let kinds = moved.iter().map(|one| one.kind.as_str());
        kinds.collect::<Vec<_>>().join(" ")
    };
    assert_eq!(seen.seen.turns, [2]);
    assert_eq!(kinds(&seen.again), "request");
    assert_eq!(kinds(&seen.called_off), "request notice");
    assert_eq!(seen.withdrawn, []);
    assert_eq!(seen.approvals, [("ask".to_owned(), 1)]);
    assert_eq!(seen.received, []);

    // 会話の番号か、DBの世代が違えば、行わない
    let operation = operation_at(900);
    let mut renamed = seen.seen.clone();
    renamed.rev += 1;
    let mut restored = seen.seen.clone();
    restored.generation = Ulid::from_number(5);
    for other in [renamed, restored] {
        let stale = writer.rewind(&operation, A, TurnNo(1), Some(&other));
        assert!(matches!(stale, Err(ChangeError::Stale)), "{stale:?}");
    }

    // 見た後に、相手が読んだ。取り下げるものが変わるので、行わない
    let token = answering(&mut writer, C);
    complete(&mut writer, C, token);
    let stale = writer.rehearse_rewind(&operation, A, TurnNo(1), &seen.seen);
    assert!(matches!(stale, Err(ChangeError::Stale)), "{stale:?}");
    let stale = writer.rewind(&operation, A, TurnNo(1), Some(&seen.seen));
    assert!(matches!(stale, Err(ChangeError::Stale)), "{stale:?}");
    let undone = "SELECT count(*) FROM turns WHERE undone = 1";
    assert_eq!(place.one(undone), "0");

    let seen = writer.preview_rewind(A, TurnNo(1)).unwrap();
    assert_eq!(seen.called_off, []);
    assert_eq!(seen.received, [(Ulid::from_number(3).to_string(), 2)]);
    let fine = writer.rehearse_rewind(&operation, A, TurnNo(1), &seen.seen);
    assert_eq!(fine.unwrap(), RewindRehearsal::Fine);
    assert_eq!(place.one(undone), "0", "下読みでは変えない");
    writer
        .rewind(&operation, A, TurnNo(1), Some(&seen.seen))
        .unwrap();
    assert_eq!(place.one(undone), "1");
    // 送り直された操作は、もう行ったと分かる
    let done = writer.rehearse_rewind(&operation, A, TurnNo(1), &seen.seen);
    assert!(matches!(done, Ok(RewindRehearsal::Again(_))), "{done:?}");
}

/// 戻らないものと、ほかの会話が受け取ったものを示す
#[test]
fn what_does_not_come_back_is_shown() {
    let place = talk();
    place.raw(
        "INSERT INTO threads (id, workspace_id, profile_id, ai, started_by, created_at)
             VALUES (printf('%026d', 4), printf('%026d', 1), printf('%026d', 1),
                 '{\"all\":\"allow\"}', printf('%026d', 1), 'x');",
    );
    let mut writer = place.open().unwrap();
    for who in [A, C] {
        say(&mut writer, who, "一");
        let token = answering(&mut writer, who);
        complete(&mut writer, who, token);
    }
    say(&mut writer, A, "二");
    let token = answering(&mut writer, A);
    message(&mut writer, 2, A, B, REQUEST);
    message(&mut writer, 2, A, ThreadId(4), REQUEST);
    complete(&mut writer, A, token);
    let token = answering(&mut writer, B);
    let id = place.one("SELECT min(id) FROM messages");
    let id = MessageId(number(id.parse().unwrap()));
    let reply = |_: &mut crate::Fresh<'_, '_>| MessageOp::Reply {
        id,
        by: B,
        answer: ReplyAs::Result,
        lacking: false,
    };
    writer.message(reply, &letter(1, "結果")).unwrap();
    complete(&mut writer, B, token);
    place.raw(
        "INSERT INTO turn_files (thread_id, turn, path) VALUES
             (printf('%026d', 1), 1, 'old.txt'), (printf('%026d', 1), 2, 'new.txt');
         INSERT INTO given_items (thread_id, turn, position, how, ref)
             VALUES (printf('%026d', 3), 1, 90, 'opened',
                 printf('acz:thread/%026d#turn=2', 1));
         INSERT INTO awaited (id, thread_id, target_ref, asked_at)
             VALUES (printf('%026d', 11), printf('%026d', 1), 'wmh:question/1', 'x');
         INSERT INTO repositories (id) VALUES ('r');
         INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote,
                 deletes_ref, findings, send_state, created_at, decided_at)
             VALUES (printf('%026d', 10), printf('%026d', 1), 2, 'push', '{}', 'allowed', 'r', 'o',
                 1, '[]', 'sent', 'x', 'x');",
    );
    let seen = writer.preview_rewind(A, TurnNo(1)).unwrap();
    assert_eq!(seen.files, ["new.txt"]);
    let pushed = SentPush {
        id: format!("{:026}", 10),
        remote: "o".into(),
        state: "sent".into(),
    };
    assert_eq!(seen.pushes, [pushed]);
    let talks = |number| Ulid::from_number(number).to_string();
    assert_eq!(seen.started, [talks(4)]);
    // 2が受け取ったのは依頼の1件（返信は2が出したもの）。3は、2つ目のTurnを読んだ。4は読む前なので取り下げる
    assert_eq!(seen.received, [(talks(2), 1), (talks(3), 1)]);
    let called_off = seen.called_off.iter().map(|one| one.peer.clone());
    assert_eq!(called_off.collect::<Vec<_>>(), [Some(talks(4))]);
    assert_eq!((seen.replies_waiting, seen.awaited), (1, 1));
}

/// WMHとKBPで決まったことは戻らない。取り消した応答で読んだ知らせは、本文と元の参照のまま、もう一度届ける。
/// 届けた鍵は残るので、変化を読み直しても、二つにならない
#[test]
fn what_the_products_decided_comes_again() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "一");
    let token = answering(&mut writer, A);
    complete(&mut writer, A, token);
    let arrival = |op, target, body: &str| Arrival {
        key: DeliveredKey {
            op: OpId(op),
            target,
            to: Recipient::Thread(A),
            about: About::Ruling,
        },
        to: A,
        body: body.into(),
        read_at: None,
        value: crate::Checked::default(),
    };
    let save = |place: &Place, product: &str, one: Arrival| FeedSave {
        product: product.into(),
        seats: Reader::open(&place.root)
            .unwrap()
            .listening(&Default::default())
            .unwrap()
            .seats,
        arrivals: vec![one],
        ..FeedSave::default()
    };
    let wmh = save(&place, "wmh", arrival(1, Target::Question(1), "架空の判断"));
    writer.feed(&wmh).unwrap();
    let kbp = save(&place, "kbp", arrival(2, Target::Proposal(2), "架空の採否"));
    writer.feed(&kbp).unwrap();
    let token = answering(&mut writer, A);
    complete(&mut writer, A, token);

    let seen = writer.preview_rewind(A, TurnNo(1)).unwrap();
    let kinds = seen.again.iter().map(|one| one.kind.as_str());
    assert_eq!(kinds.collect::<Vec<_>>(), ["wmh", "kbp"]);
    rewind(&mut writer, 900, 1).unwrap();
    let again = "SELECT group_concat(i.kind || i.body || (i.origin_ref = o.origin_ref), ' ')
                 FROM turn_inputs AS i JOIN turn_inputs AS o ON o.id = i.resent_from
                 JOIN turns AS t ON (t.thread_id, t.number) = (i.thread_id, i.turn)
                 WHERE t.state = 'waiting'";
    assert_eq!(place.one(again), "wmh架空の判断1 kbp架空の採否1");
    writer.feed(&wmh).unwrap();
    writer.feed(&kbp).unwrap();
    let all = "SELECT (SELECT count(*) FROM turn_inputs WHERE kind IN ('wmh', 'kbp'))
                   || ':' || (SELECT count(*) FROM delivered)";
    assert_eq!(place.one(all), "4:2");
    whole_board(&place.direct());
}
