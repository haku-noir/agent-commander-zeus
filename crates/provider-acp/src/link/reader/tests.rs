//! 実物の見本と同じ順番の知らせを読ませて、伝える合図の列を確かめる。

use super::*;
use crate::link::show::steps;

/// この会話の、架空の番号。
const SESSION: &str = "s1";

struct Talk {
    reader: AcpReader,
    now: Instant,
}

impl Talk {
    /// 会話を開く前。
    fn closed() -> Self {
        Self {
            reader: AcpReader::new(Setup {
                env: EnvVars::default(),
                cwd: "C:/work".into(),
                ask_limit: Duration::from_secs(23 * 3_600),
                interrupt_limit: Duration::from_secs(10),
            }),
            now: Instant::now(),
        }
    }

    fn new() -> Self {
        let mut talk = Self::closed();
        talk.reader.asking = true;
        let options = ConfigOptions::default();
        talk.reader.opened(SESSION.into(), &options);
        talk
    }

    /// U1 を送る。返すのは、要求の番号。
    fn sent() -> (Self, i64) {
        let mut talk = Self::new();
        let id = talk.send(1);
        (talk, id)
    }

    fn send(&mut self, n: u128) -> i64 {
        self.reader.prompt(Token(n), json!([])).unwrap().0
    }

    fn hear(&mut self, lines: &[Value]) -> Out {
        let mut all = Out::default();
        for line in lines {
            let out = self.reader.line(&line.to_string(), self.now);
            all.signals.extend(out.signals);
            all.replies.extend(out.replies);
            all.close |= out.close;
        }
        all
    }

    fn steps(&mut self, lines: &[Value]) -> Vec<String> {
        steps(&self.hear(lines).signals)
    }
}

fn in_session(session: &str, kind: &str, fields: Value) -> Value {
    let mut update = fields;
    update["sessionUpdate"] = json!(kind);
    json!({ "jsonrpc": "2.0", "method": "session/update",
            "params": { "sessionId": session, "update": update } })
}

fn update(kind: &str, fields: Value) -> Value {
    in_session(SESSION, kind, fields)
}

fn say(text: &str, message: &str) -> Value {
    let content = json!({ "type": "text", "text": text });
    update(
        "agent_message_chunk",
        json!({ "content": content, "messageId": message }),
    )
}

fn tool(kind: &str, call: &str, status: &str) -> Value {
    let raw = json!({ "CommandLine": "ls" });
    update(
        kind,
        json!({ "toolCallId": call, "name": "run_command", "kind": "execute", "status": status,
                "args": raw, "rawInput": raw }),
    )
}

fn used(used: i64, input: Option<i64>) -> Value {
    let mut fields = json!({ "used": used, "size": 1000 });
    if let Some(input) = input {
        fields["_meta"] = json!({ "antigravity": { "turnUsage": { "inputTokens": input } } });
    }
    update("usage_update", fields)
}

fn mode(name: &str) -> Value {
    let options = json!([{ "id": "mode", "currentValue": name }]);
    update("config_option_update", json!({ "configOptions": options }))
}

fn end(id: i64, reason: &str, input: Option<i64>) -> Value {
    let mut result = json!({ "stopReason": reason });
    if let Some(input) = input {
        result["usage"] = json!({ "inputTokens": input });
    }
    json!({ "jsonrpc": "2.0", "id": id, "result": result })
}

fn ask(id: &str, call: &str, options: Value) -> Value {
    let raw = json!({ "CommandLine": "ls" });
    json!({ "jsonrpc": "2.0", "id": id, "method": "session/request_permission", "params": {
        "sessionId": SESSION, "options": options, "toolCall": {
            "toolCallId": call, "name": "run_command", "kind": "execute", "status": "pending",
            "args": raw, "rawInput": raw } } })
}

fn once() -> Value {
    json!([{ "optionId": "allow", "kind": "allow_once" }, { "optionId": "deny", "kind": "reject_once" }])
}

fn ask_id(id: &str) -> AskId {
    AskId(json!(id).to_string())
}

