//! 偽の `codex app-server`（`jsonrpc` の欄が無い JSON-RPC）。順番は実物に合わせる：
//! `turn/start` の返事 → `turn/started` → `clientId` の付いた `item/started` → `turn/completed`。

use std::io::Write;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use super::parse::{Status, SteerMode};
use super::session::Open;
use super::{Call, Decision, Failure, Input, Outcome, State, Wire, send};

pub struct Codex;

fn reply(id: &Value, result: Value) {
    send(&json!({ "id": id, "result": result }));
}

fn refuse(id: &Value, code: i64, message: &str) {
    send(&json!({ "id": id, "error": { "code": code, "message": message } }));
}

/// 進んでいる応答の番号。終わった後の出力は、前の応答の番号で出る。
fn turn_id(state: &State) -> String {
    let turn = state.turn.as_ref();
    turn.map_or_else(|| state.last_turn.clone(), |t| t.id.clone())
}

fn notify(state: &State, method: &str, mut params: Value) {
    params["threadId"] = json!(state.session.id);
    send(&json!({ "method": method, "params": params }));
}

/// 応答の番号を付けた知らせ。
fn in_turn(state: &State, method: &str, mut params: Value) {
    params["turnId"] = json!(turn_id(state));
    notify(state, method, params);
}

fn turn_value(id: &str, status: &str, error: Value) -> Value {
    json!({ "id": id, "status": status, "items": [], "error": error })
}

fn rollout(state: &State) -> std::path::PathBuf {
    state
        .dir
        .join(format!("rollout-{}.jsonl", state.session.id))
}

fn open(state: &mut State, id: &Value, method: &str, params: &Value) {
    // 許可の審査が利用者の側へ回る指定でなければ、始めない。
    if params["approvalsReviewer"] != "user" {
        return refuse(id, -32602, "approvalsReviewer must be user");
    }
    let text = |key: &str| params[key].as_str().unwrap_or_default().to_string();
    let how = match method {
        "thread/resume" => Open::Resume(text("threadId")),
        "thread/fork" => Open::Fork {
            source: text("threadId"),
            through: text("lastTurnId"),
        },
        _ => Open::New,
    };
    let instructions = params["developerInstructions"].as_str().map(str::to_string);
    if let Err(why) = state.open_session(how, instructions) {
        return refuse(id, -32600, &why);
    }
    let turns: Vec<Value> = state
        .session
        .history
        .iter()
        .map(|past| turn_value(&past.turn, "completed", Value::Null))
        .collect();
    let mut thread = json!({ "id": state.session.id, "turns": turns, "path": rollout(state) });
    if method == "thread/fork" {
        thread["forkedFromId"] = params["threadId"].clone();
    }
    let model = params["model"].as_str().unwrap_or("fake-codex");
    reply(id, json!({ "thread": thread, "model": model }));
}

fn push(state: &mut State, id: Value, rpc: Value, text: &str) {
    let later = state.turn.is_some();
    state.inputs.push(Input {
        id,
        rpc,
        text: text.to_string(),
        later,
        ..Input::default()
    });
}

fn steer(state: &mut State, id: &Value, params: &Value) {
    let Some(turn) = state.turn.as_ref().map(|t| t.id.clone()) else {
        return refuse(id, -32600, "no active turn to steer");
    };
    if state.compacting {
        let message = "cannot steer a compact turn";
        return send(
            &json!({ "id": id, "error": { "code": -32600, "message": message,
            "data": { "message": message,
                      "codexErrorInfo": { "activeTurnNotSteerable": { "turnKind": "compact" } } } } }),
        );
    }
    let expected = params["expectedTurnId"].as_str().unwrap_or_default();
    if expected != turn {
        let message = format!("expected active turn id `{expected}` but found `{turn}`");
        return refuse(id, -32600, &message);
    }
    let (mode, message) = state.steer.clone();
    if mode == SteerMode::Reject {
        return refuse(id, -32600, message.as_deref().unwrap_or("steer rejected"));
    }
    state.inputs.push(Input {
        id: params["clientUserMessageId"].clone(),
        text: params["input"][0]["text"]
            .as_str()
            .unwrap_or_default()
            .into(),
        announced: true,
        taken: false,
        ..Input::default()
    });
    if mode == SteerMode::Accept {
        reply(id, json!({ "turnId": turn }));
    }
}

