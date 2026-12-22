//! 試験用の、偽の `claude`（stream-json）。

#[path = "support.rs"]
mod support;

use std::io::BufRead;

use serde_json::{Value, json};
use support::{Ask, Scenario, send};

fn delta(text: &str) {
    send(&json!({ "type": "stream_event", "event": {
        "type": "content_block_delta", "delta": { "type": "text_delta", "text": text } } }));
}

fn result(extra: Value) {
    let mut line =
        json!({ "type": "result", "subtype": "success", "is_error": false, "result": "" });
    for (key, value) in extra.as_object().into_iter().flatten() {
        line[key] = value.clone();
    }
    send(&line);
}

fn main() {
    support::record_start("claude");
    // 知らないセッションの再開を求められたら、本物と同じく、何も返さずに終わる。
    let args: Vec<String> = std::env::args().collect();
    if let Some(index) = args.iter().position(|arg| arg == "--resume")
        && args.get(index + 1).map(String::as_str) != Some("claude-session-1")
    {
        std::process::exit(1);
    }
    let fork = args.iter().any(|a| a == "--fork-session");
    if fork
        && !args.windows(2).any(|w| {
            w == [
                "--resume-session-at",
                "11111111-1111-4111-8111-111111111111",
            ]
        })
    {
        return;
    }
    let session = if fork {
        "claude-copy"
    } else {
        "claude-session-1"
    };
    let mut later = None;
    let mut started = false;
    let mut asked: Option<String> = None;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        match message["type"].as_str() {
            Some("user") => {
                if !std::mem::replace(&mut started, true) {
                    send(&json!({ "type": "system", "subtype": "init",
                                  "session_id": session, "model": "fake-claude" }));
                }
                // 中身は、文章だけのことも、画像と文章のブロックの並びのこともある。
                let content = &message["message"]["content"];
                support::record_input(content);
                let prompt = content.as_str().unwrap_or_else(|| {
                    content
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|block| block["type"] == "text")
                        .and_then(|block| block["text"].as_str())
                        .unwrap_or_default()
                });
                if message["priority"] == "later" {
                    later = Some(prompt.to_string());
                    continue;
                }
                support::record_prompt("claude", prompt);
                if let Some(queued) = later.take() {
                    assert_eq!(message["priority"], "next");
                    delta("during");
                    result(json!({"user_message_uuids":[message["uuid"]]}));
                    support::record_prompt("claude", &queued);
                    delta("after");
                    result(json!({}));
                    continue;
                }
                if prompt.starts_with("hold-delivery") {
                    continue;
                }
                match Scenario::of(prompt) {
                    Scenario::Handoff => {
                        delta(support::HANDOFF_TEXT);
                        result(json!({}));
                    }
                    Scenario::Stream if prompt.starts_with("native-claude") => {
                        send(
                            &json!({"type":"assistant","uuid":"11111111-1111-4111-8111-111111111111",
                            "message":{"content":[{"type":"text","text":"保持"}]}}),
                        );
                        result(json!({}));
                    }
                    Scenario::Stream => {
                        support::CHUNKS.iter().for_each(|chunk| delta(chunk));
                        send(&json!({ "type": "assistant", "message": { "content": [
                            { "type": "text", "text": support::CHUNKS.concat() } ] } }));
                        result(json!({}));
                    }
                    Scenario::Approval(ask) => {
                        let (tool_name, input) = match ask {
                            Ask::Write(path) => {
                                ("Write", json!({ "file_path": path, "content": "x" }))
                            }
                            Ask::Shell(command) => ("Bash", json!({ "command": command })),
                        };
                        asked = Some("req-1".into());
                        send(&json!({ "type": "control_request", "request_id": "req-1",
                            "request": { "subtype": "can_use_tool", "tool_name": tool_name, "input": input } }));
                    }
                    Scenario::Quota => {
                        // 5 時間の枠だけを知らせる。週間の枠は知らせない。
                        send(&json!({ "type": "rate_limit_event", "rate_limit_info": {
                            "status": "allowed_warning", "rateLimitType": "five_hour",
                            "utilization": 0.8, "resetsAt": support::QUOTA_RESETS_AT } }));
                        support::CHUNKS.iter().for_each(|chunk| delta(chunk));
                        result(json!({}));
                    }
                    Scenario::Slow => delta(support::SLOW_TEXT),
                    Scenario::RateLimit => result(json!({
                        "subtype": "error_during_execution", "is_error": true,
                        "result": format!("Claude {}", support::LIMIT_MESSAGE) })),
                    Scenario::Usage => {
                        delta("集計");
                        // キャッシュへの書き込みと費用は、わざと報告しない。
                        result(json!({ "modelUsage": { "fake-claude": {
                            "inputTokens": 100, "outputTokens": 20, "cacheReadInputTokens": 5 } } }));
                    }
                }
            }
            Some("control_response") => {
                let response = &message["response"];
                if asked.as_deref() == response["request_id"].as_str() {
                    asked = None;
                    let allowed = response["response"]["behavior"] == "allow";
                    delta(if allowed {
                        support::ALLOWED_TEXT
                    } else {
                        support::DENIED_TEXT
                    });
                    result(json!({}));
                }
            }
            Some("control_request") if message["request"]["subtype"] == "interrupt" => {
                result(
                    json!({ "subtype": "error_during_execution", "is_error": true, "result": "interrupted" }),
                );
            }
            _ => {}
        }
    }
}
