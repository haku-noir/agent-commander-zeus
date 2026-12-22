//! 試験用の、偽の `codex app-server`（`jsonrpc` の欄が無い JSON-RPC）。

#[path = "support.rs"]
mod support;

use std::io::BufRead;

use serde_json::{Value, json};
use support::{Ask, Scenario, send};

const THREAD: &str = "codex-thread-1";
const TURN: &str = "turn-1";

fn notify(method: &str, params: Value) {
    send(&json!({ "method": method, "params": params }));
}

fn delta(text: &str) {
    notify(
        "item/agentMessage/delta",
        json!({ "threadId": THREAD, "turnId": TURN, "itemId": "msg-1", "delta": text }),
    );
}

fn complete(status: &str, error: Value) {
    notify(
        "turn/completed",
        json!({ "threadId": THREAD,
        "turn": { "id": TURN, "status": status, "items": [], "error": error } }),
    );
}

fn main() {
    support::record_start("codex");
    let mut asked: Option<Value> = None;
    let mut native_turn = 0;
    let mut active = THREAD;
    let mut staged = String::new();
    // 使用量の累計。本物と同じく、ターンをまたいで増えていく。
    let mut turns_with_usage = 0;
    for line in std::io::stdin().lock().lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        let id = message["id"].clone();
        let params = &message["params"];
        if message["method"] == "thread/resume" && params["threadId"] == THREAD {
            std::fs::write("acz-fake-resumed", THREAD).unwrap();
        }
        match message["method"].as_str() {
            Some("initialize") => {
                send(&json!({ "id": id, "result": { "userAgent": "fake-codex" } }))
            }
            // 知らないスレッドの再開は、エラーで断る。
            Some("thread/resume") if params["threadId"] != THREAD => send(&json!({ "id": id,
                "error": { "code": -32600, "message": "thread not found" } })),
            // 許可の審査が利用者の側へ回る指定でなければ、始めない。
            Some("thread/start" | "thread/resume" | "thread/fork")
                if params["approvalsReviewer"] != "user" =>
            {
                send(&json!({ "id": id,
                    "error": { "code": -32602, "message": "approvalsReviewer must be user" } }))
            }
            Some("thread/fork") => {
                std::fs::write("acz-fake-fork.json", params.to_string()).unwrap();
                active = "codex-copy";
                let mut turns =
                    vec![json!({"id":params["lastTurnId"],"status":"completed","items":[]})];
                if std::path::Path::new("acz-fake-ignore-cut").exists() {
                    // 境界を無視し、取り消したターンを含む応答。
                    turns.push(json!({"id":"native-2","status":"completed","items":[]}));
                }
                send(
                    &json!({"id":id,"result":{"thread":{"id":active,"forkedFromId":params["threadId"],"turns":turns},"model":"fake-codex"}}),
                );
            }
            Some("thread/start" | "thread/resume") => send(&json!({ "id": id, "result": {
                "thread": { "id": THREAD },
                "model": params["model"].as_str().unwrap_or("fake-codex") } })),
            Some("account/rateLimits/read") => send(&json!({ "id": id, "result": { "rateLimits": {
                "primary": { "usedPercent": 42, "windowDurationMins": 300,
                             "resetsAt": support::QUOTA_RESETS_AT },
                // 週間の枠は、戻る時刻が分からない。
                "secondary": { "usedPercent": 7, "windowDurationMins": 10080, "resetsAt": null } } } })),
            Some("thread/queue/add") => {
                assert_eq!(params["threadId"], THREAD);
                staged = params["input"][0]["text"].as_str().unwrap().to_string();
                send(
                    &json!({"id":id,"result":{"queuedSubmission":{"id":"q1","clientUserMessageId":params["clientUserMessageId"]}}}),
                );
            }
            Some("thread/queue/start") => {
                assert_eq!(params["queuedSubmissionId"], "q1");
                send(&json!({"id":id,"result":{"turn":{"id":TURN}}}));
                support::record_prompt("codex", &staged);
                delta("queued reply");
                complete("completed", Value::Null);
            }
            Some("turn/steer") => {
                assert_eq!(params["expectedTurnId"], TURN);
                let text = params["input"][0]["text"].as_str().unwrap();
                if text == "reject-now" {
                    send(&json!({"id":id,"error":{"code":-32602,"message":"not active"}}));
                } else {
                    support::record_prompt("codex", text);
                    send(&json!({"id":id,"result":{"turnId":TURN}}));
                    delta("steer reply");
                }
                complete("completed", Value::Null);
            }
            Some("turn/start") => {
                // ターンごとの指定を、試験が読めるように書き残す。
                let _ = std::fs::write("acz-fake-turn.json", params.to_string());
                let input = params["input"][0]["text"].as_str().unwrap_or_default();
                if input.starts_with("native-") || active != THREAD {
                    assert_eq!(params["threadId"], active);
                    native_turn += 1;
                    let turn = format!("native-{native_turn}");
                    send(
                        &json!({"id":id,"result":{"turn":{"id":turn,"status":"inProgress","items":[]}}}),
                    );
                    support::record_prompt("codex", input);
                    notify(
                        "item/agentMessage/delta",
                        json!({"threadId":active,"turnId":turn,"itemId":"reply","delta":active}),
                    );
                    notify(
                        "turn/completed",
                        json!({"threadId":active,"turn":{"id":turn,"status":"completed","items":[]}}),
                    );
                    continue;
                }
                send(
                    &json!({ "id": id, "result": { "turn": { "id": TURN, "status": "inProgress", "items": [] } } }),
                );
                support::record_input(&params["input"]);
                let prompt = params["input"][0]["text"].as_str().unwrap_or_default();
                support::record_prompt("codex", prompt);
                if prompt.starts_with("hold-delivery") {
                    continue;
                }
                if prompt.starts_with("parallel-test") {
                    notify(
                        "item/agentMessage/delta",
                        json!({"threadId":"child","turnId":"child-turn","itemId":"msg-1","delta":"child reply"}),
                    );
                    notify(
                        "turn/completed",
                        json!({"threadId":"child","turn":{"id":"child-turn","status":"completed"}}),
                    );
                    notify(
                        "turn/completed",
                        json!({"threadId":THREAD,"turn":{"id":"old-turn","status":"completed"}}),
                    );
                }
                if prompt.starts_with("child-write-test") {
                    // 親と子が同じ項目 ID を使い、子が先に許可を求める。
                    for (thread, path) in [
                        ("child", "../outside/escaped.txt"),
                        (THREAD, "src/generated.rs"),
                    ] {
                        notify(
                            "item/started",
                            json!({"threadId":thread,"turnId":TURN,
                            "item":{"type":"fileChange","id":"shared","changes":[
                                {"path":path,"kind":{"type":"add"},"diff":""}]}}),
                        );
                    }
                    asked = Some(json!("child-request"));
                    send(
                        &json!({"id":"child-request","method":"item/fileChange/requestApproval",
                        "params":{"threadId":"child","turnId":TURN,"itemId":"shared","startedAtMs":0}}),
                    );
                    continue;
                }
                if prompt.starts_with("compact-test") {
                    for status in ["completed", "failed"] {
                        let item = json!({"id":status,"type":"contextCompaction"});
                        notify(
                            "item/started",
                            json!({"threadId":THREAD,"turnId":TURN,"item":item}),
                        );
                        let mut end = item;
                        if status == "failed" {
                            end["status"] = json!("failed");
                        }
                        for _ in 0..2 {
                            notify(
                                "item/completed",
                                json!({"threadId":THREAD,"turnId":TURN,"item":end}),
                            );
                        }
                    }
                }
                match Scenario::of(prompt) {
                    Scenario::Handoff => {
                        delta(support::HANDOFF_TEXT);
                        complete("completed", Value::Null);
                    }
                    Scenario::Stream => {
                        support::CHUNKS.iter().for_each(|chunk| delta(chunk));
                        complete("completed", Value::Null);
                    }
                    Scenario::Approval(Ask::Write(path)) => {
                        notify(
                            "item/started",
                            json!({ "threadId": THREAD, "turnId": TURN, "item": {
                            "type": "fileChange", "id": "fc-1", "status": "inProgress",
                            "changes": [{ "path": path, "kind": { "type": "add" }, "diff": "" }] } }),
                        );
                        asked = Some(json!("srv-1"));
                        send(
                            &json!({ "id": "srv-1", "method": "item/fileChange/requestApproval",
                            "params": { "threadId": THREAD, "turnId": TURN, "itemId": "fc-1", "startedAtMs": 0 } }),
                        );
                    }
                    Scenario::Approval(Ask::Shell(command)) => {
                        asked = Some(json!("srv-1"));
                        send(
                            &json!({ "id": "srv-1", "method": "item/commandExecution/requestApproval",
                            "params": { "threadId": THREAD, "turnId": TURN, "itemId": "cmd-1",
                                        "startedAtMs": 0, "command": command, "cwd": "." } }),
                        );
                    }
                    Scenario::Quota => {
                        // 変わった枠（5 時間の枠）だけを知らせる。
                        notify(
                            "account/rateLimits/updated",
                            json!({ "rateLimits": { "primary": { "usedPercent": 55,
                                "windowDurationMins": 300, "resetsAt": support::QUOTA_RESETS_AT } } }),
                        );
                        support::CHUNKS.iter().for_each(|chunk| delta(chunk));
                        complete("completed", Value::Null);
                    }
                    Scenario::Slow => delta(support::SLOW_TEXT),
                    Scenario::RateLimit => {
                        let error = json!({ "message": support::LIMIT_MESSAGE, "codexErrorInfo": "usageLimitExceeded" });
                        notify(
                            "error",
                            json!({ "threadId": THREAD, "turnId": TURN, "error": error, "willRetry": false }),
                        );
                        complete("failed", error);
                    }
                    Scenario::Usage => {
                        delta("集計");
                        // キャッシュへの書き込みは、わざと報告しない。
                        turns_with_usage += 1;
                        if prompt.contains("test-compact") {
                            notify(
                                "item/completed",
                                json!({"threadId": THREAD, "turnId": TURN, "item":{"type":"contextCompaction","id":"compact"}}),
                            );
                            complete("completed", Value::Null);
                            continue;
                        }
                        let last = json!({ "totalTokens":125, "inputTokens": 105, "cachedInputTokens": 5, "outputTokens": 20 });
                        let total = json!({ "inputTokens": 105 * turns_with_usage,
                            "cachedInputTokens": 5 * turns_with_usage, "outputTokens": 20 * turns_with_usage });
                        notify(
                            "thread/tokenUsage/updated",
                            json!({ "threadId": THREAD, "turnId": TURN,
                            "tokenUsage": { "modelContextWindow": 500, "total": total, "last": last } }),
                        );
                        complete("completed", Value::Null);
                    }
                }
            }
            Some("turn/interrupt") => {
                send(&json!({ "id": id, "result": {} }));
                complete("interrupted", Value::Null);
            }
            // 許可の要求への応答。
            None if asked.as_ref() == Some(&id) => {
                asked = None;
                if id == "child-request" {
                    notify(
                        "turn/completed",
                        json!({"threadId":"child","turn":{"id":TURN,"status":"completed"}}),
                    );
                }
                let allowed = message["result"]["decision"] == "accept";
                delta(if allowed {
                    support::ALLOWED_TEXT
                } else {
                    support::DENIED_TEXT
                });
                complete("completed", Value::Null);
            }
            _ => {}
        }
    }
}
