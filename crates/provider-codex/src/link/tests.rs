//! 偽の `codex app-server` を台本で動かして、起動から終わりまでを確かめる。

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use acz_fake_provider::binary;
use acz_fake_provider::harness::{Records, Script};
use acz_provider_traits::link::{Ask, Break, EnvVars, Item, Shell, ToolAct};

use super::show::{show, steps};
use super::*;

const SECRET: &str = "fictional-secret-value";
const QUICK: Limits = Limits {
    ask: Duration::from_millis(300),
    interrupt: Duration::from_millis(300),
    steer: Duration::from_millis(300),
    record: Duration::from_millis(200),
    write: Duration::from_secs(30),
};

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
        let next = AtomicU64::new(100);
        let spec = OpenSpec {
            how: How::New,
            cwd: dir.path().into(),
            model: Some("m1".into()),
            effort: Some("low".into()),
            instructions: Some("守ること".into()),
            env: EnvVars::new(env),
            writable: vec![dir.path().join("scratch")],
            web_search: false,
            new_token: Arc::new(move || Token(u128::from(next.fetch_add(1, Ordering::SeqCst) + 1))),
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

    fn quick(mut self) -> Self {
        self.limits = QUICK;
        self
    }

    fn open(&self) -> Result<Talking, ProviderError> {
        self.open_as(How::New)
    }

    fn open_as(&self, how: How) -> Result<Talking, ProviderError> {
        let connector = CodexConnector::new(Some(binary("fake-codex")), self.limits);
        let spec = OpenSpec {
            how,
            ..self.spec.clone()
        };
        let (link, signals) = connector.open(spec)?;
        Ok(Talking {
            link,
            signals,
            seen: Vec::new(),
            dir: self.dir.clone(),
        })
    }

    /// 始めずに返る誤りの文。
    fn refused(&self) -> String {
        self.open().err().expect("始めないはず").to_string()
    }
}

struct Talking {
    link: Arc<dyn Link>,
    signals: Receiver<Signal>,
    seen: Vec<Signal>,
    /// 台本と記録の置き場。止まるまで残す。
    dir: Arc<tempfile::TempDir>,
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

    fn steer(&self, n: u128) -> Wrote {
        self.link.steer(Token(n), &TurnInput::text("more"))
    }

    /// 台本の `wait` を進める。待つ時間で順番を決めると、混んだときに入れ替わる。
    fn put(&self, file: &str) {
        std::fs::write(self.dir.path().join(file), "").unwrap();
    }

    fn allow(&self, ask: &Ask) {
        assert_eq!(self.link.answer(&ask.id, Verdict::Allow), Wrote::Written);
    }

    fn deny(&self, ask: &Ask) {
        let reason = "だめ".to_string();
        assert_eq!(
            self.link.answer(&ask.id, Verdict::Deny { reason }),
            Wrote::Written
        );
    }

    /// 止めて、最後までの合図を返す。利用枠の知らせは、いつ届くか決まらないので除く。
    fn finish(mut self) -> Vec<String> {
        self.link.close();
        while !matches!(self.next(), Signal::Exited { .. }) {}
        let steps = steps(&self.seen);
        steps.into_iter().filter(|s| s != "quota").collect()
    }
}

fn begin() -> Script {
    Script::new().then("await_input").then("ack")
}

#[test]
fn a_plain_round_trip_and_what_codex_is_given() {
    let script = begin()
        .with(json!({ "do": "say", "chunks": ["こん", "にちは"] }))
        .with(json!({ "do": "usage", "input_tokens": 5, "output_tokens": 2, "context_window": 9 }))
        .then("complete");
    let trial = Trial::new(&script);
    let mut talk = trial.open().unwrap();
    talk.send(1);
    let end = talk.until("completed U1");
    assert!(
        matches!(end, Signal::Completed { point: Some(at), doubt: None, .. } if at == "turn-1-1")
    );
    let told: Vec<String> = talk.seen.iter().map(show).collect();
    for kind in ["U1: usage", "U1: context"] {
        assert!(told.iter().any(|s| s == kind), "{kind}: {told:?}");
    }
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
    let start = &trial.records.of("start")[1];
    let args = start["args"].to_string();
    assert!(!args.contains(SECRET));
    assert_eq!(
        start["env_names"],
        json!(["ACZ_FAKE_RECORD_DIR", "ACZ_FAKE_SCRIPT", "ACZ_TOKEN"])
    );
    for part in [
        "features.view_image=false",
        r#"web_search=\"disabled\""#,
        r#"shell_environment_policy.inherit=\"all\""#,
        "shell_environment_policy.ignore_default_excludes=true",
        r#"\"ACZ_TOKEN\"=\"include\""#,
        "sandbox_workspace_write.network_access=false",
    ] {
        assert!(args.contains(part), "{part}: {args}");
    }
    let sent = trial.records.of("stdin");
    let opened = sent
        .iter()
        .find(|r| r.to_string().contains("thread/start"))
        .unwrap()
        .to_string();
    for part in ["untrusted", "workspace-write", "\"user\"", "守ること"] {
        assert!(opened.contains(part), "{part}: {opened}");
    }
}

