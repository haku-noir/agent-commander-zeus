//! 決まりごとの試験。名前に、操作（T1〜T15）か決まり（ACZ-n）の番号を入れる。

mod common;

use acz_rules::*;
use common::{A, B, Store};

const NOW: Time = Time(1_000);
const M: MessageId = MessageId(900);

fn input(id: u128, source: Source) -> Input {
    let id = InputId(id);
    Input::new(id, source)
}

fn user(id: u128) -> Input {
    input(id, Source::User)
}

fn mail(id: u128, from: ThreadId, mail: Mail) -> Input {
    input(id, Source::Thread(from, mail))
}

/// 送り直した入力のID。1000番台の、使っていない番号。
fn new_id(s: &Store) -> impl FnMut() -> InputId + use<> {
    let mut id = 1000 + 10 * u128::from(s.next);
    move || {
        id += 1;
        InputId(id)
    }
}

/// 変更を保存し、その後に行うことを返す。
#[track_caller]
fn ok(s: &mut Store, op: Op) -> Vec<Act> {
    ok_at(s, op, NOW)
}

#[track_caller]
fn ok_at(s: &mut Store, op: Op, now: Time) -> Vec<Act> {
    match decide(&s.thread(), op, now, &mut new_id(s)) {
        Decision::Change(c) => {
            s.save(&c.save);
            c.then
        }
        other => panic!("変わらなかった: {other:?}"),
    }
}

#[track_caller]
fn refused(s: &Store, op: Op, rule: Rule, why: Refusal) {
    assert_eq!(
        decide(&s.thread(), op, NOW, &mut new_id(s)),
        Decision::Refuse(rule, why)
    );
}

#[track_caller]
fn ignored(s: &Store, op: Op, rule: Rule) {
    assert_eq!(
        decide(&s.thread(), op, NOW, &mut new_id(s)),
        Decision::RecordOnly(rule)
    );
}

fn arrive(input: Input) -> Op {
    let duplicate = false;
    Op::Arrive { input, duplicate }
}

fn with(inputs: &[Input]) -> Store {
    let mut s = Store::new(A);
    for i in inputs {
        ok(&mut s, arrive(*i));
    }
    s
}

/// 準備して、送ると決める。
fn send(s: &mut Store, n: u128) -> WritePermit {
    let prep = PrepId(n);
    ok(s, Op::Prepare { prep });
    let token = Token(n);
    match ok(
        s,
        Op::Commit {
            prep,
            token,
            left_out: TurnSet::default(),
        },
    )
    .pop()
    {
        Some(Act::Write(permit)) => permit,
        other => panic!("{other:?}"),
    }
}

/// 応答中のThread。Turn 1、入力1、番号10。
fn answering() -> Store {
    let mut s = with(&[user(1)]);
    let _ = send(&mut s, 10);
    ok(&mut s, Op::Ack { token: Token(10) });
    s
}

fn steer(s: &mut Store, id: u128) {
    let op = Op::Steer {
        input: user(id),
        token: Token(id),
        supported: true,
    };
    ok(s, op);
}

fn done(token: u128, unread: &[u128]) -> Op {
    Op::Complete {
        tokens: vec![Token(token)],
        unread: unread.iter().map(|i| InputId(*i)).collect(),
    }
}

fn waiting(s: &Store) -> Vec<(u64, Vec<u128>)> {
    let row = |(no, inputs, _): (TurnNo, &Inputs, _)| {
        let ids = inputs.as_slice().iter().map(|i| i.id.0).collect();
        (no.0, ids)
    };
    s.thread().waiting().map(row).collect()
}

fn reasons(s: &Store) -> Vec<Reason> {
    match next_step(&s.thread(), NOW) {
        NextStep::Wait(reasons) => reasons,
        NextStep::Prepare(no) => panic!("始められる: {no:?}"),
    }
}

/// 依頼を二件受けて、Turn 1とTurn 2が待っている。
fn two_waiting() -> Store {
    with(&[mail(1, B, Mail::Request(M)), mail(2, B, Mail::Request(M))])
}

const C: ThreadId = ThreadId(3);

// ── 入れる先 ──

#[test]
fn place_1_kinds_choose_the_first_or_the_last_turn() {
    let s = two_waiting();
    let first = [
        Source::User,
        Source::Thread(C, Mail::Question(M)),
        Source::Thread(C, Mail::Reply(M)),
        Source::Wmh,
        Source::Kbp,
        Source::Acz(Own::Resume),
    ];
    let last = [
        Source::Thread(C, Mail::Notice(M)),
        Source::Acz(Own::Reminder(M)),
        Source::Acz(Own::Silent(M)),
        Source::Acz(Own::Pushed(ApprovalId(1))),
    ];
    for source in first {
        assert_eq!(
            place(&s.thread(), source),
            Slot::Existing(TurnNo(1)),
            "{source:?}"
        );
    }
    for source in last {
        assert_eq!(
            place(&s.thread(), source),
            Slot::Existing(TurnNo(2)),
            "{source:?}"
        );
    }
}

