//! 偽の `agy` を台本で動かして、起動から終わりまでを確かめる。

use acz_fake_provider::binary;
use acz_fake_provider::harness::{Records, Script};
use acz_provider_traits::link::{Ask, Break, EnvVars, ToolAct};

use super::show::{show, steps};
use super::*;

const SECRET: &str = "fictional-secret-value";

struct Trial {
    dir: Arc<tempfile::TempDir>,
    spec: OpenSpec,
    records: Records,
    limits: Limits,
}

impl Trial {
    fn new(script: &Script) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (mut env, records) = script.write(dir.path());
        env.push(("ACZ_TOKEN".into(), SECRET.into()));
        let spec = OpenSpec {
            how: How::New,
            cwd: dir.path().into(),
            model: Some("model-x".into()),
            effort: Some("low".into()),
            instructions: Some("守ること".into()),
            env: EnvVars::new(env),
            writable: Vec::new(),
            web_search: false,
            new_token: Arc::new(|| Token(101)),
        };
        Self {
            dir: Arc::new(dir),
            spec,
            records,
            limits: Limits::default(),
        }
    }

    /// 利用者の設定の代わりを置く。
    fn user(self, config: Value) -> Self {
        let records = self.dir.path().join("records");
        std::fs::create_dir_all(&records).unwrap();
        std::fs::write(records.join("user-config.json"), config.to_string()).unwrap();
        self
    }

    fn open(&self) -> Result<Talking, ProviderError> {
        self.open_as(How::New)
    }

    fn open_as(&self, how: How) -> Result<Talking, ProviderError> {
        let connector = AgyConnector::new(binary("fake-acp"), self.limits);
        let spec = OpenSpec {
            how,
            ..self.spec.clone()
        };
        let (link, signals) = connector.open(spec)?;
        Ok(Talking {
            link,
            signals,
            seen: Vec::new(),
            _dir: self.dir.clone(),
        })
    }

    fn refused(&self) -> String {
        self.open().err().expect("始めないはず").to_string()
    }
}

struct Talking {
    link: Arc<dyn Link>,
    signals: Receiver<Signal>,
    seen: Vec<Signal>,
    /// 台本と記録の置き場。止まるまで残す。
    _dir: Arc<tempfile::TempDir>,
}

impl Talking {
    fn next(&mut self) -> Signal {
        let signal = self
            .signals
            .recv_timeout(Duration::from_secs(20))
            .unwrap_or_else(|e| panic!("{e}: {:#?}", steps(&self.seen)));
        self.seen.push(signal.clone());
        signal
    }

    fn until(&mut self, want: &str) -> Signal {
        loop {
            let signal = self.next();
            if show(&signal) == want {
                return signal;
            }
            let over = matches!(signal, Signal::Exited { .. });
            assert!(!over, "{want}: {:#?}", steps(&self.seen));
        }
    }

    fn asked(&mut self) -> Ask {
        loop {
            if let Signal::Ask(ask) = self.next() {
                return ask;
            }
        }
    }

    fn send(&self, n: u128) {
        let input = TurnInput::text("one");
        assert_eq!(self.link.send(Token(n), &input), Wrote::Written);
    }

    fn finish(mut self) -> Vec<String> {
        self.link.close();
        while !matches!(self.next(), Signal::Exited { .. }) {}
        steps(&self.seen)
    }
}

fn say(text: &str) -> Value {
    json!({ "do": "say", "text": text })
}

#[test]
fn a_plain_round_trip_and_what_agy_is_given() {
    let script = Script::new()
        .then("await_input")
        .with(json!({ "do": "say", "chunks": ["こん", "にちは"] }))
        .with(json!({ "do": "usage", "input_tokens": 5, "output_tokens": 2 }))
        .then("complete");
    let trial = Trial::new(&script);
    let mut talk = trial.open().unwrap();
    talk.send(1);
    assert_eq!(
        talk.link.send(Token(2), &TurnInput::text("two")),
        Wrote::NotWritten(Unwritten::Busy)
    );
    assert_eq!(
        talk.link.steer(Token(2), &TurnInput::text("two")),
        Wrote::NotWritten(Unwritten::Unsupported)
    );
    talk.until("completed U1");
    assert!(matches!(&talk.seen[0],
        Signal::Opened { model: Some(model), effort: Some(effort), .. }
            if model == "model-x" && effort == "low"));
    let told: Vec<String> = talk.seen.iter().map(show).collect();
    assert!(told.iter().any(|s| s == "U1: usage"), "{told:?}");
    assert_eq!(
        talk.finish(),
        [
            "opened",
            "began U1",
            "U1: text こん",
            "U1: text にちは",
            "completed U1",
            "exited - closed",
        ]
    );
    let start = &trial.records.of("start")[0];
    assert_eq!(start["args"], json!(["acp", "--stdio"]));
    assert_eq!(
        start["env_names"],
        json!(["ACZ_FAKE_RECORD_DIR", "ACZ_FAKE_SCRIPT", "ACZ_TOKEN"])
    );
    let turn = &trial.records.of("turn")[0];
    assert_eq!(turn["instructions"], "守ること");
}

