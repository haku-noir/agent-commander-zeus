//! 本物の接続と、偽のCLIで、3つのプロバイダとも同じように進むことを確かめる。

mod common;

use std::time::Duration;

use acz_fake_provider::harness::{Records, Script};
use acz_provider_traits::TurnInput;
use acz_rules::{Op, ResolveTarget, Source, Stopper, TurnNo};
use acz_runner::{Answered, Kept, Linked, NotSteered, Request, Runner, Steered};
use acz_store::{Applied, Content, Handed, Ulid, With};
use serde_json::{Value, json};

use common::cli::Kind::*;
use common::cli::{ALL, Kind, text};
use common::*;

fn start(kind: Kind, place: &Place, script: &Script) -> (Runner, Records) {
    let (env, records) = script.write(place.dir.path());
    let scene = Plain::new(open_as(kind.name(), place, env));
    let setup = Setup::new(kind.name(), kind.connector(), scene);
    (setup.start(place).0, records)
}

#[track_caller]
fn finish(place: &Place, runner: Runner) {
    place.assert_nothing_is_stuck();
    assert_eq!(runner.failure(), None);
    runner.close();
}

/// 3つを同時に進める。
fn each(test: impl Fn(Kind) + Sync) {
    std::thread::scope(|all| {
        for kind in ALL {
            let test = &test;
            all.spawn(move || test(kind));
        }
    });
}

/// 応答中に届いた入力は、終わってから、まとめて一度だけ届く。同じプロセスを使い続ける
#[test]
fn acz_1_4_a_talk_goes_on_with_each_provider() {
    each(|kind| {
        let place = Place::new();
        let script = kind
            .begin(Script::new())
            .with(text("一つ目の返事"))
            .with(json!({ "do": "usage", "input_tokens": 5, "output_tokens": 2 }))
            .with(json!({ "do": "wait", "file": "go" }))
            .then("complete");
        let script = kind
            .begin(script)
            .with(text("二つ目の返事"))
            .then("complete");
        let (runner, records) = start(kind, &place, &script);
        say(&runner, A, "一番");
        place.until(&states(A), "sent");
        place.until("SELECT count(received_at) FROM turns", "1");
        for more in ["二番", "三番"] {
            say(&runner, A, more);
        }
        std::fs::write(place.dir.path().join("go"), "").unwrap();
        place.until(&states(A), "completed completed");
        let said = "SELECT group_concat(turn || text, ' ') FROM events WHERE kind = 'agent'";
        assert_eq!(place.one(said), "1一つ目の返事 2二つ目の返事", "{kind:?}");
        let used = "SELECT count(*) > 0 AND min(provider) = max(provider) FROM usage_records";
        assert_eq!(place.one(used), "1", "{kind:?}");
        let session = "SELECT count(*) || provider || (provider_session_id NOTNULL) FROM sessions";
        assert_eq!(place.one(session), format!("1{}1", kind.name()));
        // 届いた回数
        let stdin: String = records.of("stdin").iter().map(Value::to_string).collect();
        for word in ["一番", "二番", "三番"] {
            assert_eq!(stdin.matches(word).count(), 1, "{kind:?} {word}");
        }
        finish(&place, runner);
    });
}

/// 許可の答えが、道具を動かすか、止める
#[test]
fn acz_50_answers_reach_each_provider() {
    each(|kind| {
        let place = Place::new();
        let ask = json!({ "do": "ask", "command": "ls" });
        let run = json!({ "do": "run", "argv": ["git", "--version"] });
        let script = kind
            .begin(Script::new())
            .with(ask.clone())
            .with(run.clone())
            .with(ask)
            .with(run)
            .with(text("終わり"))
            .then("complete");
        let (runner, records) = start(kind, &place, &script);
        say(&runner, A, "一番");
        for allow in [true, false] {
            let id = waiting_approval(&place);
            // 尋ねている時には、その呼び出しが会話にある
            let calls = "SELECT count(*) FROM events WHERE kind = 'tool_call'";
            let asked = "SELECT count(*) FROM approvals";
            assert_eq!(place.one(calls), place.one(asked), "{kind:?}");
            let answered = runner.answer(A, id, allow, None);
            assert_eq!(answered, Ok(Answered::Saved(Handed::Yes)));
        }
        place.until(&states(A), "completed");
        let permissions = "SELECT group_concat(data ->> 'permission') FROM events
                           WHERE kind = 'tool_result'";
        assert_eq!(place.one(permissions), "allowed,denied", "{kind:?}");
        assert_eq!(records.of("command").len(), 1, "{kind:?}");
        finish(&place, runner);
    });
}

