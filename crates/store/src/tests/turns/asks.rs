//! 利用者に尋ねる、知らせる（docs/DETAIL.md 5章）。

use serde_json::Value;

use super::*;
use crate::ai::Access;
use crate::values::Computed;
use crate::{Again, Applied, ChangeError, Notice, Operation, Replied};

const NO_CODEX: &str = r#"{"all":"allow","except":{"codex":"deny"}}"#;
const NO_CLAUDE: &str = r#"{"all":"allow","except":{"claude":"deny"}}"#;
const NO_AGY: &str = r#"{"all":"allow","except":{"agy":"deny"}}"#;

fn id_of(who: ThreadId) -> String {
    format!("{:026}", who.0)
}

/// 試験ごとに違う操作ID。`n` が同じなら、同じ操作の送り直し
fn op_of<'a>(n: u64, input: &'a Value) -> Operation<'a> {
    Operation {
        id: Ulid::from_number(u128::from(n) + 1),
        name: "ask",
        caller: "試験",
        input,
    }
}

fn question(writer: &mut Writer, n: u64, who: ThreadId) -> Result<Applied, ChangeError> {
    let input = json!({ "n": n });
    writer.ask_question(&op_of(n, &input), who, "どれにする", &["甲".into()])
}

fn notify(writer: &mut Writer, n: u64, who: ThreadId) -> Result<Applied, ChangeError> {
    let input = json!({ "n": n });
    writer.notify_user(&op_of(n, &input), who, "終わった")
}

/// 一番新しい問い
fn last(place: &Place) -> Ulid {
    let id = place.one("SELECT max(id) FROM approvals WHERE kind = 'ask'");
    id.parse().unwrap()
}

fn state(place: &Place) -> String {
    place.one("SELECT group_concat(state, ' ') FROM (SELECT state FROM approvals ORDER BY id)")
}

/// 待ちのTurnの入力の種類
fn waiting(place: &Place, who: ThreadId) -> String {
    place.one(&format!(
        "SELECT group_concat(i.kind, ' ') FROM turn_inputs AS i JOIN turns AS t
             ON (t.thread_id, t.number) = (i.thread_id, i.turn)
         WHERE t.thread_id = '{}' AND t.state = 'waiting' AND i.withdrawn_at IS NULL",
        id_of(who)
    ))
}

/// 答えは、利用者の発言として、一度だけ待ちに入る。もう一度同じ答えなら、何も変えない
#[test]
fn an_answer_arrives_once_as_what_the_user_said() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    question(&mut writer, 1, A).unwrap();
    let asked = last(&place);
    assert!(matches!(
        question(&mut writer, 1, A).unwrap(),
        Applied::Again(_)
    ));
    assert_eq!(state(&place), "waiting");

    let reply = |writer: &mut Writer, text| writer.reply_question(asked, text).unwrap();
    assert_eq!(reply(&mut writer, Some("甲にする")), Replied::Saved);
    assert_eq!(reply(&mut writer, Some("甲にする")), Replied::Again);
    assert_eq!(reply(&mut writer, Some("乙にする")), Replied::Gone);
    assert_eq!(reply(&mut writer, None), Replied::Gone);
    assert_eq!(waiting(&place, A), "user");
    let kept =
        "SELECT body || ' ' || (approval_id IS NOT NULL) FROM turn_inputs WHERE body = '甲にする'";
    assert_eq!(place.one(kept), "甲にする 1");
}

/// 答えずに閉じた問いは、何も届けない
#[test]
fn a_dismissed_question_wakes_nobody() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    question(&mut writer, 1, A).unwrap();
    let asked = last(&place);
    assert_eq!(writer.reply_question(asked, None).unwrap(), Replied::Saved);
    assert_eq!(writer.reply_question(asked, None).unwrap(), Replied::Again);
    assert_eq!(
        (state(&place), waiting(&place, A)),
        ("denied".into(), "なし".into())
    );
}

