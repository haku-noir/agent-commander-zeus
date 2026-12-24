//! 偽の `claude`（stream-json）。番号と順番は、実物の `command_lifecycle`、`system/status`、
//! `result`、`isReplay` に合わせる。

use serde_json::{Value, json};

use super::parse::Status;
use super::session::Open;
use super::{Call, Decision, Failure, Input, Outcome, State, Wire, send};

pub struct Claude;

/// `initialize` のフックの登録を読む。全部の道具を対象にする `PreToolUse` を 1 つだけ扱い、
/// ほかの形は、呼ばないまま進まないように断る。
fn registered(hooks: &Value) -> Result<Option<String>, &'static str> {
    let Some(events) = hooks.as_object() else {
        return Ok(None);
    };
    if events.keys().any(|event| event != "PreToolUse") {
        return Err("fake-claude supports only PreToolUse hooks");
    }
    let Some(entries) = events.get("PreToolUse") else {
        return Ok(None);
    };
    let all = |m: &Value| m.is_null() || m == "" || m == "*";
    match entries.as_array().map(Vec::as_slice) {
        Some([entry]) if all(&entry["matcher"]) => {
            match entry["hookCallbackIds"].as_array().map(Vec::as_slice) {
                Some([Value::String(id)]) => Ok(Some(id.clone())),
                _ => Err("fake-claude needs exactly one hookCallbackId"),
            }
        }
        _ => Err("fake-claude needs exactly one PreToolUse entry without a matcher"),
    }
}

/// `control_response` の中身から、答えを読む。
fn decision(response: &Value) -> Decision {
    let body = &response["response"];
    let hook = &body["hookSpecificOutput"];
    let text = |v: &Value| v.as_str().unwrap_or("拒否されました").to_string();
    match (
        body["behavior"].as_str(),
        hook["permissionDecision"].as_str(),
    ) {
        (Some("allow"), _) | (None, Some("allow")) => Decision::Allow,
        (Some(_), _) => Decision::Deny(text(&body["message"])),
        (None, Some("deny")) => Decision::Deny(text(&hook["permissionDecisionReason"])),
        _ => Decision::Pass,
    }
}

/// 起動の引数から、会話を開く。知らない会話の再開は、本物と同じく何も返さずに終わる。
pub(super) fn open(state: &mut State) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let value = |name: &str| {
        let at = args.iter().position(|a| a == name)?;
        args.get(at + 1).cloned()
    };
    let instructions = value("--append-system-prompt")
        .or_else(|| value("--system-prompt"))
        .or_else(|| {
            value("--append-system-prompt-file").and_then(|f| std::fs::read_to_string(f).ok())
        });
    let how = match value("--resume") {
        Some(source) if args.iter().any(|a| a == "--fork-session") => Open::Fork {
            source,
            through: value("--resume-session-at").unwrap_or_default(),
        },
        Some(id) => Open::Resume(id),
        None => Open::New,
    };
    if let Err(why) = state.open_session(how, instructions) {
        state.record.add("error", json!({ "message": why }));
        std::process::exit(1);
    }
}

/// 会話の番号を付けて出す。
fn emit(state: &State, mut line: Value) {
    line["session_id"] = json!(state.session.id);
    send(&line);
}

fn lifecycle(state: &mut State, input: usize, phase: &str) {
    if !state.lifecycle {
        return;
    }
    let uuid = state.next("event");
    let command = state.inputs[input].id.clone();
    emit(
        state,
        json!({ "type": "command_lifecycle", "command_uuid": command, "state": phase, "uuid": uuid }),
    );
}

fn init(state: &State) {
    emit(
        state,
        json!({ "type": "system", "subtype": "init", "model": "fake-claude",
                "permissionMode": "default" }),
    );
}

/// 要求を出したという知らせ。読んだ入力がなければ、番号の欄を付けない。
fn requesting(state: &State) {
    let ids: Vec<Value> = state
        .inputs
        .iter()
        .filter(|i| i.acked && !i.done)
        .map(|i| i.id.clone())
        .collect();
    let mut line = json!({ "type": "system", "subtype": "status", "status": "requesting" });
    if !ids.is_empty() {
        line["user_message_uuids"] = json!(ids);
    }
    emit(state, line);
}