#[test]
fn place_2_same_sender_stays_behind_its_later_input() {
    let s = two_waiting();
    let reply = Source::Thread(B, Mail::Reply(M));
    assert_eq!(place(&s.thread(), reply), Slot::Existing(TurnNo(2)));
}

#[test]
fn place_3_one_request_per_turn_and_never_back_to_an_earlier_turn() {
    // Turn 1には依頼がなく、最も後ろのTurn 2にはある
    let mut s = with(&[user(1)]);
    ok(&mut s, Op::Prepare { prep: PrepId(1) });
    ok(&mut s, arrive(mail(2, B, Mail::Request(M))));
    let prep = PrepId(1);
    ok(&mut s, Op::AbandonPrep { prep, hold: None });
    let request = Source::Thread(C, Mail::Request(M));
    assert_eq!(place(&s.thread(), request), Slot::New(TurnNo(3)));
}

#[test]
fn place_4_5_preparing_turn_is_closed_and_a_new_turn_is_made() {
    let mut s = with(&[]);
    assert_eq!(place(&s.thread(), Source::User), Slot::New(TurnNo(1)));
    ok(&mut s, arrive(user(1)));
    ok(&mut s, Op::Prepare { prep: PrepId(1) });
    assert_eq!(place(&s.thread(), Source::User), Slot::New(TurnNo(2)));
}

// ── 次の一手 ──

#[test]
fn next_step_picks_the_smallest_waiting_turn() {
    assert_eq!(
        next_step(&two_waiting().thread(), NOW),
        NextStep::Prepare(TurnNo(1))
    );
    assert_eq!(reasons(&with(&[])), [Reason::NothingWaiting]);
    let mut s = two_waiting();
    ok(&mut s, Op::Prepare { prep: PrepId(1) });
    assert_eq!(reasons(&s), [Reason::Preparing(TurnNo(1))]);
}

#[test]
fn acz_4_next_step_waits_while_answering() {
    let mut s = answering();
    ok(&mut s, arrive(user(2)));
    assert_eq!(reasons(&s), [Reason::Answering(TurnNo(1))]);
}

#[test]
fn every_hold_stops_the_next_turn_until_its_time() {
    let at = Time(NOW.0 + 1);
    let timed = [
        Hold::UsageLimit { until: Some(at) },
        Hold::Materials {
            retry_at: at,
            tries: 1,
        },
    ];
    let holds = [
        Hold::Stopped(Stopper::User),
        Hold::Stopped(Stopper::Thread(B)),
        Hold::UsageLimit { until: None },
        Hold::ConfirmSend,
        Hold::TooLarge,
        Hold::CannotStart,
        Hold::RoundTrip { peer: B },
        Hold::Frozen,
        Hold::Recovery,
        Hold::ActorPending,
    ];
    for hold in timed.into_iter().chain(holds) {
        let mut s = with(&[user(1)]);
        ok(&mut s, Op::Hold(hold));
        assert_eq!(reasons(&s), [Reason::Held(hold)]);
        let later = next_step(&s.thread(), at);
        assert_eq!(
            matches!(later, NextStep::Prepare(_)),
            timed.contains(&hold),
            "{hold:?}"
        );
        if timed.contains(&hold) {
            // 時刻の来た理由は、送ると決めたときに消える
            let prep = PrepId(1);
            ok_at(&mut s, Op::Prepare { prep }, at);
            let token = Token(1);
            ok_at(
                &mut s,
                Op::Commit {
                    prep,
                    token,
                    left_out: TurnSet::default(),
                },
                at,
            );
            assert!(s.holds.as_slice().is_empty());
        }
    }
}

// ── 状態の変更 ──

#[test]
fn t1_same_operation_or_same_input_is_not_taken_twice() {
    let s = with(&[user(1)]);
    let duplicate = true;
    let input = user(9);
    ignored(&s, Op::Arrive { input, duplicate }, Rule::T1);
    refused(&s, arrive(user(1)), Rule::T1, Refusal::DuplicateInput);
}

#[test]
fn t1_lifts_stopped_only_for_the_right_sender() {
    // 止めた人、届いたもの、外れるか
    let cases = [
        (Stopper::User, user(1), true),
        (Stopper::Thread(B), user(1), true),
        (Stopper::Thread(B), mail(1, B, Mail::Request(M)), true),
        (Stopper::Thread(B), mail(1, B, Mail::Question(M)), false),
        (Stopper::Thread(B), mail(1, C, Mail::Request(M)), false),
        (Stopper::User, mail(1, B, Mail::Request(M)), false),
        (Stopper::User, input(1, Source::Wmh), false),
    ];
    for (by, i, lifted) in cases {
        let mut s = with(&[]);
        ok(&mut s, Op::Hold(Hold::Stopped(by)));
        ok(&mut s, arrive(i));
        assert_eq!(s.holds.as_slice().is_empty(), lifted, "{by:?} {i:?}");
    }
    // 起動後の確認待ちと、担当の登録待ちは、次の入力では外れない
    for hold in [Hold::Recovery, Hold::ActorPending] {
        let mut s = with(&[]);
        ok(&mut s, Op::Hold(hold));
        ok(&mut s, arrive(user(1)));
        assert_eq!(s.holds.as_slice(), [hold]);
    }
}

