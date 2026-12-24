//! 実行係の始まりと終わり、許可の答え、Session、利用上限の口。

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use super::*;
use crate::{
    ApprovalKind, Handed, IdError, NewApproval, Notice, Session, Source as Clock, Watched,
};

const MINUTE: u64 = 60_000;

#[derive(Clone, Default)]
struct Now(Arc<AtomicU64>);

impl Clock for Now {
    fn now_ms(&mut self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    fn random(&mut self) -> Result<[u8; 10], IdError> {
        Ok([0; 10])
    }
}

fn ulid(number: u128) -> Ulid {
    Ulid::from_number(number)
}

fn run_ask(turn: u64) -> NewApproval {
    NewApproval {
        turn: TurnNo(turn),
        kind: ApprovalKind::Run,
        subject: json!({"command": "ls"}),
    }
}

fn session(writer: &mut Writer, who: ThreadId, name: &str) -> Ulid {
    let new = NewSession {
        thread: who,
        provider: "claude".into(),
        name: Some(name.into()),
        workspace: ulid(1),
        profile: None,
        shared: None,
        local: None,
    };
    writer.start_session(&new).unwrap()
}

/// 終わらせずに始め直すのが、落ちたこと。続けて2回、10分の間なら、全部を止める
#[test]
fn two_crashes_within_ten_minutes_stop_everything() {
    let place = talk();
    let clock = Now::default();
    clock.0.store(1_800_000_000_000, Ordering::Relaxed);
    let start = |after: u64| {
        clock.0.fetch_add(after * MINUTE, Ordering::Relaxed);
        let mut writer = Writer::open(&place.root, clock.clone()).unwrap();
        writer.start_run(&[]).unwrap().kind
    };
    assert_eq!(start(0), RestartKind::Normal);
    assert_eq!(start(1), RestartKind::Normal, "落ちたのは1回だけ");
    assert_eq!(start(11), RestartKind::Normal, "間が空いた");
    assert_eq!(place.count("thread_holds"), 0);
    assert_eq!(start(9), RestartKind::CrashedTwice);
    let held = "SELECT group_concat(DISTINCT reason) || count(*) FROM thread_holds";
    assert_eq!(place.one(held), "recovery3");
    // 落ちずに終えれば、前に落ちたことは数えない
    Writer::open(&place.root, clock.clone())
        .unwrap()
        .end_run()
        .unwrap();
    assert_eq!(start(1), RestartKind::Normal);
    assert_eq!(start(1), RestartKind::Normal);
    assert_eq!(start(1), RestartKind::CrashedTwice);
}

/// 完了したTurnに残した裏の許可も、落ちたら取り下げる。pushは、待つプロセスがないので残す
#[test]
fn acz_7_a_restart_withdraws_what_a_process_was_waiting_for() {
    let place = talk();
    let mut writer = place.open().unwrap();
    writer.start_run(&[]).unwrap();
    for (who, done) in [(A, true), (B, false)] {
        say(&mut writer, who, "始めて");
        let token = answering(&mut writer, who);
        let ask = |writer: &mut Writer| {
            writer
                .ask_person(who, &run_ask(1), &Records::default())
                .unwrap()
                .unwrap()
        };
        ask(&mut writer);
        // 決めた後、返す前に落ちる
        let decided = ask(&mut writer);
        assert!(writer.answer_approval(decided, true, None).unwrap());
        if done {
            complete(&mut writer, who, token);
        }
        place.raw(&format!(
            "INSERT INTO repositories (id, audience, push_policy)
                 VALUES ('r{0}', 'private', 'confirm');
             INSERT INTO approvals (id, thread_id, turn, kind, subject, state, repository_id, remote,
                 commits, findings, created_at)
             VALUES (printf('%026d', 90 + {0}), printf('%026d', {0}), 1, 'push', '{{}}', 'waiting',
                 'r{0}', 'origin', '[\"c1\"]', '[]', 'x')",
            who.0
        ));
    }
    assert_eq!(writer.waiting_approvals().unwrap().len(), 2);
    drop(writer);
    let mut writer = place.open().unwrap();
    writer.start_run(&[]).unwrap();
    assert_eq!(writer.waiting_approvals().unwrap(), []);
    let states = "SELECT group_concat(one, ' ') FROM (
        SELECT CAST(thread_id AS INTEGER) || kind || state || ifnull(handed, '') AS one
        FROM approvals ORDER BY thread_id, kind, state)";
    let each = |who: u8| format!("{who}pushwaiting {who}runallowedunknown {who}runwithdrawn");
    assert_eq!(place.one(states), format!("{} {}", each(1), each(2)));
}

