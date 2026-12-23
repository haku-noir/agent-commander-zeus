//! Claude Code のアダプタ。
//!
//! `claude` を印字モード（`-p`）で起動し、標準入出力の上で 1 行 1 件の JSON（stream-json）を
//! やり取りする。ツールの許可は、`claude` からの `control_request`（`can_use_tool`）に
//! `control_response` で答える。

pub mod link;

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use acz_core_domain::ProviderKind;
use acz_provider_traits::ShellOrigin;
use acz_provider_traits::quota::{FIVE_HOUR_MINS, WEEKLY_MINS, epoch_to_ms};
use acz_provider_traits::stdio::{LaunchSpec, StdioProcess, read_lines};
use acz_provider_traits::{
    ApprovalResponse, ContextUsage, EventChannel, EventStream, NormalizedStreamEvent as Event,
    ProviderAdapter, ProviderError, ProviderQuotaSnapshot, QuotaStatus, QuotaWindow,
    RateLimitSignal, SessionConfig, SessionHandle, SessionTable, ToolIntent, TurnInput,
    TurnStopReason, Usage, new_handle_id,
};
use serde_json::{Value, json};

/// `claude` の起動方法。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaudeConfig {
    /// 実行ファイル。
    pub program: String,
    /// 既定のモデル。セッションの指定が優先される。
    pub model: Option<String>,
    /// 既定の努力度。セッションの指定が優先される。
    pub effort: Option<String>,
}

impl Default for ClaudeConfig {
    fn default() -> Self {
        Self {
            program: "claude".into(),
            model: None,
            effort: None,
        }
    }
}