#[test]
fn t2_t3_check_the_conditions_again() {
    let mut s = with(&[user(1)]);
    let (prep, token) = (PrepId(1), Token(1));
    let acts = ok(&mut s, Op::Prepare { prep });
    assert_eq!(
        acts,
        [Act::Prepare {
            turn: TurnNo(1),
            prep
        }]
    );
    let again = Refusal::CannotStart(vec![Reason::Preparing(TurnNo(1))]);
    refused(&s, Op::Prepare { prep: PrepId(2) }, Rule::T2, again);
    refused(
        &s,
        Op::Commit {
            prep: PrepId(9),
            token,
            left_out: TurnSet::default(),
        },
        Rule::T3,
        Refusal::StalePrep,
    );
    // 準備中のまま止まっている形が保存されていても、送らない
    s.holds.add(Hold::Frozen);
    let held = Refusal::CannotStart(vec![Reason::Held(Hold::Frozen)]);
    refused(
        &s,
        Op::Commit {
            prep,
            token,
            left_out: TurnSet::default(),
        },
        Rule::T3,
        held,
    );
}

/// 止めてすぐ再開しても、準備の初めの確かめ直しからやり直す。
#[test]
fn acz_23_t12_t14_stopping_or_self_start_discards_the_preparation() {
    let by = Stopper::User;
    let token = Token(30);
    let unwritten = None;
    let ops = [
        Op::Stop { by, unwritten },
        Op::Hold(Hold::Frozen),
        Op::SelfStart {
            token,
            left_out: TurnSet::default(),
        },
    ];
    for op in ops {
        let mut s = with(&[user(1)]);
        let prep = PrepId(1);
        ok(&mut s, Op::Prepare { prep });
        assert_eq!(ok(&mut s, op), [Act::DropPrep(prep)]);
        assert_eq!(s.thread().preparing(), None);
        let token = Token(1);
        refused(
            &s,
            Op::Commit {
                prep,
                token,
                left_out: TurnSet::default(),
            },
            Rule::T3,
            Refusal::StalePrep,
        );
    }
}

#[test]
fn t2_failed_preparation_can_start_over() {
    let mut s = with(&[user(1)]);
    for (n, wait) in [(1, 30_000), (2, 60_000), (3, 120_000), (4, 120_000)] {
        let now = Time(n * 1_000_000);
        let prep = PrepId(n as u128);
        ok_at(&mut s, Op::Prepare { prep }, now);
        let hold = s.holds.materials_failed(now);
        assert!(matches!(hold, Hold::Materials { retry_at, .. } if retry_at.0 == now.0 + wait));
        let hold = Some(hold);
        ok_at(&mut s, Op::AbandonPrep { prep, hold }, now);
        assert_eq!(s.holds.as_slice().len(), 1);
    }
    let prep = PrepId(1);
    ignored(&s, Op::AbandonPrep { prep, hold: None }, Rule::T2);
}

#[test]
fn acz_1_t3_saves_before_the_only_write() {
    let mut s = with(&[user(1)]);
    let permit = send(&mut s, 10);
    assert!(matches!(
        s.state(1),
        TurnState::Sent(Sent::Unreceived { .. })
    ));
    assert_eq!(
        (permit.to(), permit.token()),
        (WriteTo::Turn(TurnNo(1)), Token(10))
    );
}

#[test]
fn t5_receives_only_its_own_number_and_once() {
    let mut s = with(&[user(1)]);
    let _ = send(&mut s, 10);
    ignored(&s, Op::Ack { token: Token(9) }, Rule::T5);
    ok(&mut s, Op::Ack { token: Token(10) });
    assert!(matches!(s.state(1), TurnState::Sent(Sent::Received { .. })));
    ignored(&s, Op::Ack { token: Token(10) }, Rule::T5);
}

#[test]
fn t6_completes_only_by_its_number_and_always_with_receipt() {
    let s = answering();
    ignored(&s, done(9, &[]), Rule::T6);
    let mut s = with(&[user(1)]);
    let _ = send(&mut s, 10);
    // 受領の知らせがないまま、番号の合う完了が来た
    let Decision::Change(c) = decide(&s.thread(), done(10, &[]), NOW, &mut new_id(&s)) else {
        panic!()
    };
    let (turn, at) = (TurnNo(1), NOW);
    assert_eq!(
        c.save,
        [
            Save::MarkReceived {
                turn,
                rest: vec![],
                at
            },
            Save::Complete { turn, at }
        ]
    );
    s.save(&c.save);
    assert!(matches!(s.state(1), TurnState::Completed(_)));
}