/// 準備に渡す本文は、取り下げた分を除いて、届いた順。見張るのは、終わっていないものがあるThreadだけ
#[test]
fn the_runner_reads_the_words_and_the_unfinished_talks() {
    let place = talk();
    let mut writer = place.open().unwrap();
    assert_eq!(writer.watched().unwrap(), []);
    for body in ["一", "二", "三"] {
        say(&mut writer, A, body);
    }
    let read = |writer: &Writer, who| {
        let all = writer.turn_inputs(who, TurnNo(1)).unwrap().into_iter();
        all.map(|i| (i.id, i.kind, i.body.unwrap_or_default()))
            .collect::<Vec<_>>()
    };
    let input = read(&writer, A)[1].0;
    let by = Withdrawer::User;
    op(&mut writer, A, Op::Withdraw { input, by });
    let bodies: Vec<_> = read(&writer, A).into_iter().map(|i| i.2).collect();
    assert_eq!(bodies, ["一", "三"]);
    let watched = |answering| {
        [Watched {
            thread: A,
            answering,
        }]
    };
    prepare(&mut writer, A);
    assert_eq!(writer.watched().unwrap(), watched(false));
    commit(&mut writer, A, &With::default());
    assert_eq!(writer.watched().unwrap(), watched(true));
    // 依頼の本文は、メッセージにある
    let ask = |new: &mut crate::Fresh<'_, '_>| MessageOp::Send {
        id: new.message(),
        kind: MessageKind::Question,
        from: A,
        to: B,
    };
    writer.message(ask, &letter(1, "質問")).unwrap();
    let [(_, kind, body)] = &read(&writer, B)[..] else {
        panic!()
    };
    assert_eq!((kind.as_str(), body.as_str()), ("question", "質問"));

    let notice = Notice {
        kind: "x".into(),
        thread: Some(A),
        body: json!({}),
        once: Some("一度".into()),
    };
    assert!(writer.tell_user(&notice).unwrap());
    assert!(!writer.tell_user(&notice).unwrap());
}

/// 答えは一度だけ。返せなかったことも残る
#[test]
fn an_answer_is_kept_once_with_whether_it_reached_the_process() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let token = answering(&mut writer, A);
    let call = Event::Said {
        kind: "tool_call".into(),
        text: None,
        data: Some(json!({"tool": "Bash"})),
    };
    let before = Records {
        events: vec![call],
        ..Records::default()
    };
    let first = writer.ask_person(A, &run_ask(1), &before).unwrap().unwrap();
    assert_eq!(place.count("events"), 1, "呼び出しを、先に残していない");
    let waiting = writer.waiting_approvals().unwrap();
    assert_eq!(
        (waiting[0].id, waiting[0].thread, waiting[0].turn),
        (first, A, TurnNo(1))
    );
    // 決める前には、返したことにできない
    assert!(writer.hand_over(first, Handed::Yes).is_err());
    assert!(writer.answer_approval(first, false, Some("だめ")).unwrap());
    assert!(!writer.answer_approval(first, true, None).unwrap());
    assert!(!writer.withdraw_approval(first).unwrap());
    writer.hand_over(first, Handed::No).unwrap();
    assert!(writer.hand_over(first, Handed::Yes).is_err());
    let row = "SELECT state || answer || handed FROM approvals";
    assert_eq!(place.one(row), "deniedだめno");

    // 中断すると、同じ保存で取り下げる。遅れて来た答えは使わない
    let second = writer
        .ask_person(A, &run_ask(1), &Records::default())
        .unwrap()
        .unwrap();
    let cause = Cause::Safety;
    let with = With {
        end_note: Some("長いわけ".repeat(400)),
        ..With::default()
    };
    writer
        .turn(A, |_| Op::Interrupt { token, cause }, &with)
        .unwrap();
    assert!(!writer.answer_approval(second, true, None).unwrap());
    let turn = "SELECT why || octet_length(end_note) || (end_note GLOB '長いわけ*') FROM turns";
    assert_eq!(place.one(turn), "safety20461");
}

