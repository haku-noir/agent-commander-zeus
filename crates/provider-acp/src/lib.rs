//! ACP（Agent Client Protocol）のクライアント。
//!
//! ACP で話すエージェント（`agy acp --stdio` など）を子プロセスとして起動し、標準入出力の上で
//! 改行区切りの JSON-RPC 2.0 をやり取りする。
//!
//! 流れは、`initialize`（版の取り決め）→ `session/new` → `session/prompt`。エージェントからは、
//! 進み具合が `session/update` の通知で、ツールの許可が `session/request_permission` の要求で届く。

pub mod link;

use std::collections::{HashMap, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use acz_core_domain::ProviderKind;
use acz_os_platform::workspace_path_key;
use acz_provider_traits::ShellOrigin;
use acz_provider_traits::jsonrpc::{Incoming, JsonRpcPeer, RpcError};
use acz_provider_traits::quota::{FIVE_HOUR_MINS, WEEKLY_MINS, parse_rfc3339_ms};
use acz_provider_traits::stdio::{LaunchSpec, StdioProcess, read_lines};
use acz_provider_traits::{
    ApprovalResponse, EventChannel, EventStream, NormalizedStreamEvent as Event, ProviderAdapter,
    ProviderError, ProviderQuotaSnapshot, QuotaStatus, QuotaWindow, RateLimitSignal, SessionConfig,
    SessionHandle, SessionTable, ToolIntent, TurnInput, TurnStopReason, new_handle_id,
};
use serde_json::{Value, json};

/// このクライアントが話せる ACP の版。新しい順。
pub const SUPPORTED_PROTOCOL_VERSIONS: &[i64] = &[1];

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// 利用枠を読むコマンドの、待つ時間と出力の上限。
const USAGE_TIMEOUT: Duration = Duration::from_secs(20);
const USAGE_MAX_BYTES: usize = 256 * 1024;

/// ACP で話すエージェントの起動方法。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AcpLaunchConfig {
    /// 設定の中でこのプロバイダを指す名前。
    pub provider_id: String,
    pub program: String,
    pub args: Vec<String>,
    /// 利用枠を JSON で出すコマンドの引数。そういうコマンドが無ければ `None`。
    pub usage_args: Option<Vec<String>>,
}

impl AcpLaunchConfig {
    /// Antigravity の CLI を ACP で起動する設定。
    pub fn agy(program: &str) -> Self {
        Self {
            provider_id: "agy".into(),
            program: program.into(),
            args: vec!["acp".into(), "--stdio".into()],
            usage_args: Some(vec!["usage".into(), "--json".into()]),
        }
    }
}

/// セッションの設定の選択肢 1 つ（モデル、努力度など）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigOption {
    pub id: String,
    pub current: Option<String>,
    /// 選べる値と、その表示名。
    pub choices: Vec<(String, String)>,
}

impl ConfigOption {
    fn of(option: &Value) -> Option<Self> {
        let mut choices = Vec::new();
        // 選択肢は、そのまま並ぶことも、組に分かれて並ぶこともある。
        fn collect(items: &Value, choices: &mut Vec<(String, String)>) {
            for item in items.as_array().into_iter().flatten() {
                if item.get("options").is_some() {
                    collect(&item["options"], choices);
                } else if let Some(value) = text_of(item, "value") {
                    let name = text_of(item, "name").unwrap_or_else(|| value.clone());
                    choices.push((value, name));
                }
            }
        }
        collect(&option["options"], &mut choices);
        Some(Self {
            id: text_of(option, "id")?,
            current: text_of(option, "currentValue"),
            choices,
        })
    }

    /// 指定に合う値を選ぶ。値そのもの、または大文字小文字を無視した値・表示名で探す。
    pub fn resolve(&self, wanted: &str) -> Option<&str> {
        let exact = self.choices.iter().find(|(value, _)| value == wanted);
        exact
            .or_else(|| {
                self.choices.iter().find(|(value, name)| {
                    value.eq_ignore_ascii_case(wanted) || name.eq_ignore_ascii_case(wanted)
                })
            })
            .map(|(value, _)| value.as_str())
    }
}

/// セッションの設定のうち、このアプリが扱うもの。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigOptions {
    pub model: Option<ConfigOption>,
    pub effort: Option<ConfigOption>,
}

impl ConfigOptions {
    /// `session/new` などの応答の `configOptions` を読む。
    pub fn of(config_options: &Value) -> Self {
        let mut found = Self::default();
        for option in config_options.as_array().into_iter().flatten() {
            let id = option["id"].as_str().unwrap_or_default();
            let category = option["category"].as_str().unwrap_or_default();
            let slot = if category == "model" || id == "model" {
                &mut found.model
            } else if category == "thought_level"
                || matches!(
                    id,
                    "effort" | "reasoning" | "reasoning_effort" | "thought_level"
                )
            {
                &mut found.effort
            } else {
                continue;
            };
            if slot.is_none() {
                *slot = ConfigOption::of(option);
            }
        }
        found
    }

    fn current(&self) -> (Option<String>, Option<String>) {
        let current = |option: &Option<ConfigOption>| option.as_ref()?.current.clone();
        (current(&self.model), current(&self.effort))
    }
}

/// 利用枠を出すコマンドの JSON から、利用枠を読む。
///
/// モデルの組ごとに、5 時間の枠と週間の枠が、残りの割合で入っている。
pub fn quota_windows_of_usage(usage: &Value) -> Vec<QuotaWindow> {
    let groups = usage["command"]["data"]["groups"].as_array();
    let mut windows = Vec::new();
    for group in groups.into_iter().flatten() {
        let group_name = group["name"].as_str().unwrap_or_default();
        for bucket in group["buckets"].as_array().into_iter().flatten() {
            let (kind, window_mins) = match bucket["window"].as_str() {
                Some("5h") => ("5h", Some(FIVE_HOUR_MINS)),
                Some("weekly") => ("weekly", Some(WEEKLY_MINS)),
                Some(other) => (other, None),
                None => continue,
            };
            // 範囲の外の値は、分からないものとして扱う。
            let used_percent = bucket["remaining_fraction"]
                .as_f64()
                .filter(|remaining| (0.0..=1.0).contains(remaining))
                .map(|remaining| (1.0 - remaining) * 100.0);
            windows.push(QuotaWindow {
                label: match group_name.is_empty() {
                    true => kind.to_string(),
                    false => format!("{group_name} / {kind}"),
                },
                window_mins,
                used_percent,
                resets_at_ms: bucket["reset_time"].as_str().and_then(parse_rfc3339_ms),
                status: QuotaStatus::of_percent(used_percent),
            });
        }
    }
    windows
}