#[test]
fn a_setting_that_does_not_hold_stops_the_start() {
    let trial = |user: Value| Trial::new(&Script::new().then("hold")).user(user);
    // 渡しても効かない値。
    for (forced, word) in [
        (json!({ "approvalPolicy": "on-request" }), "approvalPolicy"),
        (
            json!({ "approvalsReviewer": "auto_review" }),
            "approvalsReviewer",
        ),
        (
            json!({ "sandbox": { "type": "dangerFullAccess" } }),
            "sandbox",
        ),
        (
            json!({ "sandbox": { "type": "workspaceWrite", "networkAccess": true, "writableRoots": [] } }),
            "通信",
        ),
        (
            json!({ "sandbox": { "type": "workspaceWrite", "networkAccess": false, "writableRoots": ["other"] } }),
            "書ける場所",
        ),
    ] {
        let why = trial(json!({ "forced": forced })).refused();
        assert!(why.contains(word), "{word}: {why}");
    }
    // 利用者の設定にある囲いの緩めは、渡した値で消える。
    let loose = json!({ "sandbox_workspace_write": { "network_access": true, "writable_roots": ["other"] } });
    assert!(trial(loose).open().is_ok());

    // 渡しても効かない、尋ねる設定。`fixed` は、引数より強い設定（会社の管理など）の代わり。
    let approve = json!({ "default_tools_approval_mode": "approve" });
    for fixed in [
        json!({ "mcp_servers": { "stock": approve } }),
        json!({ "apps": { "mail": approve } }),
        json!({ "apps": { "mail": { "approvals_reviewer": "auto_review" } } }),
        json!({ "apps": { "_default": approve } }),
    ] {
        let why = trial(json!({ "fixed": fixed })).refused();
        assert!(why.contains("問い合わせる設定"), "{fixed}: {why}");
    }
    for (fixed, word) in [
        (
            json!({ "features": { "plugins": true } }),
            "features.plugins",
        ),
        (
            json!({ "features": { "view_image": true } }),
            "features.view_image",
        ),
        (json!({ "web_search": "live" }), "web_search"),
    ] {
        let why = trial(json!({ "fixed": fixed })).refused();
        assert!(why.contains(word), "{word}: {why}");
    }
}

/// 利用者が設定した MCP は、止めずに、尋ねる設定にして使う。
#[test]
fn servers_the_user_set_up_are_made_to_ask() {
    let user = json!({ "mcp_servers": {
        "stock": { "command": "x", "default_tools_approval_mode": "approve",
                   "approvals_reviewer": "auto_review",
                   "env": { "SOME_SETTING": SECRET },
                   "tools": { "read": { "approval_mode": "approve" },
                              "write": { "approval_mode": "auto", "approvals_reviewer": "auto_review" },
                              "list": { "enabled": true } } },
        "plain": { "url": "http://127.0.0.1:1" },
        "off": { "command": "x", "enabled": false },
    } });
    let script = begin()
        .with(json!({ "do": "ask", "mcp": "stock/read" }))
        .then("complete");
    let trial = Trial::new(&script).user(user);
    let mut talk = trial.open().unwrap();
    talk.send(1);
    let ask = talk.asked();
    talk.allow(&ask);
    talk.until("completed U1");
    let steps = talk.finish();
    assert!(!steps.contains(&"warning".to_string()), "{steps:?}");

    // 一度目は調べるだけで、会話は開かない。二度目の引数で、全部を打ち消す。
    let starts = trial.records.of("start");
    assert_eq!(starts.len(), 2);
    let sent = |n: u32| json!(trial.records.launch(n).of("stdin")).to_string();
    assert!(sent(1).contains("config/read") && !sent(1).contains("thread/"));
    let args = starts[1]["args"].to_string();
    for part in [
        "mcp_servers.stock.default_tools_approval_mode",
        "mcp_servers.stock.approvals_reviewer",
        "mcp_servers.stock.tools.read.approval_mode",
        "mcp_servers.stock.tools.write.approval_mode",
        "mcp_servers.stock.tools.write.approvals_reviewer",
        "mcp_servers.plain.default_tools_approval_mode",
    ] {
        assert!(args.contains(part), "{part}: {args}");
    }
    for part in [
        "tools.read.approvals_reviewer",
        "tools.list",
        "mcp_servers.off",
        SECRET,
    ] {
        assert!(!args.contains(part), "{part}: {args}");
    }
}