/// CLIが落ちたら、応答は中断になり、次は同じ会話の続きから始まる
#[test]
fn a_crashed_cli_is_opened_again_with_each_provider() {
    each(|kind| {
        let place = Place::new();
        let script = kind
            .begin(Script::new().with(json!({ "do": "launch", "n": 1 })))
            .with(text("途中"))
            .with(json!({ "do": "exit", "code": 3 }));
        let script = script.with(json!({ "do": "launch", "n": 2 }));
        let script = kind.begin(script).with(text("続き")).then("complete");
        let (runner, _) = start(kind, &place, &script);
        say(&runner, A, "一番");
        place.until(&states(A), "interrupted:process_exit");
        assert!(place.one("SELECT end_note FROM turns").contains('3'));
        say(&runner, A, "二番");
        place.until(&states(A), "interrupted:process_exit completed");
        assert_eq!(place.one("SELECT count(*) FROM sessions"), "1", "{kind:?}");
        finish(&place, runner);
    });
}

/// 入力を受け取ったと見せてから、受領の前にCLIが終わったら、不明。送り直すと決めたときだけ、もう一度届く
#[test]
fn acz_2_8_a_cli_that_ends_before_the_receipt_is_unknown_with_each_provider() {
    for resend in [false, true] {
        each(|kind| {
            let place = Place::new();
            let script = Script::new()
                .with(json!({ "do": "launch", "n": 1 }))
                .then("await_input");
            let script = script
                .with(json!({ "do": "stderr", "text": "架空の誤り" }))
                .with(json!({ "do": "exit", "code": 3 }))
                .with(json!({ "do": "launch", "n": 2 }));
            let script = kind.begin(script).then("complete");
            let (runner, records) = start(kind, &place, &kind.begin(script).then("complete"));
            say(&runner, A, "一番");
            let arrivals = || {
                let stdin: String = records.of("stdin").iter().map(Value::to_string).collect();
                stdin.matches("一番").count()
            };
            if kind == Agy {
                // 受け取ったことを知らせず、何も出さずに終わったと分かるので、一度だけ待ちに戻る（T8）
                place.until(&states(A), "completed");
                assert_eq!(arrivals(), 2);
                return finish(&place, runner);
            }
            place.until(&states(A), "unknown");
            let why = "SELECT text FROM events WHERE kind = 'exit_unclear'";
            assert!(place.one(why).contains("架空の誤り"), "{kind:?}");
            let target = ResolveTarget::Turn(TurnNo(1));
            let op = Op::Resolve { target, resend };
            let done = runner.save(|w| w.turn(A, |_| op, &With::default()));
            done.unwrap().unwrap();
            say(&runner, A, "二番");
            let decided = "SELECT count(*) FROM turns WHERE state <> 'completed'";
            place.until(decided, "1");
            assert_eq!(arrivals(), 1 + usize::from(resend), "{kind:?}");
            finish(&place, runner);
        });
    }
}

/// 受領の前でも、CLIが失敗を答えてから終わった（ログインしていない、など）なら、利用者に尋ねずに次へ進む
#[test]
fn a_cli_that_tells_its_failure_is_not_unknown_with_each_provider() {
    each(|kind| {
        let place = Place::new();
        let script = Script::new()
            .with(json!({ "do": "launch", "n": 1 }))
            .then("await_input")
            .with(json!({ "do": "complete", "status": "failed", "inputs": [1] }))
            .with(json!({ "do": "exit", "code": 1 }))
            .with(json!({ "do": "launch", "n": 2 }));
        let (runner, _) = start(kind, &place, &kind.begin(script).then("complete"));
        say(&runner, A, "一番");
        place.until(&states(A), "interrupted:failed");
        say(&runner, A, "二番");
        place.until(&states(A), "interrupted:failed completed");
        finish(&place, runner);
    });
}