#[test]
fn acz_2_t6_unread_steers_become_one_sent_turn() {
    let mut s = answering();
    ok(&mut s, arrive(input(5, Source::Wmh)));
    steer(&mut s, 20);
    steer(&mut s, 21);
    steer(&mut s, 22);
    ok(&mut s, Op::Ack { token: Token(20) });
    refused(
        &s,
        done(10, &[21]),
        Rule::T6,
        Refusal::SteerPending(InputId(22)),
    );
    refused(&s, done(10, &[20, 21, 22]), Rule::T6, Refusal::NoSuchInput);
    let acts = ok(&mut s, done(10, &[21, 22]));
    assert_eq!(acts, [], "もう届いているので、書かない");
    assert_eq!(waiting(&s), [(2, vec![5])], "待ちには移さない");
    let TurnState::Sent(Sent::Unreceived { inputs, tokens, .. }) = s.state(3) else {
        panic!("{:?}", s.state(3))
    };
    assert_eq!(inputs.as_slice(), [user(21), user(22)]);
    assert_eq!(tokens.as_slice(), [Token(21), Token(22)]);
    let TurnState::Completed(body) = s.state(1) else {
        panic!()
    };
    assert_eq!(body.steers.len(), 1, "読まれた差し込みは、元のTurnに残る");
}

/// 完了の知らせに番号のある差し込みは、読まれている。
#[test]
fn t6_numbers_in_the_completion_prove_that_steers_were_read() {
    let mut s = answering();
    steer(&mut s, 20);
    steer(&mut s, 21);
    let tokens = vec![Token(10), Token(20)];
    let unread = vec![InputId(21)];
    ok(&mut s, Op::Complete { tokens, unread });
    let TurnState::Completed(body) = s.state(1) else {
        panic!()
    };
    let (input, fate) = (user(20), SteerFate::Read);
    let token = Token(20);
    assert_eq!(body.steers, [Steer { input, token, fate }]);
    let TurnState::Sent(Sent::Unreceived { inputs, .. }) = s.state(2) else {
        panic!()
    };
    assert_eq!(inputs.as_slice(), [user(21)]);
}

#[test]
fn t7_interrupts_the_turn_it_names_and_settles_steers() {
    let mut s = answering();
    steer(&mut s, 20);
    let cause = Cause::Failed;
    let token = Token(9);
    ignored(&s, Op::Interrupt { token, cause }, Rule::T7);
    let token = Token(10);
    let until = Some(Time(9_000));
    let cause = Cause::UsageLimit { until };
    ok(&mut s, Op::Interrupt { token, cause });
    let TurnState::Interrupted { body, why } = s.state(1) else {
        panic!()
    };
    let fate = SteerFate::Unknown;
    assert_eq!(
        (*why, body.steers[0].fate),
        (Why::UsageLimit { resumed: false }, fate)
    );
    assert!(s.holds.contains(Hold::UsageLimit { until }));
    ignored(&s, Op::Interrupt { token, cause }, Rule::T7);
}

#[test]
fn t8_silent_exit_returns_once_but_unwritten_is_not_counted() {
    let mut s = with(&[user(1)]);
    for n in 1..4 {
        let permit = send(&mut s, n);
        ok(&mut s, Op::Return(ReturnProof::Unwritten(permit)));
    }
    let exit = |token| Op::Return(ReturnProof::SilentExit(Token(token)));
    let _ = send(&mut s, 5);
    ok(&mut s, exit(5));
    assert_eq!(waiting(&s), [(1, vec![1])]);
    let _ = send(&mut s, 6);
    ignored(&s, exit(5), Rule::T8);
    ok(&mut s, exit(6));
    let why = Why::SilentTwice;
    assert!(matches!(s.state(1), TurnState::Interrupted { why: w, .. } if *w == why));
    ignored(&s, exit(6), Rule::T8);
    refused(&answering(), exit(10), Rule::T8, Refusal::AlreadyReceived);
}

#[test]
fn t8_permit_of_an_earlier_send_is_not_a_proof() {
    let mut s = with(&[user(1)]);
    let old = send(&mut s, 1);
    ok(&mut s, Op::Return(ReturnProof::SilentExit(Token(1))));
    let _ = send(&mut s, 2);
    let proof = ReturnProof::Unwritten(old);
    refused(&s, Op::Return(proof), Rule::T8, Refusal::WrongPermit);
}

#[test]
fn acz_7_t10_leaves_no_sent_turn() {
    let mut s = answering();
    steer(&mut s, 20);
    ok(&mut s, Op::Restart(RestartKind::Normal));
    let TurnState::Interrupted { body, why } = s.state(1) else {
        panic!()
    };
    let fate = SteerFate::Unknown;
    assert_eq!((*why, body.steers[0].fate), (Why::ServerCrash, fate));
    assert!(s.holds.as_slice().is_empty(), "差し込みの不明では止めない");

    let mut s = with(&[user(1)]);
    let _ = send(&mut s, 10);
    ok(&mut s, Op::Restart(RestartKind::Normal));
    assert!(matches!(s.state(1), TurnState::Unknown { .. }));

    let mut s = with(&[user(1)]);
    ok(&mut s, Op::Prepare { prep: PrepId(1) });
    ok(&mut s, Op::Restart(RestartKind::Normal));
    assert_eq!(next_step(&s.thread(), NOW), NextStep::Prepare(TurnNo(1)));
}

