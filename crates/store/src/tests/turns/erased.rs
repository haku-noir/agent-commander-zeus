//! 会話を消す。

use super::*;
use crate::tests::restore;
use crate::{
    ApprovalKind, BackupReason, DataRoot, EraseError, EraseRehearsal, EraseSeen, Item, NewApproval,
    Notice, Operation, RestoreFrom, Standing, backups, talk_traces, turns,
};

const PERSON: &str = "wmh:actor/1";
const FILE: &str = "00000000000000000000000AT1";
const KEPT: &str = "00000000000000000000000AT1.txt";

fn ulid(who: ThreadId) -> Ulid {
    Ulid::from_number(who.0)
}

pub(super) fn erase(writer: &mut Writer, who: ThreadId, n: u128) -> Result<Once, TurnError> {
    erase_with(writer, who, n, false)
}

fn erase_with(
    writer: &mut Writer,
    who: ThreadId,
    n: u128,
    accept_unsettled: bool,
) -> Result<Once, TurnError> {
    let input = json!({ "thread": who.0.to_string() });
    let operation = Operation {
        id: Ulid::from_number(1 << 100 | n),
        name: "erase_talk",
        caller: PERSON,
        input: &input,
    };
    writer.erase_talk(&operation, who, Some(PERSON), accept_unsettled)
}

/// 子プロセスで、Bを消す
pub(in crate::tests) fn erase_b(root: &DataRoot) {
    let mut writer = Writer::open(root, SystemSource).unwrap();
    erase(&mut writer, B, 1).unwrap();
}

/// Bは、Aからの依頼に応答し終えていて、題、現在地、添付がある
fn b_has_words() -> (Place, Writer) {
    let (place, token) = b_is_answering();
    let mut writer = place.open().unwrap();
    complete(&mut writer, B, token);
    place.raw(&format!(
        "UPDATE threads SET title = 'ひみつの題' WHERE id = printf('%026d', 2);
         BEGIN; INSERT INTO erase_gate DEFAULT VALUES;
         UPDATE turns SET end_note = 'ひみつのわけ' WHERE thread_id = printf('%026d', 2);
         DELETE FROM erase_gate; COMMIT;
         INSERT INTO events (id, thread_id, turn, kind, at, text)
             VALUES (printf('%026d', 8), printf('%026d', 2), 1, 'agent', 'x', 'ひみつの発言');
         INSERT INTO notes (thread_id, version, content, author, written_turn, written_reads, reflected, at) VALUES (printf('%026d', 2), 1, '{{\"x\":\"ひみつの現在地\"}}', 'agent', 1, 0, 0, 'x');
         INSERT INTO attachments VALUES ('{FILE}', printf('%026d', 2), '図', 'text/plain', 3, zeroblob(32), 'x');"
    ));
    let folder = place.root.sky().join("attachments");
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(folder.join(KEPT), "ひみつの添付").unwrap();
    (place, writer)
}

/// 消した会話には番号と日時だけが残り、相手に知らせ、ほかの製品に `lost` と知らせる
#[track_caller]
fn gone(place: &Place) {
    let left = "SELECT (SELECT count(*) FROM events WHERE thread_id = printf('%026d', 2))
                || (SELECT count(*) FROM notes) || (SELECT count(*) FROM attachments)
                || (SELECT count(title) || count(deleted_at) FROM threads WHERE id = printf('%026d', 2))
                || (SELECT count(*) > 0 FROM turns WHERE thread_id = printf('%026d', 2))";
    assert_eq!(place.one(left), "000011");
    let ending = "SELECT group_concat(DISTINCT ending) FROM messages";
    assert_eq!(place.one(ending), "thread_gone");
    let told =
        "SELECT count(*) FROM turn_inputs WHERE kind = 'closed' AND thread_id = printf('%026d', 1)";
    assert_eq!(place.one(told), "1");
    let change = "SELECT group_concat(type || (thread_id = printf('%026d', 2)) || ifnull(first_turn, '-') || actor)
                  FROM changes";
    assert_eq!(place.one(change), format!("lost1-{PERSON}"));
    assert!(!place.root.sky().join("attachments").join(KEPT).exists());
    // DBのファイルにも、空いた所にも残らない
    for name in ["acz.sqlite3", "acz.sqlite3-wal"] {
        let bytes = std::fs::read(place.root.sky().join(name)).unwrap_or_default();
        assert!(
            memchr::memmem::find(&bytes, "ひみつの".as_bytes()).is_none(),
            "{name}"
        );
    }
    turns::whole_board(&place.direct());
}

