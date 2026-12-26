//! 巻き戻し（T16）の試験。

mod common;

use acz_rules::*;
use common::scene::*;
use common::{A, B};

/// 利用者の入力のTurnを、一つ終える。番号を返す。
#[track_caller]
fn talk(t: &mut Test, who: ThreadId) -> u64 {
    t.arrive(who, Source::User);
    answer(t, who)
}

/// 次の待ちのTurnに応答して終える。番号を返す。
#[track_caller]
fn answer(t: &mut Test, who: ThreadId) -> u64 {
    t.start(who);
    let no = t.s.thread(who).thread().sent().unwrap().0.0;
    t.end(who);
    no
}

fn op(to: u64, ties: Vec<Tie>) -> Op {
    let to = TurnNo(to);
    Op::Rewind { to, ties }
}

#[track_caller]
fn rewind(t: &mut Test, who: ThreadId, to: u64, ties: Vec<Tie>) {
    t.op(who, op(to, ties));
}

fn tie(input: InputId, since: Since, open: bool) -> Tie {
    let resent = false;
    Tie {
        input,
        since,
        open,
        resent,
    }
}

fn undone(t: &Test, who: ThreadId) -> Vec<u64> {
    let thread = t.s.thread(who).thread();
    let turns = thread.turns().iter().filter(|t| t.undone);
    turns.map(|t| t.no.0).collect()
}

/// 待ちのTurnごとの入力。
fn waiting(t: &Test, who: ThreadId) -> Vec<(u64, Vec<Input>)> {
    let thread = t.s.thread(who).thread();
    let turns = thread.waiting();
    turns
        .map(|(no, inputs, _)| (no.0, inputs.as_slice().to_vec()))
        .collect()
}

fn sources(t: &Test, who: ThreadId) -> Vec<Source> {
    let inputs = waiting(t, who).into_iter().flat_map(|(_, i)| i);
    inputs.map(|i| i.source).collect()
}

fn stopped(t: &Test, who: ThreadId) -> bool {
    let thread = t.s.thread(who).thread();
    thread.holds().contains(Hold::Stopped(Stopper::User))
}

/// 一つの入力を届け、そのTurnを終える。
#[track_caller]
fn receive(t: &mut Test, who: ThreadId, source: Source) -> InputId {
    let id = t.arrive(who, source);
    answer(t, who);
    id
}

#[test]
fn turns_answered_after_the_target_are_undone() {
    let mut t = Test::new();
    let first = talk(&mut t, B);
    talk(&mut t, B);
    talk(&mut t, B);
    rewind(&mut t, B, first, vec![]);
    assert_eq!(undone(&t, B), [2, 3]);
    assert_eq!(waiting(&t, B), []);
    assert!(!stopped(&t, B), "待ちがなければ止めない");
    // 次に送るTurnの会話には、取り消したTurnは入らない
    t.arrive(B, Source::User);
    t.start(B);
    let thread = t.s.thread(B).thread();
    let sending = thread.turn(TurnNo(4)).unwrap().sending.clone().unwrap();
    assert_eq!(sending.context, Some([TurnNo(1)].into_iter().collect()));
    assert_eq!(sending.order, 4, "応答した順は使い回さない");
}

/// 番号と応答した順は、違うことがある。番号ではなく、応答した順で取り消す。
#[test]
fn the_order_of_answers_decides_not_the_number() {
    let mut t = Test::new();
    talk(&mut t, B);
    // Turn2が届いたか分からなくなり、後から来た入力がTurn3で待つ。送り直したTurn4が先に応答する
    t.arrive(B, Source::User);
    let _ = t.commit(B, 10);
    t.op(B, Op::Restart(RestartKind::Normal));
    let wmh = t.arrive(B, Source::Wmh);
    let target = ResolveTarget::Turn(TurnNo(2));
    let resend = true;
    t.op(B, Op::Resolve { target, resend });
    assert_eq!(answer(&mut t, B), 4);
    assert_eq!(answer(&mut t, B), 3);
    rewind(&mut t, B, 4, vec![]);
    assert_eq!(undone(&t, B), [3]);
    let left = waiting(&t, B);
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].1[0].resent_from, Some(wmh));
    assert!(stopped(&t, B));
}