fn text_of(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

/// 許可を求められたツール呼び出しから、何をしようとしているかを読み取る。
pub fn intent_of(tool_call: &Value) -> ToolIntent {
    intent_in(tool_call, None)
}

fn intent_in(tool_call: &Value, cwd: Option<&str>) -> ToolIntent {
    parse_intent(tool_call, cwd).unwrap_or(ToolIntent::Other)
}

fn nonblank(value: &Value) -> Option<&str> {
    value
        .as_str()
        .filter(|s| !s.trim().is_empty() && !s.contains('\0'))
}

// Compare lexical components only. Never rewrite the path sent to the rule engine.
fn comparison_key(value: &str, cwd: Option<&str>) -> Option<(PathBuf, bool)> {
    let key = |s: &str| PathBuf::from(workspace_path_key(&s.replace('\\', "/")));
    let mut path = key(value);
    let absolute = path.is_absolute();
    if !absolute {
        // A drive-relative path cannot be resolved from the session directory alone.
        if matches!(path.components().next(), Some(Component::Prefix(_))) {
            return None;
        }
        if let Some(base) = cwd.map(key).filter(|base| base.is_absolute()) {
            path = base.join(path);
        }
    }
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => (),
            Component::ParentDir => {
                if result.file_name().is_some() {
                    result.pop();
                } else if result.has_root() {
                    return None;
                } else {
                    result.push("..");
                }
            }
            Component::Normal(name) if Path::new(name).components().next() != Some(part) => {
                return None;
            }
            _ => result.push(part),
        }
    }
    Some((result, absolute))
}

fn parse_intent(call: &Value, cwd: Option<&str>) -> Option<ToolIntent> {
    let kind = call.get("kind")?.as_str()?;
    let raw = &call["rawInput"];
    if !raw.is_null() && !raw.is_object() {
        return None;
    }
    // 先頭の場所だけで複数ファイルの操作を許可しない。
    let mut path = match call.get("locations") {
        None | Some(Value::Null) => None,
        Some(locations) => match locations.as_array()?.as_slice() {
            [] => None,
            [location] => Some(nonblank(&location["path"])?),
            _ => return None,
        },
    };
    let mut commands = ["command", "CommandLine"]
        .into_iter()
        .filter_map(|key| raw.get(key));
    if kind == "execute" {
        let command = match commands.next()? {
            Value::Array(words) if !words.is_empty() => words
                .iter()
                .map(nonblank)
                .collect::<Option<Vec<_>>>()?
                .join(" "),
            value => nonblank(value)?.to_owned(),
        };
        let mut directory = None;
        for field in [
            &raw["cwd"],
            &raw["Cwd"],
            &raw["WorkingDirectory"],
            &call["cwd"],
        ] {
            if !field.is_null() {
                let path = nonblank(field)?;
                if directory.is_some_and(|d| d != path) {
                    return None;
                }
                directory = Some(path);
            }
        }
        let cwd = directory
            .map(|d| ShellOrigin::Directory(d.to_owned()))
            .unwrap_or_default();
        return commands
            .next()
            .is_none()
            .then_some(ToolIntent::Shell { command, cwd });
    }

    // 表示名からは推測しない。場所と入力が両方ある場合は一致を求める。
    if commands.next().is_some()
        || [
            "paths",
            "Paths",
            "files",
            "Files",
            "file_paths",
            "FilePaths",
        ]
        .iter()
        .any(|key| raw.get(*key).is_some())
    {
        return None;
    }
    for key in [
        "path",
        "Path",
        "file_path",
        "FilePath",
        "abs_path",
        "AbsPath",
        "TargetFile",
    ] {
        if let Some(value) = raw.get(key) {
            let candidate = nonblank(value)?;
            if let Some(existing) = path {
                let (left, existing_absolute) = comparison_key(existing, cwd)?;
                let (right, candidate_absolute) = comparison_key(candidate, cwd)?;
                if left != right {
                    return None;
                }
                if existing_absolute || !candidate_absolute {
                    continue;
                }
            }
            path = Some(candidate);
        }
    }
    let path = path?.to_owned();
    match kind {
        "search" => Some(ToolIntent::FileSearch { path }),
        "read" => Some(ToolIntent::FileRead { path }),
        "edit" | "write" => Some(ToolIntent::FileWrite { path }),
        "delete" => Some(ToolIntent::FileDelete { path }),
        // move は移動元と移動先の両方を単一の書き込みでは表せない。
        _ => None,
    }
}

/// 許可の選択肢から、回答に合うものを選ぶ。1 回限りのものを優先する。
pub fn choose_option(options: &Value, allow: bool) -> Option<String> {
    let wanted: &[&str] = if allow {
        &["allow_once", "allow_always"]
    } else {
        &["reject_once", "reject_always"]
    };
    let options = options.as_array()?;
    wanted.iter().find_map(|kind| {
        options
            .iter()
            .find(|option| option["kind"] == *kind)
            .and_then(|option| text_of(option, "optionId"))
    })
}

/// `session/update` の通知を、正規化した出来事にする。
pub fn events_of_update(update: &Value) -> Vec<Event> {
    match update["sessionUpdate"].as_str().unwrap_or_default() {
        "agent_message_chunk" => text_of(&update["content"], "text")
            .map(|text| Event::TextDelta { text })
            .into_iter()
            .collect(),
        "tool_call" => vec![Event::ToolCall {
            shell: None,
            call_id: text_of(update, "toolCallId").unwrap_or_default(),
            name: text_of(update, "title")
                .or_else(|| text_of(update, "kind"))
                .unwrap_or_default(),
            input: update["rawInput"].clone(),
        }],
        "tool_call_update" => match update["status"].as_str() {
            Some(status @ ("completed" | "failed")) => vec![Event::ToolResult {
                call_id: text_of(update, "toolCallId").unwrap_or_default(),
                output: if update["rawOutput"].is_null() {
                    update["content"].clone()
                } else {
                    update["rawOutput"].clone()
                },
                is_error: Some(status == "failed"),
            }],
            _ => Vec::new(),
        },
        // 考えの途中や計画は、会話には出さない。
        _ => Vec::new(),
    }
}

fn stop_reason_of(reply: &Value) -> TurnStopReason {
    match reply["stopReason"].as_str().unwrap_or_default() {
        "end_turn" => TurnStopReason::EndTurn,
        "cancelled" => TurnStopReason::Cancelled,
        "max_tokens" | "max_turn_requests" => TurnStopReason::MaxTokens,
        "refusal" => TurnStopReason::Refused,
        _ => TurnStopReason::Error,
    }
}

fn is_limit_error(error: &RpcError) -> bool {
    error.code == 429 || is_limit_text(&error.message)
}

/// 利用上限に達したことを示す文面か。
fn is_limit_text(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        "rate limit",
        "quota",
        "usage limit",
        "resource exhausted",
        "resource_exhausted",
    ]
    .iter()
    .any(|phrase| lower.contains(phrase))
}

/// 回答を待っている許可の要求。
struct PendingPermission {
    rpc_id: Value,
    options: Value,
}

// 古い agy は session/fork を宣言していても、途中の位置を無視する。
fn supports_point(provider: &str, init: &Value) -> bool {
    let caps = &init["agentCapabilities"];
    let Some(version) = init["agentInfo"]["version"].as_str() else {
        return false;
    };
    let Ok(numbers) = version
        .trim_start_matches('v')
        .split('.')
        .map(str::parse::<u32>)
        .collect::<Result<Vec<_>, _>>()
    else {
        return false;
    };
    provider == "agy"
        && numbers.len() == 3
        && numbers.as_slice() >= &[1, 5, 28][..]
        && caps["sessionCapabilities"]["fork"].is_object()
        && caps["loadSession"] == true
}

