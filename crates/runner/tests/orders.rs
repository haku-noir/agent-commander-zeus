//! 停止と差し込みと、会話の片付け。ほかの動きと行き違う順を、一つずつ決めて確かめる。

mod common;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::mpsc::channel;
use std::time::Duration;

use acz_provider_traits::TurnInput;
use acz_provider_traits::link::{
    AskId, Break, How, NoSteer, Signal, SteerAnswer, SteerRefusal, Token, Unwritten, Wrote,
};
use acz_rules::{Hold, MessageOp, Op, ReleasedBy, Source, Stopper, ThreadId};
use acz_runner::{
    Answered, Linked, NotSteered, Parts, Request, Runner, StartError, Steered, Stopped,
};
use acz_store::{Applied, Content, Operation, StoreError, TurnError, Ulid, With};
use serde_json::json;

use common::play::*;
use common::puppet::{Did, Stage, exited, puppet};
use common::*;

fn request(n: u128, words: &str) -> Request {
    Request {
        id: Ulid::from_number(1 << 100 | n),
        name: "send".into(),
        caller: "wmh:actor/1".into(),
        input: json!({ "words": words }),
    }
}

const SAVED: &str = "保存される";

impl Play {
    #[track_caller]
    fn stop(&self, n: u128) -> Applied {
        let stopped = self.runner.stop(A, Stopper::User, request(n, "stop"));
        stopped.unwrap().expect(SAVED)
    }

    #[track_caller]
    fn steer(&self, n: u128, words: &str) -> Steered {
        steer(&self.runner, A, n, words).unwrap().expect(SAVED)
    }

    fn link(&self) -> Option<Linked> {
        self.runner.links().get(&A).map(|link| link.now)
    }

