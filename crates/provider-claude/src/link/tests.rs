//! 偽の `claude` を台本で動かして、起動から終わりまでを確かめる。

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use acz_fake_provider::binary;
use acz_fake_provider::harness::{Records, Script};
use acz_provider_traits::link::{Ask, Break, EnvVars};

use super::show::{show, steps};
use super::*;

const SECRET: &str = "fictional-secret-value";
const QUICK: Limits = Limits {
    ask: Duration::from_millis(300),
    interrupt: Duration::from_millis(300),
    write: Duration::from_secs(30),
};

struct Talk {
    link: Arc<dyn Link>,
    signals: Receiver<Signal>,
    records: Records,
    seen: Vec<Signal>,
    _dir: tempfile::TempDir,
}

fn spec(cwd: &Path, env: Vec<(String, String)>) -> OpenSpec {
    let next = AtomicU64::new(100);
    OpenSpec {
        how: How::New,
        cwd: cwd.into(),
        model: Some("m1".into()),
        effort: Some("low".into()),
        instructions: Some("守ること".into()),
        env: EnvVars::new(env),
        writable: Vec::new(),
        web_search: false,
        new_token: Arc::new(move || Token(u128::from(next.fetch_add(1, Ordering::SeqCst) + 1))),
    }
}

fn open_with(limits: Limits, script: &Script) -> Talk {
    let dir = tempfile::tempdir().unwrap();
    let (env, records) = script.write(dir.path());
    let spec = spec(dir.path(), env);
    let connector = ClaudeConnector::new(binary("fake-claude"), limits);
    let (link, signals) = connector.open(spec).unwrap();
    Talk {
        link,
        signals,
        records,
        seen: Vec::new(),
        _dir: dir,
    }
}

fn open(script: &Script) -> Talk {
    open_with(Limits::default(), script)
}

fn text(words: &str) -> TurnInput {
    TurnInput::text(words)
}

fn ask_for(command: &str) -> Value {
    json!({ "do": "ask", "command": command })
}

impl Talk {
    fn next(&mut self) -> Signal {
        let signal = self
            .signals
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|e| panic!("{e}: {:#?}", steps(&self.seen)));
        self.seen.push(signal.clone());
        signal
    }

    /// `want` の合図まで読む。
    fn until(&mut self, want: &str) -> Signal {
        loop {
            let signal = self.next();
            if show(&signal) == want {
                return signal;
            }
            assert!(
                !matches!(signal, Signal::Exited { .. }),
                "{want}: {:#?}",
                steps(&self.seen)
            );
        }
    }

    /// 次の問い合わせまで読む。
    fn asked(&mut self) -> Ask {
        loop {
            if let Signal::Ask(ask) = self.next() {
                return ask;
            }
        }
    }

    fn send(&self, n: u128) {
        assert_eq!(self.link.send(Token(n), &text("one")), Wrote::Written);
    }

    fn steer(&self, n: u128) {
        assert_eq!(self.link.steer(Token(n), &text("more")), Wrote::Written);
    }

    fn answer(&self, ask: &Ask, verdict: Verdict) {
        assert_eq!(self.link.answer(&ask.id, verdict), Wrote::Written);
    }

    /// 止めて、最後の合図までの全部を返す。
    fn finish(mut self) -> (Vec<String>, Records, tempfile::TempDir) {
        self.link.close();
        while !matches!(self.next(), Signal::Exited { .. }) {}
        (steps(&self.seen), self.records, self._dir)
    }
}

