//! 偽の `codex app-server`：動きごとの出力の形と順番。

mod common;

use common::*;
use serde_json::{Value, json};

fn request(id: i64, method: &str, params: Value) -> Value {
    json!({ "id": id, "method": method, "params": params })
}

fn turn_start(id: i64, client: &str, text: &str) -> Value {
    request(
        id,
        "turn/start",
        json!({ "threadId": "fake-session-1", "clientUserMessageId": client,
                "input": [{ "type": "text", "text": text }] }),
    )
}

fn steer(id: i64, turn: &str, client: &str) -> Value {
    request(
        id,
        "turn/steer",
        json!({ "threadId": "fake-session-1", "expectedTurnId": turn,
                "clientUserMessageId": client, "input": [{ "type": "text", "text": "追加" }] }),
    )
}

fn thread(dir: &std::path::Path, script: &[Value]) -> (Fake, Value) {
    let mut fake = Fake::start(CODEX, dir, script, &["app-server", "--stdio"]);
    fake.send(request(1, "initialize", json!({})));
    fake.send(json!({ "method": "initialized" }));
    fake.send(request(
        2,
        "thread/start",
        json!({ "approvalsReviewer": "user", "developerInstructions": "A" }),
    ));
    let started = fake.until(|l| l["id"] == 2);
    let result = started.last().unwrap()["result"].clone();
    (fake, result)
}

fn tag(line: &Value) -> String {
    let params = &line["params"];
    match line["method"].as_str() {
        None => match line["error"]["message"].as_str() {
            Some(error) => format!("error:{}:{error}", line["id"]),
            None => format!("reply:{}", line["id"]),
        },
        Some(method @ ("item/started" | "item/completed")) => {
            let item = &params["item"];
            let client = item["clientId"].as_str().unwrap_or_default();
            format!("{method}:{}{client}", item["type"].as_str().unwrap())
        }
        Some("turn/completed") => format!(
            "turn/completed:{}:{}",
            params["turn"]["id"].as_str().unwrap(),
            params["turn"]["status"].as_str().unwrap()
        ),
        Some(method) => method.into(),
    }
}

fn tags(lines: &[Value]) -> Vec<String> {
    lines.iter().map(tag).collect()
}

fn completed(line: &Value) -> bool {
    line["method"] == "turn/completed"
}

#[test]
fn one_turn_follows_the_real_timeline() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"say","chunks":["o","k"]}),
        act("complete"),
    ];
    let (mut fake, _) = thread(dir.path(), &script);
    fake.send(turn_start(3, "U1", "one"));
    assert_eq!(
        tags(&fake.until(completed)),
        [
            "reply:3",
            "turn/started",
            "item/started:userMessageU1",
            "item/completed:userMessageU1",
            "item/started:agentMessage",
            "item/agentMessage/delta",
            "item/agentMessage/delta",
            "item/completed:agentMessage",
            "turn/completed:turn-1-1:completed"
        ]
    );
}

#[test]
fn steering_is_accepted_or_refused_like_the_real_one() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        act("ack"),
        act("await_input"),
        json!({"do":"steer_policy","mode":"reject","message":"no"}),
        act("compact_begin"),
        json!({"do":"wait","file":"go"}),
        act("compact_end"),
        json!({"do":"wait","file":"end"}),
        act("complete"),
        act("await_input"),
        act("ack"),
        act("complete"),
    ];
    let (mut fake, _) = thread(dir.path(), &script);
    fake.send(steer(3, "turn-1-1", "S0"));
    assert_eq!(
        tags(&fake.until(|l| l["id"] == 3)),
        ["error:3:no active turn to steer"]
    );
    fake.send(turn_start(4, "U1", "one"));
    fake.until(|l| l["method"] == "item/completed");
    fake.send(steer(5, "other", "S1"));
    let refused = tags(&fake.until(|l| l["id"] == 5));
    assert!(refused[0].contains("expected active turn id `other` but found `turn-1-1`"));
    fake.send(steer(6, "turn-1-1", "S2"));
    fake.until(|l| l["params"]["item"]["type"] == "contextCompaction");
    fake.send(steer(7, "turn-1-1", "S3"));
    let refused = fake.until(|l| l["id"] == 7);
    let info = &refused[0]["error"]["data"]["codexErrorInfo"];
    assert_eq!(info["activeTurnNotSteerable"]["turnKind"], "compact");
    std::fs::write(dir.path().join("go"), "").unwrap();
    fake.until(|l| l["method"] == "item/completed");
    fake.send(steer(8, "turn-1-1", "S4"));
    assert_eq!(tags(&fake.until(|l| l["id"] == 8)), ["error:8:no"]);
    std::fs::write(dir.path().join("end"), "").unwrap();
    fake.until(completed);
    // 読まれなかった差し込み（S2）は、次の応答に持ち越さない。
    fake.send(turn_start(9, "U2", "two"));
    assert_eq!(
        tags(&fake.until(completed))[2..],
        [
            "item/started:userMessageU2",
            "item/completed:userMessageU2",
            "turn/completed:turn-1-2:completed"
        ]
    );
}

