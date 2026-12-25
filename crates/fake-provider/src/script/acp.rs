//! 偽の ACP エージェント（agy）。受領の知らせは無く、完了は `session/prompt` の返事。
//! 応答中の 2 つ目の指示は同じ応答に混ざり、1 つ目の返事が先に返る。

use serde_json::{Value, json};

use super::parse::Status;
use super::session::{Open, Session};
use super::{Call, Decision, Failure, Input, Outcome, State, Wire, send};
use crate::Provider;

pub struct Acp;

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
pub(crate) fn print_usage() {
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

fn reply(id: &Value, result: Value) {
    send(&json!({ "jsonrpc": "2.0", "id": id, "result": result }));
}

fn refuse(id: &Value, code: i64, message: &str) {
    send(&json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }));
}

fn update(session: &str, update: Value) {
    send(&json!({ "jsonrpc": "2.0", "method": "session/update",
                  "params": { "sessionId": session, "update": update } }));
}

fn chunk(session: &str, kind: &str, text: &str, message: &str) {
    update(
        session,
        json!({ "sessionUpdate": kind, "messageId": message,
                "content": { "type": "text", "text": text } }),
    );
}

fn tool(call: &Call, event: &str, status: &str) -> Value {
    let (name, kind, args) = match &call.command {
        Some(command) => ("run_command", "execute", json!({ "CommandLine": command })),
        None => ("write_file", "edit", json!({ "Path": call.path })),
    };
    let mut value = json!({ "sessionUpdate": event, "toolCallId": call.id, "name": name,
        "args": args, "status": status, "kind": kind,
        "title": call.command.as_ref().or(call.path.as_ref()), "rawInput": args });
    if let Some(path) = &call.path {
        value["locations"] = json!([{ "path": path }]);
    }
    value
}

/// 利用者の設定の代わり。記録のフォルダに置く。`mode` は始めのモード、`stuck` は、変えられないこと。
const USER_CONFIG: &str = "user-config.json";

fn user_config(state: &State) -> Value {
    let text = std::fs::read_to_string(state.dir.join(USER_CONFIG)).unwrap_or_default();
    serde_json::from_str(&text).unwrap_or(Value::Null)
}

/// 設定の一覧。実物と同じく、モードも並ぶ。
fn options(state: &State) -> Value {
    let (model, effort, mode) = &state.choices;
    let mut options = config_options(model, effort);
    if let Some(list) = options.as_array_mut() {
        let names = ["default", "accept-edits", "auto", "plan"];
        let choices: Vec<Value> = names
            .iter()
            .map(|name| json!({ "value": name, "name": name }))
            .collect();
        list.push(json!({ "id": "mode", "name": "Mode", "category": "mode",
                          "type": "select", "currentValue": mode, "options": choices }));
    }
    options
}

fn instructions(params: &Value) -> Option<String> {
    let text = &params["_meta"]["antigravity"]["systemPrompt"]["append"];
    text.as_str().map(str::to_string)
}

fn open(state: &mut State, id: &Value, method: &str, params: &Value) {
    let how = match method {
        "session/load" => Open::Resume(params["sessionId"].as_str().unwrap_or_default().into()),
        _ => Open::New,
    };
    if let Err(why) = state.open_session(how, instructions(params)) {
        return refuse(id, -32002, &why);
    }
    // 再開では、返事の前に、過去の発言を流し直す。
    let session = &state.session;
    for past in &session.history {
        for input in &past.inputs {
            chunk(&session.id, "user_message_chunk", input, &past.turn);
        }
        if !past.output.is_empty() {
            chunk(
                &session.id,
                "agent_message_chunk",
                &past.output,
                &past.point,
            );
        }
    }
    let mode = user_config(state)["mode"]
        .as_str()
        .unwrap_or("default")
        .to_string();
    state.choices = ("fake-acp".into(), "medium".into(), mode);
    let mut result = json!({ "configOptions": options(state),
                             "modes": { "currentModeId": state.choices.2 } });
    if method == "session/new" {
        result["sessionId"] = json!(session.id);
    }
    reply(id, result);
}

/// その応答の、ここまでの累計。
fn turn_usage(usage: super::Usage) -> Value {
    json!({ "inputTokens": usage.input, "outputTokens": usage.output,
            "cachedReadTokens": usage.cached, "cachedWriteTokens": 0,
            "totalTokens": usage.input + usage.cached + usage.output })
}

