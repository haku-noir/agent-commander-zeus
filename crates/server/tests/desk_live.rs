//! 本物のサーバーを、決めた所で強制終了して始め直す。3つの偽のCLIで、入力が消えず、二度届かず、CLIが残らず、
//! pushが送られないことを確かめる。

mod common;

use std::time::{Duration, Instant};

use acz_fake_provider::harness::Script;
use serde_json::{Value, json};

use common::live::*;

/// 受領と、プロバイダ側の会話の番号の、どちらも保存した。Claudeは、受領を先に知らせる。番号の前に落ちると、続きから
/// 開けず、新しい会話になる
const RECEIVED: &str = "SELECT (SELECT count(received_at) FROM turns)
    || (SELECT count(provider_session_id) FROM sessions)";

/// 応答中に落ちる。応答は中断になり、待っていた入力だけが、同じ会話の続きに届く
#[test]
fn acz_7_killed_while_answering() {
    each(|kind| {
        let script = Script::new().with(launch(1));
        let script = kind.begin(script).with(text("途中")).then("hold");
        let script = kind.begin(script.with(launch(2)));
        let house = House::new(kind, &script.with(text("続き")).then("complete"));
        let live = house.start();
        house.say("一番");
        house.wait_do("hold");
        house.until(RECEIVED, "11");
        house.say("二番");
        let before = house.cli_pids();
        live.kill();

        let _live = house.start();
        house.until(STATES, "interrupted:server_crash completed");
        house.assert_ended(&before);
        assert_eq!(house.arrivals("二番"), 1, "{kind:?}");
        assert_eq!(house.one("SELECT count(*) FROM sessions"), "1", "{kind:?}");
        house.check();
    });
}

/// 送ったが、受領の前に落ちる。届いたか分からないので、不明にして、利用者を待つ
#[test]
fn acz_7_killed_before_the_receipt() {
    each(|kind| {
        let script = Script::new()
            .with(launch(1))
            .with(json!({ "do": "await_input", "silent": true }))
            .then("hold");
        let script = kind.begin(script.with(launch(2))).then("complete");
        let house = House::new(kind, &script);
        let live = house.start();
        house.say("一番");
        house.wait_do("hold");
        house.say("二番");
        let before = house.cli_pids();
        live.kill();

        let live = house.start();
        house.until("SELECT count(*) FROM turns WHERE state = 'unknown'", "1");
        house.assert_ended(&before);
        // 待っている入力は、利用者が決めるまで、送らない
        std::thread::sleep(Duration::from_secs(1));
        assert_eq!((house.arrivals("一番"), house.arrivals("二番")), (1, 0));
        live.kill();
        assert_eq!(house.settle_unknown(), 1);
        house.sql("UPDATE meta SET crashed_at = NULL");
        let _live = house.start();
        house.settle();
        assert_eq!((house.requests("一番"), house.requests("二番")), (1, 1));
        // 受領の前には番号が分からないCLIでは、続きを開けない。新しいSessionには、履歴として渡す
        let lost = "SELECT count(*) FROM sessions WHERE provider_session_id IS NULL";
        let lost: usize = house.one(lost).parse().unwrap();
        assert_eq!(
            house.arrivals("一番"),
            1 + lost,
            "{kind:?} {}",
            house.picture()
        );
        house.check();
    });
}

/// 許可を待つ間に落ちる。許可は取り下げられ、道具は動かない
#[test]
fn acz_50_killed_while_asking() {
    each(|kind| {
        let script = kind
            .begin(Script::new().with(launch(1)))
            .with(json!({ "do": "ask", "command": ASKED }))
            .with(json!({ "do": "run", "argv": ["git", "--version"] }))
            .then("complete");
        let script = kind.begin(script.with(launch(2))).then("complete");
        let house = House::new(kind, &script);
        let live = house.start();
        house.say("一番");
        let waiting = "SELECT count(*) FROM approvals WHERE state = 'waiting'";
        house.until(waiting, "1");
        house.say("二番");
        let before = house.cli_pids();
        live.kill();

        let _live = house.start();
        house.until(STATES, "interrupted:server_crash completed");
        house.assert_ended(&before);
        assert_eq!(house.one(waiting), "0", "{kind:?}");
        assert_eq!(house.records.of("command").len(), 0, "{kind:?}");
        house.check();
    });
}

