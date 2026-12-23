//! 依頼、質問、連絡の決まりごとの試験。名前に、操作（M1〜M8）か決まり（ACZ-n）の番号を入れる。

mod common;

use acz_rules::*;
use common::scene::*;
use common::{A, B, BoardStore};

// ── M1、M2、M6 ──

#[test]
fn acz_11_m1_saves_the_message_and_the_input_together() {
    let kinds = [
        (request(false), Mail::Request(M)),
        (MessageKind::Question, Mail::Question(M)),
        (MessageKind::Notice, Mail::Notice(M)),
    ];
    for (kind, mail) in kinds {
        let mut t = Test::new();
        t.send(1, kind, A, B);
        assert_eq!(t.got, [(B, Source::Thread(A, mail))]);
        let done = matches!(t.s.message(1).stage, Stage::Done(Ending::Notice));
        assert_eq!(done, kind == MessageKind::Notice);
        let (id, from) = (M, A);
        let again = MessageOp::Send {
            id,
            kind,
            from,
            to: B,
        };
        t.refused(again, Rule::M1, Refusal::DuplicateMessage);
        let id = MessageId(2);
        let own = MessageOp::Send {
            id,
            kind,
            from,
            to: A,
        };
        t.refused(own, Rule::M1, Refusal::ToSelf);
        let to = ThreadId(9);
        let nobody = MessageOp::Send { id, kind, from, to };
        t.refused(nobody, Rule::M1, Refusal::NoSuchThread);
    }
}

#[test]
fn m2_replies_move_the_stage_and_the_turn() {
    // 返信、終わり方、番
    let table = [
        (ReplyAs::Result, Some(Ending::Result), None),
        (DECLINE, Some(Ending::Declined), None),
        (ReplyAs::Question, None, Some(A)),
        (ACCEPT_TEXT, None, Some(B)),
    ];
    for (how, end, holder) in table {
        let mut t = Test::requested(false);
        assert_eq!(t.reply(1, B, how), [(A, reply_from(B))]);
        assert_eq!(t.holder(), holder);
        if let Some(end) = end {
            assert_eq!(t.end_of(1), end);
            let (id, by, answer) = (M, B, how);
            let again = MessageOp::Reply {
                id,
                by,
                answer,
                lacking: false,
            };
            t.refused(again, Rule::M2, Refusal::AlreadyDone);
        }
    }
    let mut t = Test::asked_back();
    assert_eq!(t.reply(1, A, ReplyAs::Answer), [(B, reply_from(A))]);
    assert_eq!(t.holder(), Some(B));
}

#[test]
fn m2_plain_accept_wakes_nobody_and_keeps_the_marks() {
    let mut t = Test::requested(false);
    t.end(B);
    t.follow(B);
    t.start(B);
    let counts = t.s.counts.clone();
    assert_eq!(t.reply(1, B, ACCEPT), []);
    assert_eq!(t.s.counts, counts);
    let nudge = Nudge::Reminded;
    let halted = false;
    let marks = Marks { nudge, halted };
    let accepted = true;
    assert_eq!(t.s.message(1).stage, Stage::Receiver { accepted, marks });
    let (id, by, answer) = (M, B, ACCEPT);
    let again = MessageOp::Reply {
        id,
        by,
        answer,
        lacking: false,
    };
    t.refused(again, Rule::M2, Refusal::AlreadyAccepted);
}

#[test]
fn m2_only_the_holder_replies_and_only_in_the_right_way() {
    let op = |by, answer| MessageOp::Reply {
        id: M,
        by,
        answer,
        lacking: false,
    };
    let mut t = Test::new();
    t.refused(op(B, DECLINE), Rule::M2, Refusal::NoSuchMessage);
    t.send(1, request(false), A, B);
    t.refused(op(B, ReplyAs::Result), Rule::M2, Refusal::NotReceived);
    t.start(B);
    t.refused(op(A, ReplyAs::Answer), Rule::M2, Refusal::NotYourTurn);
    t.refused(op(B, ReplyAs::Answer), Rule::M2, Refusal::WrongAnswer);

    let mut t = Test::asked_back();
    t.refused(op(B, ReplyAs::Result), Rule::M2, Refusal::NotYourTurn);
    for how in [ReplyAs::Result, ReplyAs::Question, DECLINE, ACCEPT] {
        t.refused(op(A, how), Rule::M2, Refusal::WrongAnswer);
    }

    let mut t = Test::new();
    t.send(1, MessageKind::Question, A, B);
    t.start(B);
    for how in [ReplyAs::Result, ReplyAs::Question, ACCEPT] {
        t.refused(op(B, how), Rule::M2, Refusal::WrongAnswer);
    }
    t.reply(1, B, ReplyAs::Answer);
    assert_eq!(t.end_of(1), Ending::Answer);
}