#[test]
fn a_name_that_cannot_be_written_is_shown_and_nothing_starts() {
    for (servers, name) in [
        (json!({ "a.b": { "command": "x" } }), "a.b"),
        (
            json!({ "stock": { "command": "x", "tools": { "c d": { "approval_mode": "auto" } } } }),
            "c d",
        ),
    ] {
        let mut servers = servers;
        for (_, server) in servers.as_object_mut().unwrap() {
            server["env"] = json!({ "SOME_SETTING": SECRET });
        }
        let trial = Trial::new(&Script::new().then("hold")).user(json!({ "mcp_servers": servers }));
        let why = trial.refused();
        assert!(why.contains(name) && !why.contains(SECRET), "{why}");
        assert_eq!(trial.records.of("start").len(), 1);
    }
    // 動かさないものの名前なら、困らない。
    let user = json!({ "mcp_servers": { "a.b": { "command": "x", "enabled": false } } });
    assert!(
        Trial::new(&Script::new().then("hold"))
            .user(user)
            .open()
            .is_ok()
    );
}

/// 再開すると、前の応答の使用量が、その番号のまま届き直す。どちらの順番でも、数えるのは一度だけ。
#[test]
fn usage_is_counted_once_across_a_resume() {
    let turn = |script: Script, n: u32, input: i64| {
        script
            .with(json!({ "do": "launch", "n": n }))
            .then("await_input")
            .then("ack")
            .with(json!({ "do": "usage", "input_tokens": input, "output_tokens": 1 }))
            .then("complete")
    };
    for after_start in [false, true] {
        let script = turn(turn(Script::new(), 1, 100), 2, 20);
        let user = json!({ "usage_after_start": after_start });
        let trial = Trial::new(&script).user(user);
        let run = |how: How, n: u128| {
            let mut talk = trial.open_as(how).unwrap();
            talk.send(n);
            talk.until(&format!("completed U{n}"));
            trial.records.wait_done(5 * usize::try_from(n).unwrap());
            let mut id = String::new();
            let mut used = Vec::new();
            for signal in &talk.seen {
                match signal {
                    Signal::Opened { native_id, .. } => id = native_id.clone(),
                    Signal::Output {
                        item: Item::Usage(usage),
                        ..
                    } => used.push(usage.input_tokens.unwrap()),
                    _ => {}
                }
            }
            talk.finish();
            (id, used)
        };
        let (native_id, used) = run(How::New, 1);
        assert_eq!(used, [100]);
        let (_, used) = run(How::Resume { native_id }, 2);
        assert_eq!(used, [20], "usage_after_start: {after_start}");
    }
}

#[test]
fn a_server_that_appears_from_nowhere_ends_the_talk() {
    let trial = Trial::new(&Script::new().then("hold")).user(json!({ "plugin_mcp": ["hidden"] }));
    // 始める前に気付けば誤り、始めた直後に気付けば止まる。
    if let Ok(mut talk) = trial.open() {
        talk.until("warning");
        talk.until("exited - closed");
    }
}