#[test]
fn a_plain_round_trip_and_what_the_cli_is_given() {
    let dir = tempfile::tempdir().unwrap();
    let script = Script::new()
        .then("await_input")
        .then("ack")
        .with(json!({ "do": "say", "chunks": ["こん", "にちは"] }))
        .with(json!({ "do": "usage", "input_tokens": 5, "output_tokens": 2, "context_window": 9 }))
        .then("complete");
    let (mut env, records) = script.write(dir.path());
    env.push(("ACZ_TOKEN".into(), SECRET.into()));
    let connector = ClaudeConnector::new(binary("fake-claude"), Limits::default());
    let (link, signals) = connector.open(spec(dir.path(), env)).unwrap();
    assert_eq!(link.send(Token(1), &text("one")), Wrote::Written);
    let mut talk = Talk {
        link,
        signals,
        records,
        seen: Vec::new(),
        _dir: dir,
    };
    talk.until("completed U1");
    let told: Vec<String> = talk.seen.iter().map(show).collect();
    for kind in ["U1: usage", "U1: context"] {
        assert!(told.iter().any(|s| s == kind), "{kind}: {told:?}");
    }
    let pid = talk.link.process().pid;
    let (steps, records, _dir) = talk.finish();
    assert_eq!(
        steps,
        [
            "began U1",
            "opened",
            "U1: text こん",
            "U1: text にちは",
            "completed U1",
            "exited - closed"
        ]
    );

    let start = &records.of("start")[0];
    assert_eq!(start["pid"], pid);
    assert_eq!(
        start["env_names"],
        json!(["ACZ_FAKE_RECORD_DIR", "ACZ_FAKE_SCRIPT", "ACZ_TOKEN"])
    );
    let args = start["args"].to_string();
    assert!(!args.contains(SECRET));
    for part in [
        r#""--permission-mode","default""#,
        r#""--model","m1""#,
        r#""--effort","low""#,
        r#""--append-system-prompt","守ること""#,
    ] {
        assert!(args.contains(part), "{part}: {args}");
    }
}

#[test]
fn every_tool_waits_for_the_answer_to_its_hook() {
    // 読むだけの道具も、許可を求めずに動くはずの道具も、フックで届く。
    let script = Script::new()
        .then("await_input")
        .then("ack")
        .with(json!({ "do": "tool", "command": "ls" }))
        .with(json!({ "do": "tool", "path": "a.txt" }))
        .with(json!({ "do": "ask", "command": "ls > a", "even_if_hook_allows": true }))
        .then("complete");
    let mut talk = open(&script);
    talk.send(1);
    let first = talk.asked();
    assert!(matches!(&first.act,
        acz_provider_traits::link::ToolAct::Shell { command, .. } if command == "ls"));
    talk.answer(&first, Verdict::Allow);
    // 同じ問い合わせには、二度答えられない。
    assert_eq!(
        talk.link.answer(&first.id, Verdict::Allow),
        Wrote::NotWritten(Unwritten::NotAsked)
    );
    let second = talk.asked();
    let reason = "書かないで".to_string();
    talk.answer(&second, Verdict::Deny { reason });
    let third = talk.asked();
    talk.answer(&third, Verdict::Allow);
    talk.until("completed U1");
    let (steps, records, _dir) = talk.finish();
    assert_eq!(
        steps[2..],
        [
            "U1: call Bash",
            "U1: ask Bash",
            "U1: result Allowed",
            "U1: call Write",
            "U1: ask Write",
            "U1: result Denied",
            "U1: call Bash",
            "U1: ask Bash",
            "U1: result Allowed",
            "completed U1",
            "exited - closed",
        ]
    );
    let told: Vec<Value> = records
        .of("hook")
        .iter()
        .map(|h| json!([h["decision"], h["reason"]]))
        .collect();
    assert_eq!(
        json!(told),
        json!([["allow", null], ["deny", "書かないで"], ["allow", null]])
    );
    // フックで許可した後の `can_use_tool` には、尋ねずに同じ答えを返した。
    assert_eq!(records.of("permission")[0]["allow"], true);
}

#[test]
fn a_self_started_answer_can_ask_and_be_answered() {
    let script = Script::new()
        .then("await_input")
        .then("ack")
        .then("complete")
        .then("self_start")
        .with(json!({ "do": "ask", "command": "ls > a", "even_if_hook_allows": true }))
        .with(ask_for("rm a"))
        .with(json!({ "do": "say", "text": "裏の報告" }))
        .then("complete");
    let mut talk = open(&script);
    talk.send(1);
    talk.until("completed U1");
    let first = talk.asked();
    assert_eq!(first.of, Some(Token(101)));
    talk.answer(&first, Verdict::Allow);
    let second = talk.asked();
    let reason = "消さないで".to_string();
    talk.answer(&second, Verdict::Deny { reason });
    talk.until("completed S1");
    let (steps, records, _dir) = talk.finish();
    assert_eq!(
        steps[3..],
        [
            "self-began S1",
            "S1: call Bash",
            "S1: ask Bash",
            "S1: result Allowed",
            "S1: call Bash",
            "S1: ask Bash",
            "S1: result Denied",
            "S1: text 裏の報告",
            "completed S1",
            "exited - closed",
        ]
    );
    assert_eq!(records.of("permission").len(), 1);
}