fn replay(state: &State, input: &Input) {
    emit(
        state,
        json!({ "type": "user", "message": { "role": "user", "content": input.text },
                "parent_tool_use_id": null, "uuid": input.id, "isReplay": true }),
    );
}

/// `isReplay` は、応答が始まるときに出る。
fn flush_replay(state: &mut State) {
    let waiting = match &mut state.turn {
        Some(turn) => std::mem::take(&mut turn.replay),
        None => Vec::new(),
    };
    for index in waiting {
        replay(state, &state.inputs[index]);
    }
}

fn assistant(state: &mut State, block: Value) {
    flush_replay(state);
    let uuid = state.next("message");
    if let Some(turn) = &mut state.turn {
        turn.point = uuid.clone();
    }
    let mut message = json!({ "role": "assistant", "model": "fake-claude", "content": [block] });
    if let Some(usage) = state.usage {
        message["usage"] = json!({ "input_tokens": usage.input, "output_tokens": usage.output,
            "cache_read_input_tokens": usage.cached, "cache_creation_input_tokens": 0 });
    }
    emit(
        state,
        json!({ "type": "assistant", "message": message, "uuid": uuid, "parent_tool_use_id": null }),
    );
}

fn tool_use(call: &Call) -> (&'static str, Value) {
    match &call.command {
        Some(command) => ("Bash", json!({ "command": command })),
        None => ("Write", json!({ "file_path": call.path, "content": "" })),
    }
}

impl Wire for Claude {
    fn receive(&self, state: &mut State, message: Value) {
        match message["type"].as_str() {
            Some("user") => {
                let content = &message["message"]["content"];
                let text = content.as_str().unwrap_or_else(|| {
                    content
                        .as_array()
                        .into_iter()
                        .flatten()
                        .find(|block| block["type"] == "text")
                        .and_then(|block| block["text"].as_str())
                        .unwrap_or_default()
                });
                let id = match message["uuid"].is_null() {
                    true => json!(state.next("input")),
                    false => message["uuid"].clone(),
                };
                let busy = state.turn.is_some();
                state.inputs.push(Input {
                    id,
                    text: text.to_string(),
                    later: busy && message["priority"] == "later",
                    ..Input::default()
                });
                // 応答中に届いた入力は、すぐ預かったと知らせる。
                if busy {
                    let index = state.inputs.len() - 1;
                    state.inputs[index].announced = true;
                    self.announce(state, index);
                }
            }
            Some("control_response") => {
                let response = &message["response"];
                let id = response["request_id"].as_str().unwrap_or_default();
                if let Some(answer) = state.asking.get_mut(id) {
                    *answer = Some(decision(response));
                }
            }
            Some("control_request") => {
                let request = &message["request"];
                let mut response = json!({ "subtype": "success",
                                           "request_id": message["request_id"] });
                match request["subtype"].as_str() {
                    Some("initialize") => match registered(&request["hooks"]) {
                        Ok(hook) => {
                            state.hook = hook;
                            response["response"] = json!({ "commands": [] });
                        }
                        Err(why) => {
                            response["subtype"] = json!("error");
                            response["error"] = json!(why);
                        }
                    },
                    Some("interrupt") => state.interrupt(),
                    _ => response["subtype"] = json!("error"),
                }
                send(&json!({ "type": "control_response", "response": response }));
            }
            _ => {}
        }
    }

    fn announce(&self, state: &mut State, input: usize) {
        lifecycle(state, input, "queued");
    }

    fn ack(&self, state: &mut State, picked: &[usize], first: bool) {
        if first {
            picked.iter().for_each(|&i| lifecycle(state, i, "started"));
            // 実物の `/compact` は、要求の知らせを出さずに圧縮を始める。
            let compact = picked
                .iter()
                .any(|&i| state.inputs[i].text.starts_with("/compact"));
            if !compact {
                init(state);
                requesting(state);
            }
            if let Some(turn) = &mut state.turn {
                turn.replay.extend_from_slice(picked);
            }
        } else {
            picked.iter().for_each(|&i| replay(state, &state.inputs[i]));
            picked.iter().for_each(|&i| lifecycle(state, i, "started"));
            requesting(state);
        }
    }