// 同じセッションの未完了の呼び出しだけを、最終通知の順に保持する。
const MAX_TOOL_CALLS: usize = 128;
const TOOL_FIELDS: [&str; 4] = ["kind", "locations", "rawInput", "cwd"];

#[derive(Default)]
struct ToolCalls(VecDeque<CachedCall>);

struct CachedCall {
    id: String,
    fields: Value,
    kind_conflict: bool,
}

impl ToolCalls {
    fn observe(&mut self, update: &Value) {
        let Some(event @ ("tool_call" | "tool_call_update")) = update["sessionUpdate"].as_str()
        else {
            return;
        };
        let Some(id) = nonblank(&update["toolCallId"]) else {
            return;
        };
        let previous = self
            .0
            .iter()
            .position(|entry| entry.id == id)
            .and_then(|index| self.0.remove(index));
        if matches!(update["status"].as_str(), Some("completed" | "failed")) {
            return;
        }

        // 新しい開始通知では、同じ ID の古い入力を引き継がない。
        let mut entry = match previous {
            Some(entry) if event == "tool_call_update" => entry,
            _ => CachedCall {
                id: id.to_owned(),
                fields: json!({}),
                kind_conflict: false,
            },
        };
        let fields = &mut entry.fields;
        entry.kind_conflict |= !fields["kind"].is_null()
            && !update["kind"].is_null()
            && fields["kind"] != update["kind"];
        if !update["rawInput"]["cwd"].is_null() {
            fields["cwd"] = update["rawInput"]["cwd"].clone();
        }
        for key in TOOL_FIELDS {
            if !update[key].is_null() {
                fields[key] = update[key].clone();
            }
        }
        if self.0.len() == MAX_TOOL_CALLS {
            self.0.pop_front();
        }
        self.0.push_back(entry);
    }

    fn permission(&self, cwd: Option<&str>, call: &mut Value) -> ToolIntent {
        let Some(id) = nonblank(&call["toolCallId"]) else {
            return ToolIntent::Other;
        };
        if let Some(entry) = self.0.iter().find(|entry| entry.id == id) {
            let fields = &entry.fields;
            if entry.kind_conflict
                || !fields["kind"].is_null()
                    && !call["kind"].is_null()
                    && fields["kind"] != call["kind"]
            {
                return ToolIntent::Other;
            }
            // rawInput は丸ごと置き換える。異なるコマンドの引数を混ぜない。
            for key in TOOL_FIELDS {
                if key == "cwd" && !call["rawInput"]["cwd"].is_null() {
                    continue;
                }
                if call[key].is_null() && !fields[key].is_null() {
                    call[key] = fields[key].clone();
                }
            }
        }
        intent_in(call, cwd)
    }
}

#[derive(Default)]
struct Boundary {
    calls: ToolCalls,
    point: Option<String>,
    completed: Option<String>,
    verifying: bool,
    replay: Option<String>,
}

impl Boundary {
    fn observe(&mut self, update: &Value) {
        match update["sessionUpdate"].as_str() {
            Some("agent_message_chunk") => {
                self.point = text_of(update, "messageId").filter(|s| !s.trim().is_empty());
            }
            Some(
                "available_commands_update"
                | "current_mode_update"
                | "config_option_update"
                | "usage_update"
                | "session_info_update",
            ) => {}
            _ => self.point = None,
        }
    }

    fn finish(&mut self, reason: &TurnStopReason) {
        self.calls.0.clear();
        self.completed = self
            .point
            .take()
            .filter(|_| *reason == TurnStopReason::EndTurn);
    }
}

struct Session {
    cwd: String,
    boundary: Mutex<Boundary>,
    peer: JsonRpcPeer,
    events: EventChannel,
    native_session_id: Mutex<String>,
    pending: Mutex<HashMap<String, PendingPermission>>,
    next_request: AtomicU64,
    /// エージェントが、指示の中の画像を受け取れると宣言したか。
    accepts_images: AtomicBool,
    accepts_embedded: AtomicBool,
    accepts_audio: AtomicBool,
}

impl Session {
    /// 設定の選択肢に、指定を適用する。できなかったときは、警告の文面を返す。
    fn apply_option(
        &self,
        native_session_id: &str,
        what: &str,
        option: Option<&ConfigOption>,
        wanted: &str,
    ) -> Result<Option<ConfigOptions>, String> {
        let Some(option) = option else {
            return Err(format!(
                "このエージェントは{what}の指定に対応していません（指定: {wanted}）"
            ));
        };
        let Some(value) = option.resolve(wanted) else {
            return Err(format!("{what}の選択肢に {wanted} がありません"));
        };
        if option.current.as_deref() == Some(value) {
            return Ok(None);
        }
        let reply = self
            .peer
            .call(
                "session/set_config_option",
                json!({ "sessionId": native_session_id, "configId": option.id, "value": value }),
                HANDSHAKE_TIMEOUT,
            )
            .map_err(|error| format!("{what}を {wanted} にできませんでした: {error}"))?;
        // 応答には、変えたあとの設定の全体が入っている。入っていなければ、指定した値を信じる。
        let mut options = ConfigOptions::of(&reply["configOptions"]);
        if options == ConfigOptions::default() {
            let mut changed = option.clone();
            changed.current = Some(value.to_string());
            match what {
                "モデル" => options.model = Some(changed),
                _ => options.effort = Some(changed),
            }
        }
        Ok(Some(options))
    }
}

impl Session {
    fn handle(&self, incoming: Incoming) {
        match incoming {
            Incoming::Notification { method, params } if method == "session/update" => {
                {
                    let mut b = self.boundary.lock().unwrap_or_else(|p| p.into_inner());
                    if b.verifying {
                        if b.replay
                            .as_deref()
                            .is_some_and(|id| params["sessionId"] == id)
                        {
                            b.observe(&params["update"]);
                        }
                        return;
                    }
                    if params["sessionId"].as_str()
                        == Some(
                            self.native_session_id
                                .lock()
                                .unwrap_or_else(|p| p.into_inner())
                                .as_str(),
                        )
                    {
                        b.observe(&params["update"]);
                        b.calls.observe(&params["update"]);
                    }
                }
                for event in events_of_update(&params["update"]) {
                    self.events.emit(event);
                }
            }
            Incoming::Request { id, method, params } if method == "session/request_permission" => {
                let mut tool_call = params["toolCall"].clone();
                if tool_call.is_object() && !params["cwd"].is_null() && tool_call["cwd"].is_null() {
                    tool_call["cwd"] = params["cwd"].clone();
                }
                let intent = {
                    let b = self.boundary.lock().unwrap_or_else(|p| p.into_inner());
                    if b.verifying {
                        drop(b);
                        let _ = self.peer.respond_error(
                            &id,
                            -32600,
                            "Permission unavailable during fork verification",
                        );
                        return;
                    }
                    let session_id = self
                        .native_session_id
                        .lock()
                        .unwrap_or_else(|p| p.into_inner());
                    if session_id.is_empty() || params["sessionId"] != session_id.as_str() {
                        ToolIntent::Other
                    } else {
                        b.calls.permission(Some(&self.cwd), &mut tool_call)
                    }
                };
                let request_id =
                    format!("p{}", self.next_request.fetch_add(1, Ordering::Relaxed) + 1);

                self.pending
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(
                        request_id.clone(),
                        PendingPermission {
                            rpc_id: id,
                            options: params["options"].clone(),
                        },
                    );
                self.events.emit(Event::ApprovalRequest {
                    request_id,
                    tool_name: text_of(&tool_call, "title")
                        .or_else(|| text_of(&tool_call, "kind"))
                        .unwrap_or_default(),
                    input: tool_call["rawInput"].clone(),
                    intent,
                });
            }
            // ファイルの読み書きや端末を、クライアント側に任せる機能は持たない。
            Incoming::Request { id, .. } => {
                let _ = self.peer.respond_error(&id, -32601, "Method not found");
            }
            Incoming::Notification { .. } => {}
        }
    }
}

