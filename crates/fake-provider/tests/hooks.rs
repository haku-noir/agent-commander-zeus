//! `PreToolUse` のフックと、`ask` の直後の `run`。

mod common;

use common::*;
use serde_json::{Value, json};

fn user(text: &str) -> Value {
    json!({ "type": "user", "uuid": text, "message": { "role": "user", "content": text } })
}

fn initialize(hooks: Value) -> Value {
    json!({ "type": "control_request", "request_id": "init-1",
            "request": { "subtype": "initialize", "hooks": hooks } })
}

fn pre_tool_use() -> Value {
    json!({ "PreToolUse": [{ "matcher": null, "hookCallbackIds": ["cb1"] }] })
}

fn answer(asked: &Value, response: Value) -> Value {
    json!({ "type": "control_response", "response": { "subtype": "success",
            "request_id": asked["request_id"], "response": response } })
}

fn decide(asked: &Value, decision: &str) -> Value {
    answer(
        asked,
        json!({ "hookSpecificOutput": { "hookEventName": "PreToolUse",
                "permissionDecision": decision, "permissionDecisionReason": "理由" } }),
    )
}

fn hooked(dir: &std::path::Path, script: &[Value]) -> Fake {
    let mut fake = Fake::start(CLAUDE, dir, script, &[]);
    fake.send(initialize(pre_tool_use()));
    let reply = fake.until(|l| l["type"] == "control_response");
    assert_eq!(reply[0]["response"]["subtype"], "success");
    fake.send(user("U1"));
    fake
}

/// 次の問い合わせか、応答の終わりまで読み、途中の道具の結果も返す。
fn next(fake: &Fake) -> (Value, Vec<Value>) {
    let lines = fake.until(|l| l["type"] == "control_request" || l["type"] == "result");
    let results = lines
        .iter()
        .flat_map(|l| l["message"]["content"].as_array().cloned())
        .flatten()
        .filter(|block| block["type"] == "tool_result")
        .collect();
    (lines.last().unwrap().clone(), results)
}

fn script() -> Vec<Value> {
    vec![
        act("await_input"),
        act("ack"),
        json!({"do":"tool","command":"ls","output":"a.txt"}),
        json!({"do":"run","argv":[ACP, "usage"]}),
        json!({"do":"ask","command":"git push"}),
        act("on_allow"),
        json!({"do":"say","text":"許可"}),
        act("on_deny"),
        json!({"do":"say","text":"拒否"}),
        act("end"),
        act("complete"),
    ]
}

#[test]
fn an_allowing_hook_runs_every_tool_without_asking_again() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = hooked(dir.path(), &script());
    for name in ["Bash", "Bash", "Bash"] {
        let (asked, _) = next(&fake);
        let request = &asked["request"];
        assert_eq!(request["subtype"], "hook_callback");
        assert_eq!(request["callback_id"], "cb1");
        assert_eq!(request["input"]["tool_name"], name);
        assert_eq!(request["input"]["tool_use_id"], request["tool_use_id"]);
        fake.send(decide(&asked, "allow"));
    }
    let (end, results) = next(&fake);
    assert_eq!(end["result"], "許可");
    assert_eq!(end["permission_denials"], json!([]));
    assert!(
        results.iter().all(|r| r["is_error"] == false),
        "{results:?}"
    );
    fake.finish();
    let seen = records(dir.path(), 1);
    assert_eq!(of_kind(&seen, "command").len(), 1);
    assert_eq!(of_kind(&seen, "hook")[0]["decision"], "allow");
}

#[test]
fn a_denying_hook_stops_the_tool_and_chooses_the_deny_branch() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = hooked(dir.path(), &script());
    for _ in 0..3 {
        let (asked, _) = next(&fake);
        assert_eq!(asked["request"]["subtype"], "hook_callback");
        fake.send(decide(&asked, "deny"));
    }
    let (end, results) = next(&fake);
    assert_eq!(end["result"], "拒否");
    assert_eq!(end["permission_denials"].as_array().unwrap().len(), 3);
    assert_eq!(results.last().unwrap()["is_error"], true);
    assert_eq!(
        results.last().unwrap()["content"],
        "PreToolUse:Bash hook error: 理由"
    );
    fake.finish();
    assert!(of_kind(&records(dir.path(), 1), "command").is_empty());
}