impl Wire for Acp {
    fn receive(&self, state: &mut State, message: Value) {
        let id = message["id"].clone();
        let params = &message["params"];
        let Some(method) = message["method"].as_str() else {
            let request = id.as_str().unwrap_or_default();
            if let Some(answer) = state.asking.get_mut(request) {
                *answer = Some(match message["result"]["outcome"]["optionId"] == "allow" {
                    true => Decision::Allow,
                    false => Decision::Deny("拒否されました".into()),
                });
            }
            return;
        };
        match method {
            "initialize" => reply(
                &id,
                json!({ "protocolVersion": params["protocolVersion"],
                    "agentInfo": { "name": "agy", "version": "1.6.2" },
                    "agentCapabilities": { "loadSession": true,
                        "sessionCapabilities": { "fork": {} },
                        "promptCapabilities": { "image": true, "audio": true,
                                                "embeddedContext": true },
                        "_meta": { "antigravity": {
                            "systemPrompt": { "append": user_config(state)["no_prompt"] != true } } } } }),
            ),
            "session/new" | "session/load" => open(state, &id, method, params),
            "session/fork" => {
                let point = &params["_meta"]["jetbrains"]["air"]["fork"]["messageId"];
                let how = Open::Fork {
                    source: params["sessionId"].as_str().unwrap_or_default().into(),
                    through: point.as_str().unwrap_or_default().into(),
                };
                let new_id = state.next("fork");
                match Session::open(&state.dir, Provider::Acp, new_id, how, instructions(params)) {
                    Ok(session) => reply(&id, json!({ "sessionId": session.id })),
                    Err(why) => refuse(&id, -32002, &why),
                }
            }
            "session/set_config_option" => {
                let value = params["value"].as_str().unwrap_or_default();
                let stuck = user_config(state)["stuck"] == true;
                match params["configId"].as_str() {
                    Some("model") => state.choices.0 = value.into(),
                    Some("mode") if stuck => {}
                    Some("mode") => state.choices.2 = value.into(),
                    _ => state.choices.1 = value.into(),
                }
                reply(&id, json!({ "configOptions": options(state) }));
                // 実物は、返事の後に、同じ内容を知らせる。
                let told = json!({ "sessionUpdate": "config_option_update",
                                   "configOptions": options(state) });
                update(&state.session.id, told);
            }
            "session/prompt" => state.inputs.push(Input {
                rpc: id,
                text: params["prompt"][0]["text"]
                    .as_str()
                    .unwrap_or_default()
                    .into(),
                ..Input::default()
            }),
            "session/cancel" => state.interrupt(),
            _ => refuse(&id, -32601, "Method not found"),
        }
    }

    fn announce(&self, _state: &mut State, _input: usize) {}

    fn say(&self, state: &mut State, chunks: &[String]) {
        let message = state.next("step");
        if let Some(turn) = &mut state.turn {
            turn.point = message.clone();
        }
        for text in chunks {
            chunk(&state.session.id, "agent_message_chunk", text, &message);
        }
    }

    fn call(&self, state: &mut State, call: &Call) {
        update(&state.session.id, tool(call, "tool_call", "pending"));
    }

    fn permission(&self, state: &mut State, call: &Call) -> String {
        let request = state.next("request");
        send(
            &json!({ "jsonrpc": "2.0", "id": request, "method": "session/request_permission",
            "params": { "sessionId": state.session.id,
                "toolCall": tool(call, "tool_call", "pending"),
                "options": [
                    { "optionId": "allow", "name": "Allow", "kind": "allow_once" },
                    { "optionId": "deny", "name": "Deny", "kind": "reject_once" } ] } }),
        );
        request
    }

    fn result(&self, state: &mut State, call: &Call, output: &str, outcome: Outcome) {
        let session = &state.session.id;
        if outcome != Outcome::Denied {
            update(session, tool(call, "tool_call_update", "in_progress"));
        }
        let status = match outcome {
            Outcome::Ok => "completed",
            _ => "failed",
        };
        let mut done = tool(call, "tool_call_update", status);
        done["rawOutput"] = json!(output);
        done["content"] =
            json!([{ "type": "content", "content": { "type": "text", "text": output } }]);
        update(session, done);
    }

    fn usage(&self, state: &mut State) {
        let Some(usage) = state.usage else { return };
        update(
            &state.session.id,
            json!({ "sessionUpdate": "usage_update",
                    "used": usage.input + usage.cached + usage.output,
                    "size": usage.window.unwrap_or(1_048_576),
                    "_meta": { "antigravity": { "turnUsage": turn_usage(usage) } } }),
        );
    }

    fn complete(
        &self,
        state: &mut State,
        picked: &[usize],
        status: Status,
        failure: Option<&Failure>,
        wrong_id: bool,
    ) {
        for &index in picked {
            let mut id = state.inputs[index].rpc.clone();
            if wrong_id {
                id = json!(id.as_i64().unwrap_or(0) + 1000);
            }
            match (failure, status) {
                (Some(failure), _) => send(&json!({ "jsonrpc": "2.0", "id": id, "error": {
                    "code": failure.code,
                    "message": format!("Quota exceeded: {}", failure.message),
                    "data": { "resetsAt": failure.resets_at } } })),
                (None, Status::Failed) => refuse(&id, -32603, "Internal error"),
                (None, Status::Interrupted) => reply(&id, json!({ "stopReason": "cancelled" })),
                (None, Status::Completed) => {
                    let mut end = json!({ "stopReason": "end_turn" });
                    if let Some(usage) = state.usage.take() {
                        end["usage"] = turn_usage(usage);
                    }
                    reply(&id, end);
                }
            }
        }
    }
}