    fn say(&self, state: &mut State, chunks: &[String]) {
        flush_replay(state);
        for chunk in chunks {
            emit(
                state,
                json!({ "type": "stream_event", "parent_tool_use_id": null, "event": {
                "type": "content_block_delta", "index": 0,
                "delta": { "type": "text_delta", "text": chunk } } }),
            );
        }
        assistant(state, json!({ "type": "text", "text": chunks.concat() }));
    }

    fn call(&self, state: &mut State, call: &Call) {
        let (name, input) = tool_use(call);
        assistant(
            state,
            json!({ "type": "tool_use", "id": call.id, "name": name, "input": input }),
        );
    }

    fn hook(&self, state: &mut State, call: &Call) -> Option<String> {
        let callback = state.hook.clone()?;
        let request = state.next("request");
        let (name, input) = tool_use(call);
        let transcript = state.dir.join(format!("session-{}.json", state.session.id));
        send(
            &json!({ "type": "control_request", "request_id": request, "flush": true,
            "request": { "subtype": "hook_callback", "callback_id": callback,
                "tool_use_id": call.id,
                "input": { "session_id": state.session.id, "transcript_path": transcript,
                    "cwd": std::env::current_dir().ok(), "permission_mode": "default",
                    "model": "fake-claude", "hook_event_name": "PreToolUse",
                    "tool_name": name, "tool_input": input, "tool_use_id": call.id } } }),
        );
        Some(request)
    }

    fn hook_denial(&self, call: &Call, reason: &str) -> String {
        format!("PreToolUse:{} hook error: {reason}", tool_use(call).0)
    }

    fn permission(&self, state: &mut State, call: &Call) -> String {
        let request = state.next("request");
        let (name, input) = tool_use(call);
        send(
            &json!({ "type": "control_request", "request_id": request, "request": {
            "subtype": "can_use_tool", "tool_name": name, "input": input,
            "tool_use_id": call.id } }),
        );
        request
    }

    fn result(&self, state: &mut State, call: &Call, output: &str, outcome: Outcome) {
        if outcome == Outcome::Denied {
            let (name, input) = tool_use(call);
            state
                .denials
                .push(json!({ "tool_name": name, "tool_use_id": call.id, "tool_input": input }));
        }
        emit(
            state,
            json!({ "type": "user", "parent_tool_use_id": null, "message": { "role": "user",
            "content": [{ "type": "tool_result", "tool_use_id": call.id, "content": output,
                          "is_error": outcome != Outcome::Ok }] } }),
        );
    }

    fn quota(&self, state: &mut State, used_percent: f64, resets_at: i64) {
        let status = match used_percent {
            p if p >= 100.0 => "rejected",
            p if p >= 80.0 => "allowed_warning",
            _ => "allowed",
        };
        let window = json!({ "utilization": used_percent / 100.0, "resetsAt": resets_at,
                             "status": status });
        emit(
            state,
            json!({ "type": "rate_limit_event", "rate_limit_info": {
            "status": status, "rateLimitType": "five_hour", "resetsAt": resets_at,
            "utilization": used_percent / 100.0, "unifiedWindows": { "five_hour": window } } }),
        );
    }

    fn compact_begin(&self, state: &mut State) {
        emit(
            state,
            json!({ "type": "system", "subtype": "status", "status": "compacting" }),
        );
    }

    fn compact_end(&self, state: &mut State, failed: bool) {
        let result = if failed { "failed" } else { "success" };
        emit(
            state,
            json!({ "type": "system", "subtype": "status", "status": null,
                    "compact_result": result }),
        );
        if !failed {
            init(state);
            emit(
                state,
                json!({ "type": "system", "subtype": "compact_boundary" }),
            );
            emit(
                state,
                json!({ "type": "user", "parent_tool_use_id": null, "message": { "role": "user",
                        "content": "前の会話の要約（架空）" } }),
            );
        }
    }

