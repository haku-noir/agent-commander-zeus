//! 本物の接続と、偽のCLIで、3つのプロバイダとも同じように進むことを確かめる。

mod common;

use std::sync::Arc;
use std::time::Duration;

use acz_fake_provider::binary;
use acz_fake_provider::harness::{Records, Script};
use acz_provider_acp::link::AgyConnector;
use acz_provider_claude::link::ClaudeConnector;
use acz_provider_codex::link::CodexConnector;
use acz_provider_traits::link::Connector;
use acz_runner::{Answered, Runner};
use acz_store::Handed;
use serde_json::{Value, json};

use common::*;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    Claude,
    Codex,
    Agy,
}
use Kind::*;

const ALL: [Kind; 3] = [Claude, Codex, Agy];

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Claude => "claude",
            Codex => "codex",
            Agy => "agy",
        }
    }

    fn connector(self) -> Arc<dyn Connector> {
        match self {
            Claude => Arc::new(ClaudeConnector::new(
                binary("fake-claude"),
                Default::default(),
            )),
            Codex => Arc::new(CodexConnector::new(
                Some(binary("fake-codex")),
                Default::default(),
            )),
            Agy => Arc::new(AgyConnector::new(binary("fake-acp"), Default::default())),
        }
    }

    /// 入力を受け取り、受領を返す。agyには、受領の知らせがない。
    fn begin(self, script: Script) -> Script {
        match self {
            Agy => script.then("await_input"),
            _ => script.then("await_input").then("ack"),
        }
    }
}

fn text(words: &str) -> Value {
    json!({ "do": "say", "text": words })
}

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
        let end = std::time::Instant::now() + Duration::from_secs(20);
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