/// 入力を、指示のブロックの並びにする。
///
/// 初期化時に宣言された入力形式だけを埋め込む。
pub fn prompt_of(
    input: &TurnInput,
    accepts_images: bool,
    accepts_audio: bool,
    accepts_embedded: bool,
) -> Result<Vec<Value>, ProviderError> {
    let mut text = input.text.clone();
    let mut blocks = Vec::with_capacity(input.attachments.len() + 1);
    for (file, body) in input.files() {
        file.append_hint(&mut text);
        if (file.is_image() && accepts_images)
            || (file.is_audio() && accepts_audio && file.fits(20 * 1024 * 1024))
        {
            let kind = if file.is_image() { "image" } else { "audio" };
            blocks.push(json!({"type":kind,"mimeType":file.mime,"data":file.read_base64()?}));
            continue;
        }
        let uri = file_uri(&file.path);
        if let Some(body) = body {
            if accepts_embedded {
                blocks.push(json!({"type":"resource","resource":{"uri":uri,"mimeType":file.mime,"text":body}}));
                continue;
            }
            text.push('\n');
            text.push_str(&body);
        }
        blocks.push(
            json!({"type":"resource_link","uri":uri,"name":file.filename,"mimeType":file.mime}),
        );
    }
    blocks.insert(0, json!({"type":"text","text":text}));
    Ok(blocks)
}

/// ファイルの場所を、`file:` の URI にする。
fn file_uri(path: &str) -> String {
    let mut uri = String::from("file://");
    let path = path.replace('\\', "/");
    let path = path.strip_prefix("//?/").unwrap_or(&path);
    let path = path
        .strip_prefix("//")
        .or_else(|| path.strip_prefix("UNC/"))
        .unwrap_or_else(|| {
            if !path.starts_with('/') {
                uri.push('/');
            }
            path
        });
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'/' | b'-' | b'_' | b'.' | b'~' | b':' => {
                uri.push(byte as char)
            }
            other => uri.push_str(&format!("%{other:02X}")),
        }
    }
    uri
}

pub struct AcpAdapter {
    config: AcpLaunchConfig,
    sessions: SessionTable<Session>,
    next: AtomicU64,
}

impl AcpAdapter {
    pub fn new(config: AcpLaunchConfig) -> Self {
        Self {
            config,
            sessions: SessionTable::default(),
            next: AtomicU64::new(0),
        }
    }

    pub fn launch_config(&self) -> &AcpLaunchConfig {
        &self.config
    }

    fn launch(
        &self,
        config: &SessionConfig,
        resume: Option<&str>,
        fork_at: Option<&str>,
    ) -> Result<SessionHandle, ProviderError> {
        let (process, reader) = StdioProcess::spawn(&LaunchSpec {
            program: self.config.program.clone(),
            args: self.config.args.clone(),
            cwd: config.cwd.clone(),
            env: config.env.clone(),
        })?;
        let session = Arc::new(Session {
            cwd: config.cwd.clone(),
            peer: JsonRpcPeer::new(Arc::new(process), true),
            events: EventChannel::default(),
            native_session_id: Mutex::new(String::new()),
            boundary: Mutex::new(Boundary {
                verifying: fork_at.is_some(),
                ..Boundary::default()
            }),
            pending: Mutex::new(HashMap::new()),
            next_request: AtomicU64::new(0),
            accepts_images: AtomicBool::new(false),
            accepts_embedded: AtomicBool::new(false),
            accepts_audio: AtomicBool::new(false),
        });
        {
            let session = session.clone();
            std::thread::spawn(move || {
                read_lines(reader, |line| {
                    if let Some(incoming) = session.peer.dispatch(line) {
                        session.handle(incoming);
                    }
                });
                session.peer.fail_pending("プロセスが終了しました");
                session.events.emit(Event::SessionClosed {
                    reason: (!session.peer.process().was_stopped())
                        .then(|| "プロセスが終了しました".to_string()),
                });
            });
        }

        let handshake = || -> Result<(String, ConfigOptions), ProviderError> {
            let initialized = session.peer.call(
                "initialize",
                json!({
                    "protocolVersion": SUPPORTED_PROTOCOL_VERSIONS[0],
                    "clientCapabilities": {
                        "fs": { "readTextFile": false, "writeTextFile": false },
                        "terminal": false,
                    },
                    "clientInfo": { "name": "acz", "version": env!("CARGO_PKG_VERSION") },
                }),
                HANDSHAKE_TIMEOUT,
            )?;
            // エージェントが返した版を、こちらが話せるかを確かめる。
            let version = initialized["protocolVersion"].as_i64().unwrap_or(-1);
            if !SUPPORTED_PROTOCOL_VERSIONS.contains(&version) {
                return Err(ProviderError::Protocol(format!(
                    "ACP の版 {version} には対応していません"
                )));
            }
            session.accepts_audio.store(
                initialized["agentCapabilities"]["promptCapabilities"]["audio"] == true,
                Ordering::SeqCst,
            );
            session.accepts_embedded.store(
                initialized["agentCapabilities"]["promptCapabilities"]["embeddedContext"] == true,
                Ordering::SeqCst,
            );
            session.accepts_images.store(
                initialized["agentCapabilities"]["promptCapabilities"]["image"] == true,
                Ordering::SeqCst,
            );
            match resume {
                Some(parent) if fork_at.is_some() => {
                    let point = fork_at.unwrap_or_default();
                    if parent.trim().is_empty()
                        || point.trim().is_empty()
                        || !supports_point(&self.config.provider_id, &initialized)
                    {
                        return Err(ProviderError::Unsupported(
                            "メッセージ位置を指定できる agy が必要です",
                        ));
                    }
                    let created = session.peer.call(
                        "session/fork",
                        json!({
                            "sessionId":parent,"cwd":config.cwd,"mcpServers":[],
                            "_meta":{"jetbrains":{"air":{"fork":{"version":1,"messageId":point}}}}
                        }),
                        HANDSHAKE_TIMEOUT,
                    )?;
                    let id = text_of(&created, "sessionId")
                        .filter(|v| !v.trim().is_empty() && v.trim() != parent)
                        .ok_or_else(|| {
                            ProviderError::Protocol("分岐に固有の sessionId がありません".into())
                        })?;
                    // 拡張メタデータを無視して末尾までコピーした場合に備え、分岐先の履歴を照合する。
                    session
                        .boundary
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .replay = Some(id.clone());
                    let loaded = session.peer.call(
                        "session/load",
                        json!({"sessionId":id,"cwd":config.cwd,"mcpServers":[]}),
                        HANDSHAKE_TIMEOUT,
                    )?;
                    let mut b = session.boundary.lock().unwrap_or_else(|p| p.into_inner());
                    if b.point.take().as_deref() != Some(point) {
                        return Err(ProviderError::Protocol(
                            "分岐先の末尾が指定位置と一致しません".into(),
                        ));
                    }
                    b.replay = None;
                    Ok((id, ConfigOptions::of(&loaded["configOptions"])))
                }
                Some(native_session_id) => {
                    if initialized["agentCapabilities"]["loadSession"] != true {
                        return Err(ProviderError::Unsupported(
                            "このエージェントはセッションを再開できません",
                        ));
                    }
                    let loaded = session.peer.call(
                        "session/load",
                        json!({ "sessionId": native_session_id, "cwd": config.cwd, "mcpServers": [] }),
                        HANDSHAKE_TIMEOUT,
                    )?;
                    Ok((
                        native_session_id.to_string(),
                        ConfigOptions::of(&loaded["configOptions"]),
                    ))
                }
                None => {
                    let created = session.peer.call(
                        "session/new",
                        json!({ "cwd": config.cwd, "mcpServers": [] }),
                        HANDSHAKE_TIMEOUT,
                    )?;
                    let id = text_of(&created, "sessionId").ok_or_else(|| {
                        ProviderError::Protocol(
                            "session/new が sessionId を返しませんでした".into(),
                        )
                    })?;
                    Ok((id, ConfigOptions::of(&created["configOptions"])))
                }
            }
        };
        let (native_session_id, mut options) = match handshake() {
            Ok(found) => found,
            Err(error) => {
                session.peer.process().stop();
                return Err(error);
            }
        };
        *session
            .native_session_id
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = native_session_id.clone();
        session
            .boundary
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .verifying = false;
        // モデルと努力度の指定を適用する。できなくても、セッションは続ける。
        let mut warnings = Vec::new();
        for (what, wanted) in [("モデル", &config.model), ("努力度", &config.effort)] {
            let Some(wanted) = wanted else { continue };
            let option = match what {
                "モデル" => options.model.clone(),
                _ => options.effort.clone(),
            };
            match session.apply_option(&native_session_id, what, option.as_ref(), wanted) {
                Ok(Some(changed)) => {
                    options.model = changed.model.or(options.model);
                    options.effort = changed.effort.or(options.effort);
                }
                Ok(None) => {}
                Err(message) => warnings.push(message),
            }
        }
        let (model, effort) = options.current();
        session.events.emit(Event::SessionStarted {
            native_session_id,
            model,
            effort,
        });
        for message in warnings {
            session.events.emit(Event::Warning { message });
        }

        let id = new_handle_id(&self.next);
        self.sessions.insert(&id, session);
        Ok(SessionHandle { id })
    }
}