/// 確かめられなかった完了にも、わけを残す
#[test]
fn a_doubtful_end_keeps_its_reason() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let token = answering(&mut writer, A);
    let with = With {
        end_note: Some("  記録を確かめられない\n".into()),
        ..With::default()
    };
    let (tokens, unread) = (vec![token], vec![]);
    writer
        .turn(A, |_| Op::Complete { tokens, unread }, &with)
        .unwrap();
    let turn = "SELECT state || end_note FROM turns";
    assert_eq!(place.one(turn), "completed記録を確かめられない");
}

/// 止められなかったプロセスのあるThreadだけを止める。ほかは番号を空ける
#[test]
fn a_process_that_remains_stops_only_its_talk() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let old = session(&mut writer, A, "n0");
    let ended = SessionChange::Ended("替えた".into());
    writer.change_session(old, &ended).unwrap();
    assert_eq!(writer.session(A, "claude").unwrap(), None);
    let sessions = [(A, "n1", 11), (B, "n2", 22)].map(|(who, name, pid)| {
        let made = session(&mut writer, who, name);
        let process = SessionChange::Process { pid, started: 7 };
        writer.change_session(made, &process).unwrap();
        made
    });
    let wanted = Session {
        id: sessions[0],
        thread: A,
        provider: "claude".into(),
        name: Some("n1".into()),
        workspace: ulid(1),
        profile: None,
        shared: None,
        local: None,
        process: Some((11, 7)),
        needs_context: true,
    };
    assert_eq!(writer.session(A, "claude").unwrap(), Some(wanted));
    assert_eq!(writer.session(A, "codex").unwrap(), None);
    let ids = |all: Vec<Session>| all.into_iter().map(|s| s.id).collect::<Vec<_>>();
    assert_eq!(ids(writer.processes().unwrap()), sessions);
    for _ in 0..2 {
        writer.start_run(&sessions[..1]).unwrap();
        assert_eq!(ids(writer.processes().unwrap()), sessions[..1]);
        let holds = "SELECT CAST(thread_id AS INTEGER) || reason FROM thread_holds";
        assert_eq!(place.one(holds), "1cannot_start");
        assert_eq!(place.count("notifications"), 1, "同じプロセスは一度だけ");
    }
}

