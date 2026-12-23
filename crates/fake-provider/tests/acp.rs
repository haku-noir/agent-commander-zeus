//! 偽の ACP エージェント（agy）：動きごとの出力の形と順番。

mod common;

use common::*;
use serde_json::{Value, json};

/// 最初に開く会話の番号。
const SESSION: &str = "fake-session-1";

fn request(id: i64, method: &str, params: Value) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
}

fn prompt(id: i64, text: &str) -> Value {
    request(
        id,
        "session/prompt",
        json!({ "sessionId": SESSION, "prompt": [{ "type": "text", "text": text }] }),
    )
}

fn session(dir: &std::path::Path, script: &[Value], how: &str, id: Value) -> (Fake, Vec<Value>) {
    let mut fake = Fake::start(ACP, dir, script, &["acp", "--stdio"]);
    fake.send(request(1, "initialize", json!({ "protocolVersion": 1 })));
    fake.until(|l| l["id"] == 1);
    fake.send(request(
        2,
        how,
        json!({ "sessionId": id, "cwd": ".",
                "_meta": { "antigravity": { "systemPrompt": { "append": how } } } }),
    ));
    let lines = fake.until(|l| l["id"] == 2);
    (fake, lines)
}

fn tag(line: &Value) -> String {
    let update = &line["params"]["update"];
    match (line["method"].as_str(), update["sessionUpdate"].as_str()) {
        (Some("session/update"), Some(kind)) => match update["status"].as_str() {
            Some(status) => format!("{kind}:{status}"),
            None => kind.into(),
        },
        (Some(method), _) => method.into(),
        (None, _) => match line["result"]["stopReason"].as_str() {
            Some(reason) => format!("reply:{}:{reason}", line["id"]),
            None => format!("reply:{}", line["id"]),
        },
    }
}

fn tags(lines: &[Value]) -> Vec<String> {
    lines.iter().map(tag).collect()
}

#[test]
fn a_tool_with_permission_and_a_second_prompt_follow_the_real_order() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        json!({"do":"ask","command":"echo real"}),
        act("await_input"),
        act("complete"),
        json!({"do":"say","chunks":["o","k"]}),
        act("complete"),
    ];
    let (mut fake, _) = session(dir.path(), &script, "session/new", Value::Null);
    fake.send(prompt(5, "one"));
    let lines = fake.until(|l| l["method"] == "session/request_permission");
    assert_eq!(
        tags(&lines),
        ["tool_call:pending", "session/request_permission"]
    );
    let id = lines[1]["id"].clone();
    fake.send(json!({ "jsonrpc": "2.0", "id": id,
        "result": { "outcome": { "outcome": "selected", "optionId": "allow" } } }));
    fake.until(|l| l["params"]["update"]["status"] == "completed");
    fake.send(prompt(6, "two"));
    // 1 つ目の返事が先に返り、続きは 2 つ目の返事にまとまる。
    assert_eq!(
        tags(&fake.until(|l| l["id"] == 6)),
        [
            "reply:5:end_turn",
            "agent_message_chunk",
            "agent_message_chunk",
            "reply:6:end_turn"
        ]
    );
}

#[test]
fn a_resume_replays_the_past_before_replying_and_takes_new_instructions() {
    let dir = tempfile::tempdir().unwrap();
    let turn = [
        act("await_input"),
        json!({"do":"say","text":"答え"}),
        act("complete"),
    ];
    let script = [turn.clone(), turn].concat();
    let (mut fake, _) = session(dir.path(), &script, "session/new", Value::Null);
    fake.send(prompt(3, "問い"));
    let lines = fake.until(|l| l["id"] == 3);
    let point = lines[0]["params"]["update"]["messageId"].clone();
    fake.finish();
    let (mut again, lines) = session(dir.path(), &script, "session/load", json!(SESSION));
    assert_eq!(
        tags(&lines),
        ["user_message_chunk", "agent_message_chunk", "reply:2"]
    );
    assert_eq!(lines[1]["params"]["update"]["messageId"], point);
    again.send(prompt(4, "次"));
    again.until(|l| l["id"] == 4);
    // 分岐は、指定した発言までを写した新しい会話を作る。
    again.send(request(
        5,
        "session/fork",
        json!({ "sessionId": SESSION,
                "_meta": { "jetbrains": { "air": { "fork": { "version": 1, "messageId": point } } } } }),
    ));
    let forked = again.until(|l| l["id"] == 5)[0]["result"]["sessionId"].clone();
    again.send(request(6, "session/load", json!({ "sessionId": forked })));
    assert_eq!(
        tags(&again.until(|l| l["id"] == 6)),
        ["user_message_chunk", "agent_message_chunk", "reply:6"]
    );
    again.finish();
    let turns = of_kind(&records(dir.path(), 2), "turn");
    assert_eq!(turns[0]["instructions"], "session/load");
}

#[test]
fn cancel_limit_and_wrong_id() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        json!({"do":"wait","file":"never"}),
        act("await_input"),
        json!({"do":"usage","input_tokens":3,"output_tokens":1}),
        json!({"do":"complete","wrong_id":true}),
        json!({"do":"limit","resets_at":2000}),
    ];
    let (mut fake, _) = session(dir.path(), &script, "session/new", Value::Null);
    fake.send(prompt(3, "one"));
    fake.send(json!({ "jsonrpc": "2.0", "method": "session/cancel",
                      "params": { "sessionId": SESSION } }));
    assert_eq!(tags(&fake.until(|l| l["id"] == 3)), ["reply:3:cancelled"]);
    fake.send(prompt(4, "two"));
    let lines = fake.until(|l| l["id"] == 4);
    assert_eq!(
        tags(&lines),
        ["usage_update", "reply:1004:end_turn", "reply:4"]
    );
    assert_eq!(lines[2]["error"]["data"]["resetsAt"], 2000);
}