/// 上限で終われば、解除の時刻まで止まる
#[test]
fn a_limit_is_kept_with_each_provider() {
    each(|kind| {
        let place = Place::new();
        let limit = json!({ "do": "limit", "resets_at": 4_000_000_000_i64 });
        let script = kind.begin(Script::new()).with(limit);
        let (runner, _) = start(kind, &place, &script);
        say(&runner, A, "一番");
        place.until(&states(A), "interrupted:usage_limit");
        let hold = "SELECT reason || until FROM thread_holds";
        place.until(hold, "usage_limit2096-10-02T07:07:10.000Z");
        finish(&place, runner);
    });
}

/// 裏の処理の後に、Claudeが自分から始めた応答の中でも、許可に答える
#[test]
fn a_self_started_answer_of_claude_is_answered() {
    let place = Place::new();
    let script = Claude
        .begin(Script::new())
        .then("complete")
        .with(json!({ "do": "wait", "file": "go" }))
        .then("self_start")
        .with(json!({ "do": "ask", "command": "ls" }))
        .with(text("裏の結果"))
        .then("complete");
    let script = Claude.begin(script).then("complete");
    let (runner, _) = start(Claude, &place, &script);
    say(&runner, A, "一番");
    place.until(&states(A), "completed");
    std::fs::write(place.dir.path().join("go"), "").unwrap();
    let id = waiting_approval(&place);
    assert_eq!(place.states(A), "completed sent");
    say(&runner, A, "二番");
    runner.answer(A, id, true, None).unwrap();
    place.until(&states(A), "completed completed completed");
    let said = "SELECT group_concat(turn || text) FROM events WHERE kind = 'agent'";
    assert_eq!(place.one(said), "2裏の結果");
    finish(&place, runner);
}