#[test]
fn m2_confirm_waits_for_the_answer_to_the_understanding() {
    let op = |answer| MessageOp::Reply {
        id: M,
        by: B,
        answer,
        lacking: false,
    };
    let mut t = Test::requested(true);
    for how in [ACCEPT, ACCEPT_TEXT, ReplyAs::Result] {
        t.refused(op(how), Rule::M2, Refusal::NeedsUnderstanding);
    }
    assert!(matches!(t.decide(op(DECLINE)), Decision::Change(_)));
    t.reply(1, B, ReplyAs::Question);
    t.end(B);
    t.start(A);
    t.reply(1, A, ReplyAs::Answer);
    t.start(B);
    t.reply(1, B, ACCEPT);
    t.reply(1, B, ReplyAs::Result);
    assert_eq!(t.end_of(1), Ending::Result);
}

/// Taskに足りない項目がある依頼は、相談としてだけ受け付ける。
#[test]
fn m2_incomplete_task_takes_only_questions_and_declines() {
    let op = |by, answer, lacking| MessageOp::Reply {
        id: M,
        by,
        answer,
        lacking,
    };
    for confirm in [false, true] {
        let mut t = Test::requested(confirm);
        for how in [ACCEPT, ACCEPT_TEXT, ReplyAs::Result] {
            t.refused(op(B, how, true), Rule::M2, Refusal::TaskIncomplete);
        }
        assert!(matches!(
            t.decide(op(B, DECLINE, true)),
            Decision::Change(_)
        ));
        t.message(op(B, ReplyAs::Question, true));
        t.end(B);
        t.start(A);
        // 依頼した側の答えは、足りないままでも届く。それだけでは引き受けられない
        t.message(op(A, ReplyAs::Answer, true));
        t.start(B);
        t.refused(op(B, ACCEPT, true), Rule::M2, Refusal::TaskIncomplete);
        // 補われたら、引き受けて結果を返せる
        t.message(op(B, ACCEPT, false));
        // 引き受けた後の改訂で足りなくなっても同じ
        t.refused(
            op(B, ReplyAs::Result, true),
            Rule::M2,
            Refusal::TaskIncomplete,
        );
        t.message(op(B, ReplyAs::Result, false));
        assert_eq!(t.end_of(1), Ending::Result);
    }
    // 質問にはTaskがないので、関わらない
    let mut t = Test::new();
    t.send(1, MessageKind::Question, A, B);
    t.start(B);
    t.message(op(B, ReplyAs::Answer, true));
    assert_eq!(t.end_of(1), Ending::Answer);
}

#[test]
fn acz_12_m2_reply_waits_behind_an_answering_turn() {
    let mut t = Test::requested(false);
    t.arrive(A, Source::User);
    t.start(A);
    t.reply(1, B, ReplyAs::Result);
    assert_eq!(t.waiting(A), [reply_from(B)]);
    t.end(A);
    let thread = t.s.thread(A).thread();
    assert!(matches!(next_step(&thread, NOW), NextStep::Prepare(_)));
}

#[test]
fn m6_withdraw_takes_the_input_back_or_tells_the_receiver() {
    let op = |by| MessageOp::Withdraw { id: M, by };
    let mut t = Test::new();
    t.send(1, request(false), A, B);
    t.refused(op(B), Rule::M6, Refusal::NotSender);
    assert_eq!(t.message(op(A)), []);
    assert_eq!(t.waiting(B), []);
    t.refused(op(A), Rule::M6, Refusal::AlreadyDone);

    let mut t = Test::requested(false);
    let told = Source::Thread(A, Mail::Withdrawn(M));
    assert_eq!(t.message(op(A)), [(B, told)]);
    assert_eq!(t.end_of(1), Ending::Withdrawn);
}

#[test]
fn m6_sender_cannot_drop_only_the_input() {
    let mut t = Test::new();
    t.send(1, request(false), A, B);
    let thread = t.s.thread(B).thread();
    let input = thread.waiting().next().unwrap().1.as_slice()[0].id;
    let by = Withdrawer::Thread(A);
    let op = Op::Withdraw { input, by };
    let refused = decide_in(&t.s.board(), B, op, NOW, &mut t.ids());
    assert_eq!(
        refused,
        Decision::Refuse(Rule::T15, Refusal::WithdrawMessage)
    );
}