/// 待ちに戻したTurnは、前のSessionが終わっていても、新しいSessionで送れる
#[test]
fn a_returned_turn_can_be_sent_in_another_session() {
    let place = talk();
    let mut writer = place.open().unwrap();
    say(&mut writer, A, "始めて");
    let send_in = |writer: &mut Writer, name: &str| {
        let on = session(writer, A, name);
        prepare(writer, A);
        let sending = SendWith {
            session: Some(on),
            model: Some(name.into()),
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
        (on, permit.token())
    };
    let (old, token) = send_in(&mut writer, "n1");
    let proof = ReturnProof::SilentExit(token);
    op(&mut writer, A, Op::Return(proof));
    let ended = SessionChange::Ended("続けられない".into());
    writer.change_session(old, &ended).unwrap();
    let (new, _) = send_in(&mut writer, "n2");
    let row = "SELECT session_id || model FROM turns";
    assert_eq!(place.one(row), format!("{new}n2"));
}

/// 一つのThreadだけの後始末は、ほかの応答に触れない
#[test]
fn one_talk_is_settled_without_the_others() {
    let place = talk();
    let mut writer = place.open().unwrap();
    for who in [A, B] {
        say(&mut writer, who, "始めて");
        answering(&mut writer, who);
        writer
            .ask_person(who, &run_ask(1), &Records::default())
            .unwrap()
            .unwrap();
    }
    assert_eq!(writer.restart_thread(A).unwrap(), None);
    let turns = "SELECT group_concat(state || ifnull(why, ''), ' ') FROM turns";
    assert_eq!(place.one(turns), "interruptedserver_crash sent");
    let left: Vec<_> = writer.waiting_approvals().unwrap();
    assert_eq!((left.len(), left[0].thread), (1, B));
    assert_eq!(place.count("notifications"), 1);
    assert_eq!(place.count("thread_holds"), 0);
}

/// 解除を待てるThreadだけが出る。続きは、一度だけ作る
#[test]
fn limited_talks_are_found_until_they_go_on() {
    let place = talk();
    let mut writer = place.open().unwrap();
    let on = session(&mut writer, A, "n1");
    let quota = json!({ "windows": [] });
    let kept = quota.clone();
    let limit = move |writer: &mut Writer, until| {
        say(writer, A, "始めて");
        prepare(writer, A);
        let sending = SendWith {
            session: Some(on),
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
        let cause = Cause::UsageLimit { until };
        let turn = writer.thread(A).unwrap().unwrap().sent().unwrap().0;
        let said = Event::Said {
            kind: "limit".into(),
            text: None,
            data: Some(kept.clone()),
        };
        let records = Records {
            events: vec![said],
            ..Records::default()
        };
        let with = With {
            records: Some((turn, records)),
            ..With::default()
        };
        let ended = |_: &mut crate::Fresh<'_, '_>| Op::Interrupt { token, cause };
        writer.turn(A, ended, &with).unwrap();
    };
    let past = Time(1);
    limit(&mut writer, Some(past));
    let found = writer.limited().unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(
        (
            found[0].thread,
            found[0].turn,
            found[0].until,
            found[0].in_a_row
        ),
        (A, TurnNo(1), past, 1)
    );
    assert_eq!(found[0].provider.as_deref(), Some("claude"));
    assert_eq!(found[0].quota, Some(quota));
    let now = writer.now().unwrap();
    assert!((now.0 - 60_000..=now.0).contains(&found[0].limited_at.0));
    // ほかに止める理由があれば出ない
    let hold = Hold::Frozen;
    op(&mut writer, A, Op::Hold(hold));
    assert_eq!(writer.limited().unwrap(), []);
    let by = ReleasedBy::Cleared;
    op(&mut writer, A, Op::Release { hold, by });
    op(&mut writer, A, Op::Resume { switched: false });
    assert_eq!(writer.limited().unwrap(), []);
    let made = "SELECT group_concat(turn || kind) || (SELECT resumed FROM turns WHERE number = 1)
                FROM turn_inputs WHERE turn > 1";
    assert_eq!(place.one(made), "2resume1");
    let again = writer.turn(A, |_| Op::Resume { switched: false }, &With::default());
    let refused = matches!(
        again,
        Err(TurnError::Refused(Rule::T12, Refusal::NothingToResume))
    );
    assert!(refused, "{again:?}");

    // 続けて上限になった回数。解除の時刻が分からなければ、待っても続けられない
    limit(&mut writer, Some(past));
    assert_eq!(writer.limited().unwrap()[0].in_a_row, 2);
    op(&mut writer, A, Op::MoveLimit { until: None });
    assert_eq!(writer.limited().unwrap(), []);
}

#[test]
fn going_on_after_a_limit_can_be_turned_off() {
    let place = talk();
    let mut writer = place.open().unwrap();
    assert!(writer.auto_resume().unwrap());
    for on in [false, true, false] {
        writer.set_auto_resume(on).unwrap();
        assert_eq!(writer.auto_resume().unwrap(), on);
    }
    // 読めない値では、勝手に続けない
    place.raw("UPDATE settings SET value = 'null'");
    assert!(!writer.auto_resume().unwrap());
}
