//! 実物の見本と同じ順番の知らせを読ませて、伝える合図の列を確かめる。

use std::sync::atomic::{AtomicU64, Ordering};

use acz_provider_traits::link::token_text;

use super::*;
use crate::link::report::unknown_quota;
use crate::link::show::steps;

const HOUR: Duration = Duration::from_secs(3_600);

struct Talk {
    reader: ClaudeReader,
    now: Instant,
}

impl Talk {
    fn new() -> Self {
        Self::forked_from(None)
    }

    fn forked_from(parent: Option<&str>) -> Self {
        let next = AtomicU64::new(100);
        let reader = ClaudeReader::new(Setup {
            new_token: Arc::new(move || Token(u128::from(next.fetch_add(1, Ordering::SeqCst) + 1))),
            env: EnvVars::default(),
            effort: None,
            parent: parent.map(String::from),
            quota: Arc::new(Mutex::new(unknown_quota())),
            ask_limit: 23 * HOUR,
            interrupt_limit: Duration::from_secs(10),
        });
        Self {
            reader,
            now: Instant::now(),
        }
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

    fn send(&mut self, n: u128) -> bool {
        self.reader.admit(Token(n)).unwrap()
    }

    fn steer(&mut self, n: u128) {
        self.reader.admit_steer(Token(n)).unwrap();
    }

    /// U1 を送り、始まったところまで進める。
    fn started() -> Self {
        let mut talk = Self::new();
        talk.send(1);
        assert_eq!(
            talk.steps(&[life(1, "queued"), life(1, "started"), requesting(&[1])]),
            ["began U1"]
        );
        talk
    }
}

fn ids(tokens: &[u128]) -> Value {
    tokens.iter().map(|n| token_text(Token(*n))).collect()
}

fn life(n: u128, state: &str) -> Value {
    json!({ "type": "command_lifecycle", "command_uuid": token_text(Token(n)), "state": state })
}

fn init(id: &str) -> Value {
    json!({ "type": "system", "subtype": "init", "session_id": id, "model": "m" })
}

fn requesting(tokens: &[u128]) -> Value {
    let mut line = json!({ "type": "system", "subtype": "status", "status": "requesting" });
    if !tokens.is_empty() {
        line["user_message_uuids"] = ids(tokens);
    }
    line
}

fn result(tokens: &[u128]) -> Value {
    let mut line = json!({ "type": "result", "subtype": "success", "is_error": false,
        "result": "ok", "stop_reason": "end_turn", "terminal_reason": "completed" });
    match tokens.is_empty() {
        true => line["origin"] = json!({ "kind": "task-notification" }),
        false => line["user_message_uuids"] = ids(tokens),
    }
    line
}

fn aborted(tokens: &[u128]) -> Value {
    let mut line = result(tokens);
    line["subtype"] = json!("error_during_execution");
    line["is_error"] = json!(true);
    line["terminal_reason"] = json!("aborted_streaming");
    line
}

fn delta(text: &str) -> Value {
    json!({ "type": "stream_event", "parent_tool_use_id": null, "event": {
        "type": "content_block_delta", "delta": { "type": "text_delta", "text": text } } })
}

fn assistant(block: Value) -> Value {
    json!({ "type": "assistant", "parent_tool_use_id": null, "uuid": "point-1",
            "message": { "content": [block] } })
}

fn tool_use(call: &str) -> Value {
    assistant(json!({ "type": "tool_use", "id": call, "name": "Bash",
                      "input": { "command": "ls" } }))
}

fn tool_result(call: &str) -> Value {
    json!({ "type": "user", "parent_tool_use_id": null, "message": { "content": [
        { "type": "tool_result", "tool_use_id": call, "content": "a" }] } })
}

fn replay(n: u128) -> Value {
    json!({ "type": "user", "uuid": token_text(Token(n)), "isReplay": true,
            "message": { "content": "x" } })
}

fn hook(request: &str, call: &str, command: &str) -> Value {
    json!({ "type": "control_request", "request_id": request, "request": {
        "subtype": "hook_callback", "callback_id": "acz-pre-tool-use", "tool_use_id": call,
        "input": { "hook_event_name": "PreToolUse", "tool_name": "Bash",
                   "tool_input": { "command": command }, "tool_use_id": call } } })
}

fn can_use(request: &str, call: &str, command: &str) -> Value {
    json!({ "type": "control_request", "request_id": request, "request": {
        "subtype": "can_use_tool", "tool_name": "Bash", "input": { "command": command },
        "tool_use_id": call } })
}

fn reply_of(line: &str) -> Value {
    serde_json::from_str::<Value>(line).unwrap()["response"].clone()
}

#[test]
fn a_steer_left_unread_is_carried_into_the_next_answer() {
    let mut talk = Talk::new();
    talk.send(1);
    assert_eq!(
        talk.steps(&[
            life(1, "queued"),
            life(1, "started"),
            init("s"),
            requesting(&[1]),
            replay(1),
            delta("最後の"),
        ]),
        ["began U1", "opened", "U1: text 最後の"]
    );
    talk.steer(2);
    assert_eq!(
        talk.steps(&[
            life(2, "queued"),
            delta("文章"),
            assistant(json!({ "type": "text", "text": "最後の文章" })),
            result(&[1]),
            life(1, "completed"),
            life(2, "started"),
            requesting(&[2]),
            replay(2),
            delta("続き"),
            result(&[2]),
            life(2, "completed"),
        ]),
        [
            "steer U2 Accepted",
            "U1: text 文章",
            "completed U1 unread U2",
            "began U2",
            "U2: text 続き",
            "completed U2",
        ]
    );
}

#[test]
fn a_steer_not_yet_taken_in_is_still_reported_as_unread() {
    let mut talk = Talk::started();
    talk.steer(2);
    // 預かったという知らせより先に、応答が終わった。
    assert_eq!(talk.steps(&[result(&[1])]), ["completed U1 unread U2"]);
    assert_eq!(
        talk.steps(&[life(2, "queued"), life(2, "started"), result(&[2])]),
        ["steer U2 Accepted", "began U2", "completed U2"]
    );
    // 終わりを伝えた後の差し込みは、書かない。
    assert_eq!(
        talk.reader.admit_steer(Token(3)),
        Err(Unwritten::NotAnswering)
    );
}

#[test]
fn steers_are_read_together_or_in_part() {
    let mut talk = Talk::started();
    talk.steer(2);
    talk.steer(3);
    talk.steer(4);
    // 実物は、道具が終わると、折り返しを `started` より先に出す。
    assert_eq!(
        talk.steps(&[
            life(2, "queued"),
            life(3, "queued"),
            tool_result("t0"),
            replay(2),
            life(2, "started"),
            requesting(&[1, 2]),
            life(2, "completed"),
            result(&[1, 2]),
            life(3, "started"),
            requesting(&[3]),
            result(&[3]),
            life(4, "started"),
            result(&[4]),
        ]),
        [
            "steer U2 Accepted",
            "steer U3 Accepted",
            "U1: result NeverAsked",
            "began U2",
            "completed U1+U2 unread U3+U4",
            "began U3",
            "completed U3 unread U4",
            "began U4",
            "completed U4",
        ]
    );
}

#[test]
fn an_answer_nobody_asked_for_is_announced_before_its_questions() {
    let mut talk = Talk::started();
    talk.hear(&[result(&[1])]);
    let out = talk.hear(&[
        json!({ "type": "system", "subtype": "task_notification", "task_id": "x" }),
        init("s"),
        requesting(&[]),
        tool_use("t1"),
        hook("h1", "t1", "ls"),
    ]);
    assert_eq!(
        steps(&out.signals),
        ["opened", "self-began S1", "S1: call Bash", "S1: ask Bash"]
    );
    let doors = talk
        .reader
        .answer_ask(&AskId("h1".into()), &Verdict::Allow)
        .unwrap();
    assert_eq!(doors.len(), 1);
    assert_eq!(
        talk.steps(&[
            tool_result("t1"),
            requesting(&[]),
            tool_use("t2"),
            can_use("c2", "t2", "ls"),
            result(&[]),
        ]),
        [
            "S1: result Allowed",
            "S1: call Bash",
            "S1: ask Bash",
            "ask-gone",
            "completed S1",
        ]
    );
}

#[test]
fn every_way_an_answer_can_start_alone_is_noticed() {
    // 要求の知らせがなくても、文章か道具で分かる。
    for first in [delta("a"), tool_use("t1")] {
        assert_eq!(Talk::new().steps(&[first])[0], "self-began S1");
    }
    // CLI が自分で付けた番号（予約した起動など）で始まるもの。
    assert_eq!(
        Talk::new().steps(&[life(77, "started"), requesting(&[77]), result(&[77])]),
        ["self-began S1", "began U77", "completed S1+U77"]
    );
    // 失敗で終わったときも、規則が知っている番号で伝える。
    for seen in [requesting(&[77]), requesting(&[])] {
        let steps = Talk::new().steps(&[seen, aborted(&[77])]);
        assert_eq!(steps.last().unwrap(), "broken S1 Interrupted");
        assert_eq!(steps.iter().filter(|s| s.starts_with("self")).count(), 1);
    }
    // 要求の知らせと、終わりの番号が食い違っても、終わりは見落とさない。
    assert_eq!(
        Talk::new().steps(&[requesting(&[]), result(&[78])]),
        ["self-began S1", "completed S1+U78"]
    );
}

#[test]
fn built_in_tools_are_told_from_those_that_reach_outside() {
    let act = |tool: &str, input: Value| act_of(tool, &input, "t1");
    for name in ["TodoWrite", "ToolSearch", "Skill"] {
        assert_eq!(act(name, json!({})), ToolAct::Inner { name: name.into() });
    }
    let url = Some("https://example.com/".to_string());
    assert_eq!(act("WebFetch", json!({ "url": url })), ToolAct::Web { url });
    assert_eq!(
        act("WebSearch", json!({ "query": "x" })),
        ToolAct::Web { url: None }
    );
    // 行き先を読めないものと、知らない道具は、分からないまま。
    for (tool, input) in [
        ("WebFetch", json!({})),
        ("WebFetch", json!({ "url": 1 })),
        ("Task", json!({})),
        ("Agent", json!({})),
        ("CronCreate", json!({})),
        ("ScheduleWakeup", json!({})),
        ("EnterPlanMode", json!({})),
        ("AskUserQuestion", json!({})),
        ("Artifact", json!({})),
        ("todowrite", json!({})),
        ("SomethingNew", json!({ "url": "https://example.com" })),
    ] {
        assert_eq!(act(tool, input), ToolAct::Unknown, "{tool}");
    }
}

#[test]
fn a_question_with_no_known_answer_is_still_delivered() {
    let mut talk = Talk::new();
    assert_eq!(
        talk.steps(&[hook("h1", "t1", "ls"), can_use("c1", "", "ls")]),
        ["-: ask Bash", "-: ask Bash"]
    );
    // 道具の名前さえ読めなくても、届ける。
    let bare = json!({ "type": "control_request", "request_id": "c2",
                       "request": { "subtype": "can_use_tool" } });
    let out = talk.hear(&[bare]);
    let [Signal::Ask(ask)] = out.signals.as_slice() else {
        panic!("{:?}", out.signals)
    };
    assert_eq!((ask.of, &ask.act), (None, &ToolAct::Unknown));
    // 答え方の分からない要求には、誤りを返す。
    let odd = json!({ "type": "control_request", "request_id": "x",
                      "request": { "subtype": "new_thing" } });
    let out = talk.hear(&[odd]);
    assert_eq!(steps(&out.signals), ["unknown control_request/new_thing"]);
    assert_eq!(reply_of(&out.replies[0])["subtype"], "error");
}

#[test]
fn a_background_question_outlives_a_finished_answer() {
    let mut talk = Talk::started();
    let mut background = can_use("c1", "t1", "ls");
    background["request"]["agent_id"] = json!("a1");
    let mut from = tool_use("t1");
    from["agent_id"] = json!("a1");
    from["parent_tool_use_id"] = json!("ended");
    talk.hear(&[from]);
    assert_eq!(
        talk.steps(&[background, can_use("c2", "t2", "ls"), result(&[1])]),
        ["U1: ask Bash", "U1: ask Bash", "ask-gone", "completed U1"]
    );
    assert!(
        talk.reader
            .answer_ask(&AskId("c1".into()), &Verdict::Allow)
            .is_some()
    );
    assert!(
        talk.reader
            .answer_ask(&AskId("c2".into()), &Verdict::Allow)
            .is_none()
    );
}

#[test]
fn an_input_that_crosses_a_self_started_answer_is_not_lost() {
    // 始まったことを知っていれば、その後に回す。
    let mut talk = Talk::new();
    talk.hear(&[requesting(&[])]);
    assert!(talk.send(1));
    assert_eq!(talk.reader.admit(Token(2)), Err(Unwritten::Busy));
    assert_eq!(
        talk.steps(&[
            life(1, "queued"),
            delta("裏"),
            result(&[]),
            life(1, "started"),
            requesting(&[1]),
            result(&[1]),
        ]),
        ["S1: text 裏", "completed S1", "began U1", "completed U1"]
    );
    // 知らずに書いて、その応答の中で読まれた。
    let mut talk = Talk::new();
    assert!(!talk.send(1));
    assert_eq!(
        talk.steps(&[
            requesting(&[]),
            life(1, "queued"),
            life(1, "started"),
            requesting(&[1]),
            result(&[1]),
        ]),
        ["self-began S1", "began U1", "completed S1+U1"]
    );
}

#[test]
fn older_versions_are_read_by_the_numbers_they_have() {
    // `command_lifecycle` がない。
    let mut talk = Talk::new();
    talk.send(1);
    assert_eq!(
        talk.steps(&[requesting(&[1]), replay(1), result(&[1])]),
        ["began U1", "completed U1"]
    );
    // 折り返ししかない。番号のない終わりでも、入力は終わる。
    let mut talk = Talk::new();
    talk.send(1);
    assert_eq!(
        talk.steps(&[requesting(&[]), replay(1), result(&[])]),
        ["self-began S1", "began U1", "completed S1+U1"]
    );
    // 受領がないまま終わった。
    let mut talk = Talk::new();
    talk.send(1);
    assert_eq!(talk.steps(&[result(&[1])]), ["completed U1"]);
}

#[test]
fn an_end_with_another_number_changes_nothing() {
    let mut talk = Talk::started();
    assert_eq!(
        talk.steps(&[result(&[9]), delta("a"), result(&[1]), result(&[1])]),
        ["stray", "U1: text a", "completed U1", "stray"]
    );
    // 番号のない終わりは、入力の終わりにしない。
    let mut talk = Talk::started();
    assert_eq!(
        talk.steps(&[result(&[]), requesting(&[]), result(&[1])]),
        ["stray", "self-began S1", "completed S1+U1"]
    );
}

#[test]
fn an_interrupt_closes_only_when_something_would_start_again() {
    let mut talk = Talk::started();
    talk.reader.interrupt(talk.now).unwrap();
    let out = talk.hear(&[aborted(&[1]), life(1, "cancelled")]);
    assert_eq!(steps(&out.signals), ["broken U1 Interrupted"]);
    assert!(!out.close);
    assert_eq!(talk.reader.next_deadline(), None);
    assert_eq!(
        talk.reader.interrupt(talk.now),
        Err(Unwritten::NotAnswering)
    );

    // 読まれていない差し込みが残っている。
    let mut talk = Talk::started();
    talk.steer(2);
    talk.reader.interrupt(talk.now).unwrap();
    assert!(talk.hear(&[life(2, "queued"), aborted(&[1])]).close);

    // CLI が捨てたと言えば、残っていない。読まれたかは分からないとする。
    let mut talk = Talk::started();
    talk.steer(2);
    talk.reader.interrupt(talk.now).unwrap();
    let out = talk.hear(&[life(2, "queued"), life(2, "cancelled"), aborted(&[1])]);
    assert_eq!(
        steps(&out.signals),
        [
            "steer U2 Accepted",
            "steer U2 NoAnswer",
            "broken U1 Interrupted"
        ]
    );
    assert!(!out.close);

    // 自分から始まった応答を止めたときに、まだ始まっていない入力がある。
    let mut talk = Talk::new();
    talk.hear(&[requesting(&[])]);
    talk.send(1);
    talk.reader.interrupt(talk.now).unwrap();
    let out = talk.hear(&[life(1, "queued"), aborted(&[])]);
    assert_eq!(steps(&out.signals), ["broken S1 Interrupted"]);
    assert!(out.close);

    // 結果が来ない。
    let mut talk = Talk::started();
    talk.reader.interrupt(talk.now).unwrap();
    let limit = talk.now + Duration::from_secs(10);
    assert_eq!(talk.reader.next_deadline(), Some(limit));
    assert!(!talk.reader.tick(talk.now).close);
    assert!(talk.reader.tick(limit).close);
}

#[test]
fn an_interrupt_drops_the_open_questions() {
    let mut talk = Talk::started();
    talk.hear(&[tool_use("t1"), hook("h1", "t1", "ls")]);
    talk.reader.interrupt(talk.now).unwrap();
    // 求めた時点で、もう答えられない。
    let yes = talk.reader.answer_ask(&AskId("h1".into()), &Verdict::Allow);
    assert!(yes.is_none());
    let out = talk.reader.give_up_asks();
    assert_eq!(steps(&out.signals), ["ask-gone"]);
    assert_eq!(
        talk.steps(&[tool_result("t1"), aborted(&[1])]),
        ["U1: result Denied", "broken U1 Interrupted"]
    );
    // CLI がまだ待っていても困らないように、拒否を返しておく。
    let output = &reply_of(&out.replies[0])["response"]["hookSpecificOutput"];
    assert_eq!(output["permissionDecision"], "deny");

    let mut talk = Talk::started();
    talk.hear(&[hook("h1", "t1", "ls")]);
    let cancel = json!({ "type": "control_cancel_request", "request_id": "h1" });
    let out = talk.hear(&[cancel]);
    assert_eq!(steps(&out.signals), ["ask-gone"]);
    assert!(out.replies.is_empty());
}

/// 中断を求めた後に届いた問い合わせは、渡さない。渡すと、規則が自動で許可し、止めたはずの道具が動く。
/// 取り下げを伝える前に終わりが届いても、取り下げが先。二度は伝えない。
#[test]
fn a_question_is_taken_back_before_the_end_is_told() {
    let mut talk = Talk::started();
    talk.hear(&[tool_use("t1"), hook("h1", "t1", "ls")]);
    talk.reader.interrupt(talk.now).unwrap();
    assert_eq!(
        talk.steps(&[aborted(&[1])]),
        ["ask-gone", "broken U1 Interrupted"]
    );
    assert!(talk.reader.give_up_asks().signals.is_empty());
}

#[test]
fn a_question_after_the_interrupt_is_refused_on_the_spot() {
    let refused = |out: &Out| {
        assert!(out.signals.is_empty(), "{:?}", out.signals);
        assert_eq!(out.replies.len(), 1);
        let body = &reply_of(&out.replies[0])["response"];
        body["hookSpecificOutput"]["permissionDecision"] == "deny" || body["behavior"] == "deny"
    };
    let mut talk = Talk::started();
    talk.hear(&[tool_use("t1"), hook("h1", "t1", "ls")]);
    let id = AskId("h1".into());
    talk.reader.answer_ask(&id, &Verdict::Allow).unwrap();
    talk.reader.interrupt(talk.now).unwrap();
    // 前に許可した同じ呼び出しでも、許可で返さない。
    assert!(refused(&talk.hear(&[can_use("c1", "t1", "ls")])));
    talk.hear(&[tool_use("t2")]);
    assert!(refused(&talk.hear(&[hook("h2", "t2", "ls")])));
    assert_eq!(
        talk.steps(&[tool_result("t1"), tool_result("t2"), aborted(&[1])]),
        [
            "U1: result Denied",
            "U1: result Denied",
            "broken U1 Interrupted"
        ]
    );
    // 次の応答では、また尋ねる。
    talk.send(2);
    assert_eq!(
        talk.steps(&[life(2, "started"), tool_use("t3"), hook("h3", "t3", "ls")]),
        ["began U2", "U2: call Bash", "U2: ask Bash"]
    );
    // 差し込みが残って止めるときは、止まるまでに動き出した応答の分も断る。
    talk.steer(3);
    talk.reader.interrupt(talk.now).unwrap();
    assert!(talk.hear(&[aborted(&[2])]).close);
    let out = talk.hear(&[life(3, "started"), tool_use("t4"), hook("h4", "t4", "ls")]);
    assert!(!steps(&out.signals).iter().any(|s| s.contains("ask")));
    assert_eq!(out.replies.len(), 1);
}

/// 別のエージェントのシェルは、会話のシェルと違う場所にいる。
#[test]
fn a_shell_of_another_agent_has_no_known_place() {
    let place = |out: &Out| {
        let act = out.signals.iter().find_map(|signal| match signal {
            Signal::Ask(ask) => Some(&ask.act),
            Signal::Output {
                item: Item::ToolCall { act, .. },
                ..
            } => Some(act),
            _ => None,
        });
        match act {
            Some(ToolAct::Shell { cwd, .. }) => cwd.clone(),
            other => panic!("{other:?}"),
        }
    };
    let own = ShellOrigin::Tracked {
        call_id: Some("t1".into()),
    };
    for (nested, want) in [(false, own), (true, ShellOrigin::Unknown)] {
        let mut talk = Talk::started();
        let (mut call, mut ask) = (tool_use("t1"), can_use("q1", "t1", "ls"));
        if nested {
            call["parent_tool_use_id"] = json!("t0");
            ask["request"]["agent_id"] = json!("b1");
        }
        assert_eq!(place(&talk.hear(&[call])), want);
        assert_eq!(place(&talk.hear(&[ask])), want);
    }
}

/// 応答の中で待っているエージェントは、中断で一緒に止まる。裏で動くものは、止まらない。
#[test]
fn only_an_agent_in_the_background_keeps_asking_after_an_interrupt() {
    let agent = |mut line: Value, agent: &str, call: &str| {
        line["parent_tool_use_id"] = json!(call);
        line["agent_id"] = json!(agent);
        line
    };
    let ask = |id: &str, call: &str, agent: &str| {
        let mut line = can_use(id, call, "ls");
        line["request"]["agent_id"] = json!(agent);
        line
    };
    let mut talk = Talk::started();
    talk.hear(&[
        // `b1` は裏で始まり、道具の結果はもう返っている。`f1` は、終わるのを待っている。
        tool_use("bg"),
        tool_result("bg"),
        tool_use("fg"),
        agent(tool_use("x1"), "b1", "bg"),
        agent(tool_use("y1"), "f1", "fg"),
        // `f1` が、さらに別のエージェントを呼んで待っている。
        agent(tool_use("z1"), "f2", "y1"),
        ask("c1", "x1", "b1"),
        ask("c2", "y1", "f1"),
        ask("c3", "z1", "f2"),
    ]);
    talk.reader.interrupt(talk.now).unwrap();
    let out = talk.reader.give_up_asks();
    assert_eq!(steps(&out.signals), ["ask-gone", "ask-gone"]);
    let out = talk.hear(&[
        ask("c4", "x2", "b1"),
        ask("c5", "y2", "f1"),
        // 誰が動かしているか分からないものは、止めた応答の続きとみなす。
        ask("c6", "q1", "who"),
        aborted(&[1]),
    ]);
    assert_eq!(
        steps(&out.signals),
        ["U1: ask Bash", "broken U1 Interrupted"]
    );
    assert_eq!(out.replies.len(), 2);
    for id in ["c1", "c4"] {
        let id = AskId(id.into());
        assert!(talk.reader.answer_ask(&id, &Verdict::Allow).is_some());
    }
}

#[test]
fn the_same_call_gets_the_answer_the_hook_got() {
    let mut talk = Talk::started();
    talk.hear(&[hook("h1", "t1", "ls > a")]);
    let deny = Verdict::Deny {
        reason: "だめ".into(),
    };
    talk.reader.answer_ask(&AskId("h1".into()), &deny).unwrap();
    let out = talk.hear(&[can_use("c1", "t1", "ls > a")]);
    assert!(out.signals.is_empty());
    let reply = reply_of(&out.replies[0]);
    assert_eq!(reply["request_id"], "c1");
    assert_eq!(
        reply["response"],
        json!({ "behavior": "deny", "message": "だめ" })
    );
    // 中身が違えば、改めて尋ねる。
    assert_eq!(talk.steps(&[can_use("c2", "t1", "rm a")]), ["U1: ask Bash"]);
}

#[test]
fn a_question_left_for_a_day_is_denied_before_the_cli_gives_up() {
    let mut talk = Talk::started();
    talk.hear(&[hook("h1", "t1", "ls")]);
    let until = talk.reader.next_deadline().unwrap();
    assert_eq!(until, talk.now + 23 * HOUR);
    assert!(until < talk.now + Duration::from_secs(super::super::HOOK_TIMEOUT_SECS));
    let out = talk.reader.tick(until);
    assert_eq!(steps(&out.signals), ["ask-gone"]);
    let output = &reply_of(&out.replies[0])["response"]["hookSpecificOutput"];
    assert_eq!(output["permissionDecision"], "deny");
    assert!(
        output["permissionDecisionReason"]
            .as_str()
            .unwrap()
            .contains("答えがなかった")
    );
    assert_eq!(talk.steps(&[tool_result("t1")]), ["U1: result Denied"]);
}

fn limits(status: &str, resets_at: i64) -> Value {
    json!({ "type": "rate_limit_event", "rate_limit_info": { "status": status,
        "rateLimitType": "five_hour", "resetsAt": resets_at, "unifiedWindows": {
            "five_hour": { "status": status, "utilization": 1.0, "resetsAt": resets_at } } } })
}

#[test]
fn a_limit_carries_its_end_and_later_changes() {
    let mut talk = Talk::started();
    let mut failed = result(&[1]);
    failed["is_error"] = json!(true);
    failed["api_error_status"] = json!(429);
    let out = talk.hear(&[limits("rejected", 1_900_000_000), failed]);
    assert!(out.signals.iter().any(|s| matches!(
        s,
        Signal::Broken {
            token: Token(1),
            why: Break::Limit {
                until: Some(1_900_000_000_000),
                ..
            }
        }
    )));
    assert_eq!(
        talk.steps(&[
            limits("rejected", 1_900_000_000),
            limits("rejected", 1_900_003_600),
            limits("allowed", 1_900_009_999),
        ]),
        ["quota", "quota", "limit-moved 1900003600000", "quota"]
    );
}

#[test]
fn the_other_ends_are_told_apart() {
    for (field, value, want) in [
        ("stop_reason", json!("refusal"), "broken U1 Refused"),
        ("stop_reason", json!("max_tokens"), "broken U1 CutShort"),
        ("subtype", json!("error_max_turns"), "broken U1 CutShort"),
        ("is_error", json!(true), "broken U1 Failed"),
        ("safety_stops", json!(1), "completed U1 doubt"),
    ] {
        let mut line = result(&[1]);
        line[field] = value;
        assert_eq!(Talk::started().steps(&[line]), [want], "{field}");
    }
}

#[test]
fn usage_is_counted_once_and_points_are_kept() {
    let mut talk = Talk::started();
    let mut line = result(&[1]);
    line["modelUsage"] = json!({ "m": { "inputTokens": 3000 } });
    line["model_usage_since_last_result"] = json!({ "m": { "inputTokens": 1000 } });
    let text = assistant(json!({ "type": "text", "text": "a" }));
    let out = talk.hear(&[text, line]);
    let used: Vec<_> = out
        .signals
        .iter()
        .filter_map(|s| match s {
            Signal::Output {
                item: Item::Usage(usage),
                ..
            } => usage.input_tokens,
            _ => None,
        })
        .collect();
    assert_eq!(used, [1000]);
    assert!(matches!(
        out.signals.last(),
        Some(Signal::Completed { point: Some(point), .. }) if point == "point-1"
    ));
}

#[test]
fn compaction_and_unknown_notices_are_passed_on() {
    let status = |fields: Value| {
        let mut line = json!({ "type": "system", "subtype": "status", "status": null });
        for (key, value) in fields.as_object().unwrap() {
            line[key] = value.clone();
        }
        line
    };
    let mut talk = Talk::started();
    assert_eq!(
        talk.steps(&[
            status(json!({ "status": "compacting" })),
            status(json!({ "compact_result": "success" })),
            json!({ "type": "system", "subtype": "compact_boundary" }),
            status(json!({ "status": "compacting" })),
            status(json!({ "compact_result": "failed" })),
            status(json!({ "status": "dreaming" })),
            json!({ "type": "system", "subtype": "new_thing" }),
            json!({ "type": "brand_new" }),
        ]),
        [
            "compaction Started",
            "compaction Completed",
            "compaction Started",
            "compaction Failed",
            "unknown system/status",
            "unknown system/new_thing",
            "unknown brand_new/",
        ]
    );
    let out = talk.reader.line("not json", talk.now);
    assert_eq!(steps(&out.signals), ["unknown text"]);
}

#[test]
fn another_agents_words_are_kept_apart() {
    let mut talk = Talk::started();
    let mut line = assistant(json!({ "type": "text", "text": "下" }));
    line["parent_tool_use_id"] = json!("t1");
    assert_eq!(
        talk.steps(&[line, delta("上")]),
        ["U1: nested 下", "U1: text 上"]
    );
}

#[test]
fn a_fork_that_keeps_the_old_number_is_stopped() {
    let out = Talk::forked_from(Some("old")).hear(&[init("old")]);
    assert_eq!(steps(&out.signals), ["warning"]);
    assert!(out.close);
    let out = Talk::forked_from(Some("old")).hear(&[init("new")]);
    assert_eq!(steps(&out.signals), ["opened"]);
    assert!(!out.close);
}

#[test]
fn an_exit_names_the_input_that_never_ended() {
    let exit = |complete| Exit {
        code: Some(1),
        closed: false,
        complete,
        stderr: String::new(),
    };
    let end = |talk: &mut Talk, complete| steps(&talk.reader.exit(exit(complete)).signals);
    let mut talk = Talk::new();
    talk.send(1);
    assert_eq!(end(&mut talk, true), ["exited U1 silent"]);
    // 出力を最後まで読めたと確かめていなければ、何も出さなかったとは言わない。
    let mut talk = Talk::new();
    talk.send(1);
    assert_eq!(end(&mut talk, false), ["exited U1"]);
    // こちらが止めたか、中断を求めた。読んだ後に、出す前に止まっただけかもしれない。
    let mut talk = Talk::new();
    talk.send(1);
    let closed = Exit {
        closed: true,
        ..exit(true)
    };
    assert_eq!(
        steps(&talk.reader.exit(closed).signals),
        ["exited U1 closed"]
    );
    let mut talk = Talk::new();
    talk.send(1);
    talk.reader.interrupt(talk.now).unwrap();
    assert_eq!(end(&mut talk, true), ["exited U1"]);
    // 預かったと言っている。
    let mut talk = Talk::new();
    talk.send(1);
    talk.hear(&[life(1, "queued")]);
    assert_eq!(end(&mut talk, true), ["exited U1"]);
    // 送信済みの Turn の番号を、自分から始まった応答より先に見る。
    let mut talk = Talk::new();
    talk.hear(&[requesting(&[]), hook("h1", "t1", "ls")]);
    talk.send(1);
    talk.hear(&[life(1, "queued")]);
    assert_eq!(end(&mut talk, true), ["ask-gone", "exited U1"]);
    let mut talk = Talk::started();
    talk.steer(2);
    talk.hear(&[result(&[1])]);
    assert_eq!(end(&mut talk, true), ["exited U2"]);
    let mut talk = Talk::started();
    talk.hear(&[result(&[1])]);
    assert_eq!(end(&mut talk, true), ["exited -"]);
}

// ---- 応答の外に残っているもの ----

fn tasks(ids: &[&str]) -> Value {
    let tasks: Vec<Value> = ids.iter().map(|id| json!({ "task_id": id })).collect();
    json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": tasks })
}

fn task_started(id: &str, backgrounded: bool) -> Value {
    json!({ "type": "system", "subtype": "task_started", "task_id": id,
            "is_backgrounded": backgrounded })
}

/// 道具の呼び出しと、その結果。
fn used(call: &str, name: &str, input: Value, output: &str, failed: bool) -> [Value; 2] {
    let call_block = json!({ "type": "tool_use", "id": call, "name": name, "input": input });
    let result = json!({ "type": "tool_result", "tool_use_id": call, "content": output,
                         "is_error": failed });
    [
        json!({ "type": "assistant", "message": { "content": [call_block] } }),
        json!({ "type": "user", "message": { "content": [result] } }),
    ]
}

impl Talk {
    /// 残っているものの知らせだけ。
    fn left(&mut self, lines: &[Value]) -> Vec<String> {
        let signals = self.hear(lines).signals;
        let shown = signals.iter().map(crate::link::show::show);
        shown.filter(|s| s.starts_with("background")).collect()
    }
}

/// 見本の順番：一覧が変わり、始まりの知らせが来る。前面の処理は数えない
#[test]
fn background_work_is_counted_from_the_list() {
    let mut talk = Talk::new();
    let mut out = Out::default();
    talk.reader.tell_left(&mut out);
    assert_eq!(out.signals, [Signal::Background(Leftover::NOTHING)]);
    assert!(talk.left(&[task_started("f", false)]).is_empty());
    assert_eq!(
        talk.left(&[tasks(&["a"]), task_started("a", true), tasks(&["a", "b"])]),
        ["background 1", "background 2"]
    );
    assert_eq!(talk.left(&[tasks(&[]), tasks(&[])]), ["background 0"]);
    // 一覧に出ない裏の処理があるか、一覧を読めなければ、0 件とは言わない
    assert_eq!(talk.left(&[task_started("c", true)]), ["background ?"]);
    assert_eq!(talk.left(&[tasks(&[])]), ["background 0"]);
    let odd = json!({ "type": "system", "subtype": "background_tasks_changed" });
    assert_eq!(talk.left(&[odd]), ["background ?"]);
}

/// 予約は、裏の処理の一覧に出ない。見本では、予約がある間も一覧は空だった
#[test]
fn a_booking_is_kept_though_the_list_is_empty() {
    let mut talk = Talk::started();
    let made = "Scheduled one-shot task 62790e62 (0 0 1 1 *). Next run: Dec 31 11:59pm. \
                Session-only (not written to disk, dies when Claude exits).";
    let create = |call| {
        used(
            call,
            "CronCreate",
            json!({ "cron": "0 0 1 1 *" }),
            made,
            false,
        )
    };
    assert_eq!(talk.left(&create("c1")), ["background 0 booked"]);
    assert!(
        talk.left(&[tasks(&[])]).is_empty(),
        "一覧が空でも、残っている"
    );
    // 違う番号と、失敗した取り消しでは、なくならない
    let delete = |id: &str, failed| used("d", "CronDelete", json!({ "id": id }), "x", failed);
    assert!(talk.left(&delete("other", false)).is_empty());
    assert!(talk.left(&delete("62790e62", true)).is_empty());
    assert_eq!(talk.left(&delete("62790e62", false)), ["background 0"]);
    // 作れなかったら、残らない
    let failed = used("c2", "CronCreate", json!({}), "no", true);
    assert!(talk.left(&failed).is_empty());
    // 番号を読めなければ、消えたと分かるまで残す
    let odd = used("c3", "CronCreate", json!({}), "ok", false);
    assert_eq!(talk.left(&odd), ["background 0 booked"]);
    assert!(talk.left(&delete("62790e62", false)).is_empty());
}

#[test]
fn a_wakeup_is_kept_until_it_must_have_fired() {
    let mut talk = Talk::started();
    let wake = |stop| {
        let input = json!({ "delaySeconds": 60, "stop": stop });
        used("w", "ScheduleWakeup", input, "ok", false)
    };
    assert_eq!(talk.left(&wake(false)), ["background 0 booked"]);
    assert_eq!(talk.left(&wake(true)), ["background 0"]);
    assert_eq!(talk.left(&wake(false)), ["background 0 booked"]);
    let until = talk.reader.next_deadline().unwrap();
    assert!(
        until >= talk.now + HOUR,
        "CLI が受け付ける、いちばん先の時刻より後"
    );
    let out = talk.reader.tick(until);
    assert!(out.signals.contains(&Signal::Background(Leftover::NOTHING)));
    assert_eq!(talk.reader.next_deadline(), None);
}

#[test]
fn text_is_passed_once_whether_it_came_in_pieces_or_whole() {
    let mut talk = Talk::started();
    let whole = |text: &str| assistant(json!({ "type": "text", "text": text }));
    assert_eq!(
        talk.steps(&[delta("こん"), delta("にちは"), whole("こんにちは")]),
        ["U1: text こん", "U1: text にちは"]
    );
    // 差分なしで届いた発言は、全文を一度だけ渡す。
    assert_eq!(talk.steps(&[whole("終わり")]), ["U1: text 終わり"]);
}

#[test]
fn what_a_tool_would_do_is_read_from_its_input() {
    let act = |tool: &str, input: Value| act_of(tool, &input, "t1");
    let shell = |command: &str, shell| ToolAct::Shell {
        command: command.into(),
        shell,
        cwd: ShellOrigin::Tracked {
            call_id: Some("t1".into()),
        },
    };
    let command = json!({ "command": "git push" });
    assert_eq!(
        act("Bash", command.clone()),
        shell("git push", Shell::Posix)
    );
    assert_eq!(
        act("PowerShell", command),
        shell("git push", Shell::PowerShell)
    );
    let file = json!({ "file_path": "src/a.rs", "content": "x" });
    let path = "src/a.rs".to_string();
    for name in ["Write", "Edit", "MultiEdit"] {
        assert_eq!(
            act(name, file.clone()),
            ToolAct::Write { path: path.clone() }
        );
    }
    assert_eq!(act("Read", file), ToolAct::Read { path });
    let notebook = json!({ "notebook_path": "a.ipynb" });
    let path = "a.ipynb".to_string();
    assert_eq!(act("NotebookEdit", notebook), ToolAct::Write { path });
    assert_eq!(
        act("Grep", json!({ "pattern": "x" })),
        ToolAct::Search { path: ".".into() }
    );
    // 中身を読み取れないものは、分からないままにする。
    for name in ["Bash", "Write", "Read"] {
        assert_eq!(act(name, json!({})), ToolAct::Unknown, "{name}");
    }
}

/// 利用枠の知らせがなくても、誤りの文面か番号で、上限と分かる。
#[test]
fn a_limit_is_known_from_what_the_error_says() {
    for (field, value) in [
        (
            "result",
            json!("Claude usage limit reached. Your limit will reset at 3pm."),
        ),
        ("api_error_status", json!(429)),
    ] {
        let mut line = result(&[1]);
        line["is_error"] = json!(true);
        line[field] = value;
        assert_eq!(
            Talk::started().steps(&[line]),
            ["broken U1 Limit"],
            "{field}"
        );
    }
}