#[test]
fn without_a_decision_only_an_ask_goes_on_to_the_permission() {
    for response in [
        json!({ "hookSpecificOutput": { "permissionDecision": "ask" } }),
        json!({}),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let mut fake = hooked(dir.path(), &script());
        for _ in 0..3 {
            let (asked, _) = next(&fake);
            assert_eq!(asked["request"]["subtype"], "hook_callback");
            fake.send(answer(&asked, response.clone()));
        }
        let (asked, _) = next(&fake);
        assert_eq!(asked["request"]["subtype"], "can_use_tool");
        fake.send(answer(
            &asked,
            json!({ "behavior": "deny", "message": "だめ" }),
        ));
        let (end, _) = next(&fake);
        assert_eq!(end["result"], "拒否");
    }
}

#[test]
fn the_cli_can_still_ask_after_the_hook_allows() {
    let dir = tempfile::tempdir().unwrap();
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"ask","command":"echo y > made.txt","even_if_hook_allows":true}),
        act("complete"),
    ];
    let mut fake = hooked(dir.path(), &script);
    let (asked, _) = next(&fake);
    fake.send(decide(&asked, "allow"));
    let (asked, _) = next(&fake);
    assert_eq!(asked["request"]["subtype"], "can_use_tool");
    fake.send(answer(&asked, json!({ "behavior": "allow" })));
    assert_eq!(next(&fake).1[0]["is_error"], false);
}

#[test]
fn an_interrupt_or_the_end_while_a_hook_waits_runs_nothing() {
    let script = [
        act("await_input"),
        act("ack"),
        json!({"do":"run","argv":[ACP, "usage"]}),
        act("complete"),
        act("await_input"),
        act("ack"),
        act("complete"),
    ];
    let dir = tempfile::tempdir().unwrap();
    let mut fake = hooked(dir.path(), &script);
    let (asked, _) = next(&fake);
    fake.send(
        json!({"type":"control_request","request_id":"i1","request":{"subtype":"interrupt"}}),
    );
    fake.until(|l| l["state"] == "cancelled");
    // 遅れて届いた回答は、何も起こさない。
    fake.send(decide(&asked, "allow"));
    fake.send(user("U2"));
    let (end, results) = next(&fake);
    assert_eq!((end["type"].as_str(), results.len()), (Some("result"), 0));
    fake.finish();
    assert!(of_kind(&records(dir.path(), 1), "command").is_empty());

    let dir = tempfile::tempdir().unwrap();
    let fake = hooked(dir.path(), &script);
    next(&fake);
    let (_, code, _) = fake.finish();
    assert_eq!(code, 0);
    assert!(of_kind(&records(dir.path(), 1), "command").is_empty());
}

#[test]
fn a_registration_the_fake_cannot_follow_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let mut fake = Fake::start(CLAUDE, dir.path(), &[act("await_input")], &[]);
    for hooks in [
        json!({ "PostToolUse": [] }),
        json!({ "PreToolUse": [{ "matcher": "Bash", "hookCallbackIds": ["cb1"] }] }),
    ] {
        fake.send(initialize(hooks));
        let reply = fake.until(|l| l["type"] == "control_response");
        assert_eq!(reply[0]["response"]["subtype"], "error");
    }
}

/// Codex では、`ask` の直後の `run` が、許可を求めたコマンドの実行になる。
#[test]
fn a_run_right_after_an_ask_is_the_same_command_on_codex() {
    for (decision, status) in [("accept", "completed"), ("decline", "declined")] {
        let dir = tempfile::tempdir().unwrap();
        let script = [
            act("await_input"),
            json!({"do":"ask","command":"acz usage"}),
            json!({"do":"run","argv":[ACP, "usage"]}),
            json!({"do":"tool","command":"ls","output":"囲いの中"}),
            act("complete"),
        ];
        let mut fake = Fake::start(CODEX, dir.path(), &script, &["app-server"]);
        fake.send(json!({ "id": 1, "method": "thread/start",
                          "params": { "approvalsReviewer": "user" } }));
        fake.send(json!({ "id": 2, "method": "turn/start", "params": { "input": [] } }));
        let lines = fake.until(|l| l["method"] == "item/commandExecution/requestApproval");
        let asked = lines.last().unwrap();
        fake.send(json!({ "id": asked["id"], "result": { "decision": decision } }));
        let lines = fake.until(|l| l["method"] == "turn/completed");
        let done: Vec<&Value> = lines
            .iter()
            .filter(|l| l["method"] == "item/completed")
            .map(|l| &l["params"]["item"])
            .collect();
        // 許可を求めた呼び出しの結果と、求めずに動いた `tool` の 2 つだけ。
        assert_eq!(done.len(), 2, "{lines:#?}");
        assert_eq!(done[0]["id"], asked["params"]["itemId"]);
        assert_eq!(done[0]["command"], "acz usage");
        assert_eq!(done[0]["status"], status);
        let ran = done[0]["aggregatedOutput"].as_str().unwrap();
        assert_eq!(ran.contains("SUCCESS"), decision == "accept");
    }
}
