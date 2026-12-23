//! 偽の `claude`：動きごとの出力の形と順番。

mod common;

use common::*;
use serde_json::{Value, json};

fn user(id: &str, text: &str) -> Value {
    json!({ "type": "user", "uuid": id, "message": { "role": "user", "content": text } })
}

fn steer(id: &str, priority: &str) -> Value {
    let mut message = user(id, "追加");
    message["priority"] = json!(priority);
    message
}

/// 順番を比べるための短い名前。
fn tag(line: &Value) -> String {
    let ids = |v: &Value| {
        let list = v.as_array().into_iter().flatten();
        list.filter_map(Value::as_str).collect::<Vec<_>>().join("+")
    };
    match line["type"].as_str().unwrap() {
        "command_lifecycle" => format!(
            "{}:{}",
            line["state"].as_str().unwrap(),
            line["command_uuid"].as_str().unwrap()
        ),
        "system" if line["subtype"] == "status" => format!(
            "status:{}:{}",
            line["status"].as_str().unwrap_or("-"),
            ids(&line["user_message_uuids"])
        ),
        "system" => line["subtype"].as_str().unwrap().into(),
        "user" if line["isReplay"] == true => format!("replay:{}", line["uuid"].as_str().unwrap()),
        "user" if line["message"]["content"].is_array() => "tool_result".into(),
        "user" => "summary".into(),
        "stream_event" => "delta".into(),
        "result" => format!("result:{}", ids(&line["user_message_uuids"])),
        other => other.into(),
    }
}

fn tags(lines: &[Value]) -> Vec<String> {
    lines.iter().map(tag).collect()
}

fn completed(id: &str) -> impl Fn(&Value) -> bool {
    move |line| line["state"] == "completed" && line["command_uuid"] == id
}

fn result(line: &Value) -> bool {
    line["type"] == "result"
}

#[test]
fn one_input_follows_the_real_timeline() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"say","chunks":["o","k"]}),
        act("complete"),
    ];
    let mut fake = Fake::start(CLAUDE, dir.path(), &script, &[]);
    fake.send(user("U1", "one"));
    assert_eq!(
        tags(&fake.until(completed("U1"))),
        [
            "queued:U1",
            "started:U1",
            "init",
            "status:requesting:U1",
            "replay:U1",
            "delta",
            "delta",
            "assistant",
            "result:U1",
            "completed:U1"
        ]
    );
}

#[test]
fn a_steer_read_after_a_tool_joins_the_same_result() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"tool","command":"sleep 6","output":"finished"}),
        act("await_input"),
        act("ack"),
        json!({"do":"say","text":"ok"}),
        act("complete"),
    ];
    let mut fake = Fake::start(CLAUDE, dir.path(), &script, &[]);
    fake.send(user("U1", "one"));
    fake.until(|l| l["type"] == "user" && l["isReplay"] != true);
    fake.send(steer("U2", "next"));
    assert_eq!(
        tags(&fake.until(completed("U1"))),
        [
            "queued:U2",
            "replay:U2",
            "started:U2",
            "status:requesting:U1+U2",
            "delta",
            "assistant",
            "completed:U2",
            "result:U1+U2",
            "completed:U1"
        ]
    );
}

#[test]
fn an_unread_steer_starts_the_next_response() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"say","text":"one"}),
        act("await_input"),
        act("complete"),
        act("ack"),
        json!({"do":"say","text":"two"}),
        act("complete"),
    ];
    let mut fake = Fake::start(CLAUDE, dir.path(), &script, &[]);
    fake.send(user("U1", "one"));
    fake.until(|l| l["type"] == "assistant");
    fake.send(steer("U2", "next"));
    assert_eq!(
        tags(&fake.until(completed("U2"))),
        [
            "queued:U2",
            "result:U1",
            "completed:U1",
            "started:U2",
            "init",
            "status:requesting:U2",
            "replay:U2",
            "delta",
            "assistant",
            "result:U2",
            "completed:U2"
        ]
    );
}

#[test]
fn receipt_can_be_withheld_and_completion_can_carry_another_id() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        json!({"do":"complete","wrong_id":true}),
        act("complete"),
        act("await_input"),
        json!({"do":"options","lifecycle":false}),
        act("ack"),
        act("complete"),
    ];
    let mut fake = Fake::start(CLAUDE, dir.path(), &script, &[]);
    fake.send(user("U1", "one"));
    let lines = fake.until(|l| result(l) && l["user_message_uuids"].is_null());
    assert_eq!(
        tags(&lines),
        ["queued:U1", "result:fake-wrong-uuid", "result:"]
    );
    fake.send(user("U2", "two"));
    // `command_lifecycle` が無い版では、要求を出した知らせが受領になる。
    let lines = tags(&fake.until(result));
    assert_eq!(
        lines[1..],
        ["init", "status:requesting:U2", "replay:U2", "result:U2"]
    );
}

