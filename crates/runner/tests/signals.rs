//! 合図を一つずつ決めて、保存されることと、接続とのやり取りの順を確かめる。

mod common;

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::channel;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use acz_provider_traits::link::{
    Ask, AskId, Break, How, Item, Permission, Signal, Token, Unwritten, Wrote,
};
use acz_provider_traits::{CompactionPhase, ProviderError, Usage};
use acz_rules::{Hold, Input, InputId, Op, PrepId, ReleasedBy, Source, Stopper, ThreadId, TurnSet};
use acz_runner::{Answered, Gate, PrepareError, Request, Ruling};
use acz_store::{ApprovalKind, Content, Handed, Ulid, With};
use serde_json::json;

use common::play::*;
use common::puppet::{Did, Stage, exited};
use common::*;

/// 応答中に届いた入力は、次のTurnにまとまる。プロセスは使い回す
#[test]
fn acz_1_4_inputs_are_sent_one_turn_at_a_time() {
    let play = play();
    let (stage, first) = play.answering();
    for more in ["二", "三"] {
        say(&play.runner, A, more);
    }
    stage.assert_quiet();
    stage.text(first, "はい。");
    let used = Usage {
        input_tokens: Some(3),
        ..Usage::default()
    };
    stage.output(first, false, Item::Usage(used));
    stage.completed_with(vec![first], Some("確かめられない"));
    let second = stage.sent("二\n\n三");
    assert_ne!(first, second);
    // 受領の知らせがないまま終わっても、番号が合えば完了
    stage.completed(second);
    play.until_states("completed completed");
    let row = "SELECT group_concat(ifnull(end_note, '-') || (session_id NOTNULL)
               || ifnull(actual_model, '-'), ' ') FROM turns";
    assert_eq!(play.place.one(row), "確かめられない1m1-real -1-");
    let session = "SELECT provider_session_id || needs_context || (pid NOTNULL) FROM sessions";
    assert_eq!(play.place.one(session), "n101");
    let usage = "SELECT input_tokens || provider || (output_tokens ISNULL) FROM usage_records";
    assert_eq!(play.place.one(usage), "3puppet1");
    // 完了が見えた時には、最後の文章がもう保存されている
    let seen = play.seen.lock().unwrap().clone();
    assert!(seen[0].starts_with("completed: agent:はい。"), "{seen:?}");
    play.finish();
}

/// 前の応答の終わりの後に届いた出力は、前のTurnの記録に足す
#[test]
fn late_output_goes_to_the_turn_that_made_it() {
    let play = play();
    let (stage, first) = play.answering();
    say(&play.runner, A, "二");
    stage.completed(first);
    let second = stage.sent("二");
    stage.began(second);
    stage.text(second, "新しい ");
    let result = Item::ToolResult {
        call_id: "c".into(),
        output: json!([{ "type": "text", "text": "結果" }]),
        failed: Some(false),
        permission: Permission::NeverAsked,
    };
    stage.output(first, true, result);
    stage.text(second, "続き");
    stage.completed(second);
    play.until_states("completed completed");
    assert_eq!(
        play.place.one(EVENTS),
        "1completed 2agent:新しい 1tool_result:結果 2agent:続き 2completed"
    );
    let never = "SELECT data ->> 'permission' FROM events WHERE kind = 'tool_result'";
    assert_eq!(play.place.one(never), "never_asked");
    play.finish();
}

/// 1バイトも書けなければ、待ちに戻して開き直す。続けば、止めて知らせる
#[test]
fn acz_2_nothing_written_is_sent_again_and_then_stops() {
    let closed = || Wrote::NotWritten(Unwritten::Closed("終わった".into()));
    let play = play();
    play.puppet.next_write(closed());
    say(&play.runner, A, "一");
    let stage = play.stage();
    let first = stage.sent("一");
    assert_eq!(stage.did(), Did::Closed);
    let stage = play.stage();
    let second = stage.sent("一");
    assert_ne!(first, second, "送るたびに、番号を変える");
    stage.began(second);
    stage.completed(second);
    play.until_states("completed");
    let place = play.finish();

    let play = play_in(place, |_| {});
    for _ in 0..3 {
        play.puppet.next_write(closed());
    }
    say(&play.runner, A, "二");
    for _ in 0..3 {
        play.stage().sent("二");
    }
    play.place.until(HOLDS, "cannot_start");
    assert_eq!(play.place.one(NOTICES), "cannot_start");
    assert_eq!(play.place.states(A), "completed waiting");
    assert!(
        play.stages
            .recv_timeout(Duration::from_millis(600))
            .is_err()
    );
    play.finish();
}