#[test]
fn t10_recovery_hold_after_two_crashes_and_after_restore() {
    for kind in [RestartKind::CrashedTwice, RestartKind::Restored] {
        let mut s = with(&[user(1)]);
        ok(&mut s, Op::Restart(kind));
        assert_eq!(reasons(&s), [Reason::Held(Hold::Recovery)]);
        let hold = Hold::Recovery;
        let by = ReleasedBy::Cleared;
        refused(
            &s,
            Op::Release { hold, by },
            Rule::T12,
            Refusal::CannotRelease,
        );
        let by = ReleasedBy::User;
        ok(&mut s, Op::Release { hold, by });
        assert_eq!(next_step(&s.thread(), NOW), NextStep::Prepare(TurnNo(1)));
    }
}

#[test]
fn acz_8_t11_nothing_is_sent_until_the_user_decides() {
    for resend in [false, true] {
        let mut s = with(&[user(1)]);
        let _ = send(&mut s, 10);
        ok(&mut s, arrive(user(2)));
        ok(&mut s, Op::Restart(RestartKind::Normal));
        assert_eq!(reasons(&s), [Reason::Undecided(TurnNo(1))]);
        let target = ResolveTarget::Turn(TurnNo(1));
        ok(&mut s, Op::Resolve { target, resend });
        // 送り直したTurnは、新しい番号のまま、先に待っていたものより先に送る
        let new = 1000 + 10 * 3 + 1;
        let mut left = vec![(3, vec![new]), (2, vec![2])];
        left.drain(..usize::from(!resend));
        assert_eq!(waiting(&s), left);
        let next = NextStep::Prepare(TurnNo(left[0].0));
        assert_eq!(next_step(&s.thread(), NOW), next);
        refused(
            &s,
            Op::Resolve { target, resend },
            Rule::T11,
            Refusal::NotUnknown,
        );
    }
}

#[test]
fn t11_decides_a_steer_without_stopping_the_thread() {
    for resend in [false, true] {
        let mut s = answering();
        steer(&mut s, 20);
        let result = SteerResult::NoAnswer;
        let id = InputId(20);
        ok(&mut s, Op::SteerResult { input: id, result });
        ok(&mut s, done(10, &[]));
        assert_eq!(reasons(&s), [Reason::NothingWaiting]);
        let target = ResolveTarget::Steer(TurnNo(1), id);
        ok(&mut s, Op::Resolve { target, resend });
        // 送り直すと、元を指す新しい入力になる。元は、元のTurnに残る
        let thread = s.thread();
        let first = thread.waiting().next().map(|w| w.1.as_slice()[0]);
        assert_eq!(first.map(|i| i.resent_from), resend.then_some(Some(id)));
        assert_ne!(first.map(|i| i.id), Some(id));
        let TurnState::Completed(body) = s.state(1) else {
            panic!()
        };
        let fate = if resend {
            SteerFate::Resent
        } else {
            SteerFate::Read
        };
        assert_eq!(body.steers[0].fate, fate);
        // 一度決めたら、もう決め直せない
        let again = Op::Resolve { target, resend };
        refused(&s, again, Rule::T11, Refusal::NotUnknown);
    }
}

/// Turn 1を送り直した。Turn 3が先で、先に待っていたTurn 2が後。
fn resent_before_waiting() -> Store {
    let mut s = with(&[user(1)]);
    let _ = send(&mut s, 10);
    ok(&mut s, arrive(user(2)));
    ok(&mut s, Op::Restart(RestartKind::Normal));
    let target = ResolveTarget::Turn(TurnNo(1));
    let resend = true;
    ok(&mut s, Op::Resolve { target, resend });
    s
}

/// 「最初」と「最後」は、番号ではなく、送る順で決まる。
#[test]
fn place_follows_the_order_of_sending() {
    let s = resent_before_waiting();
    let at = |source| place(&s.thread(), source);
    // 次に送るTurnに入るもの
    let reply = Source::Thread(B, Mail::Reply(M));
    assert_eq!(at(reply), Slot::Existing(TurnNo(3)));
    assert_eq!(at(Source::Acz(Own::Resume)), Slot::Existing(TurnNo(3)));
    // 同じ送り手の、もっと後に送る入力の所
    assert_eq!(at(Source::User), Slot::Existing(TurnNo(2)));
    // 最後に送るTurnに入るもの
    let request = Source::Thread(B, Mail::Request(M));
    assert_eq!(at(request), Slot::Existing(TurnNo(2)));
    assert_eq!(at(Source::Acz(Own::Reminder(M))), Slot::Existing(TurnNo(2)));
}

