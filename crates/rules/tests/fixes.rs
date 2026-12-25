//! 操作の間に、取り下げ、片付け、停止、古い知らせが入る場面の試験。

mod common;

use acz_rules::*;
use common::scene::*;
use common::{A, B};

const WITHDRAWN: Source = Source::Thread(A, Mail::Withdrawn(M));

/// 依頼を取り下げるか、依頼した側の会話を片付ける。
fn cancels() -> [MessageOp; 2] {
    [
        MessageOp::Withdraw { id: M, by: A },
        MessageOp::Remove { thread: A },
    ]
}

/// 依頼を受けたTurnを、送ると決めたところ。番号は10。
fn sent_request() -> (Test, WritePermit) {
    let mut t = Test::new();
    t.send(1, request(false), A, B);
    let permit = t.commit(B, 10);
    (t, permit)
}

/// 依頼を受けたTurnが、届いたか分からない。
fn unknown_request() -> Test {
    let (mut t, _) = sent_request();
    t.op(B, Op::Restart(RestartKind::Normal));
    t
}

/// 利用者の入力に応答している。
fn answering() -> Test {
    let mut t = Test::new();
    t.arrive(B, Source::User);
    t.start(B);
    t
}

fn resend(turn: u64) -> Op {
    let target = ResolveTarget::Turn(TurnNo(turn));
    let resend = true;
    Op::Resolve { target, resend }
}

fn silent_exit() -> Op {
    Op::Return(ReturnProof::SilentExit(Token(10)))
}

// ── 1　終わった依頼は、待ちに戻らない ──

#[test]
fn acz_2_t8_cancelled_request_does_not_come_back() {
    for cancel in cancels() {
        for way in 0..3 {
            for with_user_input in [false, true] {
                let mut t = Test::new();
                t.send(1, request(false), A, B);
                if with_user_input {
                    t.arrive(B, Source::User);
                }
                let permit = t.commit(B, 10);
                t.message(cancel);
                assert_eq!(t.waiting(B).len(), 1, "取り下げた知らせが待っている");
                let op = match way {
                    0 => Op::Return(ReturnProof::Unwritten(permit)),
                    1 => Op::Stop {
                        by: Stopper::User,
                        unwritten: Some(permit),
                    },
                    _ => silent_exit(),
                };
                t.op(B, op);
                // 一度も読まれていないので、知らせも要らない
                let left = if with_user_input {
                    vec![Source::User]
                } else {
                    vec![]
                };
                assert_eq!(t.waiting(B), left, "{cancel:?} {way}");
            }
        }
    }
}

#[test]
fn acz_2_t11_cancelled_request_is_not_sent_again() {
    let mut t = unknown_request();
    t.message(cancels()[0]);
    t.op(B, resend(1));
    assert_eq!(
        t.waiting(B),
        [WITHDRAWN],
        "読まれたかもしれないので、知らせは残す"
    );
}

#[test]
fn t8_notice_stays_if_the_request_may_have_been_read_before() {
    let mut t = unknown_request();
    t.op(B, resend(1));
    let permit = t.commit(B, 11);
    t.message(cancels()[0]);
    t.op(B, Op::Return(ReturnProof::Unwritten(permit)));
    assert_eq!(t.waiting(B), [WITHDRAWN]);
}

#[test]
fn acz_2_t8_t11_cancelled_question_does_not_come_back() {
    for unknown in [true, false] {
        let mut t = Test::new();
        t.send(1, MessageKind::Question, A, B);
        let permit = t.commit(B, 20);
        t.message(cancels()[0]);
        if unknown {
            t.op(B, Op::Restart(RestartKind::Normal));
            t.op(B, resend(1));
            assert_eq!(t.waiting(B), [WITHDRAWN]);
        } else {
            t.op(B, Op::Return(ReturnProof::Unwritten(permit)));
            assert_eq!(t.waiting(B), []);
        }
    }
}

/// 送り直しを待つ間に終わった。元は読まれたかもしれないので、入力を外し、終わったことも知らせる。
#[test]
fn acz_36_m6_m8_cancelling_a_waiting_resend_still_tells_the_receiver() {
    let resent = || {
        let mut t = unknown_request();
        t.op(B, resend(1));
        t
    };
    for (cancel, told) in cancels().into_iter().zip([WITHDRAWN, closed(1)]) {
        let mut t = resent();
        t.message(cancel);
        assert_eq!(t.waiting(B), [told]);
    }
    // 利用者が、送り直しの入力を外したか、送らないと決めた
    for withhold in [false, true] {
        let mut t = resent();
        let (thread, input) = (B, t.first_input(B));
        let by = Withdrawer::User;
        if withhold {
            t.message(MessageOp::Withhold { thread, input });
        } else {
            t.op(B, Op::Withdraw { input, by });
        }
        assert_eq!(t.waiting(B), [closed(1)]);
        assert!(t.waiting(A).contains(&closed(1)));
    }
}