/// 応答の途中で実行係を止め、始め直す。残ったプロセスはなく、待ちだけが送られる
#[test]
fn acz_7_10_each_provider_is_left_and_taken_up_again() {
    each(|kind| {
        let place = Place::new();
        let script = kind
            .begin(Script::new().with(json!({ "do": "launch", "n": 1 })))
            .with(text("途中"))
            .then("hold");
        let script = script.with(json!({ "do": "launch", "n": 2 }));
        let script = kind.begin(script).then("complete");
        let (runner, records) = start(kind, &place, &script);
        say(&runner, A, "一番");
        records.wait_do("hold");
        place.until("SELECT count(received_at) FROM turns", "1");
        say(&runner, A, "二番");
        runner.close();
        let pid = records.of("start").last().unwrap()["pid"].as_u64().unwrap();
        let end = std::time::Instant::now() + LIMIT;
        while acz_os_platform::is_process_alive(pid as u32) {
            assert!(std::time::Instant::now() < end, "{kind:?} が残っている");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(place.states(A), "sent waiting");

        let (runner, _) = start(kind, &place, &script);
        place.until(&states(A), "interrupted:server_crash completed");
        assert_eq!(place.one("SELECT count(*) FROM sessions"), "1", "{kind:?}");
        finish(&place, runner);
    });
}

fn request(n: u128) -> Request {
    Request {
        id: Ulid::from_number(1 << 100 | n),
        name: "x".into(),
        caller: "wmh:actor/1".into(),
        input: json!({ "n": n.to_string() }),
    }
}

/// 許可を待つ間に止める。道具は動かず、同じプロセスのまま、次の入力が一度だけ届く
#[test]
fn a_stop_reaches_each_provider() {
    each(|kind| {
        let place = Place::new();
        let script = kind
            .begin(Script::new())
            .with(json!({ "do": "ask", "command": "ls" }))
            .with(json!({ "do": "run", "argv": ["git", "--version"] }))
            .then("complete");
        let script = kind.begin(script).with(text("次の返事")).then("complete");
        let (runner, records) = start(kind, &place, &script);
        say(&runner, A, "一番");
        waiting_approval(&place);
        let stopped = runner.stop(A, Stopper::User, request(1));
        assert!(matches!(stopped, Ok(Ok(Applied::First(_)))), "{kind:?}");
        say(&runner, A, "二番");
        place.until(&states(A), "interrupted:stopped completed");
        assert_eq!(place.one("SELECT state FROM approvals"), "withdrawn");
        assert_eq!(records.of("command").len(), 0, "{kind:?}");
        assert_eq!(records.of("start").len(), launches(kind), "{kind:?}");
        let stdin: String = records.of("stdin").iter().map(Value::to_string).collect();
        assert_eq!(stdin.matches("二番").count(), 1, "{kind:?}");
        let forced = "SELECT count(*) FROM events WHERE kind = 'stop_forced'";
        assert_eq!(place.one(forced), "0", "{kind:?}");
        finish(&place, runner);
    });
}

/// 一度開くときの、起動の回数。Codexは、設定を調べるために先に一度起動する
fn launches(kind: Kind) -> usize {
    match kind {
        Codex => 2,
        Claude | Agy => 1,
    }
}

/// 中断に応じないCLIは、プロセスごと止め、次は同じ会話の続きから開く
#[test]
fn a_provider_that_ignores_the_stop_is_ended() {
    each(|kind| {
        let place = Place::new();
        let script = Script::new()
            .with(json!({ "do": "options", "ignore_interrupt": true }))
            .with(json!({ "do": "launch", "n": 1 }));
        let script = kind.begin(script).with(text("途中")).then("hold");
        let script = script.with(json!({ "do": "launch", "n": 2 }));
        let script = kind.begin(script).then("complete");
        let (runner, records) = start(kind, &place, &script);
        say(&runner, A, "一番");
        records.wait_do("hold");
        place.until("SELECT count(received_at) FROM turns", "1");
        runner.stop(A, Stopper::User, request(1)).unwrap().unwrap();
        assert_eq!(runner.links()[&A].now, Linked::Stopping, "{kind:?}");
        say(&runner, A, "二番");
        place.until(&states(A), "interrupted:stopped completed");
        let forced = "SELECT count(*) FROM events WHERE kind = 'stop_forced' AND turn = 1";
        assert_eq!(place.one(forced), "1", "{kind:?}");
        assert_eq!(place.one("SELECT count(*) FROM sessions"), "1", "{kind:?}");
        finish(&place, runner);
    });
}

/// 差し込みは、対応していれば今の応答で読まれ、いなければ次のTurnで、一度だけ届く
#[test]
fn acz_2_a_steer_reaches_each_provider_once() {
    each(|kind| {
        let place = Place::new();
        let script = kind.begin(Script::new()).with(text("途中"));
        let script = match kind {
            // 読むのは `ack`
            Claude | Codex => script.then("await_input").then("ack"),
            Agy => script.with(json!({ "do": "wait", "file": "go" })),
        };
        let script = kind.begin(script.then("complete")).then("complete");
        let (runner, records) = start(kind, &place, &script);
        say(&runner, A, "一番");
        place.until("SELECT count(received_at) FROM turns", "1");
        let content = Content {
            body: Some("追加".into()),
            ..Content::default()
        };
        let input = TurnInput::text("追加");
        let steered = runner.steer(A, Source::User, content, input, request(1));
        let steered = steered.unwrap().unwrap();
        match kind {
            Claude | Codex => {
                assert!(matches!(steered, Steered::Written(_)), "{kind:?}");
                place.until(&states(A), "completed");
                let read = "SELECT group_concat(steer_state) FROM turn_inputs";
                assert_eq!(place.one(read), "read", "{kind:?}");
            }
            Agy => {
                let why = NotSteered::Unsupported;
                assert!(matches!(steered, Steered::Waiting { why: w, .. } if w == why));
                std::fs::write(place.dir.path().join("go"), "").unwrap();
                place.until(&states(A), "completed completed");
            }
        }
        let stdin: String = records.of("stdin").iter().map(Value::to_string).collect();
        assert_eq!(stdin.matches("追加").count(), 1, "{kind:?}");
        finish(&place, runner);
    });
}

/// 読まれないまま終わった差し込み。Claudeは続けて応答し、新しいTurnになる。Codexでは不明として残る
#[test]
fn acz_2_an_unread_steer_is_not_sent_again() {
    std::thread::scope(|all| {
        for kind in [Claude, Codex] {
            all.spawn(move || {
                let place = Place::new();
                let script = kind
                    .begin(Script::new())
                    .then("await_input")
                    .then("complete");
                let script = match kind {
                    Claude => script.then("ack").with(text("続き")).then("complete"),
                    Codex | Agy => script,
                };
                let (runner, records) = start(kind, &place, &script);
                say(&runner, A, "一番");
                place.until("SELECT count(received_at) FROM turns", "1");
                let content = Content {
                    body: Some("追加".into()),
                    ..Content::default()
                };
                let input = TurnInput::text("追加");
                let steered = runner.steer(A, Source::User, content, input, request(1));
                assert!(matches!(steered, Ok(Ok(Steered::Written(_)))), "{kind:?}");
                let (turns, steers) = match kind {
                    Claude => ("completed completed", ""),
                    Codex | Agy => ("completed", "unknown"),
                };
                place.until(&states(A), turns);
                let left = "SELECT group_concat(steer_state) FROM turn_inputs";
                place.until(left, steers);
                let stdin: String = records.of("stdin").iter().map(Value::to_string).collect();
                assert_eq!(stdin.matches("追加").count(), 1, "{kind:?}");
                finish(&place, runner);
            });
        }
    });
}

/// 計画した停止の上限を過ぎたら、応答をやめさせて閉じ、起動した後に「再開」を一度だけ送る
#[test]
fn a_planned_stop_is_taken_up_with_each_provider() {
    each(|kind| {
        let place = Place::new();
        let script = kind
            .begin(Script::new().with(json!({ "do": "launch", "n": 1 })))
            .with(text("途中"))
            .then("hold");
        let script = script.with(json!({ "do": "launch", "n": 2 }));
        let script = kind.begin(script).then("complete");
        let (runner, records) = start(kind, &place, &script);
        say(&runner, A, "一番");
        records.wait_do("hold");
        place.until("SELECT count(received_at) FROM turns", "1");
        assert_eq!(runner.wind_down(Duration::ZERO), 0, "{kind:?}");
        assert_eq!(place.states(A), "interrupted:planned_stop", "{kind:?}");
        let pid = records.of("start").last().unwrap()["pid"].as_u64().unwrap();
        assert!(!acz_os_platform::is_process_alive(pid as u32), "{kind:?}");
        runner.close();

        let (runner, _) = start(kind, &place, &script);
        place.until(&states(A), "interrupted:planned_stop completed");
        assert_eq!(place.one("SELECT count(*) FROM sessions"), "1", "{kind:?}");
        let stdin: String = records.of("stdin").iter().map(Value::to_string).collect();
        assert_eq!(stdin.matches("[resume]").count(), 1, "{kind:?}");
        finish(&place, runner);
    });
}

/// 裏の処理か予約が残るClaudeは閉じず、なくなってから閉じる。何も残っていなければ、どれも閉じる
#[test]
fn an_unused_process_is_closed_only_when_nothing_is_inside() {
    each(|kind| {
        let place = Place::new();
        let script = kind.begin(Script::new());
        let wait = |file: &str| json!({ "do": "wait", "file": file });
        let script = match kind {
            Claude => script
                .with(json!({ "do": "background", "running": 1 }))
                .then("book")
                .then("complete")
                .with(wait("task-done"))
                .with(json!({ "do": "background", "running": 0 }))
                .with(wait("cancel"))
                .then("self_start")
                .with(json!({ "do": "book", "cancel": true }))
                .then("complete"),
            Codex | Agy => script.then("complete"),
        };
        let (env, _) = script.write(place.dir.path());
        let scene = Plain::new(open_as(kind.name(), &place, env));
        let mut setup = Setup::new(kind.name(), kind.connector(), scene);
        setup.waits.unused = Duration::from_millis(400);
        let runner = setup.start(&place).0;
        let until = |want: Option<Option<Kept>>| {
            let end = std::time::Instant::now() + LIMIT;
            let now = || {
                let link = runner.links().get(&A).copied()?;
                (link.now == Linked::Idle).then(|| link.kept())
            };
            while now() != want {
                let now = now();
                assert!(std::time::Instant::now() < end, "{kind:?} {want:?} {now:?}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        say(&runner, A, "一番");
        place.until(&states(A), "completed");
        let put = |file: &str| std::fs::write(place.dir.path().join(file), "").unwrap();
        match kind {
            Claude => {
                until(Some(Some(Kept::Working(1))));
                put("task-done");
                until(Some(Some(Kept::Booked)));
                std::thread::sleep(Duration::from_millis(800));
                assert!(runner.links().contains_key(&A), "予約があるのに閉じた");
                put("cancel");
                place.until("SELECT count(pid) FROM sessions", "0");
                // 一覧からは、DBに残した後に消える
                let end = std::time::Instant::now() + LIMIT;
                while runner.links().contains_key(&A) {
                    assert!(std::time::Instant::now() < end, "閉じたのに、一覧に残った");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
            Codex | Agy => place.until("SELECT count(pid) FROM sessions", "0"),
        }
        finish(&place, runner);
    });
}