#[test]
fn agy_starts_only_when_it_will_ask() {
    let trial = |user: Value| Trial::new(&Script::new().then("hold")).user(user);
    // 利用者の設定が何でも、尋ねるモードにする。
    for mode in ["auto", "accept-edits", "plan"] {
        let trial = trial(json!({ "mode": mode }));
        let talk = trial.open().unwrap();
        assert_eq!(talk.finish(), ["opened", "exited - closed"], "{mode}");
        let sent = json!(trial.records.of("stdin")).to_string();
        assert!(sent.contains(r#""configId":"mode""#) || sent.contains("mode"));
    }
    // 変えられなければ、始めない。
    let why = trial(json!({ "mode": "auto", "stuck": true })).refused();
    assert!(why.contains("尋ねるモード"), "{why}");
    // 指示欄に対応しない版では、守ることが伝わらない。
    let why = trial(json!({ "no_prompt": true })).refused();
    assert!(why.contains("指示欄"), "{why}");
}

#[test]
fn a_model_that_is_not_there_is_only_a_warning() {
    let mut trial = Trial::new(&Script::new().then("hold"));
    trial.spec.model = Some("none".into());
    let talk = trial.open().unwrap();
    assert_eq!(talk.finish(), ["opened", "warning", "exited - closed"]);
}

#[test]
fn questions_are_answered_and_unasked_tools_stand_out() {
    let script = Script::new()
        .then("await_input")
        .with(json!({ "do": "ask", "command": "rm a" }))
        .with(json!({ "do": "ask", "path": "a.txt" }))
        .with(json!({ "do": "tool", "command": "ls" }))
        .then("complete");
    let trial = Trial::new(&script);
    let mut talk = trial.open().unwrap();
    talk.send(1);
    let ask = talk.asked();
    assert!(matches!(&ask.act, ToolAct::Shell { command, .. } if command == "rm a"));
    let deny = Verdict::Deny {
        reason: "だめ".into(),
    };
    assert_eq!(talk.link.answer(&ask.id, deny), Wrote::Written);
    let ask = talk.asked();
    assert_eq!(
        ask.act,
        ToolAct::Write {
            path: "a.txt".into()
        }
    );
    assert_eq!(talk.link.answer(&ask.id, Verdict::Allow), Wrote::Written);
    assert_eq!(
        talk.link.answer(&ask.id, Verdict::Allow),
        Wrote::NotWritten(Unwritten::NotAsked)
    );
    talk.until("completed U1");
    let results: Vec<String> = talk
        .finish()
        .into_iter()
        .filter(|s| s.contains("result"))
        .collect();
    assert_eq!(
        results,
        [
            "U1: result Denied",
            "U1: result Allowed",
            "U1: result NeverAsked"
        ]
    );
}

#[test]
fn a_talk_can_be_resumed_and_forked() {
    let turn = |script: Script, n: u32| {
        script
            .with(json!({ "do": "launch", "n": n }))
            .then("await_input")
            .with(say("a"))
            .then("complete")
    };
    let script = turn(turn(turn(Script::new(), 1), 2), 3);
    let trial = Trial::new(&script);
    let run = |how: How, n: u128| {
        let mut talk = trial.open_as(how).unwrap();
        talk.send(n);
        let Signal::Completed { point, .. } = talk.until(&format!("completed U{n}")) else {
            unreachable!()
        };
        trial.records.wait_done(4 * usize::try_from(n).unwrap());
        let Signal::Opened { native_id, .. } = talk.seen[0].clone() else {
            panic!("{:?}", talk.seen)
        };
        // 流し直された過去の発言は、出てこない。
        let begun = format!("began U{n}");
        let said = format!("U{n}: text a");
        assert_eq!(talk.finish()[..3], ["opened", &begun, &said]);
        (native_id, point.unwrap())
    };
    let (id, point) = run(How::New, 1);
    let native_id = id.clone();
    let (same, later) = run(How::Resume { native_id }, 2);
    assert_eq!(same, id);
    let native_id = id.clone();
    let through = point.clone();
    let (copy, _) = run(How::Fork { native_id, through }, 3);
    assert_ne!(copy, id);
    assert_ne!(later, point);
    for how in [
        How::Resume {
            native_id: "none".into(),
        },
        How::Fork {
            native_id: id,
            through: "none".into(),
        },
    ] {
        assert!(trial.open_as(how).is_err());
    }
}

#[test]
fn a_crash_and_an_interrupt() {
    let exit = json!({ "do": "exit", "code": 1 });
    for (script, want) in [
        (Script::new().then("await_input"), "exited U1 silent"),
        (
            Script::new().then("await_input").with(say("a")),
            "exited U1",
        ),
    ] {
        let mut talk = Trial::new(&script.with(exit.clone())).open().unwrap();
        talk.send(1);
        talk.until(want);
    }

    let script = Script::new()
        .then("await_input")
        .with(json!({ "do": "ask", "command": "ls" }))
        .then("await_input")
        .with(say("b"))
        .then("complete");
    let mut talk = Trial::new(&script).open().unwrap();
    assert_eq!(
        talk.link.interrupt(),
        Wrote::NotWritten(Unwritten::NotAnswering)
    );
    talk.send(1);
    talk.asked();
    assert_eq!(talk.link.interrupt(), Wrote::Written);
    talk.until("broken U1 Interrupted");
    assert!(steps(&talk.seen).contains(&"ask-gone".to_string()));
    talk.send(2);
    talk.until("completed U2");
    talk.finish();

    // 応じなければ、止める。
    let script = Script::new()
        .with(json!({ "do": "options", "ignore_interrupt": true }))
        .then("await_input")
        .with(say("a"))
        .then("hold");
    let mut trial = Trial::new(&script);
    trial.limits.interrupt = Duration::from_millis(300);
    let mut talk = trial.open().unwrap();
    talk.send(1);
    talk.until("U1: text a");
    assert_eq!(talk.link.interrupt(), Wrote::Written);
    talk.until("warning");
    talk.until("exited U1 closed");
}

#[test]
fn a_usage_limit_carries_its_end() {
    let script = Script::new()
        .then("await_input")
        .with(json!({ "do": "limit", "resets_at": 1_900_000_000 }));
    let mut talk = Trial::new(&script).open().unwrap();
    talk.send(1);
    let end = talk.until("broken U1 Limit");
    let until = Some(1_900_000_000_000);
    assert!(matches!(end, Signal::Broken { why: Break::Limit { until: u, .. }, .. } if u == until));
}

/// 枠は、会話を開かず、AIも呼ばずに読む。渡していない環境変数は届かない
#[test]
fn the_quota_is_read_by_a_command() {
    let dir = tempfile::tempdir().unwrap();
    let aside = Aside {
        cwd: dir.path().into(),
        env: EnvVars::default(),
    };
    let connector = AgyConnector::new(binary("fake-acp"), Limits::default());
    let read = connector.read_quota(&aside).unwrap().unwrap();
    let shown = read
        .windows
        .iter()
        .map(|w| (w.label.as_str(), w.used_percent));
    assert_eq!(
        shown.collect::<Vec<_>>(),
        [
            ("Group A / weekly", Some(25.0)),
            ("Group A / 5h", Some(50.0)),
            ("Group B / weekly", Some(0.0)),
            ("Group B / 5h", None),
        ]
    );
    let connector = AgyConnector::new("<ない場所>", Limits::default());
    assert!(connector.read_quota(&aside).unwrap().is_err());
}

#[test]
fn a_missing_program_is_a_spawn_error() {
    let trial = Trial::new(&Script::new());
    let connector = AgyConnector::new("<ない場所>", trial.limits);
    let opened = connector.open(trial.spec.clone());
    assert!(matches!(opened, Err(ProviderError::Spawn(_))));
}

#[test]
fn point_requires_qualified_version_and_capabilities() {
    let mut init = json!({"agentInfo":{"version":"1.5.28"},"agentCapabilities":{"sessionCapabilities":{"fork":{}},"loadSession":true}});
    assert!(supports_point("agy", &init));
    assert!(!supports_point("other", &init));
    for version in ["1.5.27", "1.5.28-beta", ""] {
        init["agentInfo"]["version"] = json!(version);
        assert!(!supports_point("agy", &init));
    }
    init["agentInfo"]["version"] = json!("1.5.29");
    init["agentCapabilities"]["sessionCapabilities"] = json!({});
    assert!(!supports_point("agy", &init));
}