/// 送り直しに決めた差し込みも、T1と同じように止める理由を外す。
#[test]
fn t11_resent_steer_lifts_holds_like_t1() {
    let mut t = lost_steer();
    t.end(B);
    for hold in [Hold::TooLarge, Hold::Frozen] {
        t.op(B, Op::Hold(hold));
    }
    let target = ResolveTarget::Steer(TurnNo(1), InputId(2));
    let resend = true;
    t.op(B, Op::Resolve { target, resend });
    assert_eq!(t.s.thread(B).holds.as_slice(), [Hold::Frozen]);
}

/// 終わっていても、返信はなくさない。
#[test]
fn acz_12_t8_reply_to_a_finished_request_comes_back() {
    let mut t = Test::requested(false);
    t.reply(1, B, ReplyAs::Result);
    let permit = t.commit(A, 30);
    t.op(A, Op::Return(ReturnProof::Unwritten(permit)));
    assert_eq!(t.waiting(A), [reply_from(B)]);
}

// ── 2　片付け済みの会話は動かない ──

#[test]
fn m8_removed_thread_never_moves_again() {
    let mut t = unknown_request();
    t.message(MessageOp::Remove { thread: B });
    let (prep, token) = (PrepId(50), Token(50));
    let ops = [
        (resend(1), Rule::T11),
        (Op::Prepare { prep }, Rule::T2),
        (
            Op::Commit {
                prep,
                token,
                left_out: TurnSet::default(),
            },
            Rule::T3,
        ),
        (
            Op::SelfStart {
                token,
                left_out: TurnSet::default(),
            },
            Rule::T14,
        ),
        (steer(50, Source::User), Rule::T13),
    ];
    for (op, rule) in ops {
        assert_eq!(
            t.decide_op(B, op),
            Decision::Refuse(rule, Refusal::ThreadGone)
        );
    }
    let tokens = vec![Token(10)];
    let unread = vec![];
    let late = [
        Op::Ack { token: Token(10) },
        Op::Complete { tokens, unread },
        silent_exit(),
    ];
    for op in late {
        assert!(matches!(t.decide_op(B, op), Decision::RecordOnly(_)));
    }
    let next = next_step(&t.s.thread(B).thread(), NOW);
    assert_eq!(next, NextStep::Wait(vec![Reason::Gone]));
    // 「届いたものとする」は、記録を閉じるだけなので受け付ける
    let target = ResolveTarget::Turn(TurnNo(1));
    let resend = false;
    t.op(B, Op::Resolve { target, resend });
}

#[test]
fn m8_removed_thread_does_not_resend_a_steer() {
    let mut t = answering();
    let _ = t.steer(B, 2, Source::User);
    let by = Stopper::User;
    let unwritten = None;
    t.op(B, Op::Stop { by, unwritten });
    t.message(MessageOp::Remove { thread: B });
    let target = ResolveTarget::Steer(TurnNo(1), InputId(2));
    let resend = true;
    let op = Op::Resolve { target, resend };
    let refused = Decision::Refuse(Rule::T11, Refusal::ThreadGone);
    assert_eq!(t.decide_op(B, op), refused);
}

// ── 3　不明の差し込みに、後から証拠が来る ──

/// 差し込みの返事がなく、不明にした。
fn lost_steer() -> Test {
    let mut t = answering();
    let _ = t.steer(B, 2, Source::User);
    let result = SteerResult::NoAnswer;
    t.op(
        B,
        Op::SteerResult {
            input: InputId(2),
            result,
        },
    );
    t
}

fn fate(t: &Test) -> bool {
    let thread = t.s.thread(B).thread();
    let steers = match &thread.turns()[0].state {
        TurnState::Sent(Sent::Received { body, .. })
        | TurnState::Completed(body)
        | TurnState::Interrupted { body, .. } => &body.steers,
        state => panic!("{state:?}"),
    };
    steers[0].fate == SteerFate::Read
}

#[test]
fn acz_2_t5_t6_late_proof_settles_an_unknown_steer() {
    let late_ack = || Op::Ack { token: Token(2) };
    let mut t = lost_steer();
    t.op(B, late_ack());
    assert!(fate(&t));

    // Turnの完了の知らせに、番号が含まれていた
    let mut t = lost_steer();
    let mut tokens = t.tokens(B);
    tokens.push(Token(2));
    let unread = vec![];
    t.op(B, Op::Complete { tokens, unread });
    assert!(fate(&t));

    // Turnが終わった後に来た
    for ack in [true, false] {
        let mut t = lost_steer();
        t.end(B);
        assert!(!fate(&t));
        let tokens = vec![Token(2)];
        let unread = vec![];
        let op = if ack {
            late_ack()
        } else {
            Op::Complete { tokens, unread }
        };
        t.op(B, op);
        assert!(fate(&t));
        let target = ResolveTarget::Steer(TurnNo(1), InputId(2));
        let resend = true;
        let again = t.decide_op(B, Op::Resolve { target, resend });
        assert_eq!(again, Decision::Refuse(Rule::T11, Refusal::NotUnknown));
    }
}

#[test]
fn t5_late_proof_after_the_user_decided_is_only_recorded() {
    for resend in [true, false] {
        let mut t = lost_steer();
        t.end(B);
        let target = ResolveTarget::Steer(TurnNo(1), InputId(2));
        t.op(B, Op::Resolve { target, resend });
        let late = t.decide_op(B, Op::Ack { token: Token(2) });
        assert_eq!(late, Decision::RecordOnly(Rule::T5));
        assert_eq!(t.waiting(B).len(), usize::from(resend));
    }
}

