//! 試験用の、偽の ACP エージェント（JSON-RPC 2.0）。

#[path = "support.rs"]
mod support;

use std::io::BufRead;

use serde_json::{Value, json};
use support::{Ask, Scenario, send};

const SESSION: &str = "acp-session-1";
const FORKED: &str = "forked";

fn reply(id: &Value, result: Value) {
    send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

fn chunk(text: &str) {
    send(
        &json!({ "jsonrpc": "2.0", "method": "session/update", "params": { "sessionId": SESSION,
        "update": { "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": text } } } }),
    );
}

/// 設定の選択肢。いまの値を入れて返す。
fn config_options(model: &str, effort: &str) -> Value {
    json!([
        { "id": "model", "name": "Model", "category": "model", "type": "select",
          "currentValue": model, "options": [
              { "value": "fake-acp", "name": "Fake ACP" },
              { "value": "model-x", "name": "Model X" } ] },
        { "id": "effort", "name": "Reasoning", "category": "thought_level", "type": "select",
          "currentValue": effort, "options": [
              { "group": "levels", "name": "Levels", "options": [
                  { "value": "low", "name": "Low" },
                  { "value": "medium", "name": "Medium" },
                  { "value": "high", "name": "High" } ] } ] },
    ])
}

/// 利用枠を出すコマンドの出力。本物と同じく、モデルの組ごとに残りの割合を返す。
fn print_usage() {
    println!(
        "{}",
        json!({ "status": "SUCCESS", "command": { "name": "usage", "data": { "groups": [
            { "name": "Group A", "buckets": [
                { "name": "Weekly", "window": "weekly", "remaining_fraction": 0.75,
                  "reset_time": "2027-01-15T08:00:00Z" },
                { "name": "Five hour", "window": "5h", "remaining_fraction": 0.5,
                  "reset_time": "2027-01-15T08:00:00Z" } ] },
            // 使っていない組は、戻る時刻が無い。
            { "name": "Group B", "buckets": [
                { "name": "Weekly", "window": "weekly", "remaining_fraction": 1 },
                { "name": "Five hour", "window": "5h" } ] } ] } } })
    );
}