fn item(state: &State, phase: &str, item: Value) {
    in_turn(state, phase, json!({ "item": item }));
}

fn tool_item(call: &Call, status: &str) -> Value {
    match &call.command {
        Some(command) => json!({ "type": "commandExecution", "id": call.id, "command": command,
            "cwd": std::env::current_dir().ok(), "status": status, "commandActions": [] }),
        None => json!({ "type": "fileChange", "id": call.id, "status": status,
            "changes": [{ "path": call.path, "kind": { "type": "add" }, "diff": "" }] }),
    }
}

impl Wire for Codex {
    fn receive(&self, state: &mut State, message: Value) {
        let id = message["id"].clone();
        let params = &message["params"];
        let text = params["input"][0]["text"].as_str().unwrap_or_default();
        let Some(method) = message["method"].as_str() else {
            let request = id.as_str().unwrap_or_default();
            if let Some(answer) = state.asking.get_mut(request) {
                let decision = message["result"]["decision"].as_str().unwrap_or_default();
                *answer = Some(match decision.starts_with("accept") {
                    true => Decision::Allow,
                    false => Decision::Deny("拒否されました".into()),
                });
            }
            return;
        };
        match method {
            "initialize" => reply(&id, json!({ "userAgent": "fake-codex" })),
            "initialized" => {}
            "thread/start" | "thread/resume" | "thread/fork" => open(state, &id, method, params),
            "account/rateLimits/read" => reply(
                &id,
                json!({ "rateLimits": { "primary": { "usedPercent": 42,
                    "windowDurationMins": 300, "resetsAt": 1_800_000_000 } } }),
            ),
            "turn/start" => push(state, params["clientUserMessageId"].clone(), id, text),
            "turn/steer" => steer(state, &id, params),
            "turn/interrupt" => {
                reply(&id, json!({}));
                state.interrupt();
            }
            "thread/compact/start" => {
                reply(&id, json!({}));
                push(state, Value::Null, Value::Null, "/compact");
            }
            "thread/queue/add" => {
                state.staged = Some((params["clientUserMessageId"].clone(), text.to_string()));
                reply(
                    &id,
                    json!({ "queuedSubmission": { "id": "queued-1",
                        "clientUserMessageId": params["clientUserMessageId"] } }),
                );
            }
            "thread/queue/start" => match state.staged.take() {
                Some((client, text)) => push(state, client, id, &text),
                None => refuse(&id, -32600, "queued submission not found"),
            },
            _ => refuse(&id, -32601, "Method not found"),
        }
    }

    fn announce(&self, state: &mut State, input: usize) {
        let turn = turn_value(&turn_id(state), "inProgress", Value::Null);
        let rpc = &state.inputs[input].rpc;
        if !rpc.is_null() {
            reply(rpc, json!({ "turn": turn }));
        }
        notify(state, "turn/started", json!({ "turn": turn }));
    }

    fn ack(&self, state: &mut State, picked: &[usize], _first: bool) {
        for &index in picked {
            let id = state.next("item");
            let input = &state.inputs[index];
            let message = json!({ "type": "userMessage", "id": id, "clientId": input.id,
                "content": [{ "type": "text", "text": input.text }] });
            item(state, "item/started", message.clone());
            item(state, "item/completed", message);
        }
    }

    fn say(&self, state: &mut State, chunks: &[String]) {
        let id = state.next("item");
        item(
            state,
            "item/started",
            json!({ "type": "agentMessage", "id": id, "text": "" }),
        );
        for chunk in chunks {
            in_turn(
                state,
                "item/agentMessage/delta",
                json!({ "itemId": id, "delta": chunk }),
            );
        }
        item(
            state,
            "item/completed",
            json!({ "type": "agentMessage", "id": id, "text": chunks.concat() }),
        );
    }

    fn call(&self, state: &mut State, call: &Call) {
        item(state, "item/started", tool_item(call, "inProgress"));
    }