#[test]
fn an_input_that_cannot_be_built_stops_at_once() {
    let play = play();
    let bad = Unwritten::BadInput("添付を読めない".into());
    play.puppet.next_write(Wrote::NotWritten(bad));
    say(&play.runner, A, "一");
    let stage = play.stage();
    stage.sent("一");
    play.place.until(HOLDS, "cannot_start");
    let why = "SELECT body ->> 'why' FROM notifications";
    assert_eq!(play.place.one(why), "添付を読めない");
    stage.assert_quiet();
    play.finish();
}

/// 書けたか分からなければ、閉じて、残った合図を読んでから決める。二度は送らない
#[test]
fn acz_2_8_an_unclear_write_is_never_sent_again() {
    // 何も届かないまま終わった。何も出していなくても、戻さない
    let play = play();
    play.puppet
        .next_write(Wrote::Unclear("途中で切れた".into()));
    say(&play.runner, A, "一");
    say(&play.runner, A, "後の入力");
    let stage = play.stage();
    let Did::Sent(..) = stage.did() else { panic!() };
    assert_eq!(stage.did(), Did::Closed);
    play.place.until(NOTICES, "turn_ended");
    assert!(play.place.states(A).starts_with("unknown"));
    let state = "SELECT body ->> 'state' FROM notifications";
    assert_eq!(play.place.one(state), "unknown");
    assert!(
        play.stages
            .recv_timeout(Duration::from_millis(600))
            .is_err()
    );
    play.finish();

    // 終わりを待つ間に受領と完了が届けば、普通に扱う
    for done in [false, true] {
        let play = self::play();
        play.puppet.hang();
        play.puppet.next_write(Wrote::Unclear("遅い".into()));
        say(&play.runner, A, "一");
        let stage = play.stage();
        let token = stage.sent("一");
        assert_eq!(stage.did(), Did::Closed);
        stage.began(token);
        if done {
            stage.completed(token);
        }
        stage.tell(exited(None, false));
        play.until_states(match done {
            true => "completed",
            false => "interrupted:process_exit",
        });
        play.finish();
    }
}

/// 閉じたのに終わりが届かなければ、上限の後に、こちらで決める
#[test]
fn an_end_that_never_comes_is_decided_after_a_while() {
    let play = play_with(|setup| setup.waits.exit = Duration::from_millis(300));
    play.puppet.hang();
    play.puppet.next_write(Wrote::Unclear("遅い".into()));
    say(&play.runner, A, "一");
    let stage = play.stage();
    let token = stage.sent("一");
    assert_eq!(stage.did(), Did::Closed);
    play.until_states("unknown");
    let pid = "SELECT count(pid) FROM sessions";
    assert_eq!(play.place.one(pid), "0");
    // 決めた後に届いたものは、読まない。読む側が、もう受け口を閉じていることもある
    let _ = stage.signals.send(Signal::Began { token });
    stage.assert_quiet();
    play.until_states("unknown");
    play.finish();
}

/// 自分から何も出さずに終わったときだけ、一度だけ戻す
#[test]
fn acz_2_a_silent_exit_is_sent_again_once() {
    let play = play();
    say(&play.runner, A, "一");
    for _ in 0..2 {
        let stage = play.stage();
        let token = stage.sent("一");
        stage.tell(exited(Some(token), true));
    }
    play.until_states("interrupted:silent_twice");
    play.place.until(NOTICES, "turn_ended");
    play.finish();
}

/// 書き込めた後、受領の前にプロセスが終わったら、読まれたか分からない。不明にして、利用者が決めるまで次を送らない
#[test]
fn acz_2_8_an_exit_before_the_receipt_is_unknown() {
    // 何か出してから終わった、番号が違う、合図の列だけが閉じた（こちらで終わりを決める）
    type End = fn(Stage, Token);
    let ends: [(&str, End); 3] = [
        ("架空の誤り", |stage, token| {
            stage.tell(exited(Some(token), false))
        }),
        ("終了コード 1", |stage, _| {
            stage.tell(exited(Some(Token(9)), true))
        }),
        ("確かめられません", |stage, _| drop(stage)),
    ];
    for (why, end) in ends {
        for resend in [false, true] {
            let play = play();
            if why == "確かめられません" {
                play.puppet.mute();
            }
            say(&play.runner, A, "一");
            let stage = play.stage();
            let token = stage.sent("一");
            say(&play.runner, A, "後の入力");
            end(stage, token);
            play.until_states("unknown waiting");
            let state = "SELECT group_concat(body ->> 'state') FROM notifications";
            play.place.until(state, "unknown");
            // 利用者が決めるための、終わり方の記録
            let said = "SELECT text FROM events WHERE kind = 'exit_unclear' AND turn = 1";
            let said = play.place.one(said);
            assert!(said.contains(why), "{why}: {said}");
            let opened = play.stages.recv_timeout(Duration::from_millis(300));
            assert!(opened.is_err(), "{why}: 決める前に、開き直した");

            play.resolve(1, resend);
            let stage = play.stage();
            // 送り直したものは、先に待っていたものより先に届く
            if resend {
                stage.completed(stage.sent("一"));
            }
            stage.completed(stage.sent("後の入力"));
            play.until_states(match resend {
                true => "interrupted:decided completed completed",
                false => "interrupted:decided completed",
            });
            play.finish();
        }
    }
}