#[test]
fn an_input_sent_during_a_self_started_answer_waits_for_its_end() {
    let script = Script::new()
        .then("self_start")
        .with(ask_for("ls"))
        .then("await_input")
        .then("complete")
        .then("ack")
        .with(json!({ "do": "say", "text": "返事" }))
        .then("complete");
    let mut talk = open(&script);
    let ask = talk.asked();
    talk.send(1);
    // 二つ目は、書かずに断る。
    assert_eq!(
        talk.link.send(Token(2), &text("two")),
        Wrote::NotWritten(Unwritten::Busy)
    );
    talk.answer(&ask, Verdict::Allow);
    talk.until("completed U1");
    let (steps, records, _dir) = talk.finish();
    assert_eq!(
        steps[steps.len() - 6..],
        [
            "S1: result Allowed",
            "completed S1",
            "began U1",
            "U1: text 返事",
            "completed U1",
            "exited - closed",
        ]
    );
    let sent = records.of("stdin");
    assert!(sent.iter().any(|r| r.to_string().contains("later")));
}

#[test]
fn an_input_that_crosses_the_self_start_is_read_inside_it() {
    // 始まったことを知らずに書いた形。CLI は、その応答の中で読む。
    let dir = tempfile::tempdir().unwrap();
    let go = dir.path().join("go");
    let script = Script::new()
        .with(json!({ "do": "wait", "file": go }))
        .then("self_start")
        .then("await_input")
        .then("ack")
        .then("complete");
    let mut talk = open(&script);
    talk.send(1);
    std::fs::write(&go, "").unwrap();
    talk.until("completed S1+U1");
    let (steps, ..) = talk.finish();
    assert_eq!(
        steps,
        [
            "opened",
            "self-began S1",
            "began U1",
            "completed S1+U1",
            "exited - closed"
        ]
    );
}

#[test]
fn steers_end_up_where_the_cli_read_them() {
    // 読まれる、一部だけ読まれる、読まれずに続きの応答になる。
    let script = Script::new()
        .then("await_input")
        .then("ack")
        .then("await_input")
        .then("await_input")
        .with(json!({ "do": "ack", "inputs": [2] }))
        .then("complete")
        .then("ack")
        .then("complete");
    let mut talk = open(&script);
    talk.send(1);
    talk.until("began U1");
    talk.steer(2);
    talk.steer(3);
    talk.until("completed U3");
    assert_eq!(
        talk.link.steer(Token(4), &text("late")),
        Wrote::NotWritten(Unwritten::NotAnswering)
    );
    let (steps, ..) = talk.finish();
    let steps: Vec<_> = steps.iter().filter(|s| !s.starts_with("steer")).collect();
    assert_eq!(
        steps,
        [
            "began U1",
            "opened",
            "began U2",
            "completed U1+U2 unread U3",
            "began U3",
            "completed U3",
            "exited - closed",
        ]
    );
}

#[test]
fn ends_without_a_receipt_or_with_another_number() {
    let script = Script::new()
        .then("await_input")
        .with(json!({ "do": "complete", "wrong_id": true }))
        .with(json!({ "do": "complete", "inputs": [1] }));
    let mut talk = open(&script);
    talk.send(1);
    talk.until("completed U1");
    assert_eq!(
        talk.finish().0,
        ["stray", "completed U1", "exited - closed"]
    );
}