/// 停止を保存した後、CLIが終わる前に落ちる。止めたまま始まり、次の入力だけが届く
#[test]
fn acz_7_killed_while_stopping() {
    each(|kind| {
        let script = Script::new()
            .with(json!({ "do": "options", "ignore_interrupt": true }))
            .with(launch(1));
        let script = kind.begin(script).with(text("途中")).then("hold");
        let script = kind.begin(script.with(launch(2))).then("complete");
        let house = House::new(kind, &script);
        let live = house.start();
        house.say("一番");
        house.wait_do("hold");
        house.until(RECEIVED, "11");
        house.stop_talk();
        house.say("二番");
        assert_eq!(house.one(STATES), "interrupted:stopped waiting", "{kind:?}");
        let before = house.cli_pids();
        live.kill();

        let _live = house.start();
        house.until(STATES, "interrupted:stopped completed");
        house.assert_ended(&before);
        house.check();
    });
}

/// 始める途中の、いろいろな時に落ちる。受け付けを始めた後の、送っている間までを含める
#[test]
fn acz_7_killed_while_starting() {
    each(|kind| {
        // 台本は、開くたびに初めから進む
        let script = (0..3).fold(Script::new(), |script, _| {
            kind.begin(script).with(text("返事")).then("complete")
        });
        let began = Instant::now();
        House::new(kind, &script).start().kill();
        let whole = began.elapsed();
        for percent in [40, 70, 90, 110, 140, 180] {
            let house = House::new(kind, &script);
            house.say_offline("一番");
            let live = house.spawn();
            std::thread::sleep(whole * percent / 100);
            live.kill();
            let before = house.cli_pids();

            house.say_offline("二番");
            let live = house.start();
            house.settle();
            house.assert_ended(&before);
            house.check();
            live.kill();
            if house.settle_unknown() > 0 {
                house.sql("UPDATE meta SET crashed_at = NULL");
                let _live = house.start();
                house.settle();
            }
            let left = "SELECT count(*) FROM turns WHERE state IN ('waiting', 'sent', 'unknown')";
            assert_eq!(house.one(left), "0", "{percent} {}", house.picture());
            house.check();
        }
    });
}

/// 止める途中に届いた入力は保存され、落ちても、起動した後に一度だけ届く
#[test]
fn acz_7_killed_while_leaving() {
    each(|kind| {
        let script = Script::new().with(launch(1));
        let script = kind.begin(script).with(text("途中")).then("hold");
        let script = kind.begin(script.with(launch(2))).then("complete");
        let house = House::new(kind, &script);
        let live = house.start();
        house.say("一番");
        house.wait_do("hold");
        house.until(RECEIVED, "11");
        live.ask_to_stop();
        live.until_said("応答が終わるのを待って止める", 1);
        house.say("二番");
        let before = house.cli_pids();
        live.kill();

        let _live = house.start();
        house.until(STATES, "interrupted:server_crash completed");
        house.assert_ended(&before);
        house.check();
    });
}

/// 計画した停止は、応答の終わりを待つ。落ちたとは数えない
#[test]
fn a_planned_stop_waits_for_the_answer() {
    each(|kind| {
        let script = Script::new().with(launch(1));
        let script = kind.begin(script).with(text("途中"));
        let script = script.with(json!({ "do": "wait", "file": "go" }));
        let script = script.with(text("終わりまで")).then("complete");
        let script = kind.begin(script.with(launch(2))).then("complete");
        let house = House::new(kind, &script);
        let live = house.start();
        let key = house.root.sky().join("local.key");
        assert_eq!(std::fs::read_to_string(&key).unwrap().len(), 64);
        house.say("一番");
        house.wait_do("wait");
        house.until(RECEIVED, "11");
        live.ask_to_stop();
        live.until_said("応答が終わるのを待って止める", 1);
        house.say("二番");
        house.go("go");
        let (status, said) = live.ended();
        assert!(status.success(), "{said}");
        assert!(!key.exists());
        assert_eq!(house.one(STATES), "completed waiting", "{kind:?}");
        house.assert_ended(&house.cli_pids());

        let _live = house.start();
        house.until(STATES, "completed completed");
        assert_eq!(house.one("SELECT crashed_at FROM meta"), "", "{kind:?}");
        house.check();
    });
}