/// 受領の前でも、プロバイダが失敗と答えたか、利用者が止めたなら、読まれたかを尋ねない
#[test]
fn a_failure_told_before_the_receipt_is_not_a_doubt() {
    let play = play();
    play.puppet.hang();
    say(&play.runner, A, "一");
    let stage = play.stage();
    let token = stage.sent("一");
    let message = Some("ログインしていません".into());
    stage.broken(token, Break::Failed { message });
    stage.tell(exited(None, false));
    play.until_states("interrupted:failed");
    say(&play.runner, A, "二");
    let stage = play.stage();
    stage.sent("二");
    let request = Request {
        id: Ulid::from_number(1 << 100),
        name: "stop".into(),
        caller: "acz:browser/1".into(),
        input: json!({}),
    };
    let stopped = play.runner.stop(A, Stopper::User, request);
    stopped.unwrap().unwrap();
    stage.tell(exited(None, false));
    play.until_states("interrupted:failed interrupted:stopped");
    play.finish();
}

/// 受領の後にプロセスが終わったら、中断。次の入力は、同じ会話の続きから始める。番号が分からないまま終わったら、
/// 新しい会話にする
#[test]
fn an_exit_after_the_receipt_goes_on_with_the_same_session() {
    let play = play();
    say(&play.runner, A, "一");
    let stage = play.stage();
    stage.began(stage.sent("一"));
    stage.tell(exited(None, false));
    play.until_states("interrupted:process_exit");
    let note = play.place.one("SELECT end_note FROM turns");
    assert!(
        note.contains("終了コード 1") && note.contains("架空の誤り"),
        "{note}"
    );
    say(&play.runner, A, "二");
    let stage = play.stage();
    assert_eq!(stage.how, How::New);
    let token = stage.sent("二");
    stage.named("n2");
    stage.completed(token);
    play.until_states("interrupted:process_exit completed");
    play.place
        .until("SELECT count(provider_session_id) FROM sessions", "1");
    stage.tell(exited(None, false));
    say(&play.runner, A, "三");
    let stage = play.stage();
    let native_id = "n2".into();
    assert_eq!(stage.how, How::Resume { native_id });
    stage.completed(stage.sent("三"));
    play.until_states("interrupted:process_exit completed completed");
    play.finish();
}

/// 安全の仕組みによる打ち切りは、ほかの失敗と分け、わけを残す
#[test]
fn a_safety_stop_is_told_apart_with_its_reason() {
    let play = play();
    let (stage, token) = play.answering();
    let message = "This content was flagged".to_string();
    stage.broken(token, Break::Safety { message });
    play.until_states("interrupted:safety");
    let note = "SELECT end_note FROM turns";
    assert_eq!(play.place.one(note), "This content was flagged");
    assert_eq!(play.place.one(NOTICES), "turn_ended");
    for (why, want) in [
        (Break::CutShort, "failed"),
        (Break::Interrupted, "failed"),
        (Break::Refused { message: None }, "failed"),
    ] {
        say(&play.runner, A, "次");
        let token = stage.sent("次");
        stage.began(token);
        stage.broken(token, why);
        let last = "SELECT state || ifnull(why, '') || (end_note NOTNULL) FROM turns
                    ORDER BY number DESC LIMIT 1";
        play.place.until(last, &format!("interrupted{want}1"));
    }
    play.finish();
}

/// 上限で止まり、解除の時刻に余裕を足す。時刻が動いたら、止めている間だけ直す
#[test]
fn a_limit_holds_the_talk_until_its_time() {
    let play = play();
    let (stage, token) = play.answering();
    let until = Some(4_000_000_000_000);
    let message = None;
    stage.broken(token, Break::Limit { until, message });
    play.until_states("interrupted:usage_limit");
    let hold = "SELECT group_concat(reason || until) FROM thread_holds";
    play.place
        .until(hold, "usage_limit2096-10-02T07:07:10.000Z");
    let until = 4_000_000_060_000;
    stage.tell(Signal::LimitMoved { until });
    play.place
        .until(hold, "usage_limit2096-10-02T07:08:10.000Z");
    say(&play.runner, A, "二");
    stage.assert_quiet();
    play.finish();
}

// ── 許可 ──