#[test]
fn a_crash_tells_how_far_the_input_got() {
    let exit = json!({ "do": "exit", "code": 1 });
    let silent = json!({ "do": "await_input", "silent": true });
    let begin = Script::new().then("await_input").then("ack");
    for (script, want) in [
        (Script::new().with(silent), "exited U1 silent"),
        (Script::new().then("await_input"), "exited U1"),
        (begin.clone(), "exited U1"),
        (begin.then("complete"), "exited -"),
    ] {
        let mut talk = open(&script.with(exit.clone()));
        talk.send(1);
        talk.until(want);
    }
}

#[test]
fn an_interrupt_keeps_the_process_unless_a_steer_is_left() {
    let script = Script::new()
        .then("await_input")
        .then("ack")
        .with(ask_for("ls"))
        .then("await_input")
        .then("ack")
        .then("complete");
    // 答える前に中断する。プロセスはそのまま使える。
    let mut talk = open(&script);
    talk.send(1);
    let ask = talk.asked();
    assert_eq!(talk.link.interrupt(), Wrote::Written);
    talk.until("broken U1 Interrupted");
    assert_eq!(
        talk.link.answer(&ask.id, Verdict::Allow),
        Wrote::NotWritten(Unwritten::NotAsked)
    );
    talk.send(2);
    talk.until("completed U2");
    talk.finish();

    // 読まれていない差し込みが残っていれば、止める。
    let mut talk = open(&script);
    talk.send(1);
    talk.asked();
    talk.steer(2);
    talk.until("steer U2 Accepted");
    assert_eq!(talk.link.interrupt(), Wrote::Written);
    talk.until("broken U1 Interrupted");
    // 終わりを読んですぐに書いても、止める途中の CLI には渡さない。渡すと、答えのないまま消える。
    let late = talk.link.send(Token(3), &text("late"));
    assert!(matches!(late, Wrote::NotWritten(_)), "{late:?}");
    talk.until("exited - closed");
}

#[test]
fn limits_of_time_are_kept_by_the_link_itself() {
    // 答えのない問い合わせは、拒否で答える。
    let script = Script::new()
        .then("await_input")
        .then("ack")
        .with(ask_for("ls"))
        .then("complete");
    let mut talk = open_with(QUICK, &script);
    talk.send(1);
    talk.until("ask-gone");
    talk.until("U1: result Denied");
    talk.until("completed U1");
    assert_eq!(talk.finish().1.of("hook")[0]["decision"], "deny");

    // 中断に応じなければ、止める。
    let script = Script::new()
        .with(json!({ "do": "options", "ignore_interrupt": true }))
        .then("await_input")
        .then("ack")
        .then("hold");
    let mut talk = open_with(QUICK, &script);
    talk.send(1);
    talk.until("began U1");
    assert_eq!(talk.link.interrupt(), Wrote::Written);
    talk.until("warning");
    talk.until("exited U1 closed");
}

#[test]
fn a_usage_limit_and_its_later_change() {
    let script = Script::new()
        .then("await_input")
        .then("ack")
        .with(json!({ "do": "limit", "resets_at": 1_900_000_000 }))
        .with(json!({ "do": "quota", "used_percent": 100, "resets_at": 1_900_003_600 }));
    let mut talk = open(&script);
    talk.send(1);
    let end = talk.until("broken U1 Limit");
    assert!(matches!(
        end,
        Signal::Broken {
            why: Break::Limit {
                until: Some(1_900_000_000_000),
                ..
            },
            ..
        }
    ));
    talk.until("limit-moved 1900003600000");
}

/// 1 回の応答を終えて、会話の番号と、分岐に使う位置を返す。
/// 完了の合図は、CLI が会話を保存し終えるより先に届くので、`saved` を待ってから止める。
fn one_turn(
    connector: &ClaudeConnector,
    spec: OpenSpec,
    n: u128,
    saved: impl FnOnce(),
) -> (Vec<Signal>, String, String) {
    let (link, signals) = connector.open(spec).unwrap();
    assert_eq!(link.send(Token(n), &text("one")), Wrote::Written);
    let mut seen = Vec::new();
    let (mut id, mut at) = (String::new(), String::new());
    while at.is_empty() {
        let signal = signals.recv_timeout(Duration::from_secs(20)).unwrap();
        match &signal {
            Signal::Opened { native_id, .. } => id = native_id.clone(),
            Signal::Completed { point, .. } => at = point.clone().unwrap(),
            _ => {}
        }
        seen.push(signal);
    }
    saved();
    (seen, id, at)
}