    fn permission(&self, state: &mut State, call: &Call) -> String {
        let request = state.next("request");
        let (method, mut params) = match &call.command {
            Some(command) => (
                "item/commandExecution/requestApproval",
                json!({ "command": command, "cwd": std::env::current_dir().ok() }),
            ),
            None => ("item/fileChange/requestApproval", json!({})),
        };
        params["threadId"] = json!(state.session.id);
        params["turnId"] = json!(turn_id(state));
        params["itemId"] = json!(call.id);
        params["startedAtMs"] = json!(0);
        send(&json!({ "id": request, "method": method, "params": params }));
        request
    }

    fn result(&self, state: &mut State, call: &Call, output: &str, outcome: Outcome) {
        let (status, code) = match outcome {
            Outcome::Ok => ("completed", json!(0)),
            Outcome::Failed => ("failed", json!(1)),
            Outcome::Denied => ("declined", Value::Null),
        };
        let mut done = tool_item(call, status);
        if call.command.is_some() {
            done["aggregatedOutput"] = json!(output);
            done["exitCode"] = code;
        }
        item(state, "item/completed", done);
    }

    fn usage(&self, state: &mut State) {
        let Some(usage) = state.usage else { return };
        let total = &mut state.total_usage;
        *total = (
            total.0 + usage.input + usage.cached,
            total.1 + usage.cached,
            total.2 + usage.output,
        );
        // Codex の入力は、キャッシュから読んだ分を含む。
        let last = json!({ "totalTokens": usage.input + usage.cached + usage.output,
            "inputTokens": usage.input + usage.cached, "cachedInputTokens": usage.cached,
            "outputTokens": usage.output });
        let total = json!({ "inputTokens": total.0, "cachedInputTokens": total.1,
            "outputTokens": total.2 });
        in_turn(
            state,
            "thread/tokenUsage/updated",
            json!({ "tokenUsage": { "total": total, "last": last,
                    "modelContextWindow": usage.window } }),
        );
    }

    fn quota(&self, _state: &mut State, used_percent: f64, resets_at: i64) {
        send(
            &json!({ "method": "account/rateLimits/updated", "params": { "rateLimits": {
                "primary": { "usedPercent": used_percent, "windowDurationMins": 300,
                             "resetsAt": resets_at } } } }),
        );
    }

    fn compact_begin(&self, state: &mut State) {
        state.compact_item = state.next("item");
        let start = json!({ "type": "contextCompaction", "id": state.compact_item });
        item(state, "item/started", start);
    }

    fn compact_end(&self, state: &mut State, failed: bool) {
        let mut end = json!({ "type": "contextCompaction", "id": state.compact_item });
        if failed {
            end["status"] = json!("failed");
        }
        item(state, "item/completed", end);
    }

    /// 実物の会話の記録と同じ形で、理由を `task_complete` に書き足す。
    fn safety_stop(&self, state: &mut State, message: &str) {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let line = json!({ "type": "event_msg", "payload": {
            "type": "task_complete", "turn_id": turn_id(state), "root_turn_id": turn_id(state),
            "last_agent_message": null, "completed_at": now,
            "error": { "message": message, "codex_error_info": "cyber_policy" } } });
        let file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(rollout(state));
        if let Err(error) = file.and_then(|mut f| writeln!(f, "{line}")) {
            state.fail(&format!("会話の記録を書けません: {error}"));
        }
    }

    fn complete(
        &self,
        state: &mut State,
        _picked: &[usize],
        status: Status,
        failure: Option<&Failure>,
        wrong_id: bool,
    ) {
        let id = match wrong_id {
            true => "turn-wrong".to_string(),
            false => turn_id(state),
        };
        // `completed` を指定した打ち切りは、見た目が正常な完了になる。
        let error = match failure.filter(|_| status == Status::Failed) {
            Some(failure) => {
                let error =
                    json!({ "message": failure.message, "codexErrorInfo": failure.codex_info });
                in_turn(
                    state,
                    "error",
                    json!({ "error": error, "willRetry": false }),
                );
                error
            }
            None => Value::Null,
        };
        let status = match status {
            Status::Completed => "completed",
            Status::Failed => "failed",
            Status::Interrupted => "interrupted",
        };
        notify(
            state,
            "turn/completed",
            json!({ "turn": turn_value(&id, status, error) }),
        );
    }
}