/// 起動の引数を組み立てる。`resume` があれば、そのセッションを続ける。
pub fn launch_args(
    config: &ClaudeConfig,
    session: &SessionConfig,
    resume: Option<&str>,
) -> Vec<String> {
    let mut args: Vec<String> = [
        "-p",
        "--input-format",
        "stream-json",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-prompts",
        "host",
        // 許可の問い合わせを、標準入出力の `control_request` で受け取る。
        "--permission-prompt-tool",
        "stdio",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    if let Some(model) = session.model.as_ref().or(config.model.as_ref()) {
        args.extend(["--model".into(), model.clone()]);
    }
    if let Some(effort) = session.effort.as_ref().or(config.effort.as_ref()) {
        args.extend(["--effort".into(), effort.clone()]);
    }
    if let Some(session_id) = resume {
        args.extend(["--resume".into(), session_id.to_string()]);
    }
    args
}

fn text_of(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

/// 検索フィルターは起点の下に限定する。
fn local_search_target(raw: &str) -> bool {
    if raw.is_empty()
        || raw.trim() != raw
        || raw.starts_with(['/', '\\'])
        || raw.contains(['\0', '~', '$', '%', '`', ':'])
        || raw.split(['/', '\\']).any(|part| part.trim_end() == "..")
    {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    ![
        ".env",
        ".pem",
        ".key",
        ".pfx",
        ".p12",
        "id_rsa",
        "id_ed25519",
        "id_ecdsa",
        "credentials",
        "auth.json",
        "oauth_creds",
        ".netrc",
        ".npmrc",
        ".pypirc",
        ".ssh",
        ".aws",
        ".gnupg",
        ".claude",
        ".codex",
        ".gemini",
        ".docker",
    ]
    .iter()
    .any(|name| lower.contains(name))
}

fn search_intent(tool: &str, input: &Value) -> ToolIntent {
    let Some(fields) = input.as_object() else {
        return ToolIntent::Other;
    };
    // 未知の対象指定を見落とさないよう、無視できる検索オプションだけを列挙する。
    for (key, value) in fields {
        match (tool, key.as_str()) {
            (_, "path" | "file_path") => {}
            ("Glob", "pattern") | ("Grep", "glob") => {
                // 選択肢の展開で親要素や秘密名を組み立てられる指定は確認に回す。
                if !value.as_str().is_some_and(|pattern| {
                    local_search_target(pattern)
                        && !pattern.contains(['{', '[', '('])
                        && !pattern.starts_with('!')
                }) {
                    return ToolIntent::Other;
                }
            }
            (
                "Grep",
                "pattern" | "type" | "output_mode" | "-A" | "-B" | "-C" | "-i" | "-n" | "context"
                | "head_limit" | "offset" | "multiline",
            ) => {}
            _ => return ToolIntent::Other,
        }
    }
    if fields.contains_key("path") && fields.contains_key("file_path") {
        return ToolIntent::Other;
    }
    let path = match fields.get("path").or_else(|| fields.get("file_path")) {
        None | Some(Value::Null) => ".",
        Some(Value::String(path))
            if !path.trim().is_empty()
                && !path.contains(['\0', '~', '$', '%', '`'])
                && !path.split(['/', '\\']).any(|part| part.trim_end() == "..") =>
        {
            path
        }
        _ => return ToolIntent::Other,
    };
    ToolIntent::FileSearch { path: path.into() }
}

fn shell_tool(name: &str) -> bool {
    name == "Bash" || name.eq_ignore_ascii_case("PowerShell")
}

/// ツールの名前と入力から、何をしようとしているかを読み取る。
pub fn intent_of(tool_name: &str, input: &Value) -> ToolIntent {
    let path = || {
        ["file_path", "notebook_path", "path"]
            .iter()
            .find_map(|key| text_of(input, key))
    };
    match tool_name {
        "Grep" | "Glob" | "LS" => search_intent(tool_name, input),
        name if shell_tool(name) => match text_of(input, "command") {
            Some(command) => ToolIntent::Shell {
                command,
                cwd: ShellOrigin::Tracked { call_id: None },
            },
            None => ToolIntent::Other,
        },
        "Write" | "Edit" | "MultiEdit" | "NotebookEdit" => match path() {
            Some(path) => ToolIntent::FileWrite { path },
            None => ToolIntent::Other,
        },
        "Read" | "NotebookRead" => match path() {
            Some(path) => ToolIntent::FileRead { path },
            None => ToolIntent::Other,
        },
        _ => ToolIntent::Other,
    }
}

/// 利用上限に達したことを示す文面か。
fn looks_like_limit(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["usage limit", "rate limit", "limit reached", "quota"]
        .iter()
        .any(|phrase| lower.contains(phrase))
}

fn integer(value: &Value, key: &str) -> Option<i64> {
    value.get(key).and_then(Value::as_i64)
}

/// `result` の行から、モデルごとの使用量を取り出す。無い欄は `None` のままにする。
pub fn usages_of(result: &Value) -> Vec<Usage> {
    if let Some(models) = result.get("modelUsage").and_then(Value::as_object)
        && !models.is_empty()
    {
        return models
            .iter()
            .map(|(model, usage)| Usage {
                model: Some(model.clone()),
                input_tokens: integer(usage, "inputTokens"),
                output_tokens: integer(usage, "outputTokens"),
                cache_read_tokens: integer(usage, "cacheReadInputTokens"),
                cache_write_tokens: integer(usage, "cacheCreationInputTokens"),
                cost_usd: usage.get("costUSD").and_then(Value::as_f64),
            })
            .collect();
    }
    // モデル別の内訳が無いときは、全体の値を 1 件として渡す。
    let usage = result.get("usage").cloned().unwrap_or(Value::Null);
    vec![Usage {
        model: None,
        input_tokens: integer(&usage, "input_tokens"),
        output_tokens: integer(&usage, "output_tokens"),
        cache_read_tokens: integer(&usage, "cache_read_input_tokens"),
        cache_write_tokens: integer(&usage, "cache_creation_input_tokens"),
        cost_usd: result.get("total_cost_usd").and_then(Value::as_f64),
    }]
}

/// 利用枠の種類の名前から、画面に出す名前と、枠の長さ（分）を決める。
fn quota_label(kind: &str) -> (String, Option<i64>) {
    match kind {
        "five_hour" => ("5h".into(), Some(FIVE_HOUR_MINS)),
        "seven_day" => ("weekly".into(), Some(WEEKLY_MINS)),
        other if other.starts_with("seven_day_") => (
            format!("weekly ({})", &other["seven_day_".len()..]),
            Some(WEEKLY_MINS),
        ),
        other => (other.to_string(), None),
    }
}

/// 利用枠 1 つぶんの知らせを読む。使った割合は 0〜1 の比で届くので、百分率にする。
fn quota_window(kind: &str, info: &Value) -> QuotaWindow {
    let (label, window_mins) = quota_label(kind);
    let used_percent = info
        .get("utilization")
        .and_then(Value::as_f64)
        .map(|ratio| ratio * 100.0);
    let status = match info.get("status").and_then(Value::as_str) {
        Some("rejected") => QuotaStatus::Exhausted,
        Some("allowed_warning") => QuotaStatus::Warning,
        Some("allowed") => QuotaStatus::Ok,
        _ => QuotaStatus::of_percent(used_percent),
    };
    QuotaWindow {
        label,
        window_mins,
        used_percent,
        resets_at_ms: info
            .get("resetsAt")
            .and_then(Value::as_i64)
            .map(epoch_to_ms),
        status,
    }
}

/// `rate_limit_event` の行から、知らせてきた利用枠だけを取り出す。
pub fn quota_windows_of(line: &Value) -> Vec<QuotaWindow> {
    let info = &line["rate_limit_info"];
    if let Some(windows) = info.get("unifiedWindows").and_then(Value::as_object)
        && !windows.is_empty()
    {
        return windows
            .iter()
            .filter(|(_, window)| window.is_object())
            .map(|(kind, window)| quota_window(kind, window))
            .collect();
    }
    match info.get("rateLimitType").and_then(Value::as_str) {
        Some(kind) => vec![quota_window(kind, info)],
        None => Vec::new(),
    }
}

/// まだ何も知らされていないときの利用枠。
fn unknown_quota() -> ProviderQuotaSnapshot {
    ProviderQuotaSnapshot {
        provider: "claude".into(),
        windows: vec![
            QuotaWindow::unknown("5h", Some(FIVE_HOUR_MINS)),
            QuotaWindow::unknown("weekly", Some(WEEKLY_MINS)),
        ],
        observed_at_ms: 0,
        source: "rate_limit_event".into(),
    }
}

/// 出力の 1 行を、正規化した出来事にする。
///
/// `saw_delta` は、いまのメッセージで文字の差分をすでに渡したかどうか。差分を渡したあとの
/// まとめのメッセージからは、同じ文章をもう一度渡さない。
pub fn events_of(line: &Value, saw_delta: &mut bool) -> Vec<Event> {
    let mut events = Vec::new();
    match line.get("type").and_then(Value::as_str).unwrap_or_default() {
        "system" if line["subtype"] == "status" && line["status"] == "compacting" => {
            events.push(Event::Compaction {
                phase: acz_provider_traits::CompactionPhase::Started,
            });
        }
        "system" if line["subtype"] == "compact_boundary" => {
            events.push(Event::Compaction {
                phase: acz_provider_traits::CompactionPhase::Completed,
            });
        }
        "system" if line.get("subtype").and_then(Value::as_str) == Some("init") => {
            if let Some(native_session_id) = text_of(line, "session_id") {
                events.push(Event::SessionStarted {
                    native_session_id,
                    model: text_of(line, "model"),
                    effort: None,
                });
            }
        }
        "stream_event" => {
            let delta = &line["event"]["delta"];
            if line["event"]["type"] == "content_block_delta"
                && delta["type"] == "text_delta"
                && let Some(text) = text_of(delta, "text")
            {
                *saw_delta = true;
                events.push(Event::TextDelta { text });
            }
        }
        "assistant" => {
            let parallel = line["message"]["content"].as_array().is_some_and(|blocks| {
                blocks.iter().filter(|b| b["type"] == "tool_use").count() > 1
            });
            for block in line["message"]["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("text") if !*saw_delta => {
                        if let Some(text) = text_of(block, "text") {
                            events.push(Event::TextDelta { text });
                        }
                    }
                    Some("tool_use") => events.push(Event::ToolCall {
                        shell: block["name"].as_str().is_none_or(shell_tool).then(|| {
                            acz_provider_traits::ShellCall {
                                command: text_of(&block["input"], "command"),
                                uncertain: parallel
                                    || !line["parent_tool_use_id"].is_null()
                                    || block["name"] != "Bash"
                                    || block["input"]["run_in_background"] == true,
                            }
                        }),
                        call_id: text_of(block, "id").unwrap_or_default(),
                        name: text_of(block, "name").unwrap_or_default(),
                        input: block["input"].clone(),
                    }),
                    _ => {}
                }
            }
            *saw_delta = false;
        }
        "user" => {
            for block in line["message"]["content"].as_array().into_iter().flatten() {
                if block["type"] == "tool_result" {
                    if block.get("is_error").is_some_and(|v| !v.is_boolean()) {
                        events.push(Event::StreamGap);
                    }
                    events.push(Event::ToolResult {
                        call_id: text_of(block, "tool_use_id").unwrap_or_default(),
                        output: block["content"].clone(),
                        is_error: block["is_error"].as_bool(),
                    });
                }
            }
        }
        "control_request" if line["request"]["subtype"] == "can_use_tool" => {
            let tool_name = text_of(&line["request"], "tool_name").unwrap_or_default();
            let input = line["request"]["input"].clone();
            let mut intent = intent_of(&tool_name, &input);
            if let ToolIntent::Shell { cwd, .. } = &mut intent {
                *cwd = ShellOrigin::Tracked {
                    call_id: text_of(&line["request"], "tool_use_id"),
                };
            }
            events.push(Event::ApprovalRequest {
                request_id: text_of(line, "request_id").unwrap_or_default(),
                intent,
                tool_name,
                input,
            });
        }
        "result" => {
            events.extend(
                usages_of(line)
                    .into_iter()
                    .map(|usage| Event::UsageUpdate { usage }),
            );
            let failed = line["is_error"].as_bool().unwrap_or(false);
            let message = text_of(line, "result").unwrap_or_default();
            if failed && (looks_like_limit(&message) || line["api_error_status"] == 429) {
                events.push(Event::RateLimitReached {
                    signal: RateLimitSignal {
                        resets_at_ms: None,
                        message: Some(message),
                    },
                });
            }
            *saw_delta = false;
            events.push(Event::TurnCompleted {
                stop_reason: if failed {
                    TurnStopReason::Error
                } else {
                    TurnStopReason::EndTurn
                },
            });
        }
        _ => {}
    }
    events
}

/// 主会話の直近の入力。子エージェントや result の累計は混ぜない。
#[derive(Default)]
struct LastInput(Option<(String, i64)>);

impl LastInput {
    fn observe(&mut self, line: &Value) -> Option<Event> {
        if !line["parent_tool_use_id"].is_null() {
            return None;
        }
        match line["type"].as_str()? {
            "assistant" => {
                let message = &line["message"];
                let usage = &message["usage"];
                self.0 = (|| {
                    let model = text_of(message, "model")?;
                    let mut used = 0_i64;
                    for field in [
                        "input_tokens",
                        "cache_creation_input_tokens",
                        "cache_read_input_tokens",
                    ] {
                        used = used.checked_add(integer(usage, field).filter(|n| *n >= 0)?)?;
                    }
                    Some((model, used))
                })();
                None
            }
            "system" if line["subtype"] == "compact_boundary" => {
                self.0 = None;
                Some(Event::ContextUpdate { context: None })
            }
            "result" => {
                let context = self.0.take().and_then(|(model, used)| {
                    let limit = integer(&line["modelUsage"][&model], "contextWindow")?;
                    ContextUsage::new(used, limit)
                });
                Some(Event::ContextUpdate { context })
            }
            _ => None,
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
}

/// 分岐点は result.uuid ではなく主会話の最後の assistant.uuid。
fn observe_message(line: &Value, point: &mut Option<String>) {
    if line["parent_tool_use_id"].is_null() {
        match line["type"].as_str() {
            Some("assistant") => *point = text_of(line, "uuid").filter(|id| valid_id(id)),
            Some("user") => *point = None,
            _ => {}
        }
    }
}

#[derive(Default)]
struct Streaming {
    active: bool,
    // Claude は later を自動実行する。ACZ の次の取り出しでは再送しない。
    staged: Option<i64>,
    later: Option<String>,
    combined: bool,
    joined: Vec<String>,
}

struct Session {
    completed: Mutex<Option<String>>,
    process: Arc<StdioProcess>,
    events: EventChannel,
    /// 回答を待っている許可の要求と、そのときの入力。
    pending: Mutex<HashMap<String, Value>>,
    streaming: Mutex<Streaming>,
    interrupted: AtomicBool,
}

/// 入力を、メッセージの中身にする。画像があれば、画像のブロックを文章の前に並べる。
pub fn content_of(input: &TurnInput) -> Result<Value, ProviderError> {
    if input.attachments.is_empty() {
        return Ok(json!(input.text));
    }
    let mut blocks = Vec::with_capacity(input.attachments.len() + 1);
    let mut text = input.text.clone();
    for (file, body) in input.files() {
        file.append_hint(&mut text);
        if file.is_image() || (file.is_pdf() && file.fits(20 * 1024 * 1024)) {
            let kind = if file.is_image() { "image" } else { "document" };
            blocks.push(json!({"type":kind,"source":{"type":"base64","media_type":file.mime,"data":file.read_base64()?}}));
        } else if let Some(body) = body {
            blocks.push(json!({"type":"document","title":file.filename,"source":{"type":"text","media_type":"text/plain","data":body}}));
        }
    }
    blocks.push(json!({"type":"text","text":text}));
    Ok(Value::Array(blocks))
}

pub struct ClaudeAdapter {
    config: ClaudeConfig,
    sessions: SessionTable<Session>,
    next: AtomicU64,
    /// これまでに知らされた利用枠。アカウントのものなので、セッションをまたいで持つ。
    quota: Arc<Mutex<ProviderQuotaSnapshot>>,
}

impl ClaudeAdapter {
    pub fn new(config: ClaudeConfig) -> Self {
        Self {
            config,
            sessions: SessionTable::default(),
            next: AtomicU64::new(0),
            quota: Arc::new(Mutex::new(unknown_quota())),
        }
    }

    fn launch(
        &self,
        config: &SessionConfig,
        resume: Option<&str>,
        fork_at: Option<&str>,
    ) -> Result<SessionHandle, ProviderError> {
        let mut args = launch_args(&self.config, config, resume);
        let mut fork_parent = None;
        if let Some(point) = fork_at {
            let parent = resume
                .filter(|s| valid_id(s) && valid_id(point))
                .ok_or_else(|| {
                    ProviderError::Protocol("Claude の分岐位置を指定できません".into())
                })?;
            args.extend([
                "--fork-session".into(),
                "--resume-session-at".into(),
                point.to_owned(),
            ]);
            fork_parent = Some(parent.to_owned());
        }
        let effort = config.effort.clone().or_else(|| self.config.effort.clone());
        let quota = self.quota.clone();
        let (process, reader) = StdioProcess::spawn(&LaunchSpec {
            program: self.config.program.clone(),
            args,
            cwd: config.cwd.clone(),
            env: config.env.clone(),
        })?;
        let session = Arc::new(Session {
            process: Arc::new(process),
            events: EventChannel::default(),
            pending: Mutex::new(HashMap::new()),
            streaming: Mutex::default(),
            interrupted: AtomicBool::new(false),
            completed: Mutex::default(),
        });
        let id = new_handle_id(&self.next);
        self.sessions.insert(&id, session.clone());

        std::thread::spawn(move || {
            let mut saw_delta = false;
            let mut input = LastInput::default();
            let mut point = None;
            read_lines(reader, |line| {
                let Ok(value) = serde_json::from_str::<Value>(line) else {
                    session.events.emit(Event::StreamGap);
                    return;
                };
                // 分岐時は新規 ID を確認するまで出力や許可要求を流さない。
                if let Some(parent) = fork_parent.as_deref() {
                    if value["type"] == "system" && value["subtype"] == "init" {
                        if !value["session_id"]
                            .as_str()
                            .is_some_and(|id| valid_id(id) && id != parent)
                        {
                            session.process.stop();
                            return;
                        }
                        fork_parent = None;
                    } else {
                        if matches!(
                            value["type"].as_str(),
                            Some("result" | "control_request" | "assistant")
                        ) {
                            session.process.stop();
                        }
                        return;
                    }
                }
                observe_message(&value, &mut point);
                if value["type"] == "rate_limit_event" {
                    let windows = quota_windows_of(&value);
                    if !windows.is_empty() {
                        let mut known = quota.lock().unwrap_or_else(|p| p.into_inner());
                        let update = ProviderQuotaSnapshot {
                            windows,
                            observed_at_ms: acz_core_domain::now_ms(),
                            ..known.clone()
                        };
                        *known = known.merged_with(&update);
                        session.events.emit(Event::QuotaUpdate {
                            snapshot: known.clone(),
                        });
                    }
                    return;
                }
                if let Some(event) = input.observe(&value) {
                    session.events.emit(event);
                }
                for event in events_of(&value, &mut saw_delta) {
                    let event = match event {
                        // 起動のときに指定した努力度を、いまの値として伝える。
                        Event::SessionStarted {
                            native_session_id,
                            model,
                            ..
                        } => Event::SessionStarted {
                            native_session_id,
                            model,
                            effort: effort.clone(),
                        },
                        Event::ApprovalRequest {
                            request_id,
                            tool_name,
                            input,
                            intent,
                        } => {
                            session
                                .pending
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .insert(request_id.clone(), input.clone());
                            Event::ApprovalRequest {
                                request_id,
                                tool_name,
                                input,
                                intent,
                            }
                        }
                        // 取り消したターンは、失敗ではなく取消として伝える。
                        Event::TurnCompleted { .. }
                            if session.interrupted.swap(false, Ordering::SeqCst) =>
                        {
                            Event::TurnCompleted {
                                stop_reason: TurnStopReason::Cancelled,
                            }
                        }
                        other => other,
                    };
                    if let Event::TurnCompleted { stop_reason } = &event {
                        let mut stream =
                            session.streaming.lock().unwrap_or_else(|p| p.into_inner());
                        if let Some(ids) = value["user_message_uuids"].as_array() {
                            if stream
                                .later
                                .as_ref()
                                .is_some_and(|id| ids.iter().any(|v| v == id))
                            {
                                stream.combined = true;
                                stream.later = None;
                            }
                            stream.joined.retain(|id| !ids.iter().any(|v| v == id));
                            // ツール終了と追加入力が交差すると、次の結果で消費される。
                            if !stream.joined.is_empty()
                                && value["queued_turn_count"].as_u64().unwrap_or(0) > 0
                                && !stream.combined
                                && *stop_reason == TurnStopReason::EndTurn
                            {
                                point = None;
                                continue;
                            }
                        }
                        stream.joined.clear();
                        stream.active = stream.later.take().is_some();
                        *session.completed.lock().unwrap_or_else(|p| p.into_inner()) =
                            point.take().filter(|_| {
                                *stop_reason == TurnStopReason::EndTurn
                                    && value["subtype"] == "success"
                            });
                    }
                    session.events.emit(event);
                }
            });
            session.events.emit(Event::SessionClosed {
                reason: (!session.process.was_stopped())
                    .then(|| "プロセスが終了しました".to_string()),
            });
        });
        Ok(SessionHandle { id })
    }
}

impl ProviderAdapter for ClaudeAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::ClaudeNative
    }

    fn provider_id(&self) -> &str {
        "claude"
    }

    fn start_session(&self, config: &SessionConfig) -> Result<SessionHandle, ProviderError> {
        self.launch(config, None, None)
    }

    fn resume_session(
        &self,
        native_session_id: &str,
        config: &SessionConfig,
    ) -> Result<SessionHandle, ProviderError> {
        self.launch(config, Some(native_session_id), None)
    }

    fn fork_session(
        &self,
        native_session_id: &str,
        last_turn_id: &str,
        config: &SessionConfig,
    ) -> Result<SessionHandle, ProviderError> {
        self.launch(config, Some(native_session_id), Some(last_turn_id))
    }

    fn last_completed_turn_id(&self, handle: &SessionHandle) -> Option<String> {
        self.sessions
            .get(handle)
            .ok()?
            .completed
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn steer(
        &self,
        handle: &SessionHandle,
        input: TurnInput,
        id: &str,
    ) -> Result<bool, ProviderError> {
        let session = self.sessions.get(handle)?;
        let mut active = session.streaming.lock().unwrap_or_else(|p| p.into_inner());
        if !active.active {
            return Ok(false);
        }
        let message = json!({"type":"user","uuid":id,"priority":"next",
            "message":{"role":"user","content":content_of(&input)?}});
        session.process.write_line(&message.to_string())?;
        active.joined.push(id.to_owned());
        Ok(true)
    }

    fn stage(
        &self,
        handle: &SessionHandle,
        input: TurnInput,
        seq: i64,
        id: &str,
        first: bool,
    ) -> Result<bool, ProviderError> {
        if !first {
            return Ok(false);
        }
        let session = self.sessions.get(handle)?;
        let mut stream = session.streaming.lock().unwrap_or_else(|p| p.into_inner());
        if !stream.active || stream.staged.is_some() {
            return Ok(false);
        }
        let message = json!({"type":"user","uuid":id,"priority":"later",
            "message":{"role":"user","content":content_of(&input)?}});
        session.process.write_line(&message.to_string())?;
        stream.staged = Some(seq);
        stream.later = Some(id.to_owned());
        Ok(true)
    }

    fn starts_automatically(&self, handle: &SessionHandle, seq: i64) -> bool {
        self.sessions.get(handle).is_ok_and(|session| {
            session
                .streaming
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .staged
                == Some(seq)
        })
    }

    fn send_staged(
        &self,
        handle: &SessionHandle,
        input: TurnInput,
        seq: i64,
    ) -> Result<(), ProviderError> {
        let session = self.sessions.get(handle)?;
        let mut stream = session.streaming.lock().unwrap_or_else(|p| p.into_inner());
        if stream.staged == Some(seq) {
            stream.staged = None;
            if std::mem::take(&mut stream.combined) {
                // 予約も同じ結果で消費済みなら、次の result は届かない。
                session.events.emit(Event::TurnCompleted {
                    stop_reason: TurnStopReason::EndTurn,
                });
            }
            return Ok(());
        }
        drop(stream);
        self.send_turn(handle, input)
    }

    fn send_turn(&self, session: &SessionHandle, input: TurnInput) -> Result<(), ProviderError> {
        let message = json!({
            "type": "user",
            "message": { "role": "user", "content": content_of(&input)? },
        });
        let session = self.sessions.get(session)?;
        let mut active = session.streaming.lock().unwrap_or_else(|p| p.into_inner());
        session.process.write_line(&message.to_string())?;
        active.active = true;
        Ok(())
    }

    fn respond_approval(
        &self,
        session: &SessionHandle,
        request_id: &str,
        response: ApprovalResponse,
    ) -> Result<(), ProviderError> {
        let session = self.sessions.get(session)?;
        let input = session
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(request_id)
            .ok_or_else(|| ProviderError::Protocol("回答を待っていない要求です".into()))?;
        let decision = match response {
            ApprovalResponse::Allow => json!({ "behavior": "allow", "updatedInput": input }),
            ApprovalResponse::Deny { reason } => json!({
                "behavior": "deny",
                "message": reason.unwrap_or_else(|| "拒否されました".into()),
            }),
        };
        let message = json!({
            "type": "control_response",
            "response": { "subtype": "success", "request_id": request_id, "response": decision },
        });
        session.process.write_line(&message.to_string())
    }

    fn cancel(&self, session: &SessionHandle) -> Result<(), ProviderError> {
        let session = self.sessions.get(session)?;
        session.interrupted.store(true, Ordering::SeqCst);
        let message = json!({
            "type": "control_request",
            "request_id": format!("interrupt-{}", self.next.fetch_add(1, Ordering::Relaxed)),
            "request": { "subtype": "interrupt" },
        });
        session.process.write_line(&message.to_string())
    }

    fn shutdown(&self, session: &SessionHandle) -> Result<(), ProviderError> {
        if let Some(session) = self.sessions.remove(session) {
            session.process.stop();
        }
        Ok(())
    }

    fn stream_events(&self, session: &SessionHandle) -> Result<EventStream, ProviderError> {
        self.sessions.get(session)?.events.take()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_reports_its_root() {
        for (tool, input, path) in [
            (
                "Grep",
                json!({"path":"src","pattern":"../text","-A":1}),
                "src",
            ),
            ("Grep", json!({"pattern":"needle"}), "."),
            ("Grep", json!({"glob":"*.rs","type":"rust"}), "."),
            ("Glob", json!({"pattern":"src/**/*.rs"}), "."),
            ("LS", json!({"path":"crates"}), "crates"),
            ("LS", json!({"path":null}), "."),
            ("LS", json!({"file_path":r"src\lib"}), r"src\lib"),
            ("Grep", json!({"path":".env"}), ".env"),
        ] {
            assert_eq!(
                intent_of(tool, &input),
                ToolIntent::FileSearch { path: path.into() }
            );
        }
    }

    #[test]
    fn search_rejects_ambiguous_targets_and_unsafe_filters() {
        for target in [
            json!("/outside"),
            json!(r"X:\outside"),
            json!("X:relative"),
            json!(r"\\share\dir"),
            json!(r"\root"),
            json!(".ssh"),
        ] {
            for (tool, key) in [("Glob", "pattern"), ("Grep", "glob")] {
                assert_eq!(intent_of(tool, &json!({(key):target})), ToolIntent::Other);
            }
            assert_eq!(
                intent_of("Grep", &json!({"path":target})),
                ToolIntent::FileSearch {
                    path: target.as_str().unwrap().into()
                }
            );
        }
        for target in [
            json!(42),
            json!(""),
            json!("  "),
            json!("x\0y"),
            json!("../x/*"),
            json!(r"src\..\x"),
            json!("~/x"),
            json!("src/$HOME"),
            json!("%HOME%"),
            json!("`cmd`"),
        ] {
            for (tool, key) in [
                ("LS", "path"),
                ("Grep", "path"),
                ("Grep", "file_path"),
                ("Glob", "pattern"),
                ("Grep", "glob"),
            ] {
                assert_eq!(
                    intent_of(tool, &json!({(key):target})),
                    ToolIntent::Other,
                    "{tool} {key} {target}"
                );
            }
        }
        for input in [
            json!(null),
            json!({"paths":["src"]}),
            json!({"files":[]}),
            json!({"include":"*.key"}),
            json!({"path":"src","file_path":"../x"}),
            json!({"glob":null}),
            json!({"glob":"**/.[e]nv"}),
            json!({"glob":"!../x"}),
        ] {
            assert_eq!(intent_of("Grep", &input), ToolIntent::Other);
        }
        assert_eq!(
            intent_of("Glob", &json!({"pattern":"{src,..}/x"})),
            ToolIntent::Other
        );
        assert_eq!(
            intent_of("Glob", &json!({"pattern":null})),
            ToolIntent::Other
        );
    }

    #[test]
    fn search_rejects_secret_filters_and_reports_paths() {
        for name in [
            "*.env",
            "**/*.pem",
            "**/id_rsa",
            "a.KEY",
            "a.pfx",
            "a.p12",
            "id_ed25519",
            "id_ecdsa",
            "credentials",
            "AUTH.json",
            "oauth_creds",
            ".netrc",
            ".npmrc",
            ".pypirc",
            ".SSH",
            ".aws",
            ".gnupg",
            ".claude",
            ".codex",
            ".gemini",
            ".docker",
        ] {
            assert_eq!(intent_of("Grep", &json!({"glob":name})), ToolIntent::Other);
            assert_eq!(
                intent_of("Glob", &json!({"pattern":name})),
                ToolIntent::Other
            );
            assert_eq!(
                intent_of("LS", &json!({"path":format!("src/{name}")})),
                ToolIntent::FileSearch {
                    path: format!("src/{name}")
                }
            );
        }
    }

    #[test]
    fn completed_boundary_uses_only_the_last_main_assistant_uuid() {
        let mut b = None;
        observe_message(&json!({"type":"assistant","uuid":"earlier"}), &mut b);
        observe_message(&json!({"type":"assistant","uuid":"kept"}), &mut b);
        observe_message(
            &json!({"type":"assistant","uuid":"child","parent_tool_use_id":"tool"}),
            &mut b,
        );
        observe_message(&json!({"type":"result","uuid":"result-id"}), &mut b);
        assert_eq!(b.as_deref(), Some("kept"));
        observe_message(&json!({"type":"assistant","uuid":"--resume"}), &mut b);
        assert_eq!(b, None);
    }

    fn parse(lines: &[Value]) -> Vec<Event> {
        let mut saw_delta = false;
        lines
            .iter()
            .flat_map(|line| events_of(line, &mut saw_delta))
            .collect()
    }

    #[test]
    fn arguments_follow_the_session_then_the_defaults() {
        let config = ClaudeConfig {
            program: "claude".into(),
            model: Some("default-model".into()),
            effort: Some("medium".into()),
        };
        let session = SessionConfig {
            cwd: ".".into(),
            effort: Some("high".into()),
            ..SessionConfig::default()
        };
        let args = launch_args(&config, &session, Some("abc")).join(" ");
        assert!(args.starts_with(
            "-p --input-format stream-json --output-format stream-json --verbose \
             --include-partial-messages --permission-prompts host \
             --permission-prompt-tool stdio"
        ));
        assert!(args.contains("--model default-model"));
        assert!(
            args.contains("--effort high"),
            "セッションの指定が優先: {args}"
        );
        assert!(args.ends_with("--resume abc"));

        let plain =
            launch_args(&ClaudeConfig::default(), &SessionConfig::default(), None).join(" ");
        assert!(
            !plain.contains("--model")
                && !plain.contains("--effort")
                && !plain.contains("--resume")
        );
    }

    #[test]
    fn compaction_uses_only_explicit_notifications() {
        use acz_provider_traits::CompactionPhase::*;
        let events = parse(&[
            json!({"type":"system","subtype":"status","status":"compacting"}),
            json!({"type":"system","subtype":"status","status":null}),
            json!({"type":"system","subtype":"compact_boundary"}),
        ]);
        assert_eq!(
            events,
            vec![
                Event::Compaction { phase: Started },
                Event::Compaction { phase: Completed }
            ]
        );
    }

    #[test]
    fn partial_text_is_not_repeated_by_the_final_message() {
        let session = "sid";
        let events = parse(&[
            json!({ "type": "system", "subtype": "init", "session_id": session, "model": "m" }),
            json!({ "type": "stream_event", "event": { "type": "content_block_delta",
                    "delta": { "type": "text_delta", "text": "こん" } } }),
            json!({ "type": "stream_event", "event": { "type": "content_block_delta",
                    "delta": { "type": "text_delta", "text": "にちは" } } }),
            json!({ "type": "assistant", "message": { "content": [
                    { "type": "text", "text": "こんにちは" },
                    { "type": "tool_use", "id": "t1", "name": "Bash", "input": { "command": "ls" } } ] } }),
            json!({ "type": "user", "message": { "content": [
                    { "type": "tool_result", "tool_use_id": "t1", "content": "a.txt", "is_error": false } ] } }),
            // 差分なしで届いたメッセージは、全文を 1 回で渡す。
            json!({ "type": "assistant", "message": { "content": [{ "type": "text", "text": "終わり" }] } }),
        ]);
        let texts: Vec<&str> = events
            .iter()
            .filter_map(|e| match e {
                Event::TextDelta { text } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(texts, ["こん", "にちは", "終わり"]);
        assert!(
            matches!(&events[0], Event::SessionStarted { native_session_id, .. } if native_session_id == "sid")
        );
        assert!(
            events
                .iter()
                .any(|e| matches!(e, Event::ToolCall { name, .. } if name == "Bash"))
        );
        assert!(events.iter().any(
            |e| matches!(e, Event::ToolResult { call_id, is_error: Some(false), .. } if call_id == "t1")
        ));
    }

    #[test]
    fn permission_requests_carry_what_the_tool_wants_to_do() {
        let request = |tool: &str, input: Value| {
            parse(&[json!({ "type": "control_request", "request_id": "r1",
                "request": { "subtype": "can_use_tool", "tool_name": tool, "input": input } })])
        };
        let intent = |events: Vec<Event>| match events.into_iter().next() {
            Some(Event::ApprovalRequest { intent, .. }) => intent,
            other => panic!("許可の要求になるはず: {other:?}"),
        };
        assert_eq!(
            intent(request("Bash", json!({ "command": "git push" }))),
            ToolIntent::Shell {
                cwd: ShellOrigin::Tracked { call_id: None },
                command: "git push".into()
            }
        );
        assert_eq!(
            intent(request(
                "Write",
                json!({ "file_path": "src/a.rs", "content": "x" })
            )),
            ToolIntent::FileWrite {
                path: "src/a.rs".into()
            }
        );
        assert_eq!(
            intent(request("Read", json!({ "file_path": "src/a.rs" }))),
            ToolIntent::FileRead {
                path: "src/a.rs".into()
            }
        );
        // 中身を読み取れない要求は、規則にかけずに人へ回す。
        assert_eq!(intent(request("Bash", json!({}))), ToolIntent::Other);
        assert_eq!(
            intent(request("WebFetch", json!({ "url": "https://example.com" }))),
            ToolIntent::Other
        );
    }

    #[test]
    fn context_matches_the_main_models_last_input_and_clears_on_compaction() {
        let mut input = LastInput::default();
        let mut assistant = json!({"type":"assistant","message":{"model":"p","usage":{"input_tokens":13,"cache_creation_input_tokens":5,"cache_read_input_tokens":20}}});
        let result =
            json!({"type":"result","modelUsage":{"p":{"contextWindow":1234,"inputTokens":777}}});
        let empty = Some(Event::ContextUpdate { context: None });
        input.observe(&assistant);
        input.observe(&json!({"type":"assistant","parent_tool_use_id":"child"}));
        assert_eq!(
            input.observe(&result),
            Some(Event::ContextUpdate {
                context: ContextUsage::new(38, 1234)
            })
        );
        assert_eq!(input.observe(&result), empty);
        input.observe(&assistant);
        assert_eq!(
            input.observe(&json!({"type":"system","subtype":"compact_boundary"})),
            empty
        );
        assert_eq!(input.observe(&result), empty);
        assistant["message"]["usage"]["cache_read_input_tokens"] = Value::Null;
        input.observe(&assistant);
        assert_eq!(input.observe(&result), empty);
    }

    #[test]
    fn usage_keeps_missing_values_as_none() {
        let events = parse(&[json!({
            "type": "result", "subtype": "success", "is_error": false, "result": "ok",
            "total_cost_usd": 0.5,
            "modelUsage": {
                "model-a": { "inputTokens": 10, "outputTokens": 2, "cacheReadInputTokens": 3,
                             "cacheCreationInputTokens": 4, "costUSD": 0.4 },
                "model-b": { "inputTokens": 1 }
            }
        })]);
        let usages: Vec<&Usage> = events
            .iter()
            .filter_map(|e| match e {
                Event::UsageUpdate { usage } => Some(usage),
                _ => None,
            })
            .collect();
        assert_eq!(usages.len(), 2);
        assert_eq!(usages[0].model.as_deref(), Some("model-a"));
        assert_eq!(
            (usages[0].cache_read_tokens, usages[0].cache_write_tokens),
            (Some(3), Some(4))
        );
        assert_eq!(usages[0].cost_usd, Some(0.4));
        assert_eq!(usages[1].input_tokens, Some(1));
        assert_eq!(usages[1].output_tokens, None, "無い欄を 0 にしない");
        assert_eq!(usages[1].cost_usd, None);
        assert_eq!(
            events.last(),
            Some(&Event::TurnCompleted {
                stop_reason: TurnStopReason::EndTurn
            })
        );

        // 内訳も合計も無ければ、何も報告されなかったことになる。
        let bare = parse(&[json!({ "type": "result", "is_error": false })]);
        assert!(matches!(&bare[0], Event::UsageUpdate { usage } if usage.is_unreported()));
    }

    #[test]
    fn a_usage_limit_error_is_reported_before_the_turn_ends() {
        let events = parse(&[json!({
            "type": "result", "subtype": "error_during_execution", "is_error": true,
            "result": "Claude usage limit reached. Your limit will reset at 3pm."
        })]);
        let position = |wanted: fn(&Event) -> bool| events.iter().position(wanted).unwrap();
        let limit = position(|e| matches!(e, Event::RateLimitReached { .. }));
        let done = position(|e| {
            matches!(
                e,
                Event::TurnCompleted {
                    stop_reason: TurnStopReason::Error
                }
            )
        });
        assert!(limit < done);

        let other = parse(&[
            json!({ "type": "result", "is_error": true, "result": "something else broke" }),
        ]);
        assert!(
            !other
                .iter()
                .any(|e| matches!(e, Event::RateLimitReached { .. }))
        );
    }

    #[test]
    fn rate_limit_events_become_quota_windows() {
        // 枠が 1 つだけ知らされる形。使った割合は比で届く。
        let single = json!({ "type": "rate_limit_event", "rate_limit_info": {
            "status": "allowed_warning", "rateLimitType": "five_hour",
            "utilization": 0.8, "resetsAt": 1_800_000_000 } });
        let windows = quota_windows_of(&single);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].label, "5h");
        assert_eq!(windows[0].window_mins, Some(FIVE_HOUR_MINS));
        assert_eq!(windows[0].used_percent, Some(80.0));
        assert_eq!(windows[0].resets_at_ms, Some(1_800_000_000_000));
        assert_eq!(windows[0].status, QuotaStatus::Warning);

        // 枠がまとめて知らされる形。
        let unified = json!({ "type": "rate_limit_event", "rate_limit_info": {
            "status": "allowed", "unifiedWindows": {
                "five_hour": { "utilization": 0.25, "resetsAt": 1_800_000_000 },
                "seven_day": { "utilization": 1.0, "resetsAt": 1_800_600_000, "status": "rejected" } } } });
        let windows = quota_windows_of(&unified);
        let weekly = windows.iter().find(|w| w.label == "weekly").unwrap();
        assert_eq!(weekly.window_mins, Some(WEEKLY_MINS));
        assert_eq!(weekly.used_percent, Some(100.0));
        assert_eq!(weekly.status, QuotaStatus::Exhausted);
        let five_hour = windows.iter().find(|w| w.label == "5h").unwrap();
        assert_eq!(five_hour.used_percent, Some(25.0));
        assert_eq!(five_hour.status, QuotaStatus::Ok);

        // 割合や時刻が無ければ、分からないままにする。
        let bare = json!({ "rate_limit_info": { "rateLimitType": "seven_day_opus" } });
        let windows = quota_windows_of(&bare);
        assert_eq!(windows[0].label, "weekly (opus)");
        assert_eq!(windows[0].used_percent, None);
        assert_eq!(windows[0].resets_at_ms, None);
        assert_eq!(windows[0].status, QuotaStatus::Unknown);
        assert!(
            quota_windows_of(&json!({ "rate_limit_info": { "status": "allowed" } })).is_empty()
        );

        // 知らされる前は、5 時間と週間の枠が、どちらも分からない。
        let unknown = unknown_quota();
        assert_eq!(unknown.windows.len(), 2);
        assert!(unknown.windows.iter().all(|w| w.used_percent.is_none()));
    }

    #[test]
    fn text_only_input_stays_a_plain_string() {
        assert_eq!(content_of(&TurnInput::text("やあ")).unwrap(), json!("やあ"));
        let missing = TurnInput {
            text: "図".into(),
            attachments: vec![acz_provider_traits::TurnAttachment {
                id: "a".into(),
                mime: "image/png".into(),
                filename: "a.png".into(),
                path: "acz-no-such-file.png".into(),
            }],
        };
        assert!(matches!(
            content_of(&missing),
            Err(ProviderError::Transport(_))
        ));
    }
}