#[test]
fn an_open_request_is_delivered_again_and_a_closed_one_is_not() {
    for closed in [false, true] {
        let mut t = Test::new();
        let first = talk(&mut t, B);
        t.send(1, request(false), A, B);
        let asked = waiting(&t, B)[0].1[0].id;
        t.start(B);
        if closed {
            t.reply(1, B, ReplyAs::Result);
        }
        t.end(B);
        rewind(&mut t, B, first, vec![tie(asked, Since::Nothing, !closed)]);
        let left = waiting(&t, B);
        if closed {
            assert_eq!(left, []);
        } else {
            let input = left[0].1[0];
            assert_eq!(input.resent_from, Some(asked));
            assert_eq!(input.source, Source::Thread(A, Mail::Request(M)));
            // 依頼はまだBの番。受け取った後と同じように返せる
            assert_eq!(t.holder(), Some(B));
            t.op(
                B,
                Op::Release {
                    hold: Hold::Stopped(Stopper::User),
                    by: ReleasedBy::User,
                },
            );
            t.start(B);
            t.reply(1, B, ReplyAs::Result);
        }
    }
}

#[test]
fn an_answer_waited_for_since_before_is_delivered_again() {
    for since_before in [true, false] {
        let mut t = Test::new();
        let first = talk(&mut t, B);
        let second = talk(&mut t, B);
        let reply = receive(&mut t, B, Source::Thread(A, Mail::Reply(M)));
        // 依頼を出したのが、残るTurnか、取り消すTurnか
        let asked = if since_before { first } else { second };
        let ties = vec![tie(reply, Since::Turn(TurnNo(asked)), false)];
        rewind(&mut t, B, first, ties);
        let left = sources(&t, B);
        if since_before {
            assert_eq!(left, [Source::Thread(A, Mail::Reply(M))]);
        } else {
            assert_eq!(left, []);
        }
    }
}

#[test]
fn what_is_delivered_again_and_what_is_not() {
    let owed = [
        (Source::Wmh, Since::Nothing, false),
        (Source::Kbp, Since::Nothing, false),
        (Source::Thread(A, Mail::Question(M)), Since::Nothing, true),
        (
            Source::Thread(A, Mail::Withdrawn(M)),
            Since::Turn(TurnNo(1)),
            false,
        ),
        (Source::User, Since::Turn(TurnNo(1)), false),
        (Source::Acz(Own::Closed(M)), Since::Turn(TurnNo(1)), false),
        (Source::Acz(Own::Undelivered(M)), Since::Before, false),
        (Source::Acz(Own::Silent(M)), Since::Turn(TurnNo(1)), true),
        (
            Source::Acz(Own::Pushed(ApprovalId(1))),
            Since::Turn(TurnNo(1)),
            false,
        ),
    ];
    let not = [
        (Source::User, Since::Nothing, false),
        (Source::User, Since::Turn(TurnNo(2)), false),
        (
            Source::Thread(A, Mail::Notice(M)),
            Since::Turn(TurnNo(1)),
            true,
        ),
        (Source::Thread(A, Mail::Question(M)), Since::Nothing, false),
        (Source::Thread(A, Mail::Reply(M)), Since::Nothing, false),
        (Source::Acz(Own::Silent(M)), Since::Turn(TurnNo(1)), false),
        (Source::Acz(Own::Reminder(M)), Since::Turn(TurnNo(1)), true),
        (Source::Acz(Own::Resume), Since::Turn(TurnNo(1)), true),
    ];
    let all = owed.iter().map(|c| (c, true));
    for (&(source, since, open), again) in all.chain(not.iter().map(|c| (c, false))) {
        let mut t = Test::new();
        let first = talk(&mut t, B);
        talk(&mut t, B);
        let id = receive(&mut t, B, source);
        rewind(&mut t, B, first, vec![tie(id, since, open)]);
        let found: Vec<Source> = sources(&t, B);
        let expected: &[Source] = if again { &[source] } else { &[] };
        assert_eq!(found, expected, "{source:?} {since:?} {open}");
    }
}