// ── M3、M4 ──

/// Bが依頼に質問を返し、Aが答え忘れてTurnを終え、待ちの入力も取り下げられた。
#[test]
fn acz_36_m3_sender_who_forgot_to_answer_is_reminded_after_the_waiting_input_is_gone() {
    let mut t = Test::asked_back();
    let input = t.arrive(A, Source::User);
    t.end(A);
    assert_eq!(t.follow(A), [], "待ちの入力がある間は催促しない");
    let by = Withdrawer::User;
    assert_eq!(
        t.op(A, Op::Withdraw { input, by }),
        [],
        "送っていないTurnでは知らせない"
    );
    assert_eq!(t.follow(A), [(A, reminder(1))]);
    assert_eq!(t.follow(B), []);
    t.start(A);
    assert_eq!(t.follow(A), []);
    t.end(A);
    assert_eq!(t.follow(A), [(B, silent(1))]);
    assert_eq!(t.follow(A), []);
}

#[test]
fn acz_13_marks_return_when_the_turn_moves() {
    let mut t = Test::asked_back();
    t.end(A);
    t.follow(A);
    t.start(A);
    t.end(A);
    t.follow(A);
    t.start(B); // 返信なしの知らせ
    t.end(B);
    t.arrive(A, Source::User);
    t.start(A);
    t.reply(1, A, ReplyAs::Answer);
    t.end(A);
    t.start(B);
    t.end(B);
    assert_eq!(t.follow(B), [(B, reminder(1))]);
}

#[test]
fn m3_waits_while_waiting_for_someone_else_but_not_for_the_asker() {
    // BがAに質問され、CとAの返事を待っている
    let mut t = Test::new();
    t.send(1, MessageKind::Question, A, B);
    t.start(B);
    t.send(2, request(false), B, A);
    t.send(3, request(false), B, C);
    t.end(B);
    assert_eq!(t.follow(B), [], "Cを待っている");
    t.start(C);
    t.reply(3, C, ReplyAs::Result);
    t.start(B);
    t.end(B);
    assert_eq!(t.follow(B), [(B, reminder(1))], "尋ねた本人のAは数えない");
    // 依頼を受けた番では、依頼した側を待っていれば催促しない
    let mut t = Test::requested(false);
    t.send(2, MessageKind::Question, B, A);
    t.end(B);
    assert_eq!(t.follow(B), []);
}

#[test]
fn acz_50_m3_never_nags_while_the_user_is_asked() {
    let mut t = Test::requested(false);
    t.s.asking.push(B);
    t.end(B);
    assert_eq!(t.follow(B), []);
    t.s.asking.clear();
    t.arrive(B, Source::Wmh);
    assert_eq!(t.waiting(B), [Source::Wmh]);
    t.start(B);
    t.end(B);
    assert_eq!(t.follow(B), [(B, reminder(1))]);
}

#[test]
fn m3_unread_request_is_not_reminded_and_dropped_answer_is() {
    let mut t = Test::new();
    t.send(1, request(false), A, B);
    assert_eq!(t.follow(B), []);
    // 返された質問を取り下げても番は残り、催促する
    let mut t = Test::requested(false);
    t.reply(1, B, ReplyAs::Question);
    let thread = t.s.thread(A).thread();
    let input = thread.waiting().next().unwrap().1.as_slice()[0].id;
    let by = Withdrawer::User;
    assert_eq!(t.op(A, Op::Withdraw { input, by }), []);
    assert_eq!(t.holder(), Some(A));
    assert_eq!(t.follow(A), [(A, reminder(1))]);
}

// ── M5 ──

#[test]
fn acz_51_m5_tells_the_waiting_side_in_the_same_change() {
    let halted = |turn| Source::Acz(Own::Halted(M, TurnNo(turn)));
    let mut t = Test::requested(false);
    assert_eq!(t.fail(B, Cause::Failed), [(A, halted(1))]);
    assert_eq!(t.follow(B), [], "知らせてあるので催促しない");
    // 次のTurnも止まったら、そのTurnについて知らせる
    t.arrive(B, Source::User);
    t.start(B);
    let by = Stopper::User;
    let unwritten = None;
    assert_eq!(t.op(B, Op::Stop { by, unwritten }), [(A, halted(2))]);
    // 完了したTurnの後は、また催促する
    t.arrive(B, Source::User);
    t.start(B);
    t.end(B);
    assert_eq!(t.follow(B), [(B, reminder(1))]);
}