/// 尋ねている時には、その道具の呼び出しがもう保存されている。答えは、保存してから返す
#[test]
fn acz_50_a_question_is_kept_and_its_answer_goes_back() {
    let play = play();
    let (stage, token) = play.answering();
    stage.text(token, "見ます");
    stage.ask("q1", Some(token));
    let first = waiting_approval(&play.place);
    let asked = "asked: agent:見ます tool_call";
    let seen = play.seen.lock().unwrap().clone();
    assert_eq!(seen, [asked]);
    let subject = "SELECT subject ->> '$.raw.command' FROM approvals";
    assert_eq!(play.place.one(subject), "ls");
    let answer = |id, allow| play.runner.answer(A, id, allow, None).unwrap();
    assert_eq!(answer(first, true), Answered::Saved(Handed::Yes));
    assert_eq!(stage.did(), Did::Answered("q1".into(), true));
    assert_eq!(answer(first, false), Answered::NotWaiting);

    // 返せなければ、使われなかったと残す
    play.puppet
        .next_answer(Wrote::NotWritten(Unwritten::NotAsked));
    stage.ask("q2", Some(token));
    let second = waiting_approval(&play.place);
    assert_eq!(answer(second, true), Answered::Saved(Handed::No));
    assert_eq!(stage.did(), Did::Answered("q2".into(), true));

    // 要らなくなった
    stage.ask("q3", Some(token));
    let third = waiting_approval(&play.place);
    let (id, why) = (AskId("q3".into()), "取り消した".into());
    stage.tell(Signal::AskGone { id, why });
    let states = "SELECT group_concat(state || ifnull(handed, ''), ' ') FROM approvals";
    play.place.until(states, "allowedyes allowedno withdrawn");
    assert_eq!(answer(third, true), Answered::NotWaiting);
    stage.completed(token);
    play.until_states("completed");
    play.finish();
}

/// 途中で終わったら、裏の分も含めて取り下げ、接続にも拒否を返す。完了なら、裏の分は後から答えられる
#[test]
fn questions_of_a_cut_turn_are_refused_and_of_a_finished_one_stay() {
    let play = play();
    let (stage, token) = play.answering();
    stage.ask("q1", Some(token));
    waiting_approval(&play.place);
    let message = None;
    stage.broken(token, Break::Failed { message });
    assert_eq!(stage.did(), Did::Answered("q1".into(), false));
    play.until_states("interrupted:failed");
    assert_eq!(play.place.one("SELECT state FROM approvals"), "withdrawn");

    say(&play.runner, A, "二");
    let token = stage.sent("二");
    stage.began(token);
    stage.ask("q2", Some(token));
    waiting_approval(&play.place);
    stage.completed(token);
    play.until_states("interrupted:failed completed");
    // 応答の外で届いた問い合わせも、最後のTurnに付けて尋ねる
    stage.ask("q3", None);
    play.place.until(
        "SELECT count(*) || min(turn) FROM approvals WHERE state = 'waiting'",
        "22",
    );
    let id = waiting_approval(&play.place);
    let answered = play.runner.answer(A, id, false, Some("だめ".into()));
    assert_eq!(answered, Ok(Answered::Saved(Handed::Yes)));
    assert_eq!(stage.did(), Did::Answered("q2".into(), false));
    // プロセスが終われば、残りも待っていない
    stage.tell(exited(None, false));
    play.place.until(
        "SELECT group_concat(state, ' ') FROM approvals",
        "withdrawn denied withdrawn",
    );
    play.finish();
}

struct Rules;

impl Gate for Rules {
    fn rule(&self, _: ThreadId, ask: &Ask) -> Ruling {
        match ask.id.0.as_str() {
            "yes" => Ruling::Allow,
            "no" => Ruling::Deny {
                reason: "決まり".into(),
            },
            "panic" => panic!("わざと"),
            _ => Ruling::AskPerson {
                kind: ApprovalKind::Tool,
                reasons: vec!["まだ分類していない".into()],
            },
        }
    }
}

/// 規則が決めたものは、利用者に尋ねずに答え、記録に残す
#[test]
fn a_ruling_answers_without_asking() {
    let play = play_with(|setup| setup.gate = Arc::new(Rules));
    let (stage, token) = play.answering();
    for (id, allow) in [("yes", true), ("no", false)] {
        stage.ask(id, Some(token));
        assert_eq!(stage.did(), Did::Answered(id.into(), allow));
    }
    assert_eq!(play.place.one("SELECT count(*) FROM approvals"), "0");
    let ruled = "SELECT group_concat(data ->> 'answer') FROM events WHERE kind = 'ruled'";
    assert_eq!(play.place.one(ruled), "allow,deny");
    stage.completed(token);
    play.until_states("completed");
    play.finish();
}

// ── 自分から始まる応答 ──