#[test]
fn a_talk_can_be_resumed_compacted_and_forked() {
    let dir = tempfile::tempdir().unwrap();
    let plain = |script: Script| {
        script
            .then("await_input")
            .then("ack")
            .with(json!({ "do": "say", "text": "a" }))
            .then("complete")
    };
    let script = plain(Script::new().with(json!({ "do": "launch", "n": 1 })));
    let first = script.line();
    let script = script
        .with(json!({ "do": "launch", "n": 2 }))
        .then("await_input")
        .then("ack")
        .then("compact_begin")
        .then("compact_end")
        .with(json!({ "do": "say", "text": "b" }))
        .then("complete");
    let resumed = script.line();
    let script = plain(script.with(json!({ "do": "launch", "n": 3 })));
    let forked = script.line();
    let (env, records) = script.write(dir.path());
    let connector = ClaudeConnector::new(binary("fake-claude"), Limits::default());
    let base = spec(dir.path(), env);

    let (_, id, point) = one_turn(&connector, base.clone(), 1, || {
        records.wait_done(first);
    });
    let (seen, same, _) = one_turn(
        &connector,
        OpenSpec {
            how: How::Resume {
                native_id: id.clone(),
            },
            instructions: Some("新しい版".into()),
            ..base.clone()
        },
        2,
        || drop(records.wait_done(resumed)),
    );
    assert_eq!(same, id);
    // 前の発言は流れてこない。
    assert_eq!(
        steps(&seen)[..5],
        [
            "began U2",
            "opened",
            "compaction Started",
            "compaction Completed",
            "U2: text b"
        ]
    );
    let (_, copy, _) = one_turn(
        &connector,
        OpenSpec {
            how: How::Fork {
                native_id: id.clone(),
                through: point.clone(),
            },
            ..base.clone()
        },
        3,
        || drop(records.wait_done(forked)),
    );
    assert_ne!(copy, id);
    let args = records.launch(3).of("start")[0]["args"].to_string();
    assert!(args.contains("--fork-session") && args.contains(&point));

    // 知らない会話は、開けないと分かる。
    let unknown = OpenSpec {
        how: How::Resume {
            native_id: "none".into(),
        },
        ..base.clone()
    };
    assert!(connector.open(unknown).is_err());
    let option = OpenSpec {
        how: How::Resume {
            native_id: "--help".into(),
        },
        ..base
    };
    assert!(connector.open(option).is_err());
}

/// 起動の引数は、利用者の設定に任せる所がない。指定のないモデルと努力度は、渡さない。
#[test]
fn the_arguments_are_given_whole_every_time() {
    let dir = tempfile::tempdir().unwrap();
    let mut spec = spec(dir.path(), Vec::new());
    (spec.model, spec.effort, spec.instructions) = (None, None, None);
    let plain = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--replay-user-messages",
        "--permission-mode",
        "default",
        "--permission-prompts",
        "host",
        "--permission-prompt-tool",
        "stdio",
    ];
    assert_eq!(launch_args(&spec).unwrap(), plain);
    spec.how = How::Resume {
        native_id: "abc".into(),
    };
    let resumed = launch_args(&spec).unwrap();
    assert_eq!(resumed[plain.len()..], ["--resume", "abc"]);
}
#[test]
fn text_only_input_stays_a_plain_string() {
    assert_eq!(content_of(&TurnInput::text("やあ")).unwrap(), json!("やあ"));
    let missing = TurnInput {
        text: "図".into(),
        attachments: vec![acz_provider_traits::TurnAttachment {
            id: "a".into(),
            mime: "image/png".into(),
            filename: "a.png".into(),
            path: "acz-no-such-file.png".into(),
        }],
    };
    assert!(matches!(
        content_of(&missing),
        Err(ProviderError::Transport(_))
    ));
}