// ── 4　止めている間は、差し込まない ──

#[test]
fn acz_8_t13_no_steer_while_undecided_or_held() {
    let refused = |reason| {
        let why = Refusal::CannotStart(vec![reason]);
        Decision::Refuse(Rule::T13, why)
    };
    let mut t = unknown_request();
    t.op(
        B,
        Op::SelfStart {
            token: Token(3),
            left_out: TurnSet::default(),
        },
    );
    let undecided = refused(Reason::Undecided(TurnNo(1)));
    assert_eq!(t.decide_op(B, steer(4, Source::User)), undecided);

    let mut t = answering();
    let _ = t.steer(B, 2, Source::User);
    t.op(B, Op::Hold(Hold::ConfirmSend));
    let held = refused(Reason::Held(Hold::ConfirmSend));
    assert_eq!(t.decide_op(B, steer(4, Source::User)), held);
    // 始まっている応答の記録は続ける
    t.op(B, Op::Ack { token: Token(2) });
    t.end(B);
    // 時刻が来た理由では断らない
    let mut t = answering();
    t.op(B, Op::Hold(Hold::UsageLimit { until: Some(NOW) }));
    let _ = t.steer(B, 2, Source::User);
}

// ── 5　計画した停止の後の再開 ──

const RESUME: Source = Source::Acz(Own::Resume);

#[test]
fn t10_planned_stop_is_resumed_once() {
    let restart = || Op::Restart(RestartKind::Normal);
    let mut t = Test::requested(false);
    t.fail(B, Cause::PlannedStop);
    assert_eq!(t.waiting(B), []);
    t.op(B, restart());
    assert_eq!(t.waiting(B), [RESUME]);
    assert_eq!(t.follow(B), [], "続けるので、催促しない");
    t.op(B, restart());
    assert_eq!(t.waiting(B), [RESUME], "二度目の起動では作らない");
    // 再開を取り下げた後や、終わった後に起動し直しても、作らない
    let mut dropped = Test {
        s: t.s.clone(),
        ids: 5_000,
        got: vec![],
    };
    let input = dropped.first_input(B);
    let by = Withdrawer::User;
    dropped.op(B, Op::Withdraw { input, by });
    dropped.op(B, restart());
    assert_eq!(dropped.waiting(B), []);
    t.start(B);
    t.end(B);
    t.op(B, restart());
    assert_eq!(t.waiting(B), []);
}

#[test]
fn t10_no_resume_when_another_turn_was_sent_after_the_planned_stop() {
    let mut t = answering();
    t.fail(B, Cause::PlannedStop);
    t.arrive(B, Source::User);
    t.start(B);
    t.end(B);
    t.op(B, Op::Restart(RestartKind::Normal));
    assert_eq!(t.waiting(B), []);
}

#[test]
fn t10_no_resume_for_a_removed_thread_nor_for_other_interruptions() {
    let mut t = answering();
    t.fail(B, Cause::PlannedStop);
    t.message(MessageOp::Remove { thread: B });
    t.op(B, Op::Restart(RestartKind::CrashedTwice));
    assert_eq!(t.waiting(B), []);
    let mut t = answering();
    t.fail(B, Cause::Failed);
    t.op(B, Op::Restart(RestartKind::Normal));
    assert_eq!(t.waiting(B), []);
}

/// 停止の後に別のTurnを送ると決めても、書く前に戻したら、続きは失われない。
#[test]
fn t10_resume_survives_a_send_that_was_taken_back() {
    let mut t = answering();
    t.fail(B, Cause::PlannedStop);
    t.arrive(B, Source::Wmh);
    let permit = t.commit(B, 12);
    t.op(B, Op::Return(ReturnProof::Unwritten(permit)));
    let input = t.first_input(B);
    let by = Withdrawer::User;
    t.op(B, Op::Withdraw { input, by });
    t.op(B, Op::Restart(RestartKind::Normal));
    assert_eq!(t.waiting(B), [RESUME]);
}

// ── 6　古いプロセスの知らせ ──

#[test]
fn t7_t8_late_news_of_an_earlier_send_changes_nothing() {
    let (mut t, _) = sent_request();
    t.op(B, silent_exit());
    let _ = t.commit(B, 11);
    let late = [
        Cause::ProcessExit,
        Cause::Failed,
        Cause::UsageLimit { until: None },
    ];
    for received in [false, true] {
        for cause in late {
            let token = Token(10);
            let op = Op::Interrupt { token, cause };
            assert_eq!(t.decide_op(B, op), Decision::RecordOnly(Rule::T7));
        }
        assert_eq!(
            t.decide_op(B, silent_exit()),
            Decision::RecordOnly(Rule::T8)
        );
        if !received {
            t.op(B, Op::Ack { token: Token(11) });
        }
    }
    t.end(B);
}

// ── 7　まとめた差し込みの、一部だけが読まれた ──