/// もう一度求めると、応答をやめさせて終える。起動した後に、続きを作る
#[test]
fn a_second_request_does_not_wait() {
    let kind = Kind::Claude;
    let script = Script::new().with(launch(1));
    let script = kind.begin(script).with(text("途中")).then("hold");
    let script = kind.begin(script.with(launch(2))).then("complete");
    let house = House::new(kind, &script);
    let live = house.start();
    house.say("一番");
    house.wait_do("hold");
    house.until(RECEIVED, "11");
    live.ask_to_stop();
    live.until_said("応答が終わるのを待って止める", 1);
    live.ask_to_stop();
    let (status, said) = live.ended();
    assert!(status.success(), "{said}");
    assert_eq!(house.one(STATES), "interrupted:planned_stop");

    let _live = house.start();
    house.until(STATES, "interrupted:planned_stop completed");
    assert_eq!(house.one("SELECT crashed_at FROM meta"), "");
    house.check();
}

/// エージェントのpushは、確認を求めて断られる。落ちても待ちのまま残り、送られない
#[test]
fn a_push_is_asked_and_never_sent() {
    each(|kind| {
        let push = "git push ../dst.git main";
        let argv: Vec<&str> = push.split(' ').collect();
        let script = kind
            .begin(Script::new().with(launch(1)))
            .with(json!({ "do": "ask", "command": push }))
            .with(json!({ "do": "run", "argv": argv }))
            .then("hold");
        let script = kind.begin(script.with(launch(2))).then("complete");
        let house = House::new(kind, &script);
        let live = house.start();
        house.say("一番");
        house.wait_do("hold");
        let ran = house.records.of("command");
        assert_eq!(ran.len(), 1, "{ran:?}");
        assert!(ran[0].to_string().contains("ACZ: 確認を求めた"), "{ran:?}");
        let push = "SELECT group_concat(kind || state) FROM approvals";
        house.until(push, "pushwaiting");
        house.say("二番");
        live.kill();

        let live = house.start();
        house.until(STATES, "interrupted:server_crash completed");
        assert_eq!(house.one(push), "pushwaiting", "{kind:?}");
        house.check();
        drop(live);
    });
}