/// 書かずに戻っても、後から入ったものだけを残して取り下げても、送り直したTurnは先のまま。途中で順が変わると、
/// 同じ送り手の入力が入れ替わる。
#[test]
fn t8_t15_a_resent_turn_stays_first() {
    let mut s = resent_before_waiting();
    let numbers = |s: &Store| waiting(s).into_iter().map(|w| w.0).collect::<Vec<_>>();
    let permit = send(&mut s, 11);
    assert_eq!(numbers(&s), [2]);
    ok(&mut s, Op::Return(ReturnProof::Unwritten(permit)));
    assert_eq!(numbers(&s), [3, 2]);

    ok(&mut s, arrive(mail(5, B, Mail::Reply(M))));
    let [(3, ids), _] = &waiting(&s)[..] else {
        panic!()
    };
    let input = ids[0];
    let by = Withdrawer::User;
    let input = InputId(input);
    ok(&mut s, Op::Withdraw { input, by });
    ok(&mut s, arrive(mail(6, B, Mail::Notice(M))));
    assert_eq!(waiting(&s), [(3, vec![5]), (2, vec![2, 6])]);
    let _ = send(&mut s, 12);
    assert_eq!(numbers(&s), [2]);
}

/// 差し込みの送り直しも、待ちに混ぜずに先に送る。二つなら、利用者が選んだ順。準備中のものは、やり直す。
#[test]
fn t11_resent_steers_go_first_in_the_order_chosen() {
    let mut s = answering();
    for id in [20, 21] {
        steer(&mut s, id);
        let (input, result) = (InputId(id), SteerResult::NoAnswer);
        ok(&mut s, Op::SteerResult { input, result });
    }
    ok(&mut s, done(10, &[]));
    ok(&mut s, arrive(user(2)));
    // 不明の差し込みは、次のTurnを止めない
    let prep = PrepId(1);
    ok(&mut s, Op::Prepare { prep });
    let again = |id| Op::Resolve {
        target: ResolveTarget::Steer(TurnNo(1), InputId(id)),
        resend: true,
    };
    assert_eq!(ok(&mut s, again(21)), [Act::DropPrep(prep)]);
    assert_eq!(ok(&mut s, again(20)), []);
    let thread = s.thread();
    let order = thread.waiting().map(|(no, inputs, prep)| {
        let from: Vec<_> = inputs.as_slice().iter().map(|i| i.resent_from).collect();
        (no.0, from, prep)
    });
    let from = |id| vec![Some(InputId(id))];
    assert_eq!(
        order.collect::<Vec<_>>(),
        [
            (3, from(21), None),
            (4, from(20), None),
            (2, vec![None], None)
        ]
    );
}

#[test]
fn t12_stop_returns_unwritten_and_interrupts_written() {
    let mut s = with(&[user(1)]);
    let permit = send(&mut s, 10);
    let by = Stopper::User;
    let unwritten = Some(permit);
    assert_eq!(ok(&mut s, Op::Stop { by, unwritten }), []);
    assert_eq!(waiting(&s), [(1, vec![1])], "待ちの入力は消さない");
    assert_eq!(reasons(&s), [Reason::Held(Hold::Stopped(by))]);

    let mut s = answering();
    let turn = TurnNo(1);
    let unwritten = None;
    assert_eq!(
        ok(&mut s, Op::Stop { by, unwritten }),
        [Act::StopProvider { turn }]
    );
    assert!(matches!(s.state(1), TurnState::Interrupted { .. }));
}

#[test]
fn t12_each_hold_is_released_only_by_its_own_way() {
    use ReleasedBy::{Cleared, User};
    let retry_at = NOW;
    let table: [(Hold, &[ReleasedBy]); 10] = [
        (Hold::Stopped(Stopper::User), &[User]),
        (Hold::UsageLimit { until: None }, &[User, Cleared]),
        (Hold::ConfirmSend, &[User]),
        (Hold::Materials { retry_at, tries: 1 }, &[Cleared]),
        (Hold::TooLarge, &[Cleared]),
        (Hold::CannotStart, &[User]),
        (Hold::RoundTrip { peer: B }, &[User]),
        (Hold::Frozen, &[Cleared]),
        (Hold::Recovery, &[User]),
        (Hold::ActorPending, &[User, Cleared]),
    ];
    for (hold, ways) in table {
        for by in [User, Cleared] {
            let mut s = with(&[]);
            let release = || Op::Release { hold, by };
            refused(&s, release(), Rule::T12, Refusal::NoSuchHold);
            ok(&mut s, Op::Hold(hold));
            if ways.contains(&by) {
                ok(&mut s, release());
                assert!(s.holds.as_slice().is_empty());
            } else {
                refused(&s, release(), Rule::T12, Refusal::CannotRelease);
            }
        }
    }
}

#[test]
fn t13_steers_only_into_a_received_turn() {
    let op = |input, supported| Op::Steer {
        input,
        token: Token(20),
        supported,
    };
    let mut s = with(&[user(1)]);
    let _ = send(&mut s, 10);
    refused(&s, op(user(20), true), Rule::T13, Refusal::NotAnswering);
    let mut s = answering();
    refused(
        &s,
        op(user(20), false),
        Rule::T13,
        Refusal::SteerUnsupported,
    );
    let letters = [Mail::Reply(M), Mail::Request(M)].map(|kind| mail(20, B, kind));
    let pushed = Input::new(InputId(20), Source::Acz(Own::Pushed(ApprovalId(1))));
    for input in letters.into_iter().chain([pushed]) {
        let op = op(input, true);
        refused(&s, op, Rule::T13, Refusal::NotSteerable);
    }
    refused(&s, op(user(1), true), Rule::T13, Refusal::DuplicateInput);
    let Some(Act::Write(permit)) = ok(&mut s, op(user(20), true)).pop() else {
        panic!()
    };
    assert_eq!(permit.to(), WriteTo::Steer(TurnNo(1), InputId(20)));
}