/// 差し込みが三つとも読まれず、Turn 2にまとまった。
fn carried() -> Test {
    let mut t = answering();
    for n in [2, 3, 4] {
        let _ = t.steer(B, n, Source::User);
    }
    let tokens = t.tokens(B);
    let unread = vec![InputId(2), InputId(3), InputId(4)];
    t.op(B, Op::Complete { tokens, unread });
    t
}

fn ids<'a>(inputs: impl IntoIterator<Item = &'a Input>) -> Vec<u128> {
    inputs.into_iter().map(|i| i.id.0).collect()
}

fn complete(tokens: &[u128], unread: &[u128]) -> Op {
    Op::Complete {
        tokens: tokens.iter().map(|t| Token(*t)).collect(),
        unread: unread.iter().map(|i| InputId(*i)).collect(),
    }
}

#[test]
fn acz_2_t6_partly_read_carried_turn_carries_the_rest_again() {
    for acked in [false, true] {
        let mut t = carried();
        if acked {
            // 2だけを受領した。3と4は、このTurnへの「差し込み中」になる
            t.op(B, Op::Ack { token: Token(2) });
        }
        // 残りは、受領の知らせが先に来ていてもいなくても、挙げずに続きのTurnへ移る
        t.op(B, complete(&[3], &[]));
        let TurnState::Completed(body) = t.s.thread(B).state(2) else {
            panic!()
        };
        let (own, steered, left) = if acked {
            // 3だけの完了でも、先に受領した2は終わっている
            (vec![2], vec![3], vec![Token(4)])
        } else {
            (vec![3], vec![], vec![Token(2), Token(4)])
        };
        assert_eq!(ids(&body.inputs), own);
        assert_eq!(ids(body.steers.iter().map(|s| &s.input)), steered);
        assert_eq!(t.tokens(B), left);
        assert_eq!(t.waiting(B), []);
        t.op(B, complete(&[2, 4], &[]));
        assert!(t.s.thread(B).thread().sent().is_none());
    }
}

/// 一部だけを受領した後に落ちたら、受領した分は中断、残りは不明になる。
#[test]
fn acz_2_t10_unread_part_of_a_carried_turn_becomes_unknown() {
    let mut t = carried();
    t.op(B, Op::Ack { token: Token(2) });
    t.op(B, Op::Restart(RestartKind::Normal));
    let TurnState::Interrupted { body, .. } = t.s.thread(B).state(2) else {
        panic!()
    };
    assert_eq!(ids(&body.inputs), [2]);
    assert!(body.steers.iter().all(|s| s.fate == SteerFate::Unknown));
    assert_eq!(ids(body.steers.iter().map(|s| &s.input)), [3, 4]);
    let target = ResolveTarget::Steer(TurnNo(2), InputId(3));
    let resend = true;
    t.op(B, Op::Resolve { target, resend });
    assert_eq!(t.waiting(B), [Source::User]);
}

/// 受領した入力は、「何も出さずに終わった」で待ちに戻らない。
#[test]
fn acz_2_t8_received_part_never_returns() {
    let mut t = carried();
    t.op(B, Op::Ack { token: Token(2) });
    for token in [2, 3] {
        let op = Op::Return(ReturnProof::SilentExit(Token(token)));
        let refused = Decision::Refuse(Rule::T8, Refusal::AlreadyReceived);
        assert_eq!(t.decide_op(B, op), refused);
    }
    // どの番号の終わりの知らせでも、同じTurnが終わる
    let (token, cause) = (Token(3), Cause::ProcessExit);
    t.op(B, Op::Interrupt { token, cause });
    assert_eq!(t.waiting(B), []);
}

/// 一つも受領しないうちに中断したら、どれが読まれたか分からないので、どれも不明の差し込みにする。
#[test]
fn acz_2_t7_carried_turn_cut_before_receipt_leaves_unknown_steers() {
    let stop = || Op::Stop {
        by: Stopper::User,
        unwritten: None,
    };
    let fail = || Op::Interrupt {
        token: Token(3),
        cause: Cause::Failed,
    };
    for op in [stop(), fail()] {
        let mut t = carried();
        t.op(B, op);
        let TurnState::Interrupted { body, .. } = t.s.thread(B).state(2) else {
            panic!()
        };
        assert_eq!(ids(&body.inputs), Vec::<u128>::new());
        let unknown = SteerFate::Unknown;
        let steers = body
            .steers
            .iter()
            .map(|s| (s.input.id.0, s.token.0, s.fate));
        assert!(steers.eq([2, 3, 4].map(|n| (n, n, unknown))));
        // 後から来た番号で、読まれたと分かる。残りは、利用者が決める
        t.op(B, Op::Ack { token: Token(3) });
        let target = ResolveTarget::Steer(TurnNo(2), InputId(4));
        let resend = true;
        t.op(B, Op::Resolve { target, resend });
        assert_eq!(t.waiting(B), [Source::User]);
    }
    // 残りが一つになった引き継ぎのTurnも同じ
    let mut t = carried();
    t.op(B, complete(&[2, 3], &[]));
    assert_eq!(t.tokens(B), [Token(4)]);
    t.op(B, stop());
    let TurnState::Interrupted { body, .. } = t.s.thread(B).state(3) else {
        panic!()
    };
    assert_eq!((body.inputs.len(), body.steers.len()), (0, 1));
    // 落ちたときは、Turnごと不明にする
    let mut t = carried();
    t.op(B, Op::Restart(RestartKind::Normal));
    assert!(matches!(t.s.thread(B).state(2), TurnState::Unknown { .. }));
}