#[test]
fn permission_answers_choose_the_branch() {
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"ask","command":"git push"}),
        act("on_allow"),
        json!({"do":"say","text":"許可"}),
        act("on_deny"),
        json!({"do":"say","text":"拒否"}),
        act("end"),
        act("complete"),
    ];
    for (behavior, said) in [("allow", "許可"), ("deny", "拒否")] {
        let dir = tempfile::tempdir().unwrap();
        let mut fake = Fake::start(CLAUDE, dir.path(), &script, &[]);
        fake.send(user("U1", "one"));
        let lines = fake.until(|l| l["type"] == "control_request");
        let id = lines.last().unwrap()["request_id"].clone();
        fake.send(json!({"type":"control_response","response":{
            "subtype":"success","request_id":id,"response":{"behavior":behavior}}}));
        let lines = fake.until(result);
        assert_eq!(lines.last().unwrap()["result"], said);
        fake.finish();
        let answers = of_kind(&records(dir.path(), 1), "permission");
        assert_eq!(answers[0]["allow"], behavior == "allow");
    }
}

#[test]
fn a_command_really_runs_with_the_given_environment() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"run","argv":[ACP, "usage"]}),
        json!({"do":"stderr","text":"警告"}),
        act("complete"),
    ];
    let mut fake = Fake::start(CLAUDE, dir.path(), &script, &[]);
    fake.send(user("U1", "one"));
    let lines = fake.until(result);
    let output = lines.iter().find(|l| tag(l) == "tool_result").unwrap();
    let content = &output["message"]["content"][0];
    assert_eq!(content["is_error"], false);
    assert!(content["content"].as_str().unwrap().contains("SUCCESS"));
    let (_, _, stderr) = fake.finish();
    assert_eq!(stderr.trim(), "警告");
    let commands = of_kind(&records(dir.path(), 1), "command");
    assert_eq!(commands[0]["code"], 0);
}

#[test]
fn limits_compaction_and_self_started_responses_have_the_real_shapes() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"usage","input_tokens":10,"output_tokens":2,"context_window":100}),
        json!({"do":"quota","used_percent":90,"resets_at":1000}),
        json!({"do":"limit","resets_at":2000}),
        act("self_start"),
        json!({"do":"say","text":"背景"}),
        act("complete"),
        act("await_input"),
        act("ack"),
        act("compact_begin"),
        act("compact_end"),
        act("complete"),
    ];
    let mut fake = Fake::start(CLAUDE, dir.path(), &script, &[]);
    fake.send(user("U1", "one"));
    let lines = fake.until(completed("U1"));
    let resets: Vec<i64> = lines
        .iter()
        .filter_map(|l| l["rate_limit_info"]["resetsAt"].as_i64())
        .collect();
    assert_eq!(resets, [1000, 2000]);
    let failed = &lines[lines.len() - 2];
    assert_eq!(failed["api_error_status"], 429);
    assert_eq!(failed["modelUsage"]["fake-claude"]["contextWindow"], 100);
    let own = fake.until(result);
    assert_eq!(
        tags(&own),
        [
            "task_notification",
            "init",
            "status:requesting:",
            "delta",
            "assistant",
            "result:"
        ]
    );
    assert_eq!(own.last().unwrap()["origin"]["kind"], "task-notification");
    fake.send(user("U2", "/compact"));
    let lines = tags(&fake.until(completed("U2")));
    assert_eq!(
        lines,
        [
            "queued:U2",
            "started:U2",
            "status:compacting:",
            "status:-:",
            "init",
            "compact_boundary",
            "summary",
            "replay:U2",
            "result:U2",
            "completed:U2"
        ]
    );
}

#[test]
fn an_interrupt_cancels_and_skips_to_the_next_input() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"wait","file":"never"}),
        json!({"do":"say","text":"飛ばす"}),
        act("await_input"),
        act("ack"),
        json!({"do":"wait","file":"go"}),
        act("complete"),
    ];
    let mut fake = Fake::start(CLAUDE, dir.path(), &script, &[]);
    fake.send(user("U1", "one"));
    fake.until(|l| l["status"] == "requesting");
    fake.send(
        json!({"type":"control_request","request_id":"i1","request":{"subtype":"interrupt"}}),
    );
    let lines = fake.until(|l| l["state"] == "cancelled");
    assert_eq!(
        tags(&lines),
        ["control_response", "replay:U1", "result:U1", "cancelled:U1"]
    );
    fake.send(user("U2", "two"));
    fake.until(|l| l["status"] == "requesting");
    std::fs::write(dir.path().join("go"), "").unwrap();
    assert_eq!(
        tags(&fake.until(completed("U2"))),
        ["replay:U2", "result:U2", "completed:U2"]
    );
}