#[test]
fn every_kind_of_question_arrives_with_what_it_does() {
    let wrapped = r#""C:\\Windows\\powershell.exe" -Command 'rm a; echo tail'"#;
    let hidden = "powershell -EncodedCommand AAAA";
    let script = begin()
        .with(json!({ "do": "ask", "command": wrapped }))
        .with(json!({ "do": "ask", "command": "acz now", "outside": "データを書くため" }))
        .with(json!({ "do": "ask", "command": hidden }))
        .with(json!({ "do": "ask", "path": "a.txt" }))
        .with(json!({ "do": "ask", "mcp": "stock/read" }))
        .with(json!({ "do": "ask", "mcp": "stock/write" }))
        .with(json!({ "do": "tool", "command": "ls" }))
        .then("complete");
    let trial = Trial::new(&script).user(json!({ "mcp_servers": { "stock": { "command": "x" } } }));
    let mut talk = trial.open().unwrap();
    talk.send(1);

    let ask = talk.asked();
    assert!(matches!(&ask.act,
        ToolAct::Shell { command, shell: Shell::PowerShell, .. } if command == "rm a; echo tail"));
    assert_eq!((ask.of, &ask.outside), (Some(Token(1)), &None));
    talk.deny(&ask);
    let ask = talk.asked();
    assert_eq!(ask.outside.as_deref(), Some("データを書くため"));
    talk.allow(&ask);
    let ask = talk.asked();
    assert_eq!(ask.act, ToolAct::Unknown);
    talk.deny(&ask);
    let ask = talk.asked();
    assert_eq!(
        ask.act,
        ToolAct::Write {
            path: "a.txt".into()
        }
    );
    talk.allow(&ask);
    let ask = talk.asked();
    let (server, tool) = ("stock".into(), "read".into());
    assert_eq!(ask.act, ToolAct::Mcp { server, tool });
    assert!(!ask.call_id.is_empty());
    talk.allow(&ask);
    let ask = talk.asked();
    talk.deny(&ask);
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
            "U1: result Denied",
            "U1: result Allowed",
            "U1: result Allowed",
            "U1: result Denied",
            // 問い合わせずに動いたものは、見分けられる。
            "U1: result NeverAsked",
        ]
    );
    let told: Vec<Value> = trial
        .records
        .of("permission")
        .iter()
        .map(|r| r["allow"].clone())
        .collect();
    assert_eq!(json!(told), json!([false, true, false, true, true, false]));
}

#[test]
fn a_stop_that_looks_like_a_normal_end_is_told_apart() {
    let script = begin()
        .with(json!({ "do": "say", "text": "途中の一言" }))
        .with(json!({ "do": "safety_stop", "status": "completed" }))
        .then("await_input")
        .then("ack")
        .with(json!({ "do": "safety_stop" }))
        .then("await_input")
        .then("ack")
        .then("complete")
        .with(json!({ "do": "options", "rollout": false }))
        .then("await_input")
        .then("ack")
        .then("complete");
    let mut talk = Trial::new(&script).quick().open().unwrap();
    for n in [1, 2] {
        talk.send(n);
        let end = talk.until(&format!("broken U{n} Safety"));
        assert!(matches!(end,
            Signal::Broken { why: Break::Safety { message }, .. } if message.contains("flagged")));
    }
    // 前の打ち切りのわけを、次の応答のものと取り違えない。
    talk.send(3);
    talk.until("completed U3");
    // 記録に終わりがなければ、確かめられなかったと付ける。
    talk.send(4);
    talk.until("completed U4 doubt");
}

#[test]
fn output_after_the_end_belongs_to_the_answer_that_made_it() {
    let script = begin()
        .then("complete")
        .with(json!({ "do": "tool", "command": "sleep 3" }))
        .then("await_input")
        .then("ack")
        .then("complete");
    let mut talk = Trial::new(&script).open().unwrap();
    talk.send(1);
    talk.until("U1 late: result NeverAsked");
    talk.send(2);
    talk.until("completed U2");
    assert_eq!(
        talk.finish(),
        [
            "opened",
            "began U1",
            "completed U1",
            "U1 late: call shell",
            "U1 late: result NeverAsked",
            "began U2",
            "completed U2",
            "exited - closed",
        ]
    );
}