/// まだ読まれていない利用者の発言は、代理の記録の発端にならない。
#[test]
fn acz_45_unread_part_is_not_an_origin() {
    let mut t = answering();
    for (n, source) in [(2, Source::Wmh), (3, Source::User)] {
        let _ = t.steer(B, n, source);
    }
    let tokens = t.tokens(B);
    let unread = vec![InputId(2), InputId(3)];
    t.op(B, Op::Complete { tokens, unread });
    let origin = |t: &Test| proxy_origin(t.s.thread(B).thread().turn(TurnNo(2)));
    // 受領するまでは、どれが読まれたか分からない
    assert_eq!(origin(&t), Err(OriginRefusal::NotDelivered));
    t.op(B, Op::Ack { token: Token(2) });
    assert_eq!(origin(&t), Err(OriginRefusal::NoUserWords));
    t.op(B, Op::Ack { token: Token(3) });
    assert_eq!(origin(&t), Ok(()));
    t.end(B);
    t.s.threads[1].turns[1].undone = true;
    assert_eq!(origin(&t), Err(OriginRefusal::Undone));
}

// ── 応答した順の記録 ──

fn sending(t: &Test, turn: usize) -> (u64, Vec<u64>) {
    let sending = t.s.thread(B).turns[turn - 1].sending.clone().unwrap();
    let context = sending.context.unwrap();
    (sending.order, context.iter().map(|n| n.0).collect())
}

/// Turn 1の応答中にTurn 2が待ち、読まれなかった差し込みのTurn 3が先に応答する。
#[test]
fn acz_24_t3_t6_t14_record_what_was_in_the_conversation() {
    let mut t = answering();
    t.arrive(B, Source::User);
    let _ = t.steer(B, 11, Source::User);
    let tokens = t.tokens(B);
    let unread = vec![InputId(11)];
    t.op(B, Op::Complete { tokens, unread });
    assert_eq!(sending(&t, 3), (2, vec![1]));
    t.end(B);
    t.start(B);
    assert_eq!(sending(&t, 2), (3, vec![1, 3]));
    t.end(B);
    // 自分から始まる応答は、今の会話の続き
    t.op(
        B,
        Op::SelfStart {
            token: Token(40),
            left_out: TurnSet::default(),
        },
    );
    assert_eq!(sending(&t, 4), (4, vec![1, 2, 3]));
    t.end(B);
    // 取り消したTurnと、切替で抜いたTurnは入らない
    t.s.threads[1].turns[3].undone = true;
    t.arrive(B, Source::User);
    let (prep, token) = (PrepId(50), Token(50));
    t.op(B, Op::Prepare { prep });
    let left_out = [TurnNo(2)].into_iter().collect();
    t.op(
        B,
        Op::Commit {
            prep,
            token,
            left_out,
        },
    );
    assert_eq!(sending(&t, 5), (5, vec![1, 3]));
    // 自分から始まる応答でも、今の会話から抜いてあるものを渡す。渡さなければ、入っていたとする
    t.end(B);
    for (n, left, context) in [
        (6, vec![2], vec![1, 3, 5]),
        (7, vec![], vec![1, 2, 3, 5, 6]),
    ] {
        let left_out = left.into_iter().map(TurnNo).collect();
        let token = Token(60 + n as u128);
        t.op(B, Op::SelfStart { token, left_out });
        assert_eq!(sending(&t, n), (n as u64, context));
        t.end(B);
    }
}

// ── 8　断られた差し込みは、T1と同じように止める理由を外す ──

#[test]
fn t13_rejected_steer_lifts_holds_like_t1() {
    let mut t = answering();
    let _ = t.steer(B, 2, Source::User);
    t.op(B, Op::Hold(Hold::TooLarge));
    t.op(B, Op::Hold(Hold::Stopped(Stopper::User)));
    t.op(B, Op::Hold(Hold::Frozen));
    let result = SteerResult::Rejected;
    t.op(
        B,
        Op::SteerResult {
            input: InputId(2),
            result,
        },
    );
    assert_eq!(t.s.thread(B).holds.as_slice(), [Hold::Frozen]);
}

// ── 値の確認で、送らないと決めた ──

#[test]
fn m8_withheld_request_or_question_is_declined() {
    for kind in [request(false), MessageKind::Question] {
        let mut t = Test::new();
        t.send(1, kind, A, B);
        let input = t.first_input(B);
        let prep = PrepId(1);
        t.op(B, Op::Prepare { prep });
        let hold = Some(Hold::ConfirmSend);
        t.op(B, Op::AbandonPrep { prep, hold });
        let thread = B;
        let told = t.message(MessageOp::Withhold { thread, input });
        assert_eq!(told, [(A, closed(1))]);
        assert_eq!(t.end_of(1), Ending::UserDropped);
        assert_eq!(t.s.thread(B).holds.as_slice(), []);
    }
}