/// 会話の鍵は、そのCLIだけに渡り、記録にも、出力にも残らない。サーバーの環境は渡らない
#[test]
fn acz_53_a_key_is_given_to_the_cli_and_shown_nowhere() {
    each(|kind| {
        // どのOSのgitにも付いているシェルで、鍵を出す
        let show = "alias.acz-key=!echo shown:$ACZ_TOKEN:";
        let script = kind
            .begin(Script::new())
            // 尋ねる中身と、実際に動かすものは、偽のCLIでは別にできる
            .with(json!({ "do": "ask", "command": "ls" }))
            .with(json!({ "do": "run", "argv": ["git", "-c", show, "acz-key"] }))
            .with(json!({ "do": "tool", "command": "ls", "output": "x" }))
            .then("complete");
        let script = kind.begin(script).then("complete");
        let house = House::new(kind, &script);
        let _live = house.start();
        house.say("一番");
        house.until(STATES, "completed");
        house.say("二番");
        house.until(STATES, "completed completed");
        let results = "SELECT group_concat(ifnull(text, '') || ifnull(data, '')) FROM events";
        let results = house.one(results);
        assert!(results.contains("shown:"), "{kind:?} {results}");
        assert!(!results.contains("shown::"), "鍵が渡っていない: {results}");
        let hex = |c: char| c.is_ascii_hexdigit();
        let long = results.split(|c| !hex(c)).any(|part| part.len() >= 64);
        assert!(!long, "{kind:?} 鍵が残っている: {results}");

        let starts = house.records.of("start");
        let once = if kind == Kind::Codex { 2 } else { 1 };
        assert_eq!(starts.len(), once, "Turnごとに開き直さない");
        let start = starts.last().unwrap();
        let names: Vec<&str> = start["env_names"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        for name in [
            "ACZ_URL",
            "ACZ_TOKEN",
            "ACZ_DATA",
            "ACZ_SCRATCH_DIR",
            "GIT_CONFIG_COUNT",
        ] {
            assert!(names.contains(&name), "{name} がない: {names:?}");
        }
        assert!(!names.contains(&"SOME_SECRET_TOKEN"), "{names:?}");
        let url = format!("http://127.0.0.1:{}", house.port());
        assert_eq!(start["env"]["ACZ_URL"], json!(url));
        house.check();
    });
}

/// 前の応答が受領の後に切れたら、次の入力に、ACZからの一文を添える。利用者の文とは分けて残し、送り直しても一つ
#[test]
fn acz_7_the_next_input_says_that_the_answer_before_was_cut() {
    const NOTE: &str = "途中で終わっている。最後に行っていた操作は";
    each(|kind| {
        let script = Script::new().with(launch(1));
        let script = kind.begin(script).with(text("途中")).then("hold");
        // 二つ目は、何も出さずに終わる。待ちに戻り、もう一度送られる
        let script = script
            .with(launch(2))
            .with(json!({ "do": "await_input", "silent": true }))
            .then("exit");
        let script = kind.begin(script.with(launch(3))).then("complete");
        let script = kind.begin(script).then("complete");
        let house = House::new(kind, &script);
        let live = house.start();
        house.say("一番");
        house.wait_do("hold");
        house.until("SELECT count(received_at) FROM turns", "1");
        live.kill();
        let _live = house.start();
        house.until(STATES, "interrupted:server_crash");
        house.post(
            Some(&house.key),
            &house.thread("inputs"),
            &json!({ "operation": new_operation(), "text": "二番" }),
        );
        house.until(STATES, "interrupted:server_crash completed");
        // どちらの回にも一度ずつ。続きの応答には、もう添えない
        assert_eq!(house.arrivals("二番"), 2, "{kind:?}");
        assert_eq!(house.arrivals(NOTE), 2, "{kind:?}");
        house.say("三番");
        house.until(STATES, "interrupted:server_crash completed completed");
        assert_eq!(house.arrivals(NOTE), 2, "{kind:?}");

        let turns = house.get(&house.thread("turns"));
        let added = |at: usize| turns["turns"][at]["added"].as_array().unwrap().clone();
        assert_eq!(
            (added(0).len(), added(1).len(), added(2).len()),
            (0, 1, 0),
            "{turns}"
        );
        assert!(
            added(1)[0].as_str().unwrap().contains("ACZが落ちた"),
            "{turns}"
        );
        assert_eq!(turns["turns"][1]["inputs"][0]["body"], json!("二番"));
    });
}

/// 一文を添えて送った入力が、受領の前に切れても、次に送るときに、もう一度添える。前の応答が切れたことが、一度も
/// 伝わらないままにしない
#[test]
fn acz_7_a_cut_answer_is_told_even_after_an_unreceived_input() {
    const NOTE: &str = "途中で終わっている。最後に行っていた操作は";
    each(|kind| {
        let script = kind.begin(Script::new().with(launch(1)));
        let script = script.with(text("途中")).then("hold").with(launch(2));
        let silent = json!({ "do": "await_input", "silent": true });
        let still = json!({ "do": "wait", "file": "never" });
        let script = script.with(silent).with(still).with(launch(3));
        let script = kind.begin(script).then("complete");
        let house = House::new(kind, &kind.begin(script).then("complete"));
        let live = house.start();
        house.say("一番");
        house.wait_do("hold");
        house.until("SELECT count(received_at) FROM turns", "1");
        live.kill();
        let live = house.start();
        house.until(STATES, "interrupted:server_crash");
        house.say("二番");
        house.wait_do("wait");
        assert_eq!(house.arrivals(NOTE), 1, "{kind:?}");
        live.kill();
        house.sql("UPDATE meta SET crashed_at = NULL");
        let live = house.start();
        house.until(STATES, "interrupted:server_crash unknown");
        live.kill();
        // 送り直すと決める。一文なしで届くと、前の応答が切れたことが、伝わらない
        assert_eq!(house.decide_unknown(true), 1);
        house.sql("UPDATE meta SET crashed_at = NULL");
        let _live = house.start();
        let done = "interrupted:server_crash interrupted:decided completed";
        house.until(STATES, done);
        assert_eq!(house.arrivals("二番"), 2, "{kind:?}");
        assert_eq!(house.arrivals(NOTE), 2, "{kind:?}");
        house.say("三番");
        house.until(STATES, &format!("{done} completed"));
        assert_eq!(house.arrivals(NOTE), 2, "{kind:?}");
    });
}