#[test]
fn what_was_sent_again_already_is_not_delivered_twice() {
    let mut t = Test::new();
    let first = talk(&mut t, B);
    let id = receive(&mut t, B, Source::Wmh);
    let ties = vec![Tie {
        resent: true,
        ..tie(id, Since::Nothing, false)
    }];
    rewind(&mut t, B, first, ties);
    assert_eq!(sources(&t, B), []);
}

#[test]
fn rewinding_again_delivers_the_copy_again() {
    let mut t = Test::new();
    let first = talk(&mut t, B);
    let id = receive(&mut t, B, Source::Wmh);
    rewind(&mut t, B, first, vec![]);
    let copy = waiting(&t, B)[0].1[0];
    t.op(
        B,
        Op::Release {
            hold: Hold::Stopped(Stopper::User),
            by: ReleasedBy::User,
        },
    );
    answer(&mut t, B);
    // 元の入力は、もう送り直してある
    let ties = vec![Tie {
        resent: true,
        ..tie(id, Since::Nothing, false)
    }];
    rewind(&mut t, B, first, ties);
    assert_eq!(waiting(&t, B)[0].1[0].resent_from, Some(copy.id));
    assert_eq!(waiting(&t, B)[0].1.len(), 1);
}

/// 依頼は一つのTurnに一件まで。ほかは、まとめる。元の順は変えない。
#[test]
fn what_is_owed_keeps_its_order_and_one_request_per_turn() {
    let mut t = Test::new();
    let first = talk(&mut t, B);
    let request = |n| Source::Thread(A, Mail::Request(MessageId(n)));
    let mut ties = vec![];
    for source in [request(1), Source::Wmh, request(2), Source::Kbp] {
        let id = receive(&mut t, B, source);
        ties.push(tie(id, Since::Nothing, true));
    }
    rewind(&mut t, B, first, ties);
    let turns: Vec<Vec<Source>> = waiting(&t, B)
        .into_iter()
        .map(|(_, inputs)| inputs.iter().map(|i| i.source).collect())
        .collect();
    let expected = [vec![request(1), Source::Wmh], vec![request(2), Source::Kbp]];
    assert_eq!(turns, expected);
}

/// 後から届くものより、前から待っていたものを先に送る。
#[test]
fn what_is_delivered_again_goes_before_what_waits() {
    let mut t = Test::new();
    let first = talk(&mut t, B);
    receive(&mut t, B, Source::Wmh);
    t.op(B, Op::Hold(Hold::Frozen));
    t.arrive(B, Source::User);
    rewind(&mut t, B, first, vec![]);
    assert_eq!(sources(&t, B), [Source::Wmh, Source::User]);
}

#[test]
fn waiting_continuations_of_undone_turns_are_withdrawn() {
    let own = |own| Source::Acz(own);
    let continuations = [
        Source::User,
        own(Own::Reminder(M)),
        own(Own::Silent(M)),
        own(Own::Halted(M, TurnNo(1))),
        own(Own::Pushed(ApprovalId(1))),
    ];
    for source in continuations {
        for of_undone in [true, false] {
            let mut t = Test::new();
            let first = talk(&mut t, B);
            let second = talk(&mut t, B);
            let id = t.arrive(B, source);
            let from = if of_undone { second } else { first };
            let ties = vec![tie(id, Since::Turn(TurnNo(from)), true)];
            rewind(&mut t, B, first, ties);
            let expected: &[Source] = if of_undone { &[] } else { &[source] };
            assert_eq!(sources(&t, B), expected, "{source:?} {of_undone}");
            assert_eq!(stopped(&t, B), !of_undone);
        }
    }
    // 利用者のふつうの発言は残る
    let mut t = Test::new();
    let first = talk(&mut t, B);
    talk(&mut t, B);
    t.arrive(B, Source::User);
    rewind(&mut t, B, first, vec![]);
    assert_eq!(sources(&t, B), [Source::User]);
}