#[test]
fn m8_withheld_reply_tells_only_that_it_was_not_delivered() {
    let undelivered = Source::Acz(Own::Undelivered(M));
    // 結果
    let mut t = Test::requested(false);
    t.reply(1, B, ReplyAs::Result);
    let (thread, input) = (A, t.first_input(A));
    let told = t.message(MessageOp::Withhold { thread, input });
    assert_eq!(told, [(A, undelivered)]);
    assert_eq!(t.waiting(A), [undelivered]);
    assert_eq!(t.end_of(1), Ending::Result);
    // 返された質問。番は、依頼した側に残る
    let mut t = Test::requested(false);
    t.reply(1, B, ReplyAs::Question);
    let (thread, input) = (A, t.first_input(A));
    t.message(MessageOp::Withhold { thread, input });
    assert_eq!(t.waiting(A), [undelivered]);
    assert_eq!(t.holder(), Some(A));
}

#[test]
fn m8_withheld_notice_is_only_dropped_and_sent_input_is_refused() {
    let mut t = Test::new();
    t.send(1, MessageKind::Notice, A, B);
    let (thread, input) = (B, t.first_input(B));
    let op = MessageOp::Withhold { thread, input };
    assert_eq!(t.message(op), []);
    assert_eq!((t.waiting(A), t.waiting(B)), (vec![], vec![]));
    t.arrive(B, Source::User);
    let input = t.first_input(B);
    t.start(B);
    let op = MessageOp::Withhold { thread, input };
    t.refused(op, Rule::T15, Refusal::AlreadySent);
}

/// 送れない入力が待ちから外れたら、確認待ちも外す。残すと、確かめるものがないのに、受け手が止まったままになる。
/// 送り手の取り下げ、利用者の取り下げ、送り手の片付けの、どれでも同じ
#[test]
fn acz_23_the_check_ends_when_what_was_checked_is_gone() {
    let by = Withdrawer::User;
    let held = || {
        let mut t = Test::new();
        t.send(1, request(false), A, B);
        let prep = PrepId(1);
        t.op(B, Op::Prepare { prep });
        let hold = Some(Hold::ConfirmSend);
        t.op(B, Op::AbandonPrep { prep, hold });
        t.op(B, Op::Hold(Hold::Frozen));
        t
    };
    let mut t = held();
    let input = t.first_input(B);
    t.op(B, Op::Withdraw { input, by });
    assert_eq!(t.s.thread(B).holds.as_slice(), [Hold::Frozen]);
    for cancel in cancels() {
        let mut t = held();
        t.message(cancel);
        assert_eq!(t.s.thread(B).holds.as_slice(), [Hold::Frozen], "{cancel:?}");
    }
    // 送ると決めて、まだ書いていない間に付いた止めは、ほかの入力の取り下げでは外れない
    let (mut t, permit) = sent_request();
    t.op(B, Op::Hold(Hold::ConfirmSend));
    t.arrive(B, Source::User);
    let input = t.first_input(B);
    t.op(B, Op::Withdraw { input, by });
    assert!(permit.spend(&t.s.thread(B).thread()).is_err());
}

// ── 許可を出した後に、止まった ──

#[test]
fn acz_1_permit_cannot_be_used_after_a_stop_or_a_check_and_comes_back() {
    let stopped = Hold::Stopped(Stopper::User);
    for hold in [stopped, Hold::ConfirmSend] {
        // 送ると決めたTurn
        let (mut t, permit) = sent_request();
        t.op(B, Op::Hold(hold));
        let permit = permit.spend(&t.s.thread(B).thread()).unwrap_err();
        t.op(B, Op::Return(ReturnProof::Unwritten(permit)));
        assert_eq!(t.waiting(B).len(), 1);
        // 差し込み。「書いていない」として戻しても、停止は外れない
        let mut t = answering();
        let permit = t.steer(B, 2, Source::User);
        t.op(B, Op::Hold(hold));
        t.op(B, Op::Hold(Hold::TooLarge));
        let permit = permit.spend(&t.s.thread(B).thread()).unwrap_err();
        let (input, result) = (InputId(2), SteerResult::Unwritten(permit));
        t.op(B, Op::SteerResult { input, result });
        assert_eq!(t.waiting(B), [Source::User]);
        assert_eq!(t.s.thread(B).holds.as_slice(), [hold]);
    }
    // ほかの理由では、決めた送信を止めない
    let (mut t, permit) = sent_request();
    t.op(B, Op::Hold(Hold::Frozen));
    assert!(permit.spend(&t.s.thread(B).thread()).is_ok());
}

#[test]
fn t13_unwritten_needs_the_permit_of_that_steer() {
    let mut t = answering();
    let first = t.steer(B, 2, Source::User);
    let _ = t.steer(B, 3, Source::User);
    let (input, result) = (InputId(3), SteerResult::Unwritten(first));
    let got = t.decide_op(B, Op::SteerResult { input, result });
    assert_eq!(got, Decision::Refuse(Rule::T13, Refusal::WrongPermit));
}