/// すぐ「応答中」にし、中の許可にも答える。その間の入力は、終わってから送る
#[test]
fn a_self_started_answer_is_a_turn_of_its_own() {
    let play = play();
    let (stage, first) = play.answering();
    stage.completed(first);
    play.until_states("completed");
    let own = Token(77);
    stage.tell(Signal::SelfBegan { token: own });
    play.until_states("completed sent");
    assert_eq!(
        play.place.one("SELECT count(received_at) FROM turns"),
        "2",
        "受領済みで始まる"
    );
    stage.ask("q1", Some(own));
    let id = waiting_approval(&play.place);
    assert_eq!(play.place.one("SELECT turn FROM approvals"), "2");
    say(&play.runner, A, "二");
    stage.assert_quiet();
    play.runner.answer(A, id, true, None).unwrap();
    assert_eq!(stage.did(), Did::Answered("q1".into(), true));
    stage.text(own, "裏の結果");
    stage.completed(own);
    let second = stage.sent("二");
    stage.completed(second);
    play.until_states("completed completed completed");
    let order = "SELECT group_concat(answer_order || included, ' ') FROM turns";
    assert_eq!(play.place.one(order), "1[] 2[[1,1]] 3[[1,2]]");
    play.finish();
}

/// 送った後に、自分から始まった応答が届いた（行き違い）。新しいTurnは作らず、出力と許可は送ったTurnに付ける
#[test]
fn a_self_started_answer_that_crosses_an_input_stays_in_its_turn() {
    let play = play();
    let (stage, first) = play.answering();
    stage.completed(first);
    say(&play.runner, A, "二");
    let second = stage.sent("二");
    let own = Token(77);
    stage.tell(Signal::SelfBegan { token: own });
    stage.text(own, "裏");
    stage.ask("q1", Some(own));
    let id = waiting_approval(&play.place);
    assert_eq!(play.place.one("SELECT turn FROM approvals"), "2");
    play.runner.answer(A, id, true, None).unwrap();
    stage.completed(own);
    say(&play.runner, A, "三");
    stage.did();
    // 送った入力は、まだ終わっていない
    stage.assert_quiet();
    play.until_states("completed sent waiting");
    stage.began(second);
    stage.completed(second);
    let third = stage.sent("三");
    stage.completed(third);
    play.until_states("completed completed completed");
    play.finish();
}

/// 準備の途中で自分から応答が始まったら、準備をやり直す。古い準備の文章では送らない
#[test]
fn a_self_started_answer_restarts_the_preparation() {
    let (go, wait) = channel::<()>();
    let (begun, preparing) = channel();
    let (wait, count) = (Mutex::new(wait), AtomicU32::new(0));
    let play = play_with(|setup| {
        setup.scene.prepare = Box::new(move |_, open| {
            if count.fetch_add(1, Ordering::SeqCst) == 1 {
                begun.send(()).unwrap();
                wait.lock().unwrap().recv().unwrap();
            }
            Ok(open)
        });
    });
    let (stage, first) = play.answering();
    stage.completed(first);
    play.until_states("completed");
    say(&play.runner, A, "二");
    preparing.recv_timeout(LIMIT).unwrap();
    let own = Token(77);
    stage.tell(Signal::SelfBegan { token: own });
    play.until_states("completed waiting sent");
    say(&play.runner, A, "三");
    go.send(()).unwrap();
    stage.assert_quiet();
    stage.completed(own);
    let next = stage.sent("二\n\n三");
    stage.completed(next);
    play.until_states("completed completed completed");
    play.finish();
}

// ── 準備と、開くこと ──

#[test]
fn a_changed_setting_opens_the_same_talk_again() {
    let model = Arc::new(Mutex::new("m1".to_string()));
    let play = play_with(|setup| {
        let model = model.clone();
        setup.scene.prepare = Box::new(move |_, mut open| {
            open.model = Some(model.lock().unwrap().clone());
            Ok(open)
        });
    });
    let (stage, first) = play.answering();
    stage.completed(first);
    play.until_states("completed");
    *model.lock().unwrap() = "m2".into();
    say(&play.runner, A, "二");
    assert_eq!(stage.did(), Did::Closed);
    let stage = play.stage();
    let native_id = "n1".into();
    assert_eq!(stage.how, How::Resume { native_id });
    stage.completed(stage.sent("二"));
    play.until_states("completed completed");
    assert_eq!(play.place.one("SELECT count(*) FROM sessions"), "1");
    let models = "SELECT group_concat(model) FROM turns";
    assert_eq!(play.place.one(models), "m1,m2");
    play.finish();
}

/// 終わりが届かないまま見切った接続から、後で合図が来ても、新しい接続の応答と取り違えない
#[test]
fn an_abandoned_link_is_never_heard_again() {
    let count = AtomicU32::new(0);
    let play = play_with(|setup| {
        setup.waits.exit = Duration::from_millis(200);
        setup.scene.prepare = Box::new(move |_, mut open| {
            open.stamp = count.fetch_add(1, Ordering::SeqCst).to_string();
            Ok(open)
        });
    });
    play.puppet.hang();
    let (old, first) = play.answering();
    old.completed(first);
    say(&play.runner, A, "二");
    let new = play.stage();
    let second = new.sent("二");
    old.completed(second);
    old.tell(exited(Some(second), true));
    new.assert_quiet();
    play.until_states("completed sent");
    new.completed(second);
    play.until_states("completed completed");
    play.finish();
}