impl ProviderAdapter for AcpAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Acp
    }

    fn provider_id(&self) -> &str {
        &self.config.provider_id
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
            .boundary
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .completed
            .clone()
    }

    fn send_turn(&self, session: &SessionHandle, input: TurnInput) -> Result<(), ProviderError> {
        let session = self.sessions.get(session)?;
        let native_session_id = session
            .native_session_id
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        let prompt = prompt_of(
            &input,
            session.accepts_images.load(Ordering::SeqCst),
            session.accepts_audio.load(Ordering::SeqCst),
            session.accepts_embedded.load(Ordering::SeqCst),
        )?;
        // `session/prompt` の応答は、ターンが終わったときに届く。
        session
            .boundary
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .point = None;
        let on_done = session.clone();
        session.peer.request(
            "session/prompt",
            json!({ "sessionId": native_session_id, "prompt": prompt }),
            move |reply| {
                let stop_reason = match reply {
                    Ok(value) => stop_reason_of(&value),
                    Err(error) => {
                        if is_limit_error(&error) {
                            on_done.events.emit(Event::RateLimitReached {
                                signal: RateLimitSignal {
                                    resets_at_ms: None,
                                    message: Some(error.message.clone()),
                                },
                            });
                        }
                        TurnStopReason::Error
                    }
                };
                on_done
                    .boundary
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .finish(&stop_reason);
                on_done.events.emit(Event::TurnCompleted { stop_reason });
            },
        )
    }

    fn respond_approval(
        &self,
        session: &SessionHandle,
        request_id: &str,
        response: ApprovalResponse,
    ) -> Result<(), ProviderError> {
        let session = self.sessions.get(session)?;
        let pending = session
            .pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(request_id)
            .ok_or_else(|| ProviderError::Protocol("回答を待っていない要求です".into()))?;
        let allow = response == ApprovalResponse::Allow;
        // 合う選択肢が無いときは、選ばずに取り消す（許可にはしない）。
        let outcome = match choose_option(&pending.options, allow) {
            Some(option_id) => json!({ "outcome": "selected", "optionId": option_id }),
            None => json!({ "outcome": "cancelled" }),
        };
        session
            .peer
            .respond(&pending.rpc_id, json!({ "outcome": outcome }))
    }

    fn cancel(&self, session: &SessionHandle) -> Result<(), ProviderError> {
        let session = self.sessions.get(session)?;
        let native_session_id = session
            .native_session_id
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone();
        session
            .peer
            .notify("session/cancel", json!({ "sessionId": native_session_id }))
    }

    fn shutdown(&self, session: &SessionHandle) -> Result<(), ProviderError> {
        if let Some(session) = self.sessions.remove(session) {
            session.peer.process().stop();
        }
        Ok(())
    }

    fn stream_events(&self, session: &SessionHandle) -> Result<EventStream, ProviderError> {
        self.sessions.get(session)?.events.take()
    }

    fn supports_quota_read(&self) -> bool {
        true
    }

    /// 利用枠を出すコマンドを動かして読む。モデルは呼ばない。
    fn read_quota(&self) -> Result<Option<ProviderQuotaSnapshot>, ProviderError> {
        let Some(args) = &self.config.usage_args else {
            return Ok(None);
        };
        let output = acz_provider_traits::oneshot::run_capture(
            &self.config.program,
            args,
            &std::env::temp_dir(),
            USAGE_TIMEOUT,
            USAGE_MAX_BYTES,
        )?;
        let usage: Value = serde_json::from_slice(&output)
            .map_err(|e| ProviderError::Protocol(format!("利用枠の出力を読めません: {e}")))?;
        Ok(Some(ProviderQuotaSnapshot {
            provider: self.config.provider_id.clone(),
            windows: quota_windows_of_usage(&usage),
            observed_at_ms: acz_core_domain::now_ms(),
            source: args.join(" "),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn point_requires_qualified_version_and_capabilities() {
        let mut init = json!({"agentInfo":{"version":"1.5.28"},"agentCapabilities":{"sessionCapabilities":{"fork":{}},"loadSession":true}});
        assert!(supports_point("agy", &init));
        assert!(!supports_point("other", &init));
        for version in ["1.5.27", "1.5.28-beta", ""] {
            init["agentInfo"]["version"] = json!(version);
            assert!(!supports_point("agy", &init));
        }
        init["agentInfo"]["version"] = json!("1.5.29");
        init["agentCapabilities"]["sessionCapabilities"] = json!({});
        assert!(!supports_point("agy", &init));
    }
    #[test]
    fn replay_must_end_at_requested_message() {
        let mut b = Boundary::default();
        b.observe(&json!({"sessionUpdate":"agent_thought_chunk","messageId":"not-reply"}));
        b.finish(&TurnStopReason::EndTurn);
        assert!(b.completed.is_none());
        b.observe(&json!({"sessionUpdate":"agent_message_chunk","messageId":"kept"}));
        assert_eq!(b.point.as_deref(), Some("kept"));
        b.observe(&json!({"sessionUpdate":"user_message_chunk"}));
        assert!(b.point.is_none());
        b.observe(&json!({"sessionUpdate":"agent_message_chunk","messageId":"later"}));
        assert_ne!(b.point.as_deref(), Some("kept"));
        b.finish(&TurnStopReason::Error);
        assert!(b.completed.is_none());
    }

    #[test]
    fn tool_calls_are_read_into_intents() {
        let call = |kind: &str, extra: Value| {
            let mut call = json!({ "toolCallId": "c1", "kind": kind });
            for (key, value) in extra.as_object().unwrap() {
                call[key] = value.clone();
            }
            intent_of(&call)
        };
        assert_eq!(
            call("execute", json!({ "rawInput": { "command": "git push" } })),
            ToolIntent::Shell {
                cwd: ShellOrigin::Session,
                command: "git push".into()
            }
        );
        assert_eq!(
            call(
                "execute",
                json!({ "rawInput": { "command": ["git", "status"] } })
            ),
            ToolIntent::Shell {
                cwd: ShellOrigin::Session,
                command: "git status".into()
            }
        );
        assert_eq!(
            call("edit", json!({ "locations": [{ "path": "src/a.rs" }] })),
            ToolIntent::FileWrite {
                path: "src/a.rs".into()
            }
        );
        assert_eq!(
            call("delete", json!({ "rawInput": { "path": "old.txt" } })),
            ToolIntent::FileDelete {
                path: "old.txt".into()
            }
        );
        // 読み取れない要求は、規則にかけずに人へ回す。
        assert_eq!(
            call("execute", json!({ "rawInput": {} })),
            ToolIntent::Other
        );
        assert_eq!(call("fetch", json!({})), ToolIntent::Other);
        assert_eq!(call("edit", json!({})), ToolIntent::Other);
    }

    #[test]
    fn agy_permissions_preserve_commands_and_file_operations() {
        for input in [json!("git status"), json!(["git", "status"])] {
            let call = json!({"kind":"execute", "title":"git status", "locations":[],
                "rawInput":{"CommandLine":input, "WaitMsBeforeAsync":100, "toolSummary":"status"}});
            assert_eq!(
                intent_of(&call),
                ToolIntent::Shell {
                    cwd: ShellOrigin::Session,
                    command: "git status".into()
                }
            );
        }
        for (kind, expected) in [
            ("read", ToolIntent::FileRead { path: "a".into() }),
            ("search", ToolIntent::FileSearch { path: "a".into() }),
            ("edit", ToolIntent::FileWrite { path: "a".into() }),
            ("write", ToolIntent::FileWrite { path: "a".into() }),
            ("delete", ToolIntent::FileDelete { path: "a".into() }),
        ] {
            assert_eq!(
                intent_of(&json!({"kind":kind,"rawInput":{"Path":"a"}})),
                expected
            );
        }
        for key in ["file_path", "abs_path", "FilePath", "AbsPath", "TargetFile"] {
            assert_eq!(
                intent_of(
                    &json!({"kind":"edit","locations":[{"path":"a"}],"rawInput":{(key):"a"}})
                ),
                ToolIntent::FileWrite { path: "a".into() }
            );
        }
    }

    fn test_cwd() -> &'static str {
        if Path::new("C:/work/repo").is_absolute() {
            "C:/work/repo"
        } else {
            "/work/repo"
        }
    }

    #[test]
    fn equivalent_paths_keep_the_first_spelling_at_equal_priority() {
        let read = |path: &str| ToolIntent::FileRead { path: path.into() };
        let relative = r"src\file";
        assert_eq!(
            intent_of(&json!({"kind":"read","locations":[{"path":relative}],
            "rawInput":{"Path":"src/file","file_path":"./src/tmp/../file"}})),
            read(relative)
        );
        let abs = format!("{}/src/file", test_cwd());
        assert_eq!(
            intent_of(&json!({"kind":"read","locations":[{"path":abs}],
            "rawInput":{"FilePath":format!("{}/./src/file",test_cwd())}})),
            read(&abs)
        );
        assert_eq!(
            intent_of(&json!({"kind":"read","rawInput":{"TargetFile":r".\src\file"}})),
            read(r".\src\file")
        );
        let win = r"\\?\C:\work\repo\file";
        let plain = "c:/work/repo/file";
        let expected = if workspace_path_key(win) == workspace_path_key(plain) {
            read(win)
        } else {
            ToolIntent::Other
        };
        assert_eq!(
            intent_of(&json!({"kind":"read","locations":[{"path":win}],"rawInput":{"path":plain}})),
            expected
        );
    }

    #[test]
    fn cached_permissions_prefer_absolute_paths_only_with_matching_cwd() {
        let cwd = test_cwd();
        let abs = format!("{cwd}/file");
        let relative = r".\src\..\file";
        for (location, input) in [(relative, abs.as_str()), (abs.as_str(), relative)] {
            let mut calls = ToolCalls::default();
            calls.observe(&json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"edit","locations":[{"path":location}]}));
            let mut call =
                json!({"toolCallId":"a","rawInput":{"AbsPath":input,"TargetFile":"file"}});
            assert_eq!(
                calls.permission(Some(cwd), &mut call),
                ToolIntent::FileWrite { path: abs.clone() }
            );
            assert_eq!(intent_of(&call), ToolIntent::Other);
        }
    }

    #[test]
    fn conflicting_or_above_root_paths_are_ambiguous() {
        let cwd = test_cwd();
        let abs = format!("{cwd}/file");
        for input in ["other", "../file", "../../../work/repo/file", "file\u{0}"] {
            assert_eq!(
                intent_in(
                    &json!({"kind":"read","locations":[{"path":abs}],"rawInput":{"path":input}}),
                    Some(cwd)
                ),
                ToolIntent::Other
            );
        }
        assert_eq!(
            intent_in(
                &json!({"kind":"read","rawInput":{"path":"src/file","FilePath":"src/other"}}),
                Some(cwd)
            ),
            ToolIntent::Other
        );
    }

    #[test]
    fn invalid_or_ambiguous_permissions_stay_unreadable() {
        for bad in [
            json!(""),
            json!(" \t"),
            json!(null),
            json!(2),
            json!([]),
            json!(["git", 1]),
            json!(["git", " "]),
        ] {
            for key in ["command", "CommandLine"] {
                assert_eq!(
                    intent_of(
                        &json!({"kind":"execute","title":"git status","rawInput":{(key):bad}})
                    ),
                    ToolIntent::Other
                );
            }
            assert_eq!(
                intent_of(
                    &json!({"kind":"read","locations":[{"path":"a"}],"rawInput":{"Path":bad}})
                ),
                ToolIntent::Other
            );
        }
        for call in [
            json!({"kind":"execute","rawInput":{"command":"git status","CommandLine":"git push"}}),
            json!({"kind":"fetch","rawInput":{"CommandLine":"git status","Path":"a"}}),
            json!({"kind":"read","rawInput":{"Path":"a","CommandLine":"git push"}}),
            json!({"kind":"edit","locations":[{"path":"a"},{"path":"b"}]}),
            json!({"kind":"delete","locations":[{"path":"a"}],"rawInput":{"Path":"b"}}),
            json!({"kind":"edit","locations":[{"path":"a"}],"rawInput":[{"Path":"b"}]}),
            json!({"kind":"edit","locations":[{"path":"a"}],"rawInput":{"Paths":["a","b"]}}),
            json!({"kind":"read","locations":{},"rawInput":{"Path":"a"}}),
            json!({"kind":"move","rawInput":{"Path":"a","Destination":"b"}}),
        ] {
            assert_eq!(intent_of(&call), ToolIntent::Other, "{call}");
        }
    }

    #[test]
    fn optional_tool_fields_can_be_null_but_not_malformed() {
        assert_eq!(
            intent_of(
                &json!({"kind":"execute","locations":null,"rawInput":{"CommandLine":"git status"}})
            ),
            ToolIntent::Shell {
                cwd: ShellOrigin::Session,
                command: "git status".into()
            }
        );
        for (kind, expected) in [
            ("read", ToolIntent::FileRead { path: "a".into() }),
            ("edit", ToolIntent::FileWrite { path: "a".into() }),
        ] {
            let mut call = json!({"kind":kind,"locations":[{"path":"a"}],"rawInput":null});
            assert_eq!(intent_of(&call), expected);
            for bad in [json!([]), json!("str")] {
                call["rawInput"] = bad;
                assert_eq!(intent_of(&call), ToolIntent::Other);
            }
        }
        assert_eq!(
            intent_of(
                &json!({"kind":"execute","locations":{},"rawInput":{"CommandLine":"git status"}})
            ),
            ToolIntent::Other
        );
    }

    #[test]
    fn permission_directory_belongs_to_one_call() {
        let mut calls = ToolCalls::default();
        calls.observe(&json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"execute","rawInput":{"command":"pwd","cwd":"src"}}));
        for (id, raw, expected) in [
            (
                "a",
                json!({"command":"pwd"}),
                ShellOrigin::Directory("src".into()),
            ),
            (
                "a",
                json!({"command":"pwd","cwd":"lib"}),
                ShellOrigin::Directory("lib".into()),
            ),
            ("b", json!({"command":"pwd"}), ShellOrigin::Session),
        ] {
            let mut request = json!({"toolCallId":id,"kind":"execute","rawInput":raw});
            assert_eq!(
                calls.permission(None, &mut request),
                ToolIntent::Shell {
                    command: "pwd".into(),
                    cwd: expected
                }
            );
        }
        for bad in [json!(""), json!([])] {
            assert_eq!(
                intent_of(&json!({"kind":"execute","rawInput":{"command":"pwd","cwd":bad}})),
                ToolIntent::Other
            );
        }
    }

    #[test]
    fn permissions_use_only_missing_fields_from_the_matching_call() {
        let mut calls = ToolCalls::default();
        calls.observe(&json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"execute","rawInput":{"CommandLine":"git status"}}));
        calls.observe(&json!({"sessionUpdate":"tool_call","toolCallId":"b","kind":"read"}));
        calls.observe(&json!({"sessionUpdate":"tool_call_update","toolCallId":"b","kind":null,"locations":[{"path":"a"}]}));
        assert_eq!(
            calls.permission(None, &mut json!({"toolCallId":"b","locations":null})),
            ToolIntent::FileRead { path: "a".into() }
        );
        for mut call in [
            json!({"toolCallId":"a"}),
            json!({"toolCallId":"a","kind":null}),
        ] {
            call["rawInput"] = json!({"CommandLine":"git push"});
            assert_eq!(
                calls.permission(None, &mut call),
                ToolIntent::Shell {
                    cwd: ShellOrigin::Session,
                    command: "git push".into()
                }
            );
        }
        let mut call = json!({"toolCallId":"a","rawInput":null});
        assert_eq!(
            calls.permission(None, &mut call),
            ToolIntent::Shell {
                cwd: ShellOrigin::Session,
                command: "git status".into()
            }
        );
        assert_eq!(call["rawInput"]["CommandLine"], "git status");
        for mut bad in [
            json!({"toolCallId":"a","kind":"read","rawInput":{"Path":"a"}}),
            json!({"toolCallId":"a","rawInput":{}}),
            json!({"toolCallId":"a","rawInput":[]}),
            json!({"toolCallId":"b","rawInput":{"Path":"b"}}),
            json!({"toolCallId":"c","rawInput":{"CommandLine":"git status"}}),
            json!({"toolCallId":" ","kind":"read","rawInput":{"Path":"a"}}),
            json!({"kind":"read","rawInput":{"Path":"a"}}),
        ] {
            assert_eq!(calls.permission(None, &mut bad), ToolIntent::Other);
        }
        calls.observe(&json!({"sessionUpdate":"tool_call_update","toolCallId":"b","kind":"edit"}));
        assert_eq!(
            calls.permission(None, &mut json!({"toolCallId":"b","kind":"edit"})),
            ToolIntent::Other
        );
    }

    #[test]
    fn finished_reused_and_evicted_calls_do_not_supply_stale_inputs() {
        let mut calls = ToolCalls::default();
        let start = json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"read","rawInput":{"Path":"a"}});
        for status in ["completed", "failed"] {
            calls.observe(&start);
            calls.observe(
                &json!({"sessionUpdate":"tool_call_update","toolCallId":"a","status":status}),
            );
            assert_eq!(
                calls.permission(None, &mut json!({"toolCallId":"a"})),
                ToolIntent::Other
            );
        }
        calls.observe(&start);
        calls.observe(&json!({"sessionUpdate":"tool_call","toolCallId":"a","kind":"edit"}));
        assert_eq!(
            calls.permission(None, &mut json!({"toolCallId":"a"})),
            ToolIntent::Other
        );
        calls.observe(&start);
        for i in 0..MAX_TOOL_CALLS {
            calls.observe(
                &json!({"sessionUpdate":"tool_call","toolCallId":i.to_string(),"kind":"read"}),
            );
        }
        assert_eq!(calls.0.len(), MAX_TOOL_CALLS);
        assert_eq!(
            calls.permission(None, &mut json!({"toolCallId":"a"})),
            ToolIntent::Other
        );
    }

    #[test]
    fn one_time_options_are_preferred_and_nothing_is_invented() {
        let options = json!([
            { "optionId": "always", "kind": "allow_always" },
            { "optionId": "once", "kind": "allow_once" },
            { "optionId": "no", "kind": "reject_once" },
        ]);
        assert_eq!(choose_option(&options, true).as_deref(), Some("once"));
        assert_eq!(choose_option(&options, false).as_deref(), Some("no"));
        let only_allow = json!([{ "optionId": "always", "kind": "allow_always" }]);
        assert_eq!(choose_option(&only_allow, true).as_deref(), Some("always"));
        assert_eq!(
            choose_option(&only_allow, false),
            None,
            "拒否の選択肢が無ければ選ばない"
        );
        assert_eq!(choose_option(&Value::Null, true), None);
    }

    #[test]
    fn session_updates_become_events() {
        let chunk = json!({ "sessionUpdate": "agent_message_chunk", "content": { "type": "text", "text": "やあ" } });
        assert_eq!(
            events_of_update(&chunk),
            vec![Event::TextDelta {
                text: "やあ".into()
            }]
        );

        let call = json!({ "sessionUpdate": "tool_call", "toolCallId": "c1", "title": "Run tests",
                           "kind": "execute", "rawInput": { "command": "cargo test" } });
        assert!(
            matches!(&events_of_update(&call)[0], Event::ToolCall { name, .. } if name == "Run tests")
        );

        let running = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "in_progress" });
        assert!(events_of_update(&running).is_empty());
        let failed = json!({ "sessionUpdate": "tool_call_update", "toolCallId": "c1", "status": "failed", "rawOutput": "boom" });
        assert!(matches!(
            &events_of_update(&failed)[0],
            Event::ToolResult {
                is_error: Some(true),
                ..
            }
        ));

        let thought = json!({ "sessionUpdate": "agent_thought_chunk", "content": { "type": "text", "text": "..." } });
        assert!(events_of_update(&thought).is_empty());
    }

    #[test]
    fn stop_reasons_and_limit_errors() {
        assert_eq!(
            stop_reason_of(&json!({ "stopReason": "end_turn" })),
            TurnStopReason::EndTurn
        );
        assert_eq!(
            stop_reason_of(&json!({ "stopReason": "cancelled" })),
            TurnStopReason::Cancelled
        );
        assert_eq!(stop_reason_of(&json!({})), TurnStopReason::Error);
        let error = |code, message: &str| RpcError {
            code,
            message: message.into(),
            data: None,
        };
        assert!(is_limit_error(&error(429, "Too many requests")));
        assert!(is_limit_error(&error(
            -32000,
            "Quota exceeded for this model"
        )));
        assert!(!is_limit_error(&error(-32603, "Internal error")));
    }

    #[test]
    fn a_missing_program_is_a_spawn_error() {
        let adapter = AcpAdapter::new(AcpLaunchConfig {
            provider_id: "missing".into(),
            program: "acz-no-such-program".into(),
            args: Vec::new(),
            usage_args: None,
        });
        let config = SessionConfig {
            cwd: ".".into(),
            ..SessionConfig::default()
        };
        assert!(matches!(
            adapter.start_session(&config),
            Err(ProviderError::Spawn(_))
        ));
    }

    #[test]
    fn config_options_are_found_by_category_or_id() {
        let options = ConfigOptions::of(&json!([
            { "id": "mode", "category": "mode", "currentValue": "ask", "options": [] },
            { "id": "m", "category": "model", "currentValue": "a", "options": [
                { "value": "a", "name": "Model A" }, { "value": "b", "name": "Model B" } ] },
            { "id": "reasoning", "currentValue": "low", "options": [
                { "group": "g", "name": "G", "options": [
                    { "value": "low", "name": "Low" }, { "value": "high", "name": "High" } ] } ] },
        ]));
        let model = options.model.clone().unwrap();
        assert_eq!(model.id, "m");
        assert_eq!(model.current.as_deref(), Some("a"));
        assert_eq!(model.resolve("b"), Some("b"));
        assert_eq!(model.resolve("model b"), Some("b"));
        assert_eq!(model.resolve("c"), None);
        let effort = options.effort.clone().unwrap();
        assert_eq!(effort.id, "reasoning");
        assert_eq!(effort.resolve("HIGH"), Some("high"));
        assert_eq!(options.current(), (Some("a".into()), Some("low".into())));

        // 設定の無いエージェントでは、どちらも無い。
        assert_eq!(ConfigOptions::of(&Value::Null), ConfigOptions::default());
        assert_eq!(ConfigOptions::default().current(), (None, None));
    }

    #[test]
    fn images_fall_back_to_a_file_link_when_the_agent_does_not_take_them() {
        let dir = std::env::temp_dir().join(format!("acz-acp-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("図 1.png");
        std::fs::write(&path, b"abc").unwrap();
        let input = TurnInput {
            text: "見てください".into(),
            attachments: vec![acz_provider_traits::TurnAttachment {
                id: "a".into(),
                mime: "image/png".into(),
                filename: "図 1.png".into(),
                path: path.to_string_lossy().into_owned(),
            }],
        };

        let with_images = prompt_of(&input, true, false, false).unwrap();
        assert!(
            with_images[0]["text"]
                .as_str()
                .unwrap()
                .starts_with("見てください\n[添付ファイル: 図 1.png")
        );
        assert_eq!(
            with_images[1],
            json!({ "type": "image", "mimeType": "image/png", "data": "YWJj" })
        );

        // 画像を受け取れないエージェントには、中身を送らず、ファイルの場所を渡す。
        let linked = prompt_of(&input, false, false, false).unwrap();
        assert_eq!(linked[1]["type"], "resource_link");
        assert_eq!(linked[1]["mimeType"], "image/png");
        assert_eq!(linked[1]["name"], "図 1.png");
        let uri = linked[1]["uri"].as_str().unwrap();
        assert!(uri.starts_with("file:///"), "{uri}");
        assert!(uri.ends_with("/%E5%9B%B3%201.png"), "{uri}");
        assert!(linked[1].get("data").is_none());
        std::fs::remove_dir_all(&dir).unwrap();

        assert_eq!(file_uri("/tmp/a b.png"), "file:///tmp/a%20b.png");
        assert_eq!(file_uri("C:\\data\\a.png"), "file:///C:/data/a.png");
    }

    #[test]
    fn usage_output_becomes_quota_windows() {
        let usage = json!({ "status": "SUCCESS", "command": { "data": { "groups": [
            { "name": "Group A", "buckets": [
                { "window": "weekly", "remaining_fraction": 0.75, "reset_time": "2027-01-15T08:00:00Z" },
                { "window": "5h", "remaining_fraction": 0.0 } ] },
            { "name": "Group B", "buckets": [
                { "window": "5h" },
                { "window": "monthly", "remaining_fraction": 2.5 },
                { "remaining_fraction": 0.5 } ] } ] } } });
        let windows = quota_windows_of_usage(&usage);
        assert_eq!(windows.len(), 4);
        assert_eq!(windows[0].label, "Group A / weekly");
        assert_eq!(windows[0].window_mins, Some(WEEKLY_MINS));
        assert_eq!(windows[0].used_percent, Some(25.0));
        assert_eq!(windows[0].resets_at_ms, Some(1_800_000_000_000));
        assert_eq!(windows[1].used_percent, Some(100.0));
        assert_eq!(windows[1].status, QuotaStatus::Exhausted);
        assert_eq!(windows[1].resets_at_ms, None);
        // 値の無い枠、範囲の外の値は、分からないままにする。
        assert_eq!(windows[2].used_percent, None);
        assert_eq!(windows[2].status, QuotaStatus::Unknown);
        assert_eq!(windows[3].label, "Group B / monthly");
        assert_eq!(windows[3].window_mins, None);
        assert_eq!(windows[3].used_percent, None);
        assert!(quota_windows_of_usage(&json!({ "status": "ERROR" })).is_empty());
    }
}