/// 止めた後でも、使っていない権利があれば、書いていないと分かるので、不明のままにしない。
#[test]
fn t13_unwritten_steer_comes_back_even_after_the_turn_was_stopped() {
    let unwritten = |permit| Op::SteerResult {
        input: InputId(2),
        result: SteerResult::Unwritten(permit),
    };
    let mut t = answering();
    let permit = t.steer(B, 2, Source::User);
    let by = Stopper::User;
    t.op(
        B,
        Op::Stop {
            by,
            unwritten: None,
        },
    );
    let permit = permit.spend(&t.s.thread(B).thread()).unwrap_err();
    t.op(B, unwritten(permit));
    assert_eq!(t.waiting(B), [Source::User]);
    let stopped = Hold::Stopped(by);
    assert_eq!(t.s.thread(B).holds.as_slice(), [stopped], "停止は外れない");
    let TurnState::Interrupted { body, .. } = t.s.thread(B).state(1) else {
        panic!()
    };
    assert!(body.steers.is_empty());
    // 利用者がもう決めた後なら、記録だけにする
    for resend in [false, true] {
        let mut t = answering();
        let permit = t.steer(B, 2, Source::User);
        t.op(
            B,
            Op::Stop {
                by,
                unwritten: None,
            },
        );
        let target = ResolveTarget::Steer(TurnNo(1), InputId(2));
        t.op(B, Op::Resolve { target, resend });
        let late = t.decide_op(B, unwritten(permit));
        assert_eq!(late, Decision::RecordOnly(Rule::T13));
    }
}

// ── 書けなかったときと、書けたか分からないとき ──

/// 使い切った印で戻せるのは、今の送信と、その差し込みだけ。断られたときと違い、停止は外れない。
#[test]
fn acz_2_t8_t13_nothing_written_goes_back_to_waiting() {
    let (mut t, permit) = sent_request();
    let spent = permit.spend(&t.s.thread(B).thread()).unwrap();
    t.op(B, Op::Return(ReturnProof::NotWritten(spent)));
    assert_eq!(t.waiting(B).len(), 1);
    // もう一度送った後では、前の印は使えない
    let mut t = answering();
    let permit = t.steer(B, 2, Source::User);
    let spent = permit.spend(&t.s.thread(B).thread()).unwrap();
    t.op(B, Op::Hold(Hold::Stopped(Stopper::User)));
    let (input, result) = (InputId(2), SteerResult::NotWritten(spent));
    t.op(B, Op::SteerResult { input, result });
    assert_eq!(t.waiting(B), [Source::User]);
    let holds = t.s.thread(B).holds.as_slice();
    assert_eq!(holds, [Hold::Stopped(Stopper::User)]);

    let (mut t, permit) = sent_request();
    let old = permit.spend(&t.s.thread(B).thread()).unwrap();
    let exit = ReturnProof::SilentExit(old.token());
    t.op(B, Op::Return(exit));
    let _ = t.commit(B, 11);
    let late = t.decide_op(B, Op::Return(ReturnProof::NotWritten(old)));
    assert_eq!(late, Decision::Refuse(Rule::T8, Refusal::WrongPermit));
}

/// 受領していなければ不明、受領していれば中断。どちらも、待つ側に知らせる。
#[test]
fn acz_8_acz_51_t7_an_exit_is_unknown_only_before_the_receipt() {
    let halted = |turn| (A, Source::Acz(Own::Halted(M, TurnNo(turn))));
    let (mut t, _) = sent_request();
    assert_eq!(t.fail(B, Cause::ProcessExit), [halted(1)]);
    assert!(matches!(t.s.thread(B).state(1), TurnState::Unknown { .. }));
    t.arrive(B, Source::User);
    let prep = PrepId(1);
    let got = t.decide_op(B, Op::Prepare { prep });
    let why = Refusal::CannotStart(vec![Reason::Undecided(TurnNo(1))]);
    assert_eq!(got, Decision::Refuse(Rule::T2, why));

    let mut t = answering();
    t.fail(B, Cause::ProcessExit);
    let TurnState::Interrupted { why, .. } = t.s.thread(B).state(1) else {
        panic!()
    };
    assert_eq!(*why, Why::ProcessExit);
    // 引き継いだ入力は、もう届いている。ほかの中断と同じに、どれも不明の差し込みにする
    let mut t = carried();
    t.fail(B, Cause::ProcessExit);
    let TurnState::Interrupted { body, .. } = t.s.thread(B).state(2) else {
        panic!()
    };
    assert_eq!(body.steers.len(), 3);
}

// ── 利用上限の続き ──

fn limited(until: Option<Time>) -> Test {
    let mut t = answering();
    t.fail(B, Cause::UsageLimit { until });
    t
}