/// 尋ねたTurnが中断すれば、実行の許可と同じに取り下げる。完了したTurnの問いは、止めても残り、答えると止めが外れる
#[test]
fn a_question_follows_the_turn_it_was_asked_in() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    question(&mut writer, 1, A).unwrap();
    let by = Stopper::User;
    // 応答中に止めると、そのTurnは中断になる
    op(
        &mut writer,
        A,
        Op::Stop {
            by,
            unwritten: None,
        },
    );
    assert_eq!(state(&place), "withdrawn");
    assert_eq!(
        writer.reply_question(last(&place), Some("遅い")).unwrap(),
        Replied::Gone
    );
    let reader = Reader::open(&place.root).unwrap();
    assert_eq!(reader.dropped_questions(A, TurnNo(1)).unwrap(), 1);

    say(&mut writer, A, "もう一度");
    let token = answering(&mut writer, A);
    question(&mut writer, 2, A).unwrap();
    complete(&mut writer, A, token);
    op(
        &mut writer,
        A,
        Op::Stop {
            by,
            unwritten: None,
        },
    );
    assert_eq!(state(&place), "withdrawn waiting");
    let held = "SELECT group_concat(reason) FROM thread_holds";
    assert_eq!(place.one(held), "stopped");
    assert_eq!(
        writer.reply_question(last(&place), Some("甲")).unwrap(),
        Replied::Saved
    );
    assert_eq!(place.one(held), "なし");
}

/// 片付けた会話の問いは、取り下げる
#[test]
fn a_removed_talk_asks_nothing() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    question(&mut writer, 1, A).unwrap();
    let token = place.one("SELECT tokens ->> 0 FROM turns WHERE state = 'sent'");
    complete(&mut writer, A, Token(number(token.parse().unwrap())));
    let with = With {
        removal: Removal::Archive,
        ..With::default()
    };
    run(
        &mut writer,
        Ask::Message(MessageOp::Remove { thread: A }),
        &with,
    )
    .unwrap();
    assert_eq!(state(&place), "withdrawn");
    assert!(matches!(
        question(&mut writer, 2, A),
        Err(ChangeError::Closed)
    ));
    assert!(matches!(
        notify(&mut writer, 3, A),
        Err(ChangeError::Closed)
    ));
}

/// 答えを待つ間は、催促しない（ACZ-50）。答えれば、待ちに入るのは利用者の発言だけ
#[test]
fn acz_50_no_reminder_while_the_user_is_asked() {
    for asks in [true, false] {
        let (place, token) = b_is_answering();
        let mut writer = place.open().unwrap();
        if asks {
            question(&mut writer, 1, B).unwrap();
        }
        complete(&mut writer, B, token);
        writer.tend().unwrap();
        let want = if asks { "なし" } else { "reminder" };
        assert_eq!(waiting(&place, B), want, "{asks}");
    }
}

/// 応答していない会話からは尋ねられない。待てる問いと、読まれていない知らせには、上限がある
#[test]
fn questions_and_notices_have_limits() {
    let place = talk();
    let mut writer = place.open().unwrap();
    assert!(matches!(
        question(&mut writer, 0, A),
        Err(ChangeError::Blocked(_))
    ));
    // 知らせは、応答していなくても出せる
    for n in 1..=5 {
        notify(&mut writer, n, A).unwrap();
    }
    assert!(matches!(
        notify(&mut writer, 6, A),
        Err(ChangeError::Blocked(_))
    ));
    assert!(matches!(
        notify(&mut writer, 5, A).unwrap(),
        Applied::Again(_)
    ));
    notify(&mut writer, 7, B).unwrap();
    writer.read_notices(None).unwrap();
    notify(&mut writer, 6, A).unwrap();

    say(&mut writer, A, "始めて");
    answering(&mut writer, A);
    for n in 11..=15 {
        question(&mut writer, n, A).unwrap();
    }
    assert!(matches!(
        question(&mut writer, 16, A),
        Err(ChangeError::Blocked(_))
    ));
    writer.reply_question(last(&place), None).unwrap();
    question(&mut writer, 16, A).unwrap();
}