#[test]
fn acz_51_m5_unknown_is_told_once_and_not_again_when_decided() {
    let mut t = Test::new();
    t.send(1, request(false), A, B);
    let (prep, token) = (PrepId(1), Token(1));
    t.op(B, Op::Prepare { prep });
    t.op(
        B,
        Op::Commit {
            prep,
            token,
            left_out: TurnSet::default(),
        },
    );
    let told = Source::Acz(Own::Halted(M, TurnNo(1)));
    assert_eq!(t.op(B, Op::Restart(RestartKind::Normal)), [(A, told)]);
    let target = ResolveTarget::Turn(TurnNo(1));
    let resend = false;
    assert_eq!(t.op(B, Op::Resolve { target, resend }), []);
    assert_eq!(t.follow(B), []);
}

#[test]
fn m5_not_for_planned_stop_nor_for_an_unread_request() {
    let mut t = Test::requested(false);
    assert_eq!(t.fail(B, Cause::PlannedStop), []);

    let mut t = Test::new();
    t.arrive(B, Source::User);
    t.start(B);
    t.send(1, request(false), A, B);
    assert_eq!(t.fail(B, Cause::Failed), []);
    assert_eq!(t.waiting(B).len(), 1);
}

// ── M7 ──

/// AとBが互いに依頼し、どちらも相手の結果を待っている。
fn mutual() -> Test {
    let mut t = Test::new();
    t.send(1, request(false), A, B);
    t.start(B);
    t.send(2, request(false), B, A);
    t.end(B);
    t.start(A);
    t
}

#[test]
fn acz_36_m7_cycle_is_told_once_when_it_stops() {
    let mut t = mutual();
    assert_eq!(t.cycles(), 0, "Aが動いている");
    t.end(A);
    assert_eq!((t.follow(A), t.follow(B)), (vec![], vec![]));
    assert_eq!(t.cycles(), 1);
    assert_eq!(t.s.told, [Cycle(vec![(M, B), (MessageId(2), A)])]);
    assert_eq!(t.cycles(), 0, "同じ輪は一度だけ");
}

#[test]
fn m7_ignores_unrelated_threads_but_not_the_ones_waited_for() {
    let mut t = mutual();
    t.end(A);
    t.arrive(C, Source::User);
    t.start(C);
    assert_eq!(t.cycles(), 1, "Cは関係がない");

    let mut t = mutual();
    t.send(3, request(false), A, C);
    t.end(A);
    t.start(C);
    assert_eq!(t.cycles(), 0, "Cの結果で、Aが動くかもしれない");
    t.end(C);
    assert_eq!(t.follow(C), [(C, reminder(3))]);
    assert_eq!(t.cycles(), 0, "催促でCが動く");
}

// ── M8 ──

#[test]
fn m8_dropping_a_new_request_or_question_tells_the_sender() {
    for kind in [request(false), request(true), MessageKind::Question] {
        let mut t = Test::new();
        t.send(1, kind, A, B);
        let thread = t.s.thread(B).thread();
        let input = thread.waiting().next().unwrap().1.as_slice()[0].id;
        let by = Withdrawer::User;
        assert_eq!(t.op(B, Op::Withdraw { input, by }), [(A, closed(1))]);
        assert_eq!(t.end_of(1), Ending::UserDropped);
    }
}

#[test]
fn m8_removing_a_thread_closes_everything_and_tells_the_other_side() {
    let mut t = Test::new();
    t.send(1, request(false), A, B); // 受けた依頼
    t.start(B);
    t.send(2, request(false), B, C); // 送って、まだ読まれていない依頼
    t.send(3, MessageKind::Question, B, A); // 送って、読まれた質問
    t.start(A);
    t.arrive(B, Source::User);
    let op = MessageOp::Remove { thread: B };
    t.refused(op, Rule::M8, Refusal::StillAnswering);
    t.end(B);
    let mut told = t.message(op).to_vec();
    told.sort_by_key(|(to, source)| (*to, format!("{source:?}")));
    assert_eq!(told, [(A, closed(1)), (A, closed(3))]);
    assert_eq!((t.waiting(B), t.waiting(C)), (vec![], vec![]));
    for id in 1..=3 {
        assert_eq!(t.end_of(id), Ending::ThreadGone);
    }
    // 二つの知らせは、同じ待ちのTurnにまとまる
    assert_eq!(t.s.thread(A).thread().waiting().count(), 1);
    t.refused(op, Rule::M8, Refusal::ThreadGone);
    let (id, kind) = (MessageId(4), MessageKind::Notice);
    let send = MessageOp::Send {
        id,
        kind,
        from: A,
        to: B,
    };
    t.refused(send, Rule::M1, Refusal::ThreadGone);
}