/// 解けていれば一度だけ続ける。待っている入力があれば、同じTurnに入れる。
#[test]
fn t12_a_limited_turn_goes_on_once_in_the_waiting_turn() {
    let resume = |switched| Op::Resume { switched };
    let mut t = limited(Some(NOW));
    let _ = t.arrive(B, Source::User);
    t.op(B, Op::Prepare { prep: PrepId(1) });
    assert_eq!(t.op(B, resume(false)), [(B, Source::Acz(Own::Resume))]);
    assert_eq!(t.waiting(B), [Source::User, Source::Acz(Own::Resume)]);
    let thread = t.s.thread(B).thread();
    assert_eq!(thread.waiting().count(), 1);
    assert!(thread.preparing().is_none(), "準備をやり直していない");
    assert_eq!(t.s.thread(B).holds.as_slice(), []);
    let again = Decision::Refuse(Rule::T12, Refusal::NothingToResume);
    for switched in [false, true] {
        assert_eq!(t.decide_op(B, resume(switched)), again);
    }

    // 解けていなければ、プロバイダを替えたときだけ続ける
    for until in [None, Some(Time(NOW.0 + 1))] {
        let mut t = limited(until);
        let held = vec![Reason::Held(Hold::UsageLimit { until })];
        let wait = Decision::Refuse(Rule::T12, Refusal::CannotStart(held));
        assert_eq!(t.decide_op(B, resume(false)), wait);
        t.op(B, resume(true));
        assert_eq!(t.waiting(B), [Source::Acz(Own::Resume)]);
    }
}

/// 利用者が止めたら、その後に何をしても続けない。ほかの理由なら、外れてから続ける。
#[test]
fn t12_a_stopped_or_held_talk_does_not_go_on() {
    let resume = || Op::Resume { switched: true };
    let by = Stopper::User;
    let mut t = limited(Some(NOW));
    let unwritten = None;
    t.op(B, Op::Stop { by, unwritten });
    t.arrive(B, Source::User);
    let nothing = Decision::Refuse(Rule::T12, Refusal::NothingToResume);
    assert_eq!(t.decide_op(B, resume()), nothing);
    // 次の送信を、書く前に止めたときも同じ
    let mut t = limited(Some(NOW));
    t.arrive(B, Source::User);
    let permit = t.commit(B, 11);
    let unwritten = Some(permit);
    t.op(B, Op::Stop { by, unwritten });
    assert_eq!(t.decide_op(B, resume()), nothing);

    let mut t = limited(Some(NOW));
    let hold = Hold::RoundTrip { peer: A };
    t.op(B, Op::Hold(hold));
    let held = vec![Reason::Held(hold)];
    let wait = Decision::Refuse(Rule::T12, Refusal::CannotStart(held));
    assert_eq!(t.decide_op(B, resume()), wait);
    let by = ReleasedBy::User;
    t.op(B, Op::Release { hold, by });
    t.op(B, resume());
}

/// 解除の時刻は、止めている間だけ直す。外した後の知らせで、また止めない。
#[test]
fn t12_the_time_of_the_limit_moves_only_while_it_holds() {
    let until = Some(Time(9_000));
    let mut t = limited(Some(NOW));
    t.op(B, Op::MoveLimit { until });
    let hold = Hold::UsageLimit { until };
    assert_eq!(t.s.thread(B).holds.as_slice(), [hold]);
    let nothing = Decision::RecordOnly(Rule::T12);
    assert_eq!(t.decide_op(B, Op::MoveLimit { until }), nothing);
    let by = ReleasedBy::User;
    t.op(B, Op::Release { hold, by });
    assert_eq!(t.decide_op(B, Op::MoveLimit { until: None }), nothing);
}

// ── 書いた人と、返信先 ──

/// 送った側の仕事がCへ移った。返信、取り下げ、知らせは、今のThreadのものになる。
#[test]
fn m2_m6_m8_replies_and_rights_follow_the_current_thread() {
    let moved = || {
        let mut t = Test::new();
        t.send(1, request(false), A, B);
        t.s.messages[0].reply_to = C;
        t
    };
    // 返信
    let mut t = moved();
    t.start(B);
    assert_eq!(t.reply(1, B, ReplyAs::Question), [(C, reply_from(B))]);
    let (id, by, lacking) = (M, A, false);
    let answer = ReplyAs::Answer;
    let old = MessageOp::Reply {
        id,
        by,
        answer,
        lacking,
    };
    t.refused(old, Rule::M2, Refusal::NotYourTurn);
    t.reply(1, C, ReplyAs::Answer);
    // 取り下げ。待ちの入力に残っているのは、書いたA
    for op in [
        MessageOp::Withdraw { id: M, by: C },
        MessageOp::Remove { thread: C },
    ] {
        let mut t = moved();
        assert_eq!(t.waiting(B), [REQUEST_BY_A]);
        t.message(op);
        assert_eq!(t.waiting(B), []);
    }
    let mut t = moved();
    t.refused(
        MessageOp::Withdraw { id: M, by: A },
        Rule::M6,
        Refusal::NotSender,
    );
    // 書いた人のThreadを片付けても、依頼は終わらない
    t.message(MessageOp::Remove { thread: A });
    assert_eq!(t.holder(), Some(B));
    // 利用者が依頼を外したことも、止まったことも、今のThreadへ
    let mut t = moved();
    let (input, by) = (t.first_input(B), Withdrawer::User);
    assert_eq!(t.op(B, Op::Withdraw { input, by }), [(C, closed(1))]);
    let mut t = moved();
    t.start(B);
    let halted = Source::Acz(Own::Halted(M, TurnNo(1)));
    assert_eq!(t.fail(B, Cause::Failed), [(C, halted)]);
}

const REQUEST_BY_A: Source = Source::Thread(A, Mail::Request(M));