    #[track_caller]
    fn until_link(&self, want: Option<Linked>) {
        let end = std::time::Instant::now() + LIMIT;
        while self.link() != want {
            let now = self.link();
            assert!(std::time::Instant::now() < end, "{want:?} のはず: {now:?}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// 応答を一つ終えて、待っているところまで進める。
    #[track_caller]
    fn idle(&self) -> Stage {
        let (stage, first) = self.answering();
        stage.completed(first);
        self.until_states("completed");
        self.until_link(Some(Linked::Idle));
        stage
    }

    /// 会話を保管する。
    fn archive(&self) {
        let remove = |_: &mut acz_store::Fresh<'_, '_>| MessageOp::Remove { thread: A };
        let done = self.runner.save(|w| w.message(remove, &With::default()));
        done.unwrap().unwrap();
    }

    fn erase(&self) {
        let input = json!({});
        let operation = Operation {
            id: Ulid::from_number(77),
            name: "erase_talk",
            caller: "wmh:actor/1",
            input: &input,
        };
        let done = self
            .runner
            .save(|w| w.erase_talk(&operation, A, None, false));
        done.unwrap().unwrap();
    }
}

fn steer(
    runner: &Runner,
    who: ThreadId,
    n: u128,
    words: &str,
) -> Result<Result<Steered, TurnError>, Stopped> {
    let content = Content {
        body: Some(words.into()),
        ..Content::default()
    };
    let input = TurnInput::text(words);
    runner.steer(who, Source::User, content, input, request(n, words))
}

fn why(steered: &Steered) -> NotSteered {
    match steered {
        Steered::Waiting { why, .. } => *why,
        other => panic!("待ちに入るはず: {other:?}"),
    }
}

const STEERS: &str = "SELECT group_concat(delivery || ifnull(steer_state, ''), ' ')
                      FROM (SELECT * FROM turn_inputs ORDER BY id)";
const TOLD: &str = "SELECT count(*) FROM notifications";

// ── 停止 ──

/// 保存してから、やめるよう求め、その後で裏の許可に拒否を返す。終わりの合図まで、次を送らない
#[test]
fn a_stop_is_saved_then_asked_and_the_next_waits_for_the_end() {
    let play = play();
    let (stage, first) = play.answering();
    stage.text(first, "途中 ");
    stage.ask("q1", Some(first));
    waiting_approval(&play.place);
    assert_eq!(play.link(), Some(Linked::Answering));
    let done = play.stop(1);
    assert!(
        matches!(&done, Applied::First(items) if items.iter().any(|i| i.state.as_deref() == Some("interrupted")))
    );
    // 返事が来た時には、保存してあり、まだ動いていることが見える
    play.until_states("interrupted:stopped");
    assert_eq!(play.link(), Some(Linked::Stopping));
    assert_eq!(stage.did(), Did::Interrupted);
    assert_eq!(stage.did(), Did::Answered("q1".into(), false));
    assert_eq!(play.place.one("SELECT state FROM approvals"), "withdrawn");
    assert_eq!(play.place.one(EVENTS), "1agent:途中 1tool_call");

    // 同じ頼みは、一度だけ
    let Applied::First(items) = done else {
        panic!()
    };
    assert_eq!(play.stop(1), Applied::Again(items));
    // 次の入力で「停止した」は外れるが、終わるまで送らない
    say(&play.runner, A, "二");
    assert_eq!(play.place.one(HOLDS), "");
    stage.assert_quiet();
    assert_eq!(play.link(), Some(Linked::Stopping));
    stage.text(first, "遅れて届いた分");
    stage.broken(first, Break::Interrupted);
    let second = stage.sent("二");
    stage.completed(second);
    play.until_states("interrupted:stopped completed");
    assert!(play.place.one(EVENTS).contains("1agent:遅れて届いた分"));
    // 利用者が止めたことは、知らせない
    assert_eq!(play.place.one(TOLD), "0");
    play.finish();
}

/// 受領の前に止めても中断。遅れて来た受領と完了は、記録だけにする
#[test]
fn an_end_that_crosses_the_stop_changes_nothing() {
    let play = play();
    say(&play.runner, A, "一");
    let stage = play.stage();
    let first = stage.sent("一");
    play.stop(1);
    assert_eq!(stage.did(), Did::Interrupted);
    stage.began(first);
    stage.text(first, "終わり");
    stage.completed(first);
    play.until_link(Some(Linked::Idle));
    assert_eq!(play.place.states(A), "interrupted:stopped");
    assert!(play.place.one(EVENTS).ends_with("1agent:終わり 1completed"));
    say(&play.runner, A, "二");
    stage.completed(stage.sent("二"));
    play.until_states("interrupted:stopped completed");
    play.finish();
}

/// 止める前に、もう完了が届いていた。接続は「応答していない」と言うが、閉じない
#[test]
fn a_stop_after_the_end_does_not_close_the_link() {
    let play = play();
    play.puppet
        .next_interrupt(Wrote::NotWritten(Unwritten::NotAnswering));
    let (stage, first) = play.answering();
    play.stop(1);
    assert_eq!(stage.did(), Did::Interrupted);
    stage.completed(first);
    play.until_link(Some(Linked::Idle));
    stage.assert_quiet();
    play.finish();
}

/// 完了と行き違い、読まれなかった差し込みで続けて応答する。その終わりまで、次を送らない
#[test]
fn a_steer_that_goes_on_after_the_stop_is_waited_for() {
    let play = play();
    let (stage, first) = play.answering();
    assert!(matches!(play.steer(1, "追加"), Steered::Written(_)));
    let more = stage.steered("追加");
    play.stop(2);
    assert_eq!(stage.did(), Did::Interrupted);
    assert_eq!(play.place.one(STEERS), "with_turn steerunknown");
    say(&play.runner, A, "二");
    stage.unread(first, more);
    stage.assert_quiet();
    assert_eq!(play.link(), Some(Linked::Stopping));
    // 後から番号が届けば、読まれたと分かる
    stage.began(more);
    play.place.until(STEERS, "with_turn steerread with_turn");
    stage.broken(more, Break::Interrupted);
    stage.completed(stage.sent("二"));
    play.until_states("interrupted:stopped completed");
    play.finish();
}

/// 送った入力と、自分から始まった応答が重なっている。片方の終わりだけでは、次を送らない
#[test]
fn a_stop_with_two_answers_waits_for_both() {
    let play = play();
    let stage = play.idle();
    say(&play.runner, A, "二");
    let second = stage.sent("二");
    let own = Token(77);
    stage.tell(Signal::SelfBegan { token: own });
    stage.text(own, "裏");
    play.place
        .until("SELECT count(*) FROM events WHERE kind = 'self_began'", "1");
    play.stop(1);
    assert_eq!(stage.did(), Did::Interrupted);
    play.until_states("completed interrupted:stopped");
    say(&play.runner, A, "三");
    stage.broken(own, Break::Interrupted);
    stage.assert_quiet();
    assert_eq!(play.link(), Some(Linked::Stopping));
    // 送った入力は始まらないまま、接続が閉じる
    stage.tell(exited(Some(second), false));
    let stage = play.stage();
    let native_id = "n1".into();
    assert_eq!(stage.how, How::Resume { native_id });
    stage.completed(stage.sent("三"));
    play.until_states("completed interrupted:stopped completed");
    play.finish();
}

/// 停止している間に、裏の処理が終わって応答が始まったら、すぐ止める。記録に残し、一度だけ知らせる
#[test]
fn a_self_started_answer_is_stopped_while_the_talk_is_stopped() {
    let play = play();
    let stage = play.idle();
    play.stop(1);
    play.place.until(HOLDS, "stopped");
    for n in [70, 71] {
        let own = Token(n);
        stage.tell(Signal::SelfBegan { token: own });
        assert_eq!(stage.did(), Did::Interrupted);
        play.until_link(Some(Linked::Stopping));
        stage.broken(own, Break::Interrupted);
        play.until_link(Some(Linked::Idle));
    }
    play.until_states("completed interrupted:stopped interrupted:stopped");
    assert_eq!(play.place.one(NOTICES), "self_stopped,self_stopped");
    let turns = "SELECT group_concat(body ->> 'turn') FROM notifications";
    assert_eq!(play.place.one(turns), "2,3");
    let words = "裏の処理が終わりましたが、停止中なので、続けていません";
    let kept = format!("2self_stopped:{words} 3self_stopped:{words}");
    assert!(play.place.one(EVENTS).ends_with(&kept));
    assert_eq!(play.place.one(HOLDS), "stopped");
    // 次の入力で、また動く。その後の応答は止めない
    say(&play.runner, A, "二");
    stage.completed(stage.sent("二"));
    play.until_states("completed interrupted:stopped interrupted:stopped completed");
    let own = Token(72);
    stage.tell(Signal::SelfBegan { token: own });
    stage.assert_quiet();
    stage.completed(own);
    play.finish();
}

/// ほかの理由で止めている間は、自分から始まった応答を止めない
#[test]
fn a_self_started_answer_goes_on_under_another_hold() {
    let play = play();
    let stage = play.idle();
    let hold = |_: &mut acz_store::Fresh<'_, '_>| Op::Hold(Hold::ConfirmSend);
    let held = play.runner.save(|w| w.turn(A, hold, &With::default()));
    held.unwrap().unwrap();
    let own = Token(77);
    stage.tell(Signal::SelfBegan { token: own });
    play.until_states("completed sent");
    stage.assert_quiet();
    stage.completed(own);
    play.until_states("completed completed");
    play.finish();
}

/// 停止に応じなければ、CLIごと止める。書けないときは、待たない。最後の文章が失われ得ることを残す
#[test]
fn a_stop_that_is_not_obeyed_ends_the_process() {
    let closed = || Wrote::NotWritten(Unwritten::Closed("詰まった".into()));
    for refused in [None, Some(closed()), Some(Wrote::Unclear("途中".into()))] {
        let quick = refused.is_none();
        let play = play_with(|setup| {
            if quick {
                setup.waits.stop = Duration::from_millis(300);
            }
        });
        let (stage, _) = play.answering();
        refused
            .into_iter()
            .for_each(|w| play.puppet.next_interrupt(w));
        play.stop(1);
        assert_eq!(stage.did(), Did::Interrupted);
        assert_eq!(stage.did(), Did::Closed);
        play.until_link(None);
        let forced = "SELECT count(*) || turn FROM events
                      WHERE kind = 'stop_forced' AND text LIKE '%失われている%'";
        assert_eq!(play.place.one(forced), "11");
        assert_eq!(play.place.states(A), "interrupted:stopped");
        say(&play.runner, A, "二");
        let stage = play.stage();
        stage.completed(stage.sent("二"));
        play.until_states("interrupted:stopped completed");
        play.finish();
    }
}

/// 準備の途中で止めたら、その準備の文章は使わない。開き終えた接続は受け持ち、次に使う
#[test]
fn a_stop_during_the_preparation_drops_its_words() {
    let (go, wait) = channel::<()>();
    let (begun, preparing) = channel();
    let wait = Mutex::new(wait);
    let play = play_with(|setup| {
        setup.scene.prepare = Box::new(move |_, open| {
            begun.send(()).unwrap();
            let _ = wait.lock().unwrap().recv();
            Ok(open)
        });
    });
    say(&play.runner, A, "一");
    preparing.recv_timeout(LIMIT).unwrap();
    play.stop(1);
    assert_eq!(play.place.one("SELECT count(prep_id) FROM turns"), "0");
    // 止めている間に戻っても、何も始めない
    go.send(()).unwrap();
    assert!(
        play.stages
            .recv_timeout(Duration::from_millis(600))
            .is_err()
    );
    assert_eq!(play.place.states(A), "waiting");
    say(&play.runner, A, "二");
    drop(go);
    let stage = play.stage();
    stage.completed(stage.sent("一\n\n二"));
    play.until_states("completed");
    play.finish();
}

/// 止めた後に準備が失敗しても、「起動できない」とは知らせない
#[test]
fn a_preparation_that_fails_after_the_stop_is_not_told() {
    // 混んでいても、止めたことの保存が、上限より先に済む長さ
    const LIMIT: Duration = Duration::from_secs(3);
    for late in [false, true] {
        let (go, wait) = channel::<()>();
        let wait = Mutex::new(wait);
        let play = play_with(|setup| {
            if late {
                setup.waits.prepare = LIMIT;
            }
            setup.scene.prepare = Box::new(move |_, open| {
                let _ = wait.lock().unwrap().recv();
                match late {
                    true => Ok(open),
                    false => Err(acz_runner::PrepareError::CannotStart("壊れている".into())),
                }
            });
        });
        say(&play.runner, A, "一");
        play.place.until("SELECT count(prep_id) FROM turns", "1");
        play.stop(1);
        if late {
            std::thread::sleep(LIMIT + Duration::from_millis(300));
        }
        drop(go);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(play.place.one(TOLD), "0", "{}", play.place.picture());
        assert_eq!(play.place.one(HOLDS), "stopped");
        play.finish();
    }
}

/// CLIを開いている途中で止めた。開けなくても、知らせない
#[test]
fn an_opening_that_fails_after_the_stop_is_not_told() {
    let play = play();
    let gate = play.puppet.hold_opening();
    play.puppet.next_open_fails("版が違う");
    say(&play.runner, A, "一");
    gate.wait_opening();
    play.stop(1);
    gate.open();
    play.until_link(None);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(play.place.one(TOLD), "0");
    play.finish();
}

/// 前の準備が戻らないまま、止める理由を外しても、わけのない待ちにしない
#[test]
fn a_preparation_that_never_returns_is_told_again() {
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
    let (hold, by) = (Hold::CannotStart, ReleasedBy::User);
    let release = |_: &mut acz_store::Fresh<'_, '_>| Op::Release { hold, by };
    let done = play.runner.save(|w| w.turn(A, release, &With::default()));
    done.unwrap().unwrap();
    play.place.until(TOLD, "2");
    play.place.until(HOLDS, "cannot_start");
    let last = "SELECT body ->> 'why' FROM notifications ORDER BY id DESC LIMIT 1";
    assert_eq!(play.place.one(last), "前の準備が、まだ終わっていません");
    drop(go);
    play.finish();
}

/// 探す係の合図が重なっても、止めて知らせるのは一度だけ。持ち主が忙しい間に、同じ合図がたまることがある
#[test]
fn a_preparation_that_never_returns_is_told_once_each_time() {
    let (go, wait) = channel::<()>();
    let wait = Mutex::new(wait);
    let (reached, stopped) = channel::<()>();
    let (free, freed) = channel::<()>();
    let freed = Mutex::new(freed);
    let place = Place::new();
    let look = Place::at(place.dir.path());
    let play = play_in(place, |setup| {
        setup.waits.prepare = Duration::from_millis(200);
        setup.scene.prepare = Box::new(move |_, open| {
            let _ = wait.lock().unwrap().recv();
            Ok(open)
        });
        // 止めたと保存した直後に、持ち主を待たせる
        setup.on_news = Box::new(move |_| {
            if std::thread::current().name() == Some("acz-talk") && !look.one(HOLDS).is_empty() {
                let _ = reached.send(());
                let _ = freed.lock().unwrap().recv();
            }
        });
    });
    say(&play.runner, A, "一");
    stopped.recv_timeout(LIMIT).unwrap();
    let (hold, by) = (Hold::CannotStart, ReleasedBy::User);
    let release = |_: &mut acz_store::Fresh<'_, '_>| Op::Release { hold, by };
    let done = play.runner.save(|w| w.turn(A, release, &With::default()));
    done.unwrap().unwrap();
    for _ in 0..10 {
        play.runner.save(|_| ()).unwrap();
        std::thread::sleep(Duration::from_millis(30));
    }
    drop(free);
    play.place.until(HOLDS, "cannot_start");
    // 答えが返れば、その前にたまっていた合図は、すべて済んでいる
    let request = Request {
        id: Ulid::from_number(1 << 100),
        name: "x".into(),
        caller: "wmh:actor/1".into(),
        input: json!({}),
    };
    let _ = play.runner.close_link(A, request).unwrap();
    assert_eq!(play.place.one(TOLD), "2", "{}", play.place.picture());
    drop(go);
    play.finish();
}

/// 閉じている途中で止めた。保存だけ行う
#[test]
fn a_stop_while_closing_only_saves() {
    let play = play();
    play.puppet.hang();
    play.puppet.next_write(Wrote::Unclear("遅い".into()));
    say(&play.runner, A, "一");
    let stage = play.stage();
    stage.sent("一");
    assert_eq!(stage.did(), Did::Closed);
    play.stop(1);
    assert_eq!(play.place.states(A), "interrupted:stopped");
    assert_eq!(play.link(), Some(Linked::Closing));
    stage.assert_quiet();
    stage.tell(exited(None, false));
    play.until_link(None);
    play.finish();
}

/// 接続が自分で止めるより先に、CLIごと止める設定では始めない
#[test]
fn a_stop_shorter_than_the_link_is_refused() {
    let place = Place::new();
    let (puppet, _stages) = puppet();
    let scene = Plain::new(open_as("puppet", &place, vec![]));
    let parts = Parts {
        connectors: [("puppet".to_string(), Arc::new(puppet) as _)].into(),
        scene: Arc::new(scene),
        gate: Arc::new(acz_runner::AskAlways),
        news: Box::new(|_| {}),
        waits: acz_runner::Waits {
            stop: Duration::ZERO,
            ..QUICK
        },
    };
    let started = Runner::start(place.writer(), parts);
    assert!(matches!(started, Err(StartError::StopTooShort { .. })));
}

// ── 差し込み ──

/// 書く前に保存し、読まれたら、そのTurnのものになる
#[test]
fn a_steer_joins_the_answer() {
    let play = play();
    let (stage, first) = play.answering();
    let done = play.steer(1, "追加");
    let Steered::Written(items) = done else {
        panic!("{done:?}")
    };
    let more = stage.steered("追加");
    assert_eq!(play.place.one(STEERS), "with_turn steersaving");
    let token = more;
    let answer = SteerAnswer::Accepted;
    stage.tell(Signal::Steer { token, answer });
    stage.began(more);
    play.place.until(STEERS, "with_turn steerread");
    // 送り直しでは、もう一度書かない
    assert_eq!(play.steer(1, "追加"), Steered::Again(items));
    stage.assert_quiet();
    stage.completed_with(vec![first, more], None);
    play.until_states("completed");
    play.finish();
}

/// 読まれないまま終わったら、続きの応答を、新しいTurnにする。まとめた一部だけが読まれても同じ
#[test]
fn acz_2_unread_steers_go_on_in_a_new_turn() {
    let play = play();
    let (stage, first) = play.answering();
    play.steer(1, "甲");
    play.steer(2, "乙");
    let (a, b) = (stage.steered("甲"), stage.steered("乙"));
    say(&play.runner, A, "二");
    stage.tell(Signal::Completed {
        read: vec![first],
        unread: vec![a, b],
        point: None,
        doubt: None,
    });
    play.until_states("completed waiting sent");
    stage.assert_quiet();
    assert_eq!(play.link(), Some(Linked::Answering));
    stage.began(a);
    stage.text(a, "甲の返事");
    stage.unread(a, b);
    play.until_states("completed waiting completed sent");
    stage.completed(b);
    stage.completed(stage.sent("二"));
    play.until_states("completed completed completed completed");
    assert!(play.place.one(EVENTS).contains("3agent:甲の返事"));
    play.finish();
}

/// 断られたら待ちに移し、分からなければ不明にする。どちらも、もう一度は書かない
#[test]
fn a_refused_steer_waits_and_an_unanswered_one_is_unknown() {
    let play = play();
    let (stage, first) = play.answering();
    play.steer(1, "甲");
    play.steer(2, "乙");
    let (a, b) = (stage.steered("甲"), stage.steered("乙"));
    let answer = SteerAnswer::Refused(SteerRefusal::Compacting);
    stage.tell(Signal::Steer { token: a, answer });
    play.until_states("sent waiting");
    let answer = SteerAnswer::NoAnswer;
    stage.tell(Signal::Steer { token: b, answer });
    play.place.until(STEERS, "with_turn with_turn steerunknown");
    stage.assert_quiet();
    stage.completed(first);
    stage.completed(stage.sent("甲"));
    play.until_states("completed completed");
    assert_eq!(play.place.one(STEERS), "with_turn with_turn steerunknown");
    play.finish();
}

/// 差し込めなければ、書かずに待ちに入れ、わけを返す
#[test]
fn a_steer_that_cannot_go_in_waits_for_the_next_turn() {
    let play = play();
    // 接続がない
    assert_eq!(why(&play.steer(1, "一")), NotSteered::NotAnswering);
    let stage = play.stage();
    let first = stage.sent("一");
    // 受領の前
    assert_eq!(why(&play.steer(2, "甲")), NotSteered::NotAnswering);
    stage.began(first);
    play.place
        .until("SELECT count(received_at) FROM turns", "1");
    for (no, want) in [
        (NoSteer::Unsupported, NotSteered::Unsupported),
        (NoSteer::Compacting, NotSteered::Compacting),
    ] {
        play.puppet.no_steer(Some(no));
        assert_eq!(why(&play.steer(3 + no as u128, "乙")), want);
    }
    play.puppet.no_steer(None);
    // 止めている理由がある
    let hold = |_: &mut acz_store::Fresh<'_, '_>| Op::Hold(Hold::ConfirmSend);
    let held = play.runner.save(|w| w.turn(A, hold, &With::default()));
    held.unwrap().unwrap();
    assert_eq!(why(&play.steer(6, "丙")), NotSteered::Held);
    let (hold, by) = (Hold::ConfirmSend, ReleasedBy::User);
    let release = |_: &mut acz_store::Fresh<'_, '_>| Op::Release { hold, by };
    let done = play.runner.save(|w| w.turn(A, release, &With::default()));
    done.unwrap().unwrap();
    // 接続が、もう応答していないと言う。完了は、この後に届く
    play.puppet
        .next_write(Wrote::NotWritten(Unwritten::NotAnswering));
    assert_eq!(why(&play.steer(7, "丁")), NotSteered::NotWritten);
    stage.steered("丁");
    stage.completed(first);
    // 同じ頼みは、待ちに入れたときも一度だけ
    assert!(matches!(play.steer(2, "甲"), Steered::Again(_)));
    stage.completed(stage.sent("甲\n\n乙\n\n乙\n\n丙\n\n丁"));
    play.until_states("completed completed");
    play.finish();
}

/// 停止の後の差し込みは、次の入力として待つ
#[test]
fn a_steer_after_the_stop_is_the_next_input() {
    let play = play();
    let (stage, first) = play.answering();
    play.stop(1);
    assert_eq!(stage.did(), Did::Interrupted);
    assert_eq!(why(&play.steer(2, "二")), NotSteered::NotAnswering);
    assert_eq!(play.place.one(HOLDS), "");
    stage.assert_quiet();
    stage.broken(first, Break::Interrupted);
    stage.completed(stage.sent("二"));
    play.until_states("interrupted:stopped completed");
    play.finish();
}

/// 差し込みを書けたか分からなければ、閉じて、残った合図を読んでから決める
#[test]
fn acz_2_an_unclear_steer_is_never_sent_again() {
    for read in [false, true] {
        let play = play();
        play.puppet.hang();
        let (stage, _) = play.answering();
        play.puppet.next_write(Wrote::Unclear("途中".into()));
        assert!(matches!(play.steer(1, "追加"), Steered::Unsure(_)));
        let more = stage.steered("追加");
        assert_eq!(stage.did(), Did::Closed);
        if read {
            stage.began(more);
        }
        stage.tell(exited(None, false));
        play.until_states("interrupted:process_exit");
        let want = if read { "read" } else { "unknown" };
        assert_eq!(play.place.one(STEERS), format!("with_turn steer{want}"));
        assert!(
            play.stages
                .recv_timeout(Duration::from_millis(300))
                .is_err()
        );
        play.finish();
    }
}

/// 誤った頼みは、頼んだ側にだけ返す。応答中の会話も、ほかの会話も止めない
#[test]
fn a_wrong_order_hurts_nobody_else() {
    let play = play();
    let (stage, first) = play.answering();
    play.steer(1, "追加");
    stage.steered("追加");
    let other = steer(&play.runner, A, 1, "違う内容").unwrap();
    let mismatch = matches!(other, Err(TurnError::Store(StoreError::OpMismatch)));
    assert!(mismatch, "{other:?}");
    // ない会話
    let missing = play
        .runner
        .stop(ThreadId(999), Stopper::User, request(2, "stop"));
    assert!(matches!(missing.unwrap(), Err(TurnError::Refused(..))));
    assert!(matches!(
        steer(&play.runner, ThreadId(999), 3, "x").unwrap(),
        Err(TurnError::Refused(..))
    ));
    stage.completed(first);
    play.until_states("completed");
    assert_eq!(play.runner.failure(), None);
    play.finish();
}

/// 読まれた差し込みの番号で中断が届いても、知らせ、許可を接続にも断る
#[test]
fn a_break_named_by_a_steer_ends_the_turn_properly() {
    let play = play();
    let (stage, _) = play.answering();
    play.steer(1, "追加");
    let more = stage.steered("追加");
    stage.began(more);
    play.place.until(STEERS, "with_turn steerread");
    stage.ask("q1", None);
    waiting_approval(&play.place);
    stage.broken(more, Break::Failed { message: None });
    assert_eq!(stage.did(), Did::Answered("q1".into(), false));
    play.until_states("interrupted:failed");
    assert_eq!(play.place.one(NOTICES), "turn_ended");
    play.until_link(Some(Linked::Idle));
    play.finish();
}

/// 読まれたとも、読まれていないとも言われた差し込みは、読まれたとする。会話は止まらない
#[test]
fn a_steer_named_twice_was_read() {
    let play = play();
    let (stage, first) = play.answering();
    play.steer(1, "追加");
    let more = stage.steered("追加");
    stage.tell(Signal::Completed {
        read: vec![first, more],
        unread: vec![more],
        point: None,
        doubt: None,
    });
    play.until_states("completed");
    assert_eq!(play.place.one(STEERS), "with_turn steerread");
    play.until_link(Some(Linked::Idle));
    play.finish();
}

// ── 片付けた会話 ──

/// 保管したら、裏の許可に拒否を返し、開いたままの接続を閉じる。見張りの片付けには数えない
#[test]
fn an_archived_talk_lets_go_of_its_process() {
    let play = play();
    let (stage, first) = play.answering();
    stage.ask("q1", Some(first));
    let id = waiting_approval(&play.place);
    stage.completed(first);
    play.until_states("completed");
    play.puppet.hang();
    play.archive();
    // 見張りより先に答えても、接続に断る
    let answered = play.runner.answer(A, id, true, None);
    assert_eq!(answered, Ok(Answered::NotWaiting));
    let (mut denied, mut closed) = (0, 0);
    for _ in 0..2 {
        match stage.did() {
            Did::Answered(id, false) if id == "q1" => denied += 1,
            Did::Closed => closed += 1,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!((denied, closed), (1, 1));
    // 後から届く問い合わせも、保存せずに断る
    stage.ask("q2", None);
    assert_eq!(stage.did(), Did::Answered("q2".into(), false));
    assert_eq!(play.place.one("SELECT count(*) FROM approvals"), "1");
    stage.tell(exited(None, false));
    play.until_link(None);
    assert_eq!(play.place.one("SELECT count(pid) FROM sessions"), "0");
    play.finish();
}

/// 答えを待たずに、見張りが見つけて断る
#[test]
fn a_question_withdrawn_elsewhere_is_refused_by_the_watch() {
    let play = play();
    let (stage, first) = play.answering();
    stage.ask("q1", Some(first));
    let id = waiting_approval(&play.place);
    let withdrawn = play.runner.save(|w| w.withdraw_approval(id));
    assert!(withdrawn.unwrap().unwrap());
    assert_eq!(stage.did(), Did::Answered("q1".into(), false));
    stage.completed(first);
    play.until_states("completed");
    play.finish();
}

/// 消した会話には、後から届いた出力も許可も残らない。接続の終わりも、異常にはならない
#[test]
fn an_erased_talk_stays_empty() {
    let play = play();
    play.puppet.hang();
    let stage = play.idle();
    play.erase();
    stage.text(Token(9), "遅れて届いた秘密 ");
    let output = json!("遅れて届いた結果");
    let result = acz_provider_traits::link::Item::ToolResult {
        call_id: "c".into(),
        output,
        failed: None,
        permission: acz_provider_traits::link::Permission::Allowed,
    };
    stage.output(Token(9), true, result);
    stage.ask("q1", None);
    let mut did = vec![stage.did(), stage.did()];
    did.sort_by_key(|d| *d == Did::Closed);
    assert_eq!(did, [Did::Answered("q1".into(), false), Did::Closed]);
    stage.named("別の番号");
    stage.tell(Signal::AskGone {
        id: AskId("q1".into()),
        why: "x".into(),
    });
    stage.tell(exited(None, false));
    play.until_link(None);
    for table in ["events", "approvals", "notifications", "thread_holds"] {
        let count = format!("SELECT count(*) FROM {table}");
        assert_eq!(play.place.one(&count), "0", "{}", play.place.picture());
    }
    play.finish();
}