#[test]
fn a_talk_that_cannot_open_stops_and_is_shown() {
    let play = play();
    play.puppet.next_open_fails("版が違う");
    say(&play.runner, A, "一");
    play.place.until(HOLDS, "cannot_start");
    let why = play.place.one("SELECT body ->> 'why' FROM notifications");
    assert!(why.contains("版が違う"), "{why}");
    assert_eq!(play.place.states(A), "waiting");
    play.finish();
}

#[test]
fn each_reason_not_to_send_holds_the_talk() {
    let why = Arc::new(Mutex::new(PrepareError::TooLarge(String::new())));
    let play = play_with(|setup| {
        let why = why.clone();
        setup.scene.prepare = Box::new(move |_, _| Err(why.lock().unwrap().clone()));
    });
    for (error, hold) in [
        (PrepareError::TooLarge(String::new()), "too_large"),
        (PrepareError::Materials(String::new()), "materials"),
        (
            PrepareError::ConfirmSend {
                why: String::new(),
                inputs: vec![],
                known: false,
            },
            "confirm_send",
        ),
        (PrepareError::CannotStart(String::new()), "cannot_start"),
    ] {
        *why.lock().unwrap() = error;
        play.place.raw("DELETE FROM thread_holds");
        say(&play.runner, A, "一");
        play.place.until(HOLDS, hold);
    }
    assert!(play.stages.try_recv().is_err());
    play.finish();
}

/// 発端のファイルを書けなければ、送らずに待ちへ戻す
#[test]
fn nothing_is_written_when_the_last_step_before_it_fails() {
    let play = play_with(|setup| {
        setup.scene.before_write = Box::new(|| Err("書けない".into()));
    });
    say(&play.runner, A, "一");
    let stage = play.stage();
    play.place.until(HOLDS, "cannot_start");
    assert_eq!(play.place.states(A), "waiting");
    stage.assert_quiet();
    play.finish();
}