#[test]
fn t13_rejected_steer_waits_like_t1() {
    let mut s = answering();
    steer(&mut s, 20);
    let rejected = || Op::SteerResult {
        input: InputId(20),
        result: SteerResult::Rejected,
    };
    ok(&mut s, rejected());
    assert_eq!(waiting(&s), [(2, vec![20])]);
    ignored(&s, rejected(), Rule::T13);
}

#[test]
fn acz_4_t14_self_start_makes_a_received_turn_only_when_idle() {
    let token = Token(30);
    ignored(
        &answering(),
        Op::SelfStart {
            token,
            left_out: TurnSet::default(),
        },
        Rule::T14,
    );
    let mut s = with(&[user(1)]);
    ok(
        &mut s,
        Op::SelfStart {
            token,
            left_out: TurnSet::default(),
        },
    );
    assert!(matches!(s.state(2), TurnState::Sent(Sent::Received { .. })));
    ok(&mut s, done(30, &[]));
    assert_eq!(next_step(&s.thread(), NOW), NextStep::Prepare(TurnNo(1)));
}

#[test]
fn acz_2_t15_withdrawn_input_is_prepared_again_without_it() {
    let mut s = with(&[user(1), user(2)]);
    let (prep, token) = (PrepId(1), Token(1));
    ok(&mut s, Op::Prepare { prep });
    let by = Withdrawer::User;
    let input = InputId(1);
    assert_eq!(
        ok(&mut s, Op::Withdraw { input, by }),
        [Act::DropPrep(prep)]
    );
    refused(
        &s,
        Op::Commit {
            prep,
            token,
            left_out: TurnSet::default(),
        },
        Rule::T3,
        Refusal::StalePrep,
    );
    let input = InputId(2);
    ok(&mut s, Op::Withdraw { input, by });
    assert_eq!(
        *s.state(1),
        TurnState::Withdrawn,
        "一度も送っていない終わり"
    );
}

#[test]
fn t15_only_the_sender_or_the_user_and_only_while_waiting() {
    let mut s = with(&[mail(1, B, Mail::Request(M))]);
    let input = InputId(1);
    let by = Withdrawer::Thread(C);
    refused(
        &s,
        Op::Withdraw { input, by },
        Rule::T15,
        Refusal::NotSender,
    );
    let by = Withdrawer::Thread(B);
    let missing = InputId(7);
    refused(
        &s,
        Op::Withdraw { input: missing, by },
        Rule::T15,
        Refusal::NoSuchInput,
    );
    ok(&mut s, Op::Withdraw { input, by });
    refused(
        &answering(),
        Op::Withdraw { input, by },
        Rule::T15,
        Refusal::AlreadySent,
    );
}

#[test]
fn t1_t15_changed_input_lifts_too_large() {
    let mut s = with(&[user(1), user(2)]);
    ok(&mut s, Op::Hold(Hold::TooLarge));
    let by = Withdrawer::User;
    let input = InputId(1);
    ok(&mut s, Op::Withdraw { input, by });
    assert!(s.holds.as_slice().is_empty());
    ok(&mut s, Op::Hold(Hold::TooLarge));
    ok(&mut s, arrive(user(3)));
    assert!(s.holds.as_slice().is_empty());
}