    fn background(&self, state: &mut State, running: u32) {
        let task = |n| json!({ "task_id": format!("task-{n}"), "task_type": "local_bash" });
        let tasks: Vec<Value> = (1..=running).map(task).collect();
        emit(
            state,
            json!({ "type": "system", "subtype": "background_tasks_changed", "tasks": tasks }),
        );
    }

    /// 実物は、作った後も裏の処理の一覧に出さない。
    fn book(&self, state: &mut State, cancel: bool) {
        let (name, input, output) = match cancel {
            false => (
                "CronCreate",
                json!({ "cron": "0 0 1 1 *", "prompt": "x", "recurring": false }),
                "Scheduled one-shot task fake-job (0 0 1 1 *). Session-only (not written to disk, dies when Claude exits).",
            ),
            true => (
                "CronDelete",
                json!({ "id": "fake-job" }),
                "Cancelled job fake-job.",
            ),
        };
        let id = state.next("call");
        assistant(
            state,
            json!({ "type": "tool_use", "id": id, "name": name, "input": input }),
        );
        emit(
            state,
            json!({ "type": "user", "parent_tool_use_id": null, "message": { "role": "user",
                "content": [{ "type": "tool_result", "tool_use_id": id, "content": output }] } }),
        );
    }

    fn self_start(&self, state: &mut State) {
        let task = state.next("task");
        emit(
            state,
            json!({ "type": "system", "subtype": "task_notification", "task_id": task,
                    "status": "completed" }),
        );
        init(state);
        requesting(state);
    }

    fn complete(
        &self,
        state: &mut State,
        picked: &[usize],
        status: Status,
        failure: Option<&Failure>,
        wrong_id: bool,
    ) {
        flush_replay(state);
        let end = match status {
            Status::Interrupted => "cancelled",
            _ => "completed",
        };
        // 差し込みの終わりは `result` の前、応答を始めた入力の終わりは後に出る。
        let (opener, steered) = match picked.split_first() {
            Some((first, rest)) if !wrong_id => (Some(*first), rest.to_vec()),
            _ => (None, Vec::new()),
        };
        steered.iter().for_each(|&i| lifecycle(state, i, end));
        let success = status == Status::Completed && failure.is_none();
        let output = state.turn.as_ref().map(|t| t.output.clone());
        let mut line = json!({ "type": "result",
            "subtype": if success { "success" } else { "error_during_execution" },
            "is_error": !success,
            "result": failure.map_or_else(
                || output.unwrap_or_default(),
                |f| format!("Claude {}", f.message),
            ),
            "queued_turn_count": 0,
            "permission_denials": std::mem::take(&mut state.denials),
            "terminal_reason": match status {
                Status::Interrupted => "aborted_streaming",
                Status::Completed => "completed",
                Status::Failed => "error",
            } });
        line["uuid"] = json!(state.next("result"));
        let ids: Vec<Value> = match wrong_id {
            true => vec![json!("fake-wrong-uuid")],
            false => picked.iter().map(|&i| state.inputs[i].id.clone()).collect(),
        };
        if !ids.is_empty() {
            line["user_message_uuids"] = json!(ids);
        }
        if state.turn.as_ref().is_some_and(|t| t.self_started) {
            line["origin"] = json!({ "kind": "task-notification", "producer": "session-task" });
        }
        if let Some(status) = failure.and_then(|f| f.api_status) {
            line["api_error_status"] = json!(status);
        }
        if let Some(usage) = state.usage.take() {
            let mut model = json!({ "inputTokens": usage.input, "outputTokens": usage.output,
                                    "cacheReadInputTokens": usage.cached });
            if let Some(window) = usage.window {
                model["contextWindow"] = json!(window);
            }
            line["modelUsage"] = json!({ "fake-claude": model });
            line["model_usage_since_last_result"] = line["modelUsage"].clone();
        }
        emit(state, line);
        if let Some(index) = opener {
            lifecycle(state, index, end);
        }
    }
}