fn main() {
    if std::env::args().nth(1).as_deref() == Some("usage") {
        return print_usage();
    }
    let fork_test = std::env::args().nth(1).as_deref() == Some("fork-test");
    let mut replay_id = "kept";
    support::record_start("acp");
    let (mut model, mut effort) = ("fake-acp".to_string(), "medium".to_string());
    // 処理中の `session/prompt` の ID。応答は、ターンが終わったときに返す。
    let mut prompt_id: Option<Value> = None;
    let mut asked = false;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = message["id"].clone();
        let params = &message["params"];
        match message["method"].as_str() {
            Some("initialize") if fork_test => reply(
                &id,
                json!({
                    "protocolVersion":params["protocolVersion"],"agentInfo":{"name":"agy","version":"1.5.28"},
                    "agentCapabilities":{"loadSession":true,"sessionCapabilities":{"fork":{}}}
                }),
            ),
            Some("session/fork") if fork_test => {
                chunk("分岐元の履歴は転送しない");
                assert_eq!(params["sessionId"], SESSION);
                let point = &params["_meta"]["jetbrains"]["air"]["fork"];
                assert_eq!(point["version"], 1);
                match point["messageId"].as_str() {
                    Some("ignored") => replay_id = "later",
                    Some("same") => {
                        reply(&id, json!({"sessionId":SESSION}));
                        continue;
                    }
                    Some("kept") => {}
                    _ => panic!("分岐点の指定がありません"),
                }
                reply(&id, json!({"sessionId":FORKED}));
            }
            Some("session/load") if fork_test && params["sessionId"] == FORKED => {
                send(
                    &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":FORKED,
                    "update":{"sessionUpdate":"agent_message_chunk","messageId":replay_id,
                     "content":{"type":"text","text":"copied"}}}}),
                );
                reply(&id, json!({}));
            }
            Some("session/prompt") if fork_test => {
                assert_eq!(params["sessionId"], FORKED);
                send(
                    &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":FORKED,
                    "update":{"sessionUpdate":"agent_message_chunk","messageId":"new",
                     "content":{"type":"text","text":"new reply"}}}}),
                );
                reply(&id, json!({"stopReason":"end_turn"}));
            }
            Some("initialize") => reply(
                &id,
                json!({
                "protocolVersion": params["protocolVersion"],
                "agentCapabilities": { "loadSession": true,
                    "promptCapabilities": { "image": true, "audio": true, "embeddedContext": true } } }),
            ),
            Some("session/new") => reply(
                &id,
                json!({ "sessionId": SESSION, "configOptions": config_options(&model, &effort) }),
            ),
            Some("session/set_config_option") => {
                use std::io::Write as _;
                if let Ok(mut file) = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open("acz-fake-config.jsonl")
                {
                    let _ = writeln!(file, "{params}");
                }
                let value = params["value"].as_str().unwrap_or_default().to_string();
                match params["configId"].as_str() {
                    Some("model") => model = value,
                    Some("effort") => effort = value,
                    _ => {}
                }
                reply(
                    &id,
                    json!({ "configOptions": config_options(&model, &effort) }),
                );
            }
            // 知らないセッションの再開は、エラーで断る。
            Some("session/load") if params["sessionId"] != SESSION => {
                send(&json!({ "jsonrpc": "2.0",
                "id": id, "error": { "code": -32002, "message": "session not found" } }))
            }
            Some("session/load") => reply(
                &id,
                json!({ "configOptions": config_options(&model, &effort) }),
            ),
            Some("session/prompt") => {
                support::record_input(&params["prompt"]);
                let prompt = params["prompt"][0]["text"].as_str().unwrap_or_default();
                support::record_prompt("acp", prompt);
                if prompt.starts_with("draft-") {
                    let update = |update: Value| {
                        send(
                            &json!({"jsonrpc":"2.0","method":"session/update","params":{"sessionId":SESSION,"update":update}}),
                        )
                    };
                    update(json!({"sessionUpdate":"tool_call","toolCallId":"job","title":"job"}));
                    let report = |text: &str| {
                        update(
                            json!({"sessionUpdate":"agent_message_chunk","messageId":"point","content":{"type":"text","text":text}}),
                        )
                    };
                    report("途中");
                    if prompt.starts_with("draft-wait") {
                        for _ in 0..3000 {
                            if std::path::Path::new("release").exists() {
                                break;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(10));
                        }
                    } else {
                        update(
                            json!({"sessionUpdate":"tool_call_update","toolCallId":"job","status":"completed"}),
                        );
                        report("次");
                        update(
                            json!({"sessionUpdate":"tool_call","toolCallId":"another","title":"another"}),
                        );
                    }
                    reply(&id, json!({"stopReason":"end_turn"}));
                    continue;
                }
                if prompt.starts_with("hold-delivery") {
                    for _ in 0..500 {
                        if std::path::Path::new("release-delivery").exists() {
                            break;
                        }
                        std::thread::sleep(std::time::Duration::from_millis(10));
                    }
                }
                match Scenario::of(prompt) {
                    Scenario::Handoff => {
                        chunk(support::HANDOFF_TEXT);
                        reply(&id, json!({ "stopReason": "end_turn" }));
                    }
                    Scenario::Stream | Scenario::Usage | Scenario::Quota => {
                        // ACP は使用量を返さない。
                        support::CHUNKS.iter().for_each(|text| chunk(text));
                        reply(&id, json!({ "stopReason": "end_turn" }));
                    }
                    Scenario::Approval(ask) => {
                        let tool_call = match ask {
                            Ask::Write(path) => {
                                json!({ "toolCallId": "tc-1", "title": "ファイルを書く",
                                "kind": "edit", "locations": [{ "path": path }] })
                            }
                            Ask::Shell(command) => {
                                send(&json!({"jsonrpc":"2.0","method":"session/update","params":{
                                    "sessionId":SESSION, "update":{"sessionUpdate":"tool_call",
                                    "toolCallId":"tc-1","kind":"execute","title":"コマンドを実行する"}
                                }}));
                                json!({"toolCallId":"tc-1","kind":null,"locations":null,
                                    "rawInput":{"CommandLine":command}})
                            }
                        };
                        prompt_id = Some(id);
                        asked = true;
                        send(
                            &json!({ "jsonrpc": "2.0", "id": 9001, "method": "session/request_permission",
                            "params": { "sessionId": SESSION, "toolCall": tool_call, "options": [
                                { "optionId": "allow", "name": "許可", "kind": "allow_once" },
                                { "optionId": "reject", "name": "拒否", "kind": "reject_once" } ] } }),
                        );
                    }
                    Scenario::Slow => {
                        chunk(support::SLOW_TEXT);
                        prompt_id = Some(id);
                    }
                    Scenario::RateLimit => send(&json!({ "jsonrpc": "2.0", "id": id,
                        "error": { "code": 429, "message": format!("Quota exceeded: {}", support::LIMIT_MESSAGE) } })),
                }
            }
            Some("session/cancel") => {
                if let Some(id) = prompt_id.take() {
                    reply(&id, json!({ "stopReason": "cancelled" }));
                }
            }
            // 許可の要求への応答。
            None if asked && id == json!(9001) => {
                asked = false;
                let allowed = message["result"]["outcome"]["optionId"] == "allow";
                chunk(if allowed {
                    support::ALLOWED_TEXT
                } else {
                    support::DENIED_TEXT
                });
                if let Some(id) = prompt_id.take() {
                    reply(&id, json!({ "stopReason": "end_turn" }));
                }
            }
            _ => {}
        }
    }
}