#[test]
fn approvals_late_output_and_wrong_ids() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        json!({"do":"ask","path":"a.txt"}),
        json!({"do":"usage","input_tokens":10,"output_tokens":2,"cached_tokens":5}),
        json!({"do":"complete","wrong_id":true}),
        act("complete"),
        json!({"do":"tool","command":"sleep 1","output":"背景"}),
    ];
    let (mut fake, _) = thread(dir.path(), &script);
    fake.send(turn_start(3, "U1", "one"));
    let lines = fake.until(|l| l["method"] == "item/fileChange/requestApproval");
    let id = lines.last().unwrap()["id"].clone();
    fake.send(json!({ "id": id, "result": { "decision": "decline" } }));
    let lines = fake.until(|l| completed(l) && l["params"]["turn"]["id"] == "turn-1-1");
    assert_eq!(
        tags(&lines),
        [
            "item/completed:fileChange",
            "thread/tokenUsage/updated",
            "turn/completed:turn-wrong:completed",
            "turn/completed:turn-1-1:completed"
        ]
    );
    assert_eq!(lines[0]["params"]["item"]["status"], "declined");
    assert_eq!(lines[1]["params"]["tokenUsage"]["last"]["inputTokens"], 15);
    // 終わった後の出力は、前の応答の番号で届く。
    let late = fake.until(|l| l["method"] == "item/completed");
    assert_eq!(late.last().unwrap()["params"]["turnId"], "turn-1-1");
}

#[test]
fn limits_and_safety_stops_end_the_turn_with_their_reasons() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        json!({"do":"limit","resets_at":2000}),
        act("await_input"),
        json!({"do":"say","text":"途中の一言"}),
        json!({"do":"safety_stop","status":"completed"}),
        act("await_input"),
        json!({"do":"safety_stop"}),
    ];
    let (mut fake, started) = thread(dir.path(), &script);
    fake.send(turn_start(3, "U1", "one"));
    let lines = fake.until(completed);
    assert_eq!(
        tags(&lines)[2..],
        [
            "account/rateLimits/updated",
            "error",
            "turn/completed:turn-1-1:failed"
        ]
    );
    assert_eq!(
        lines[2]["params"]["rateLimits"]["primary"]["resetsAt"],
        2000
    );
    fake.send(turn_start(4, "U2", "two"));
    let lines = fake.until(completed);
    assert_eq!(
        lines.last().unwrap()["params"]["turn"]["error"],
        Value::Null
    );
    fake.send(turn_start(5, "U3", "three"));
    let lines = fake.until(completed);
    let turn = &lines.last().unwrap()["params"]["turn"];
    assert_eq!(turn["error"]["codexErrorInfo"], "cyberPolicy");
    let rollout = std::fs::read_to_string(started["thread"]["path"].as_str().unwrap()).unwrap();
    let last: Value = serde_json::from_str(rollout.lines().last().unwrap()).unwrap();
    assert_eq!(last["payload"]["type"], "task_complete");
    assert_eq!(last["payload"]["error"]["codex_error_info"], "cyber_policy");
}

#[test]
fn a_fork_keeps_the_turns_up_to_the_point() {
    let dir = tempfile::tempdir().unwrap();
    let turn = [act("await_input"), act("ack"), act("complete")];
    let script = [turn.clone(), turn].concat();
    let (mut fake, _) = thread(dir.path(), &script);
    for (id, client) in [(3, "U1"), (4, "U2")] {
        fake.send(turn_start(id, client, "x"));
        fake.until(completed);
    }
    fake.finish();
    let mut again = Fake::start(CODEX, dir.path(), &script, &["app-server"]);
    again.send(request(
        1,
        "thread/fork",
        json!({ "approvalsReviewer": "user", "threadId": "fake-session-1",
                "lastTurnId": "turn-1-1" }),
    ));
    let reply = again.until(|l| l["id"] == 1);
    let thread = &reply[0]["result"]["thread"];
    assert_eq!(thread["forkedFromId"], "fake-session-1");
    assert_eq!(thread["turns"].as_array().unwrap().len(), 1);
    assert_eq!(thread["turns"][0]["id"], "turn-1-1");
}

#[test]
fn a_steer_can_go_unanswered() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"steer_policy","mode":"silent"}),
        json!({"do":"say","text":"ready"}),
        act("await_input"),
        act("complete"),
    ];
    let (mut fake, _) = thread(dir.path(), &script);
    fake.send(turn_start(3, "U1", "one"));
    fake.until(|l| l["params"]["item"]["text"] == "ready");
    fake.send(steer(4, "turn-1-1", "S1"));
    assert_eq!(
        tags(&fake.until(completed)),
        ["turn/completed:turn-1-1:completed"]
    );
}