#[test]
fn a_waiting_turn_left_empty_is_closed() {
    let mut t = Test::new();
    let first = talk(&mut t, B);
    talk(&mut t, B);
    let id = t.arrive(B, Source::Acz(Own::Reminder(M)));
    let ties = vec![tie(id, Since::Turn(TurnNo(2)), true)];
    let got = t.decide_op(B, op(first, ties));
    let Decision::Change(change) = &got else {
        panic!("{got:?}")
    };
    let closed = |s: &BoardSave| {
        let BoardSave::Thread(_, save) = s else {
            return false;
        };
        matches!(save, Save::CloseUnsent { turn, .. } if *turn == TurnNo(3))
    };
    assert!(change.save.iter().any(closed), "{change:?}");
}

#[test]
fn the_resume_of_an_undone_turn_is_withdrawn() {
    for to_the_limited in [false, true] {
        let mut t = Test::new();
        let first = talk(&mut t, B);
        t.arrive(B, Source::User);
        t.start(B);
        let until = None;
        t.fail(B, Cause::UsageLimit { until });
        t.op(B, Op::Resume { switched: true });
        assert_eq!(sources(&t, B), [Source::Acz(Own::Resume)]);
        let target = if to_the_limited { 2 } else { first };
        if to_the_limited {
            // 再開の入力が待っている間に、ほかのTurnが先に応答する
            let (token, left_out) = (Token(50), TurnSet::default());
            t.op(B, Op::SelfStart { token, left_out });
            t.end(B);
        }
        rewind(&mut t, B, target, vec![]);
        let expected: &[Source] = if to_the_limited {
            &[Source::Acz(Own::Resume)]
        } else {
            &[]
        };
        assert_eq!(sources(&t, B), expected, "{to_the_limited}");
    }
}

#[test]
fn a_rewound_stop_is_not_continued_later() {
    // 上限
    let mut t = Test::new();
    let first = talk(&mut t, B);
    t.arrive(B, Source::User);
    t.start(B);
    t.fail(B, Cause::UsageLimit { until: None });
    rewind(&mut t, B, first, vec![]);
    assert_eq!(after_limit(&t.s.thread(B).thread()), None);
    let refused = Decision::Refuse(Rule::T12, Refusal::NothingToResume);
    let resume = Op::Resume { switched: true };
    let thread = t.s.thread(B).thread();
    assert_eq!(decide(&thread, resume, NOW, &mut t.ids()), refused);
}

/// 計画した停止で止めたTurnを取り消したら、起動し直しても続けない。
#[test]
fn a_rewound_planned_stop_is_not_resumed_at_restart() {
    for rewound in [false, true] {
        let mut t = Test::new();
        let first = talk(&mut t, B);
        t.arrive(B, Source::User);
        t.start(B);
        t.fail(B, Cause::PlannedStop);
        if rewound {
            rewind(&mut t, B, first, vec![]);
        }
        let restart = Op::Restart(RestartKind::Normal);
        let got = t.decide_op(B, restart);
        if let Decision::Change(change) = got {
            t.s.save(&change.save);
        }
        let expected: &[Source] = if rewound {
            &[]
        } else {
            &[Source::Acz(Own::Resume)]
        };
        assert_eq!(sources(&t, B), expected, "{rewound}");
    }
}