#[test]
fn a_silent_exit_outputs_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        json!({"do":"await_input","silent":true}),
        json!({"do":"exit","code":7}),
    ];
    let mut fake = Fake::start(CLAUDE, dir.path(), &script, &[]);
    fake.send(user("U1", "one"));
    let (lines, code, _) = fake.finish();
    assert_eq!((lines, code), (Vec::new(), 7));
    assert_eq!(of_kind(&records(dir.path(), 1), "exit")[0]["code"], 7);
}

#[test]
fn instructions_change_at_compaction_not_at_resume() {
    let dir = tempfile::tempdir().unwrap();
    let turn = [act("await_input"), act("ack"), act("complete")];
    let mut script = turn.to_vec();
    script.extend([json!({"do":"launch","n":2})]);
    script.extend([turn[0].clone(), turn[1].clone(), act("compact_begin")]);
    script.extend([act("compact_end"), act("complete")]);
    script.extend(turn.clone());
    // 起動 1 回目は、`launch` より前の動きだけ。
    let mut first = Fake::start(
        CLAUDE,
        dir.path(),
        &script,
        &["--append-system-prompt", "A"],
    );
    first.send(user("U1", "one"));
    first.until(completed("U1"));
    first.finish();
    let args = ["--append-system-prompt", "B", "--resume", "fake-session-1"];
    let mut again = Fake::start(CLAUDE, dir.path(), &script, &args);
    again.send(user("U2", "two"));
    again.until(completed("U2"));
    // 2 回目の会話は、前置きの動きから続くので、もう一度入力を受けて圧縮する。
    again.send(user("U3", "/compact"));
    again.until(completed("U3"));
    again.send(user("U4", "three"));
    again.until(completed("U4"));
    again.finish();
    let turns = of_kind(&records(dir.path(), 2), "turn");
    let seen: Vec<&str> = turns
        .iter()
        .filter_map(|t| t["instructions"].as_str())
        .collect();
    assert_eq!(seen, ["A", "A", "B"]);
}

#[test]
fn an_unknown_session_is_not_resumed() {
    let dir = tempfile::tempdir().unwrap();
    let fake = Fake::start(CLAUDE, dir.path(), &[], &["--resume", "missing"]);
    let (lines, code, _) = fake.finish();
    assert_eq!((lines, code), (Vec::new(), 1));
}

#[test]
fn only_the_chosen_inputs_are_read_even_when_interrupts_are_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        json!({"do":"options","ignore_interrupt":true}),
        act("await_input"),
        act("ack"),
        json!({"do":"wait","file":"go"}),
        json!({"do":"ack","inputs":[3]}),
        json!({"do":"wait","ms":1}),
        act("complete"),
        act("ack"),
        act("complete"),
    ];
    let mut fake = Fake::start(CLAUDE, dir.path(), &script, &[]);
    fake.send(user("U1", "one"));
    fake.until(|l| l["status"] == "requesting");
    fake.send(
        json!({"type":"control_request","request_id":"i1","request":{"subtype":"interrupt"}}),
    );
    fake.send(steer("U2", "next"));
    fake.send(steer("U3", "next"));
    fake.until(|l| l["command_uuid"] == "U3");
    std::fs::write(dir.path().join("go"), "").unwrap();
    let lines = tags(&fake.until(completed("U2")));
    assert!(lines.contains(&"result:U1+U3".to_string()), "{lines:?}");
    assert_eq!(lines[lines.len() - 2..], ["result:U2", "completed:U2"]);
}

#[test]
fn a_fork_needs_a_point_in_the_history() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"say","text":"ok"}),
        act("complete"),
    ];
    let mut fake = Fake::start(CLAUDE, dir.path(), &script, &[]);
    fake.send(user("U1", "one"));
    let lines = fake.until(completed("U1"));
    let point = lines.iter().find(|l| l["type"] == "assistant").unwrap()["uuid"].clone();
    fake.finish();
    let fork = |at: &str| {
        let args = [
            "--resume",
            "fake-session-1",
            "--fork-session",
            "--resume-session-at",
            at,
        ];
        Fake::start(CLAUDE, dir.path(), &script, &args)
    };
    assert_eq!(fork("unknown").finish().1, 1);
    let mut copy = fork(point.as_str().unwrap());
    copy.send(user("U2", "two"));
    let lines = copy.until(completed("U2"));
    assert_eq!(lines[2]["session_id"], "fake-session-2");
}