#[test]
fn acz_4_6_broken_threads_are_not_accepted() {
    // 応答した順は、番号と同じにする
    let turn = |no, state| {
        let was_sent = !matches!(state, TurnState::Waiting { .. } | TurnState::Withdrawn);
        let context = None;
        Turn {
            no: TurnNo(no),
            state,
            sending: was_sent.then_some(Sending { order: no, context }),
            undone: false,
        }
    };
    let sent_with = |no, inputs, tokens| {
        let tokens = Tokens::from_vec(tokens).unwrap();
        let returned = false;
        turn(
            no,
            TurnState::Sent(Sent::Unreceived {
                inputs,
                tokens,
                returned,
                carried: false,
            }),
        )
    };
    let one_input = |no: u64| Inputs::one(user(no.into()));
    let sent = |no| sent_with(no, one_input(no), vec![Token(no.into())]);
    let ended = |no| turn(no, TurnState::Withdrawn);
    let waiting = |no, inputs, prep| {
        let returned = false;
        let state = TurnState::Waiting {
            inputs,
            prep,
            returned,
        };
        turn(no, state)
    };
    let preparing = |no| waiting(no, one_input(no), Some(PrepId(1)));
    let done = |no, id| {
        let inputs = vec![user(id)];
        let steers = vec![];
        turn(no, TurnState::Completed(Body { inputs, steers }))
    };
    let load = |turns, next| Thread::new(A, turns, TurnNo(next), Holds::default(), false).err();
    let (one, two) = (TurnNo(1), TurnNo(2));
    let requests = Inputs::from_vec(vec![
        mail(1, B, Mail::Request(M)),
        mail(2, B, Mail::Request(M)),
    ]);
    let table = [
        (vec![sent(1), sent(2)], Broken::TwoSent(one, two)),
        (
            vec![preparing(1), preparing(2)],
            Broken::TwoPreparing(one, two),
        ),
        (vec![ended(1), ended(1)], Broken::NumberOrder(one)),
        (vec![ended(3)], Broken::NextNumber(TurnNo(3))),
        (vec![sent(1), preparing(2)], Broken::PreparingWhileSent(two)),
        (
            vec![waiting(1, one_input(1), None), preparing(2)],
            Broken::PreparingNotFirst(two),
        ),
        (vec![ended(0)], Broken::NumberZero),
        (
            vec![sent(1), waiting(2, one_input(1), None)],
            Broken::DuplicateInput(InputId(1)),
        ),
        (
            vec![done(1, 7), waiting(2, one_input(7), None)],
            Broken::DuplicateInput(InputId(7)),
        ),
        (
            vec![waiting(1, requests.unwrap(), None)],
            Broken::TwoRequests(one),
        ),
        (
            vec![sent_with(1, one_input(1), vec![Token(1), Token(2)])],
            Broken::TokenCount(one),
        ),
    ];
    for (turns, why) in table {
        assert_eq!(load(turns, 3), Some(why));
    }
    assert_eq!(load(vec![], 0), Some(Broken::NumberZero));
    let gone = |turns| Thread::new(A, turns, TurnNo(3), Holds::default(), true).err();
    assert_eq!(gone(vec![preparing(1)]), Some(Broken::GoneButOpen(one)));
    assert_eq!(gone(vec![ended(1), done(2, 1)]), None);
    // 送ったときの記録と、取り消し済みの印
    let mut unrecorded = sent(1);
    unrecorded.sending = None;
    assert_eq!(load(vec![unrecorded], 3), Some(Broken::SendingRecord(one)));
    let mut never_sent = ended(1);
    never_sent.sending = sent(1).sending;
    assert_eq!(load(vec![never_sent], 3), Some(Broken::SendingRecord(one)));
    let mut same = done(2, 2);
    same.sending = done(1, 1).sending;
    assert_eq!(
        load(vec![done(1, 1), same], 3),
        Some(Broken::SameOrder(two))
    );
    let mut undone = sent(1);
    undone.undone = true;
    assert_eq!(load(vec![undone], 3), Some(Broken::UndoneOpen(one)));
    // 中断したTurnの入力も、もう一度は使えない。送り直しは、別のIDにする
    let why = Why::Decided;
    let inputs = vec![user(2)];
    let steers = vec![];
    let body = Body { inputs, steers };
    let old = turn(1, TurnState::Interrupted { body, why });
    let again = load(vec![old.clone(), waiting(2, one_input(2), None)], 3);
    assert_eq!(again, Some(Broken::DuplicateInput(InputId(2))));
    assert_eq!(load(vec![old, waiting(2, one_input(9), None)], 3), None);
    // 控えから戻した後は、間を空けた番号から始まる
    assert_eq!(load(vec![ended(1)], 40), None);
}

// ── 書き込む権利 ──

#[test]
fn acz_1_permit_is_valid_only_for_the_current_write() {
    let mut s = with(&[user(1)]);
    let old = send(&mut s, 10);
    assert!(old.is_valid(&s.thread()));
    ok(&mut s, Op::Return(ReturnProof::SilentExit(Token(10))));
    assert!(!old.is_valid(&s.thread()), "待ちに戻った");
    let new = send(&mut s, 11);
    assert!(!old.is_valid(&s.thread()), "送り直した");
    assert!(old.spend(&s.thread()).is_err());
    let mut other = s.clone();
    other.id = B;
    assert!(!new.is_valid(&other.thread()), "別のThread");
    let to = WriteTo::Turn(TurnNo(1));
    let spent = new.spend(&s.thread()).unwrap();
    assert_eq!((spent.to(), spent.token()), (to, Token(11)));
}

#[test]
fn acz_1_steer_permit_is_valid_only_while_saving() {
    let permit = |s: &mut Store| {
        let op = Op::Steer {
            input: user(20),
            token: Token(20),
            supported: true,
        };
        match ok(s, op).pop() {
            Some(Act::Write(permit)) => permit,
            other => panic!("{other:?}"),
        }
    };
    let input = InputId(20);
    let result = |result| Op::SteerResult { input, result };
    let ends = [
        result(SteerResult::Rejected),
        result(SteerResult::NoAnswer),
        Op::Ack { token: Token(20) },
        Op::Restart(RestartKind::Normal),
        done(10, &[20]),
    ];
    for end in ends {
        let mut s = answering();
        let p = permit(&mut s);
        assert!(p.is_valid(&s.thread()));
        ok(&mut s, end);
        assert!(p.spend(&s.thread()).is_err());
    }
}