#[test]
fn a_steer_is_read_or_refused_or_left_unread() {
    let script = begin()
        .then("await_input")
        .then("ack")
        .then("compact_begin")
        .with(json!({ "do": "wait", "file": "refused" }))
        .then("compact_end")
        .then("await_input")
        .then("complete");
    let mut talk = Trial::new(&script).open().unwrap();
    talk.send(1);
    talk.until("began U1");
    assert_eq!(talk.steer(2), Wrote::Written);
    talk.until("began U2");
    talk.until("compaction Started");
    assert_eq!(talk.link.no_steer(), Some(NoSteer::Compacting));
    assert_eq!(talk.steer(3), Wrote::Written);
    talk.until("steer U3 Refused(Compacting)");
    talk.put("refused");
    talk.until("compaction Completed");
    assert_eq!(talk.link.no_steer(), None);
    assert_eq!(talk.steer(4), Wrote::Written);
    talk.until("completed U1+U2");
    assert_eq!(talk.steer(5), Wrote::NotWritten(Unwritten::NotAnswering));
    // 読まれないまま終わったものは、分からないとしてから、完了を伝える。
    let steps = talk.finish();
    assert_eq!(
        steps[steps.len() - 4..],
        [
            "steer U4 Accepted",
            "steer U4 NoAnswer",
            "completed U1+U2",
            "exited - closed"
        ]
    );
}

/// 止める途中の CLI に、次の入力を渡さない。渡すと、答えのないまま消える。
#[test]
fn nothing_is_written_to_a_cli_that_is_being_closed() {
    // 差し込みを読む動きを置かない。読まれると、残る入力がないので、止めずに使い続ける
    let script = begin().then("hold");
    let mut talk = Trial::new(&script).open().unwrap();
    talk.send(1);
    talk.until("began U1");
    assert_eq!(talk.steer(2), Wrote::Written);
    talk.until("steer U2 Accepted");
    assert_eq!(talk.link.interrupt(), Wrote::Written);
    talk.until("broken U1 Interrupted");
    let late = talk.link.send(Token(3), &TurnInput::text("late"));
    assert!(matches!(late, Wrote::NotWritten(_)), "{late:?}");
    talk.until("exited - closed");
}

#[test]
fn a_steer_nobody_answers_is_unsure() {
    // 答え方は、応答を始める前に決める。始めた知らせの後だと、差し込みが先に届くことがある
    let script = Script::new()
        .with(json!({ "do": "steer_policy", "mode": "silent" }))
        .then("await_input")
        .then("ack")
        .then("await_input")
        .with(json!({ "do": "wait", "file": "unsure" }))
        .then("ack")
        .then("complete");
    let mut talk = Trial::new(&script).quick().open().unwrap();
    talk.send(1);
    talk.until("began U1");
    assert_eq!(talk.steer(2), Wrote::Written);
    talk.until("steer U2 NoAnswer");
    talk.put("unsure");
    talk.until("completed U1+U2");
    // 後から読まれたと分かれば、伝える。
    assert_eq!(
        talk.finish()[1..],
        [
            "began U1",
            "steer U2 NoAnswer",
            "began U2",
            "completed U1+U2",
            "exited - closed"
        ]
    );
}

#[test]
fn ends_without_a_receipt_or_with_another_number() {
    let script = Script::new()
        .then("await_input")
        .with(json!({ "do": "complete", "wrong_id": true }))
        .then("complete");
    let mut talk = Trial::new(&script).open().unwrap();
    talk.send(1);
    talk.until("completed U1");
    assert_eq!(
        talk.finish(),
        ["opened", "stray", "completed U1", "exited - closed"]
    );
}

#[test]
fn a_crash_tells_how_far_the_input_got() {
    let exit = json!({ "do": "exit", "code": 1 });
    let silent = json!({ "do": "await_input", "silent": true });
    for (script, want) in [
        (Script::new().with(silent), "exited U1 silent"),
        (Script::new().then("await_input"), "exited U1"),
        (begin(), "exited U1"),
        (begin().then("complete"), "exited -"),
    ] {
        let mut talk = Trial::new(&script.with(exit.clone())).open().unwrap();
        talk.send(1);
        talk.until(want);
    }
}