/// 戻った会話には、依頼をもう一度届けるので、催促もやり直す。「返信なし」まで伝えたものは、繰り返さない。
#[test]
fn a_reminder_can_come_again_after_a_rewind() {
    for silent_told in [false, true] {
        let mut t = Test::new();
        let first = talk(&mut t, B);
        t.send(1, request(false), A, B);
        let asked = waiting(&t, B)[0].1[0].id;
        answer(&mut t, B);
        assert_eq!(t.follow(B), [(B, reminder(1))]);
        answer(&mut t, B);
        if silent_told {
            assert_eq!(t.follow(B), [(A, silent(1))]);
        }
        let ties = vec![tie(asked, Since::Nothing, true)];
        rewind(&mut t, B, first, ties);
        t.op(
            B,
            Op::Release {
                hold: Hold::Stopped(Stopper::User),
                by: ReleasedBy::User,
            },
        );
        answer(&mut t, B);
        let again: &[(ThreadId, Source)] = if silent_told {
            &[]
        } else {
            &[(B, reminder(1))]
        };
        assert_eq!(t.follow(B), again, "{silent_told}");
    }
}

#[test]
fn rewind_is_refused() {
    let refuse = |t: &mut Test, to: u64, why: Refusal| {
        let got = t.decide_op(B, op(to, vec![]));
        assert_eq!(got, Decision::Refuse(Rule::T16, why), "to {to}");
    };
    let mut t = Test::new();
    let first = talk(&mut t, B);
    refuse(&mut t, first, Refusal::NothingToRewind);
    refuse(&mut t, 9, Refusal::NoSuchTurn);
    t.op(B, Op::Hold(Hold::Frozen));
    t.arrive(B, Source::User);
    refuse(&mut t, 2, Refusal::CannotRewindTo);
    t.op(
        B,
        Op::Release {
            hold: Hold::Frozen,
            by: ReleasedBy::Cleared,
        },
    );
    answer(&mut t, B);
    talk(&mut t, B);
    // 応答中
    t.arrive(B, Source::User);
    let _ = t.commit(B, 10);
    refuse(&mut t, first, Refusal::StillAnswering);
    // 届いたか分からない
    t.op(B, Op::Restart(RestartKind::Normal));
    refuse(&mut t, first, Refusal::Undecided);
    // 取り消したTurnへは戻れない
    let mut t = Test::new();
    let first = talk(&mut t, B);
    let second = talk(&mut t, B);
    talk(&mut t, B);
    rewind(&mut t, B, first, vec![]);
    refuse(&mut t, second, Refusal::CannotRewindTo);
    // 片付けた会話
    t.message(MessageOp::Remove { thread: B });
    refuse(&mut t, first, Refusal::ThreadGone);
}

#[test]
fn a_preparation_is_redone() {
    let mut t = Test::new();
    let first = talk(&mut t, B);
    talk(&mut t, B);
    t.arrive(B, Source::User);
    t.op(B, Op::Prepare { prep: PrepId(7) });
    let got = t.decide_op(B, op(first, vec![]));
    let Decision::Change(change) = &got else {
        panic!("{got:?}")
    };
    let saves: Vec<_> = change.save.iter().collect();
    assert!(format!("{saves:?}").contains("ClearPrep"));
    assert!(format!("{got:?}").contains("DropPrep"));
}

/// 戻り先までのTurnで読んだ催促は、会話に残る。戻した後に、もう一度は催促しない
#[test]
fn a_reminder_still_in_the_talk_is_not_sent_again() {
    let mut t = Test::new();
    talk(&mut t, B);
    t.send(1, request(false), A, B);
    let asked = waiting(&t, B)[0].1[0].id;
    answer(&mut t, B);
    assert_eq!(t.follow(B), [(B, reminder(1))]);
    let read = waiting(&t, B)[0].0;
    answer(&mut t, B);
    talk(&mut t, B);
    let ties = vec![tie(asked, Since::Nothing, true)];
    rewind(&mut t, B, read, ties);
    talk(&mut t, B);
    assert_eq!(t.follow(B), [(A, silent(1))]);
}