// ── 往復の上限 ──

/// 10通まで、連絡を送る。
fn ten_notices() -> Test {
    let mut t = Test::new();
    for id in 1..=10 {
        let (from, to) = if id % 2 == 0 { (A, B) } else { (B, A) };
        t.send(id, MessageKind::Notice, from, to);
    }
    t
}

const NOTICE: MessageKind = MessageKind::Notice;

#[test]
fn acz_14_eleventh_message_is_saved_and_stops_the_receiver() {
    let mut t = ten_notices();
    assert_eq!(t.s.notices, []);
    let before = t.waiting(B).len();
    t.send(11, NOTICE, A, B);
    assert_eq!(t.waiting(B).len(), before + 1, "保存はする");
    let hold = Hold::RoundTrip { peer: A };
    assert_eq!(t.s.thread(B).holds.as_slice(), [hold]);
    assert_eq!(t.s.thread(A).holds.as_slice(), []);
    let told = UserNotice::RoundTrip {
        from: A,
        stopped: B,
    };
    assert_eq!(t.s.notices, std::slice::from_ref(&told));
    t.send(12, NOTICE, A, B);
    assert_eq!(t.s.notices, [told], "同じ止めは一度だけ知らせる");
    // 解除すると、数も戻る
    let by = ReleasedBy::User;
    t.op(B, Op::Release { hold, by });
    t.send(13, NOTICE, A, B);
    assert_eq!(t.s.thread(B).holds.as_slice(), []);
}

#[test]
fn acz_14_user_input_or_task_progress_restarts_the_count() {
    let pair = Pair::new(A, B);
    let resets: [&dyn Fn(&mut Test); 3] = [
        &|t| _ = t.arrive(A, Source::User),
        &|t| _ = t.arrive(B, Source::User),
        &|t| _ = t.message(MessageOp::TaskProgress { pair }),
    ];
    for reset in resets {
        let mut t = ten_notices();
        reset(&mut t);
        t.send(11, NOTICE, A, B);
        assert_eq!(t.s.thread(B).holds.as_slice(), []);
    }
    // 利用者ではない入力と、ほかの組への入力では戻らない
    let others: [&dyn Fn(&mut Test); 2] = [&|t| _ = t.arrive(B, Source::Wmh), &|t| {
        _ = t.arrive(C, Source::User)
    }];
    for other in others {
        let mut t = ten_notices();
        other(&mut t);
        t.send(11, NOTICE, A, B);
        assert_eq!(t.s.thread(B).holds.as_slice().len(), 1);
    }
}

#[test]
fn broken_boards_are_not_accepted() {
    let t = Test::requested(false);
    let good = *t.s.message(1);
    let load = |f: &dyn Fn(&mut BoardStore)| {
        let mut s = t.s.clone();
        f(&mut s);
        let seats = s.threads.iter().map(|x| Seat {
            thread: x.thread(),
            asking: false,
        });
        Board::new(seats.collect(), s.messages.clone(), vec![], vec![]).err()
    };
    assert_eq!(load(&|_| ()), None);
    let twice = load(&|s| s.threads.push(s.threads[0].clone()));
    assert_eq!(twice, Some(BrokenBoard::DuplicateThread(A)));
    let twice = load(&|s| s.messages.push(good));
    assert_eq!(twice, Some(BrokenBoard::DuplicateMessage(M)));
    assert_eq!(
        load(&|s| s.threads[0].gone = true),
        Some(BrokenBoard::MissingEnd(M))
    );
    let marks = Marks::default();
    let accepted = false;
    let wrong = [
        (MessageKind::Question, Stage::Sender { accepted, marks }),
        (MessageKind::Notice, Stage::Receiver { accepted, marks }),
        (
            request(true),
            Stage::Receiver {
                accepted: true,
                marks,
            },
        ),
        (request(false), Stage::Done(Ending::Answer)),
    ];
    for (kind, stage) in wrong {
        let bad = Message {
            kind,
            stage,
            ..good
        };
        let loaded = load(&|s| s.messages = vec![bad]);
        assert_eq!(loaded, Some(BrokenBoard::Impossible(M)));
    }
}