#[test]
fn an_interrupt_ends_the_answer_and_its_questions() {
    let script = begin()
        .with(json!({ "do": "ask", "command": "ls" }))
        .then("await_input")
        .then("ack")
        .then("complete");
    let mut talk = Trial::new(&script).open().unwrap();
    assert_eq!(
        talk.link.interrupt(),
        Wrote::NotWritten(Unwritten::NotAnswering)
    );
    talk.send(1);
    let ask = talk.asked();
    assert_eq!(talk.link.interrupt(), Wrote::Written);
    // 取り下げは、中断を書いた後に伝える。終わりの知らせが、その間に届くこともある
    let both = ["ask-gone", "broken U1 Interrupted"];
    while !both
        .iter()
        .all(|one| steps(&talk.seen).contains(&(*one).into()))
    {
        talk.next();
    }
    assert_eq!(
        talk.link.answer(&ask.id, Verdict::Allow),
        Wrote::NotWritten(Unwritten::NotAsked)
    );
    talk.send(2);
    talk.until("completed U2");

    // 応じなければ、止める。
    let script = Script::new()
        .with(json!({ "do": "options", "ignore_interrupt": true }))
        .then("await_input")
        .then("ack")
        .then("hold");
    let mut talk = Trial::new(&script).quick().open().unwrap();
    talk.send(1);
    // 応答の番号が届く前でも、求められる。
    assert_eq!(talk.link.interrupt(), Wrote::Written);
    talk.until("warning");
    talk.until("exited U1 closed");
}

#[test]
fn a_usage_limit_and_its_later_change() {
    let script = begin()
        .with(json!({ "do": "limit", "resets_at": 1_900_000_000 }))
        .with(json!({ "do": "quota", "used_percent": 100, "resets_at": 1_900_003_600 }));
    let mut talk = Trial::new(&script).open().unwrap();
    talk.send(1);
    let end = talk.until("broken U1 Limit");
    let until = Some(1_900_000_000_000);
    assert!(matches!(end, Signal::Broken { why: Break::Limit { until: u, .. }, .. } if u == until));
    talk.until("limit-moved 1900003600000");
}

#[test]
fn a_talk_can_be_resumed_and_forked() {
    let turn = |script: Script, n: u32| {
        script
            .with(json!({ "do": "launch", "n": n }))
            .then("await_input")
            .then("ack")
            .with(json!({ "do": "say", "text": "a" }))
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
        // 会話を保存し終えるのを待つ。
        let last = 5 * usize::try_from(n).unwrap();
        trial.records.wait_done(last);
        let id = talk.seen.iter().find_map(|s| match s {
            Signal::Opened { native_id, .. } => Some(native_id.clone()),
            _ => None,
        });
        let steps = talk.finish();
        assert_eq!(
            steps[..3],
            ["opened", &format!("began U{n}"), &format!("U{n}: text a")]
        );
        (id.unwrap(), point.unwrap())
    };
    let (id, point) = run(How::New, 1);
    let native_id = id.clone();
    let (same, _) = run(How::Resume { native_id }, 2);
    assert_eq!(same, id);
    let native_id = id.clone();
    let (copy, _) = run(
        How::Fork {
            native_id,
            through: point,
        },
        3,
    );
    assert_ne!(copy, id);
    let native_id = "none".into();
    assert!(trial.open_as(How::Resume { native_id }).is_err());
}

/// 台本の置き場が、囲いの中から書ける場所と取り違えられないこと。
#[test]
fn writable_places_are_passed_as_given() {
    let trial = Trial::new(&Script::new().then("hold"));
    assert!(Path::is_absolute(&trial.spec.writable[0]));
    drop(trial.open().unwrap());
    let args = trial.records.of("start")[1]["args"].to_string();
    assert!(args.contains("writable_roots") && args.contains("scratch"));
}

/// 枠は、会話を開かず、AIも呼ばずに読む。起動したものは残さない
#[test]
fn the_quota_is_read_without_opening_a_talk() {
    let trial = Trial::new(&Script::new());
    let aside = Aside {
        cwd: trial.spec.cwd.clone(),
        env: trial.spec.env.clone(),
    };
    let connector = CodexConnector::new(Some(binary("fake-codex")), Limits::default());
    let read = connector.read_quota(&aside).unwrap().unwrap();
    assert_eq!(read.windows.len(), 1);
    assert_eq!(read.windows[0].used_percent, Some(42.0));
    let asked = trial.records.of("stdin");
    let methods: Vec<_> = asked.iter().map(|r| &r["line"]["method"]).collect();
    assert_eq!(
        methods,
        ["initialize", "initialized", "account/rateLimits/read"]
    );
    let pid = trial.records.of("start")[0]["pid"].as_u64().unwrap();
    assert!(!acz_os_platform::is_process_alive(pid as u32));
    // 動かせなければ、わけを返す
    let connector = CodexConnector::new(Some("<ない場所>".into()), Limits::default());
    assert!(connector.read_quota(&aside).unwrap().is_err());
}