/// 答えは、尋ねた所の値を受け継ぐ。尋ねた後に開いたものは入らない。尋ねたTurnを会話から抜いて送っても残り、
/// 送れないプロバイダには渡さない（ACZ-23、ACZ-24）
#[test]
fn acz_24_an_answer_takes_the_value_of_where_it_was_asked() {
    let place = a_is_answering();
    let mut writer = place.open().unwrap();
    let open = |writer: &mut Writer, name: &str, ai: &str| {
        let mut item = GivenItem::new(How::Opened);
        item.reference = Some(name.into());
        item.value.enforced = Some(ai.parse().unwrap());
        let records = Records {
            given: vec![item],
            ..Records::default()
        };
        writer.record(A, TurnNo(1), &records).unwrap();
    };
    open(&mut writer, "wmh:task/1", NO_CODEX);
    question(&mut writer, 1, A).unwrap();
    open(&mut writer, "wmh:task/2", NO_AGY);
    let token = place.one("SELECT tokens ->> 0 FROM turns WHERE state = 'sent'");
    complete(&mut writer, A, Token(number(token.parse().unwrap())));
    writer.reply_question(last(&place), Some("甲")).unwrap();

    let reader = Reader::open(&place.root).unwrap();
    let held = |provider| {
        let before = reader.before_sending(A, TurnNo(2), provider, Again::Changed, None);
        before.unwrap().unsendable.len()
    };
    assert_eq!((held("codex"), held("claude"), held("agy")), (1, 0, 0));

    let prep = prepare(&mut writer, A);
    let left_out: TurnSet = [TurnNo(1)].into_iter().collect();
    let send = |new: &mut crate::Fresh<'_, '_>| Op::Commit {
        prep,
        token: new.token(),
        left_out,
    };
    writer.turn(A, send, &With::default()).unwrap();
    let stored = format!(
        "SELECT ai FROM turns WHERE thread_id = '{}' AND number = 2",
        id_of(A)
    );
    assert_eq!(place.one(&stored), NO_CODEX);
    let all = Computed::read(&place.direct()).unwrap();
    assert_eq!(all.turn(&id_of(A), 2).to_string(), NO_CODEX);

    // 送った後に元が厳しくなっても、尋ねた所からたどる。尋ねたTurnは、この会話に入っていない
    let tighten =
        format!("UPDATE given_items SET enforced_ai = '{NO_CLAUDE}' WHERE ref = 'wmh:task/1'");
    place.direct().execute_batch(&tighten).unwrap();
    let all = Computed::read(&place.direct()).unwrap();
    assert_eq!(all.turn(&id_of(A), 2).of("claude"), Access::Deny);
}

/// 会話の持ち主が異常に終わった知らせは、同じ会話の同じわけなら、読まれるまで1件にする
#[test]
fn an_owner_failure_is_told_once_until_it_is_read() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let mut told = |who: ThreadId, what: &str, stopped: bool| {
        let notice = Notice {
            kind: "owner_failed".into(),
            thread: Some(who),
            body: json!({ "what": what, "stopped": stopped }),
            once: None,
        };
        writer.tell_user(&notice).unwrap()
    };
    assert!(told(A, "甲", false));
    assert!(!told(A, "甲", false));
    // 別のわけ、別の会話、止めたことは、別に知らせる
    assert!(told(A, "乙", false));
    assert!(told(B, "甲", false));
    assert!(told(A, "甲", true));
    assert!(!told(A, "甲", true));
    writer.read_notices(None).unwrap();
    let notice = Notice {
        kind: "owner_failed".into(),
        thread: Some(A),
        body: json!({ "what": "甲", "stopped": false }),
        once: None,
    };
    assert!(writer.tell_user(&notice).unwrap());
}