#[test]
fn a_preparation_that_takes_too_long_is_given_up() {
    let (go, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    let play = play_with(|setup| {
        setup.waits.prepare = Duration::from_millis(200);
        setup.scene.prepare = Box::new(move |_, open| {
            let _ = wait.lock().unwrap().recv();
            Ok(open)
        });
    });
    say(&play.runner, A, "一");
    play.place.until(HOLDS, "cannot_start");
    drop(go);
    assert!(
        play.stages
            .recv_timeout(Duration::from_millis(600))
            .is_err()
    );
    play.finish();
}

// ── そのほかの合図 ──

#[test]
fn a_compaction_asks_for_the_context_again() {
    let play = play();
    let (stage, token) = play.answering();
    let needs = "SELECT needs_context FROM sessions";
    play.place.until(needs, "0");
    for phase in [CompactionPhase::Started, CompactionPhase::Completed] {
        stage.tell(Signal::Compaction { phase });
    }
    play.place.until(needs, "1");
    let message = "細かい不具合".into();
    stage.tell(Signal::Warning { message });
    stage.tell(Signal::unknown("new/thing", "{}"));
    stage.tell(Signal::stray("result", "{}"));
    stage.completed(token);
    play.until_states("completed");
    assert_eq!(
        play.place.one(EVENTS),
        "1compaction 1compaction 1warning:細かい不具合 1unknown 1stray 1completed"
    );
    play.finish();
}

/// 圧縮の印は、失われたものを渡したTurnが読まれたときだけ外れる。圧縮の時に応答していたTurnや、差し込みでは外れない
#[test]
fn only_the_turn_that_gave_the_context_clears_the_mark() {
    let play = play();
    let (stage, token) = play.answering();
    let needs = "SELECT needs_context FROM sessions";
    play.place.until(needs, "0");
    let squeezed = || {
        let phase = CompactionPhase::Completed;
        stage.tell(Signal::Compaction { phase });
    };
    squeezed();
    play.place.until(needs, "1");
    stage.completed(token);
    play.until_states("completed");
    assert_eq!(play.place.one(needs), "1");
    // 送った後、読まれる前に、もう一度圧縮された
    say(&play.runner, A, "二");
    let token = stage.sent("二");
    squeezed();
    play.place
        .until("SELECT count(*) FROM events WHERE kind = 'compaction'", "2");
    stage.began(token);
    stage.completed(token);
    play.until_states("completed completed");
    assert_eq!(play.place.one(needs), "1");
    say(&play.runner, A, "三");
    let token = stage.sent("三");
    stage.began(token);
    play.place.until(needs, "0");
    stage.completed(token);
    play.until_states("completed completed completed");
    play.finish();
}

// ── 続きを開けないとき ──

const SESSIONS: &str =
    "SELECT group_concat(ifnull(provider_session_id, '?') || ':' || (ended_at ISNULL), ' ')
    FROM (SELECT * FROM sessions ORDER BY id)";

/// `n1` で応答して、閉じた会話。
fn rested() -> Place {
    let play = play();
    let (stage, token) = play.answering();
    stage.completed(token);
    play.until_states("completed");
    play.finish()
}

/// 断られたときだけ、新しいSessionで始める。前のものは、新しい方が開けたときに、わけを付けて終わりにする
#[test]
fn a_refused_resume_opens_a_new_session_once() {
    let play = play_in(rested(), |_| {});
    let refused = || ProviderError::Resume("架空の断り".into());
    play.puppet.next_open_is(refused());
    say(&play.runner, A, "二");
    let stage = play.stage();
    assert_eq!(stage.how, How::New);
    let token = stage.sent("二");
    stage.named("n2");
    stage.began(token);
    stage.completed(token);
    play.until_states("completed completed");
    assert_eq!(play.place.one(SESSIONS), "n1:0 n2:1");
    let why = play
        .place
        .one("SELECT end_reason FROM sessions WHERE ended_at NOTNULL");
    assert!(why.contains("架空の断り"), "{why}");
    let told = "SELECT turn || text FROM events WHERE kind = 'new_session'";
    assert!(
        play.place
            .one(told)
            .starts_with("2AIの側の会話を、新しく始めた")
    );
    play.finish();
}

/// 新しい方も開けなければ、前のSessionを残して止める。断りでない失敗（返事がない、起動できない）では、試さない
#[test]
fn a_session_is_kept_when_nothing_can_be_opened() {
    let resume = || ProviderError::Resume("架空の断り".into());
    let spawn = || ProviderError::Spawn("架空の失敗".into());
    for errors in [vec![resume(), spawn()], vec![spawn()]] {
        let both = errors.len() == 2;
        let play = play_in(rested(), |_| {});
        for error in errors {
            play.puppet.next_open_is(error);
        }
        say(&play.runner, A, "二");
        play.place.until(HOLDS, "cannot_start");
        assert_eq!(play.place.one(SESSIONS), "n1:1");
        let told = play
            .place
            .one("SELECT group_concat(body) FROM notifications");
        assert!(told.contains("架空の失敗"), "{told}");
        assert_eq!(told.contains("架空の断り"), both, "{told}");
        play.finish();
    }
}

// ── 止まること ──

/// 途中で止めると、送信済みは次に始めるときに決まり、待ちはそのまま送られる
#[test]
fn acz_7_what_was_left_is_settled_when_starting_again() {
    for received in [false, true] {
        let play = play();
        say(&play.runner, A, "一");
        let stage = play.stage();
        let token = stage.sent("一");
        stage.named("n1");
        if received {
            stage.began(token);
            stage.ask("q1", Some(token));
            waiting_approval(&play.place);
        }
        play.place
            .until("SELECT count(provider_session_id) FROM sessions", "1");
        say(&play.runner, A, "二");
        play.runner.close();
        assert_eq!(play.place.one("SELECT run_ended_at FROM meta"), "");

        let play = play_in(play.place, |_| {});
        if received {
            let stage = play.stage();
            let native_id = "n1".into();
            assert_eq!(stage.how, How::Resume { native_id });
            stage.completed(stage.sent("二"));
            play.until_states("interrupted:server_crash completed");
            assert_eq!(play.place.one("SELECT state FROM approvals"), "withdrawn");
        } else {
            assert!(
                play.stages
                    .recv_timeout(Duration::from_millis(600))
                    .is_err()
            );
            play.until_states("unknown waiting");
        }
        play.finish();
    }
}

/// 一つの会話の持ち主が異常に終わっても、ほかの会話は続く。続けて起きたら、その会話を止める
#[test]
fn one_failing_talk_does_not_stop_the_others() {
    let play = play_with(|setup| setup.gate = Arc::new(Rules));
    say(&play.runner, B, "ほか");
    let other = play.stage();
    let theirs = other.sent("ほか");
    for (body, want) in [("一", "failed"), ("二", "failed")] {
        say(&play.runner, A, body);
        let stage = play.stage();
        let token = stage.sent(body);
        stage.began(token);
        stage.ask("panic", Some(token));
        assert_eq!(stage.did(), Did::Closed);
        let seen = play.seen.clone();
        let count = move || {
            let seen = seen.lock().unwrap();
            seen.iter().filter(|s| s.starts_with(want)).count()
        };
        let expected = if body == "一" { 1 } else { 2 };
        while count() < expected {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    play.until_states("interrupted:server_crash interrupted:server_crash");
    assert_eq!(play.place.one(HOLDS), "cannot_start");
    let failed = "SELECT group_concat(body ->> 'stopped') FROM notifications
                  WHERE kind = 'owner_failed'";
    assert_eq!(play.place.one(failed), "0,1");
    other.completed(theirs);
    play.place.until(&states(B), "completed");
    play.finish();
}

/// 保存できなければ、全部を止める。起動し直した後の後始末で決まる
#[test]
fn acz_7_a_failed_save_stops_everything() {
    let play = play();
    let (stage, token) = play.answering();
    let lock = play.place.direct();
    lock.execute_batch("BEGIN IMMEDIATE").unwrap();
    stage.completed(token);
    assert_eq!(stage.did(), Did::Closed);
    // 閉じないと、一時フォルダを消せない
    drop(lock);
    while play.runner.failure().is_none() {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(play.runner.save(|_| ()).is_err());
    play.runner.close();
    assert_eq!(play.place.states(A), "sent");

    let play = play_in(play.place, |_| {});
    play.until_states("interrupted:server_crash");
    play.finish();
}

/// 見張りは、受け持つものがないまま残ったものだけを片付け、記録に残す。決まりを破って、外から作る
#[test]
fn the_watch_clears_what_nobody_holds() {
    let play = play();
    // 準備する係のいない準備。片付けると、改めて準備して送る
    let none = With::default();
    let hold = Hold::ConfirmSend;
    let op = |who, op: Op| {
        let done = play.runner.save(|w| w.turn(who, |_| op, &none));
        done.unwrap().unwrap()
    };
    op(A, Op::Hold(hold));
    say(&play.runner, A, "一");
    let by = ReleasedBy::User;
    let took = play.runner.save(|w| {
        w.turn(A, |_| Op::Release { hold, by }, &none).unwrap();
        w.turn(A, |new| Op::Prepare { prep: new.prep() }, &none)
            .unwrap();
        // 接続のない送信済み
        let input = Input::new(InputId(9), Source::User);
        let duplicate = false;
        let content = Content {
            body: Some("ほか".into()),
            ..Content::default()
        };
        let with = With {
            input: Some(content),
            ..With::default()
        };
        w.turn(B, |_| Op::Arrive { input, duplicate }, &with)
            .unwrap();
        let prep = PrepId(8);
        w.turn(B, |_| Op::Prepare { prep }, &none).unwrap();
        let (token, left_out) = (Token(8), TurnSet::default());
        let commit = Op::Commit {
            prep,
            token,
            left_out,
        };
        w.turn(B, |_| commit, &none).unwrap();
    });
    took.unwrap();
    let stage = play.stage();
    let token = stage.sent("一");
    stage.completed(token);
    play.until_states("completed");
    play.place.until(&states(B), "unknown");
    // 誰も待っていない許可
    play.place.raw(
        "INSERT INTO approvals (id, thread_id, turn, kind, subject, state, created_at)
         VALUES (printf('%026d', 7), printf('%026d', 1), 1, 'run', '{}', 'waiting', '2030-01-01T00:00:00.000Z')",
    );
    play.place.until("SELECT state FROM approvals", "withdrawn");
    let rescued = "SELECT count(*) FROM notifications WHERE kind = 'rescued'";
    assert_eq!(play.place.one(rescued), "3");
    play.runner.close();
}

/// たくさんの会話を同時に進めても、見張りは何も取り違えない
#[test]
fn many_talks_go_on_together() {
    const TALKS: u128 = 8;
    const TURNS: usize = 6;
    let play = play_with(|setup| setup.waits.rescan = Duration::from_millis(5));
    let said = Arc::new(AtomicU32::new(0));
    std::thread::scope(|all| {
        for who in 1..=TALKS {
            let runner = &play.runner;
            all.spawn(move || {
                for n in 0..TURNS {
                    say(runner, ThreadId(who), &format!("{who}-{n}"));
                    std::thread::sleep(Duration::from_millis(7));
                }
            });
        }
        for _ in 0..TALKS {
            let (stage, said) = (play.stage(), said.clone());
            all.spawn(move || {
                let mut inputs = 0;
                while inputs < TURNS {
                    let Did::Sent(token, text) = stage.did() else {
                        panic!("送るだけのはず")
                    };
                    inputs += text.split("\n\n").count();
                    stage.began(token);
                    stage.text(token, "返事");
                    stage.completed(token);
                }
                said.fetch_add(inputs as u32, Ordering::SeqCst);
            });
        }
    });
    assert_eq!(said.load(Ordering::SeqCst) as usize, TALKS as usize * TURNS);
    let left = "SELECT count(*) FROM turns WHERE state <> 'completed'";
    play.place.until(left, "0");
    play.finish();
}