#[test]
fn an_erased_talk_keeps_only_numbers_and_tells_the_other() {
    let (place, mut writer) = b_has_words();
    let first = erase(&mut writer, B, 1).unwrap();
    let Once::First(Answer::Changed { items, .. }) = first else {
        panic!("消えるはず: {first:?}")
    };
    let of_b = format!("acz:thread/{}", ulid(B));
    let mine: Vec<&Item> = items.iter().filter(|item| item.reference == of_b).collect();
    assert_eq!((mine.len(), mine[0].state.as_deref()), (1, Some("lost")));
    gone(&place);
    // 同じ操作は、もう一度行わない。別の操作では、もうないと断る
    assert!(matches!(erase(&mut writer, B, 1), Ok(Once::Again(again)) if again == items));
    let refused = erase(&mut writer, B, 2);
    let gone_already = matches!(
        refused,
        Err(TurnError::Refused(Rule::M8, Refusal::ThreadGone))
    );
    assert!(gone_already, "{refused:?}");
    // 消した印は一つだけ
    let marks = std::fs::read_to_string(place.root.backup().join("marks.jsonl")).unwrap();
    assert_eq!(marks.matches(r#""what":"gone""#).count(), 1);
    assert_eq!(marks.matches(r#""what":"erased""#).count(), 0, "{marks}");
}

/// 応答中の会話は断り、何も変えない
#[test]
fn a_talk_that_is_answering_is_not_erased() {
    let (place, _token) = b_is_answering();
    let mut writer = place.open().unwrap();
    place.raw("UPDATE threads SET title = '題' WHERE id = printf('%026d', 2)");
    let refused = erase(&mut writer, B, 1);
    assert!(
        matches!(
            refused,
            Err(TurnError::Refused(Rule::M8, Refusal::StillAnswering))
        ),
        "{refused:?}"
    );
    assert_eq!(
        place.one("SELECT count(*) || (SELECT count(title) FROM threads) FROM changes"),
        "01"
    );
}

/// 保管した会話も消せる。片付けは、保管のときに済んでいる
#[test]
fn an_archived_talk_is_erased_too() {
    let (place, mut writer) = b_has_words();
    let archive = Ask::Message(MessageOp::Remove { thread: B });
    run(&mut writer, archive, &With::default()).unwrap();
    assert!(matches!(erase(&mut writer, B, 1), Ok(Once::First(_))));
    gone(&place);
}

/// どこで落ちても、消えていないか、すべて消えたかのどちらか。添付も、次に開いたときに合う
#[test]
fn an_erasure_of_a_talk_cut_off_by_a_kill_is_whole_or_nothing() {
    std::thread::scope(|all| {
        for (point, saved) in [
            ("apply:changed", false),
            ("commit:appended", false),
            ("apply:committed", true),
            ("talk:erased", true),
        ] {
            all.spawn(move || {
                let (place, writer) = b_has_words();
                drop(writer);
                drop(stopped(&place, "erase-talk", point));
                let mut writer = place.open().unwrap();
                let file = place.root.sky().join("attachments").join(KEPT);
                assert_eq!(file.exists(), !saved, "{point}");
                let done = erase(&mut writer, B, 1).unwrap();
                assert_eq!(matches!(done, Once::Again(_)), saved, "{point}");
                gone(&place);
                let folder = std::fs::read_dir(place.root.sky().join("attachments"));
                assert_eq!(folder.unwrap().count(), 0, "{point}");
            });
        }
    });
}

/// 控えから戻しても、消えたまま。消す前には、残るものを示す
#[test]
fn what_stays_outside_is_shown_and_a_restore_keeps_it_erased() {
    let (place, mut writer) = b_has_words();
    let taken = writer.start_backup(None, BackupReason::Asked).unwrap();
    let taken = taken.finish().unwrap();
    let of = |who| talk_traces(&place.root, ulid(who)).unwrap();
    let (a, b) = (of(A).unwrap(), of(B).unwrap());
    let other = |who| format!("acz:thread/{}", ulid(who));
    assert_eq!((a.open.len(), a.sent.len(), a.answering), (1, 1, false));
    assert_eq!(
        (a.sent[0].other.clone(), b.open[0].other.clone()),
        (other(B), other(A))
    );
    assert_eq!((b.open.len(), b.sent.len()), (1, 0));
    assert_eq!(b.open[0].kind, "request");

    erase(&mut writer, B, 1).unwrap();
    assert_eq!(of(B), None);
    drop(writer);
    let from = RestoreFrom::Here(taken.id.parse().unwrap());
    restore(&place.root, SystemSource, &from, None, false).unwrap();
    assert_eq!(backups(&place.root).unwrap().len(), 2);
    let left =
        "SELECT count(title) || (SELECT count(*) FROM events WHERE thread_id = printf('%026d', 2))
                FROM threads WHERE id = printf('%026d', 2)";
    assert_eq!(place.one(left), "00");
}

/// 結果の分からない送る操作があれば、断って示す。承知の上なら、分からないまま終わりにし、空の中身では送らない
#[test]
fn an_unsettled_operation_stops_the_erasure() {
    let (place, mut writer) = b_has_words();
    place.raw(
        "INSERT INTO outbox (op_id, product, command, input, actor, thread_id, state, created_at)
             VALUES (printf('%026d', 77), 'wmh', 'question answer', '{\"answer\":\"進めてよい\"}', 'wmh:actor/1',
                 printf('%026d', 2), 'pending', 'x'),
                (printf('%026d', 78), 'kbp', 'x', '{\"a\":1}', 'wmh:actor/1', printf('%026d', 1), 'pending', 'x')",
    );
    let traces = talk_traces(&place.root, ulid(B)).unwrap().unwrap();
    assert_eq!(traces.unsettled.len(), 1);
    let refused = erase(&mut writer, B, 1);
    let Err(TurnError::Unsettled(left)) = &refused else {
        panic!("断るはず: {refused:?}")
    };
    assert_eq!(left, &traces.unsettled);
    assert_eq!(
        (left[0].product.as_str(), left[0].command.as_str()),
        ("wmh", "question answer")
    );
    let kept = "SELECT count(title) || (SELECT count(*) FROM changes) FROM threads";
    assert_eq!(place.one(kept), "10", "何も変えない");

    let done = erase_with(&mut writer, B, 2, true).unwrap();
    assert!(matches!(done, Once::First(_)));
    let state =
        "SELECT group_concat(state || input, ' ') FROM (SELECT * FROM outbox ORDER BY op_id)";
    assert_eq!(place.one(state), "abandoned{} pending{\"a\":1}");
    for sql in [
        "UPDATE outbox SET state = 'pending', finished_at = NULL WHERE state = 'abandoned'",
        "UPDATE outbox SET input = '{}' WHERE state = 'pending'",
    ] {
        let sql = format!(
            "BEGIN; INSERT INTO erase_gate DEFAULT VALUES; {sql}; DELETE FROM erase_gate; COMMIT"
        );
        assert!(place.direct().execute_batch(&sql).is_err(), "{sql}");
    }
}

/// 相手の会話も消えたら、やり取りの本文を残す理由がない。どちらを先に消しても同じ
#[test]
fn the_words_between_two_erased_talks_are_gone() {
    for order in [[A, B], [B, A]] {
        let (place, mut writer) = b_has_words();
        let words = "SELECT group_concat(length(body)) FROM messages";
        erase(&mut writer, order[0], 1).unwrap();
        assert_eq!(place.one(words), "2", "相手の会話に残る");
        erase(&mut writer, order[1], 2).unwrap();
        assert_eq!(place.one(words), "0");
    }
}

/// 別の会話の入力も指している添付は、そちらが消えるまで残す
#[test]
fn an_attachment_used_by_another_talk_stays() {
    let (place, mut writer) = b_has_words();
    place.raw(&format!(
        "INSERT INTO turns (thread_id, number, state, created_at) VALUES (printf('%026d', 3), 1, 'waiting', 'x');
         INSERT INTO turn_inputs (id, thread_id, turn, kind, body, attachments, created_at)
             VALUES (printf('%026d', 98), printf('%026d', 3), 1, 'user', 'これを見て', '[\"{FILE}\"]', 'x')"
    ));
    let file = place.root.sky().join("attachments").join(KEPT);
    erase(&mut writer, B, 1).unwrap();
    assert!(file.exists() && place.one("SELECT count(*) FROM attachments") == "1");
    erase(&mut writer, ThreadId(3), 2).unwrap();
    assert!(!file.exists() && place.one("SELECT count(*) FROM attachments") == "0");
}

/// 消した後に届いた出力と問い合わせは、捨てる。書き戻すと、消した中身が残る
#[test]
fn what_comes_after_the_erasure_is_not_kept() {
    let (place, mut writer) = b_has_words();
    assert_eq!(writer.standing(B).unwrap(), Standing::Open);
    erase(&mut writer, B, 1).unwrap();
    assert_eq!(writer.standing(B).unwrap(), Standing::Erased);
    let all = "SELECT (SELECT count(*) FROM events WHERE thread_id = printf('%026d', 2))
               || (SELECT count(*) FROM usage_records WHERE thread_id = printf('%026d', 2))
               || (SELECT count(actual_model) FROM turns WHERE thread_id = printf('%026d', 2))
               || (SELECT count(*) FROM approvals)
               || (SELECT count(*) FROM notifications WHERE thread_id = printf('%026d', 2))";
    assert_eq!(place.one(all), "00000");
    let said = Event::Said {
        kind: "agent".into(),
        text: Some("ひみつの続き".into()),
        data: None,
    };
    let usage = Usage {
        provider: "claude".into(),
        ..Usage::default()
    };
    let records = Records {
        events: vec![said],
        usage: vec![usage],
        actual_model: Some("m1".into()),
        ..Records::default()
    };
    assert_eq!(writer.record(B, TurnNo(1), &records).unwrap(), []);
    let ask = NewApproval {
        turn: TurnNo(1),
        kind: ApprovalKind::Run,
        subject: json!({ "command": "ひみつ" }),
    };
    assert_eq!(writer.ask_person(B, &ask, &records).unwrap(), None);
    let notice = Notice::turn_ended(B, TurnNo(1), "interrupted");
    assert!(!writer.tell_user(&notice).unwrap());
    assert_eq!(place.one(all), "00000");
}

/// 保管した会話の問い合わせも、尋ねない。答える人がいない。記録は続ける
#[test]
fn an_archived_talk_is_not_asked_about() {
    let (place, mut writer) = b_has_words();
    let archive = Ask::Message(MessageOp::Remove { thread: B });
    run(&mut writer, archive, &With::default()).unwrap();
    assert_eq!(writer.standing(B).unwrap(), Standing::Archived);
    let ask = NewApproval {
        turn: TurnNo(1),
        kind: ApprovalKind::Run,
        subject: json!({}),
    };
    let none = Records::default();
    assert_eq!(writer.ask_person(B, &ask, &none).unwrap(), None);
    assert_eq!(place.one("SELECT count(*) FROM approvals"), "0");
}

/// 続けて落ちて全部を止めるときも、消した会話はそのままにする
#[test]
fn a_restart_leaves_an_erased_talk_alone() {
    let (place, mut writer) = b_has_words();
    erase(&mut writer, B, 1).unwrap();
    assert_eq!(writer.restart(RestartKind::CrashedTwice).unwrap(), []);
    let held = "SELECT group_concat(CAST(thread_id AS INTEGER)) FROM thread_holds";
    assert_eq!(place.one(held), "1,3");
}

/// 見たとおりなら消す。見た後に増えたものがあれば、何も変えずに断る。減っていれば、消せる。分岐して写したものは残る
#[test]
fn a_talk_is_erased_only_as_it_was_seen() {
    let (place, mut writer) = b_has_words();
    let fork = super::fork::fork(&mut writer, B, None).unwrap();
    let seen = Reader::open(&place.root).unwrap().erase_seen(B).unwrap();
    let id = |who| ulid(who).to_string();
    assert_eq!(
        (seen.letters.len(), seen.sent.len(), &seen.heirs),
        (1, 0, &[id(fork)].into())
    );
    let heirs = Reader::open(&place.root).unwrap().heirs(B).unwrap();
    assert_eq!(
        (heirs[0].kind.as_str(), heirs[0].title.as_deref()),
        ("fork", Some("ひみつの題"))
    );
    let input = json!({});
    let operation = |n: u128| Operation {
        id: Ulid::from_number(1 << 100 | n),
        name: "erase_talk",
        caller: PERSON,
        input: &input,
    };
    let less = |change: &dyn Fn(&mut EraseSeen)| {
        let mut seen = seen.clone();
        change(&mut seen);
        seen
    };
    let whole = "SELECT group_concat(rev || ifnull(title, '-') || ifnull(deleted_at, ''), ' ') FROM threads";
    let before = place.one(whole);
    for (n, old) in [
        less(&|seen| seen.letters.clear()),
        less(&|seen| seen.heirs.clear()),
        EraseSeen {
            unrecorded: 0,
            ..EraseSeen::default()
        },
    ]
    .iter()
    .enumerate()
    {
        let n = n as u128;
        let refused = writer.rehearse_erase(&operation(n), B, old, false);
        assert!(matches!(refused, Err(EraseError::Grown)), "{refused:?}");
        let refused = writer.erase_as_seen(&operation(n), B, None, false, old, None);
        assert!(matches!(refused, Err(EraseError::Grown)), "{refused:?}");
    }
    assert_eq!(place.one(whole), before);
    let more = less(&|seen| {
        seen.inputs.insert("もう読んだもの".into());
    });
    let fine = writer
        .rehearse_erase(&operation(9), B, &more, false)
        .unwrap();
    assert_eq!(
        (fine, place.one(whole)),
        (EraseRehearsal::Fine(false), before)
    );
    let notice = Notice {
        kind: "erased_unchecked".into(),
        thread: None,
        body: json!({}),
        once: None,
    };
    let done = writer.erase_as_seen(&operation(9), B, None, false, &more, Some(&notice));
    assert!(matches!(done, Ok(Once::First(_))));
    let told = "SELECT count(*) FROM notifications WHERE kind = 'erased_unchecked'";
    assert_eq!(place.one(told), "1");
    let again = writer
        .rehearse_erase(&operation(9), B, &more, false)
        .unwrap();
    assert!(matches!(again, EraseRehearsal::Again(_)));
    let gone = writer.rehearse_erase(&operation(10), B, &more, false);
    assert!(matches!(gone, Err(EraseError::Gone)));
    // ほかの会話へ送ったものと、待ちの入力も、見ていなければ断る
    let refuses = |writer: &mut Writer, change: &dyn Fn(&mut EraseSeen)| {
        let mut seen = Reader::open(&place.root).unwrap().erase_seen(A).unwrap();
        change(&mut seen);
        let looked = writer.rehearse_erase(&operation(11), A, &seen, false);
        matches!(looked, Err(EraseError::Grown))
    };
    say(&mut writer, A, "まだ送っていない");
    assert!(!refuses(&mut writer, &|_| {}));
    assert!(refuses(&mut writer, &|seen| seen.sent.clear()));
    assert!(refuses(&mut writer, &|seen| seen.inputs.clear()));
    let kept = format!("SELECT title FROM threads WHERE id = '{}'", id(fork));
    assert_eq!(place.one(&kept), "ひみつの題");
}