/// 数えた入力のトークン。
fn counted(out: &Out) -> Vec<i64> {
    let usages = out.signals.iter().filter_map(|signal| match signal {
        Signal::Output {
            item: Item::Usage(usage),
            ..
        } => usage.input_tokens,
        _ => None,
    });
    usages.collect()
}

#[test]
fn a_whole_answer_in_the_real_order() {
    let (mut talk, id) = Talk::sent();
    // 入力のすぐ後に届く、設定や使用量（0）の知らせは、受領にしない。
    let quiet = [
        update("available_commands_update", json!({})),
        mode("default"),
        used(0, None),
        update("session_info_update", json!({ "title": "x" })),
    ];
    assert!(talk.steps(&quiet).is_empty());
    let out = talk.hear(&[
        used(100, Some(90)),
        tool("tool_call", "c1", "in_progress"),
        tool("tool_call_update", "c1", "pending"),
        ask("1", "c1", once()),
    ]);
    assert_eq!(
        steps(&out.signals),
        ["began U1", "U1: call run_command", "U1: ask run_command"]
    );
    let lines = talk.reader.answer(&ask_id("1"), &Verdict::Allow).unwrap();
    assert!(lines[0].contains(r#""optionId":"allow""#) && lines[0].contains(r#""id":"1""#));
    let out = talk.hear(&[
        tool("tool_call_update", "c1", "in_progress"),
        tool("tool_call_update", "c1", "completed"),
        say("答え", "step-3"),
        used(300, Some(290)),
        end(id, "end_turn", Some(290)),
    ]);
    assert_eq!(
        steps(&out.signals),
        ["U1: result Allowed", "U1: text 答え", "completed U1"]
    );
    // 応答の中では累計で届くので、最後に一度だけ数える。
    assert_eq!(counted(&out), [290]);
    assert!(matches!(out.signals.last(),
        Some(Signal::Completed { point: Some(at), doubt: None, .. }) if at == "step-3"));
}

#[test]
fn a_background_task_keeps_the_answer_open() {
    let (mut talk, id) = Talk::sent();
    assert_eq!(
        talk.steps(&[
            tool("tool_call", "c1", "in_progress"),
            say("始めました", "step-3"),
            tool("tool_call_update", "c1", "completed"),
            say("終わりました", "step-5"),
        ]),
        [
            "began U1",
            "U1: call run_command",
            "U1: text 始めました",
            "U1: result NeverAsked",
            "U1: text 終わりました",
        ]
    );
    // その間の二つ目の入力は、書かずに断る。
    assert_eq!(
        talk.reader.prompt(Token(2), json!([])).unwrap_err(),
        Unwritten::Busy
    );
    assert_eq!(talk.steps(&[end(id, "end_turn", None)]), ["completed U1"]);
    // 返事の後に届くものは、前の応答の記録に足す。
    let late = tool("tool_call_update", "c2", "completed");
    assert_eq!(talk.steps(&[late]), ["U1 late: result NeverAsked"]);
    let id = talk.send(2);
    let last = [say("b", "step-7"), end(id, "end_turn", None)];
    assert_eq!(
        talk.steps(&last),
        ["began U2", "U2: text b", "completed U2"]
    );
}

#[test]
fn what_is_told_again_on_a_resume_is_not_new() {
    let mut talk = Talk::closed();
    let (sender, _reply) = std::sync::mpsc::channel();
    let load = Call::Open(sender);
    let (id, _) = talk.reader.rpc.request("session/load", json!({}), load);
    let content = json!({ "type": "text", "text": "前の問い" });
    let out = talk.hear(&[
        update("user_message_chunk", json!({ "content": content })),
        say("前の答え", "step-1"),
        tool("tool_call", "c1", "completed"),
        say("前の答えの続き", "step-4"),
        update("session_info_update", json!({ "title": "x" })),
        json!({ "id": id, "result": { "configOptions": [{ "id": "mode", "currentValue": "default" }] } }),
    ]);
    assert!(out.signals.is_empty(), "{:?}", out.signals);
    assert_eq!(talk.reader.replayed(), Some("step-4"));
    talk.reader
        .opened(SESSION.into(), &ConfigOptions::default());
    // 開いた後に、前の応答の量が届く（`r-prompt` の順番）。文脈の量だけを伝える。
    let id = talk.send(1);
    let out = talk.hear(&[used(13_477, None)]);
    assert!(counted(&out).is_empty());
    assert!(steps(&out.signals).is_empty());
    let out = talk.hear(&[
        say("B", "step-6"),
        used(13_808, Some(13_730)),
        end(id, "end_turn", Some(13_730)),
    ]);
    assert_eq!(counted(&out), [13_730]);
}

#[test]
fn a_mode_that_stops_asking_ends_the_talk() {
    for change in [
        mode("auto"),
        update(
            "current_mode_update",
            json!({ "currentModeId": "accept-edits" }),
        ),
    ] {
        let mut talk = Talk::new();
        let out = talk.hear(&[mode("default"), change]);
        assert_eq!(steps(&out.signals), ["warning"]);
        assert!(out.close);
    }
    // 確かめる前の知らせでは止めない。確かめた返事のすぐ後からは見る。
    let mut talk = Talk::closed();
    assert!(!talk.hear(&[mode("auto")]).close);
    let (sender, _reply) = std::sync::mpsc::channel();
    let set = Call::Open(sender);
    let (id, _) = talk.reader.rpc.request("x", json!({}), set);
    let options = json!([{ "id": "mode", "currentValue": "default" }]);
    let reply = json!({ "id": id, "result": { "configOptions": options } });
    assert!(!talk.hear(&[reply]).close);
    assert!(talk.hear(&[mode("auto")]).close);
}

#[test]
fn only_a_choice_that_works_once_is_taken() {
    let answer = |options: Value, verdict: &Verdict| {
        let (mut talk, _) = Talk::sent();
        talk.hear(&[ask("1", "c1", options)]);
        let line = talk.reader.answer(&ask_id("1"), verdict).unwrap().remove(0);
        serde_json::from_str::<Value>(&line).unwrap()["result"]["outcome"].clone()
    };
    let deny = Verdict::Deny {
        reason: String::new(),
    };
    let picked = |id: &str| json!({ "outcome": "selected", "optionId": id });
    let cancelled = json!({ "outcome": "cancelled" });
    assert_eq!(answer(once(), &Verdict::Allow), picked("allow"));
    assert_eq!(answer(once(), &deny), picked("deny"));
    // 「いつも許可」しかなければ、許可しない。
    let always = json!([{ "optionId": "a", "kind": "allow_always" }]);
    assert_eq!(answer(always.clone(), &Verdict::Allow), cancelled);
    assert_eq!(answer(always, &deny), cancelled);
    let never = json!([{ "optionId": "n", "kind": "reject_always" }]);
    assert_eq!(answer(never, &deny), picked("n"));
}

#[test]
fn a_question_with_no_answer_running_is_still_delivered() {
    let mut talk = Talk::new();
    assert_eq!(
        talk.steps(&[ask("1", "c1", once())]),
        ["-: ask run_command"]
    );
    // 同じ呼び出しでも、もう一度来たら尋ねる。
    talk.reader.answer(&ask_id("1"), &Verdict::Allow).unwrap();
    assert_eq!(
        talk.steps(&[ask("2", "c1", once())]),
        ["-: ask run_command"]
    );
    // 長く答えがなければ、拒否で答える。
    let out = talk.reader.tick(talk.now + Duration::from_secs(23 * 3_600));
    assert_eq!(steps(&out.signals), ["ask-gone"]);
    assert!(out.replies[0].contains("deny"));
    // 引き受けていない要求には、誤りを返す。
    let read = json!({ "id": 9, "method": "fs/read_text_file", "params": {} });
    let out = talk.hear(&[read]);
    assert_eq!(steps(&out.signals), ["unknown fs/read_text_file"]);
    assert!(out.replies[0].contains("error"));
}

#[test]
fn an_interrupt_takes_back_the_questions() {
    let (mut talk, id) = Talk::sent();
    talk.hear(&[ask("1", "c1", once())]);
    let line = talk.reader.interrupt(talk.now).unwrap();
    assert!(line.contains("session/cancel") && line.contains(SESSION));
    // 求めた時点で、もう答えられない。
    assert!(talk.reader.answer(&ask_id("1"), &Verdict::Allow).is_none());
    let out = talk.reader.give_up_asks();
    assert_eq!(steps(&out.signals), ["ask-gone"]);
    assert!(out.replies[0].contains("cancelled"));
    // その後に届いた問い合わせは、渡さずに取り消す。渡すと、止めたはずの道具が動く。
    let out = talk.hear(&[ask("2", "c1", once()), ask("3", "c2", once())]);
    assert!(out.signals.is_empty(), "{:?}", out.signals);
    assert!(out.replies.iter().all(|line| line.contains("cancelled")));
    // 別のエージェントの会話からの分は、渡し続ける。
    let mut other = ask("4", "k1", once());
    other["params"]["sessionId"] = json!("s2");
    assert_eq!(talk.steps(&[other]), ["U1: ask run_command"]);
    assert_eq!(
        talk.steps(&[
            tool("tool_call_update", "c1", "failed"),
            tool("tool_call_update", "c2", "failed"),
            end(id, "cancelled", None)
        ]),
        [
            "U1: result Denied",
            "U1: result Denied",
            "broken U1 Interrupted"
        ]
    );
    assert!(talk.reader.answer(&ask_id("4"), &Verdict::Allow).is_some());
    // 次の応答では、また尋ねる。
    let id = talk.send(2);
    let asked = talk.steps(&[ask("5", "c3", once())]);
    assert_eq!(asked, ["began U2", "U2: ask run_command"]);
    talk.hear(&[end(id, "end_turn", None)]);
    assert_eq!(talk.reader.next_deadline(), None);
    assert_eq!(
        talk.reader.interrupt(talk.now),
        Err(Unwritten::NotAnswering)
    );
    // 取り下げを伝える前に終わりが届いても、取り下げが先。二度は伝えない。
    let (mut talk, id) = Talk::sent();
    talk.hear(&[ask("6", "c4", once())]);
    talk.reader.interrupt(talk.now).unwrap();
    assert_eq!(
        talk.steps(&[end(id, "cancelled", None)]),
        ["ask-gone", "broken U1 Interrupted"]
    );
    assert!(talk.reader.give_up_asks().signals.is_empty());
    // 結果が来なければ、止める。
    let (mut talk, _) = Talk::sent();
    talk.reader.interrupt(talk.now).unwrap();
    assert!(talk.reader.tick(talk.now + Duration::from_secs(10)).close);
}

#[test]
fn the_ends_are_told_apart() {
    for (reason, want) in [
        ("cancelled", "broken U1 Interrupted"),
        ("max_tokens", "broken U1 CutShort"),
        ("max_turn_requests", "broken U1 CutShort"),
        ("refusal", "broken U1 Refused"),
        ("brand_new", "broken U1 Failed"),
        // 何も出さない完了は、そのまま信じない。
        ("end_turn", "completed U1 doubt"),
    ] {
        let (mut talk, id) = Talk::sent();
        assert_eq!(talk.steps(&[end(id, reason, None)]), [want]);
    }
    // 圧縮のように、何も言わなくても、使った量が出ていれば動いている。
    let (mut talk, id) = Talk::sent();
    assert_eq!(
        talk.steps(&[used(20, Some(9)), end(id, "end_turn", Some(9))]),
        ["completed U1"]
    );
    let error = |id: i64, code: i64, message: &str| {
        json!({ "id": id, "error": { "code": code, "message": message,
                "data": { "resetsAt": 1_900_000_000 } } })
    };
    let (mut talk, id) = Talk::sent();
    // 失敗しても、途中までに使った分は数える。
    let out = talk.hear(&[used(9, Some(5)), error(id, -32603, "Internal error")]);
    assert_eq!(steps(&out.signals), ["broken U1 Failed"]);
    assert_eq!(counted(&out), [5]);
    let (mut talk, id) = Talk::sent();
    let out = talk.hear(&[error(id, 429, "Too many requests")]);
    assert_eq!(steps(&out.signals), ["broken U1 Limit"]);
    let (mut talk, id) = Talk::sent();
    let out = talk.hear(&[error(id, -32000, "RESOURCE_EXHAUSTED: quota")]);
    assert!(matches!(
        out.signals.as_slice(),
        [Signal::Broken {
            why: Break::Limit {
                until: Some(1_900_000_000_000),
                ..
            },
            ..
        }]
    ));
}

#[test]
fn a_reply_with_another_number_ends_nothing() {
    let (mut talk, id) = Talk::sent();
    assert_eq!(
        talk.steps(&[end(id + 1000, "end_turn", None), say("a", "m")]),
        ["unknown reply", "began U1", "U1: text a"]
    );
    assert_eq!(talk.steps(&[end(id, "end_turn", None)]), ["completed U1"]);
}

#[test]
fn another_agent_and_unknown_notices_are_kept_apart() {
    let (mut talk, _) = Talk::sent();
    let content = json!({ "type": "text", "text": "下" });
    let image = json!({ "content": { "type": "image" } });
    assert_eq!(
        talk.steps(&[
            in_session("s2", "agent_message_chunk", json!({ "content": content })),
            update("brand_new", json!({})),
            json!({ "method": "brand/new", "params": {} }),
            update("agent_message_chunk", image),
        ]),
        [
            "U1: nested 下",
            "unknown session/update/brand_new",
            "unknown brand/new",
            "began U1",
            "unknown agent_message_chunk",
        ]
    );
    let out = talk.reader.line("not json", talk.now);
    assert_eq!(steps(&out.signals), ["unknown text"]);
}

#[test]
fn only_what_follows_the_input_counts_as_having_spoken() {
    let exit = || Exit {
        code: Some(1),
        closed: false,
        complete: true,
        stderr: String::new(),
    };
    let end = |lines: &[Value]| {
        let (mut talk, _) = Talk::sent();
        talk.hear(lines);
        steps(&talk.reader.exit(exit()).signals).pop().unwrap()
    };
    assert_eq!(end(&[]), "exited U1 silent");
    assert_eq!(end(&[mode("default"), used(0, None)]), "exited U1 silent");
    // 量が増えていれば、モデルが動いている。
    assert_eq!(end(&[used(10, Some(9))]), "exited U1");
    assert_eq!(end(&[say("a", "m")]), "exited U1");
    let title = update("session_info_update", json!({ "title": "x" }));
    assert_eq!(end(&[title]), "exited U1");
    // こちらが止めたか、中断を求めた。読んだ後に、出す前に止まっただけかもしれない。
    let (mut talk, _) = Talk::sent();
    let closed = Exit {
        closed: true,
        ..exit()
    };
    assert_eq!(
        steps(&talk.reader.exit(closed).signals),
        ["exited U1 closed"]
    );
    let (mut talk, _) = Talk::sent();
    talk.reader.interrupt(talk.now).unwrap();
    assert_eq!(steps(&talk.reader.exit(exit()).signals), ["exited U1"]);
}

// ---- 応答の外に残っているもの ----

impl Talk {
    /// 会話を開いたときの知らせまで済ませる。
    fn watched() -> Self {
        let mut talk = Self::new();
        let mut first = Out::default();
        talk.reader.tell_left(&mut first);
        assert_eq!(first.signals, [Signal::Background(Leftover::NOTHING)]);
        talk
    }

    fn left(&mut self, lines: &[Value]) -> Vec<String> {
        let shown = self.hear(lines).signals;
        let shown = shown.iter().map(crate::link::show::show);
        shown.filter(|s| s.starts_with("background")).collect()
    }
}

fn used_tool(name: &str, call: &str, status: &str, raw: Value) -> Value {
    let kind = if status == "in_progress" {
        "tool_call"
    } else {
        "tool_call_update"
    };
    let fields = json!({ "toolCallId": call, "name": name, "kind": "execute", "status": status,
                         "args": raw, "rawInput": raw });
    update(kind, fields)
}

/// 見本の形：`IsDaemon` が偽のコマンドは、終わるまで応答が終わらない。真なら、終わったか分からない
#[test]
fn nothing_is_left_after_an_answer_unless_a_daemon_was_started() {
    for (daemon, told) in [(false, None), (true, Some("background ?"))] {
        let mut talk = Talk::watched();
        let id = talk.send(1);
        let raw = json!({ "CommandLine": "x", "IsDaemon": daemon, "WaitMsBeforeAsync": 500 });
        let lines = [
            used_tool("run_command", "c", "in_progress", raw.clone()),
            used_tool("run_command", "c", "completed", raw),
        ];
        assert!(talk.left(&lines).is_empty());
        let told: Vec<&str> = told.into_iter().collect();
        assert_eq!(talk.left(&[end(id, "end_turn", None)]), told);
        // 次の応答が終わっても、分からないまま
        let id = talk.send(2);
        assert!(talk.left(&[end(id, "end_turn", None)]).is_empty());
    }
}

/// 終わりの知らせが来ないまま応答が終わった道具は、動いているか分からない
#[test]
fn a_tool_without_an_end_is_not_taken_for_nothing() {
    let mut talk = Talk::watched();
    let id = talk.send(1);
    let raw = json!({ "CommandLine": "x" });
    let begin = used_tool("run_command", "c", "in_progress", raw.clone());
    assert_eq!(
        talk.left(&[begin, end(id, "cancelled", None)]),
        ["background ?"]
    );
    let done = used_tool("run_command", "c", "failed", raw);
    assert_eq!(talk.left(&[done]), ["background 0"]);
}

#[test]
fn a_schedule_is_a_booking() {
    let mut talk = Talk::watched();
    let id = talk.send(1);
    let raw = json!({ "x": 1 });
    let lines = [
        used_tool("schedule", "c", "in_progress", raw.clone()),
        used_tool("schedule", "c", "completed", raw),
        end(id, "end_turn", None),
    ];
    assert_eq!(talk.left(&lines), ["background 0 booked"]);
    // 命令として頼んだとき
    let mut talk = Talk::watched();
    let prompt = json!([{ "type": "text", "text": "/schedule 毎朝、確かめて" }]);
    let id = talk.reader.prompt(Token(1), prompt).unwrap().0;
    let left = talk.left(&[end(id, "end_turn", None)]);
    assert_eq!(left, ["background 0 booked"]);
}

/// 分岐に使う位置は、最後の発言だけ。後に考えや別の知らせが続いたら、使わない。
#[test]
fn the_point_of_a_fork_is_the_last_thing_said() {
    let content = json!({ "type": "text", "text": "考え" });
    let thought = update("agent_thought_chunk", json!({ "content": content }));
    let (mut talk, id) = Talk::sent();
    let out = talk.hear(&[
        say("答え", "step-1"),
        thought.clone(),
        end(id, "end_turn", None),
    ]);
    // 考えの途中は、会話には出さない。
    assert_eq!(
        steps(&out.signals),
        ["began U1", "U1: text 答え", "completed U1"]
    );
    assert!(matches!(
        out.signals.last(),
        Some(Signal::Completed { point: None, .. })
    ));
    // 流し直された履歴も、発言で終わっていなければ、位置がない。
    for after in [
        update("user_message_chunk", json!({ "content": content })),
        thought,
    ] {
        let mut talk = Talk::closed();
        talk.hear(&[say("前の答え", "step-1"), after]);
        assert_eq!(talk.reader.replayed(), None);
    }
}

#[test]
fn one_time_options_are_preferred_and_nothing_is_invented() {
    let options = json!([
        { "optionId": "always", "kind": "allow_always" },
        { "optionId": "once", "kind": "allow_once" },
        { "optionId": "no", "kind": "reject_once" },
    ]);
    assert_eq!(choose_option(&options, true).as_deref(), Some("once"));
    assert_eq!(choose_option(&options, false).as_deref(), Some("no"));
    let only_allow = json!([{ "optionId": "always", "kind": "allow_always" }]);
    assert_eq!(choose_option(&only_allow, true).as_deref(), Some("always"));
    assert_eq!(
        choose_option(&only_allow, false),
        None,
        "拒否の選択肢が無ければ選ばない"
    );
    assert_eq!(choose_option(&Value::Null, true), None);
}
