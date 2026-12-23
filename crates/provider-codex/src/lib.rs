//! Codex のアダプタ。
//!
//! `codex app-server --stdio` を子プロセスとして起動し、標準入出力の上で改行区切りの
//! JSON-RPC をやり取りする。このサーバーのメッセージには `jsonrpc` の欄が無い。
//!
//! 流れは、`initialize` → `initialized` の通知 → `thread/start`（または `thread/resume`、`thread/fork`）→
//! `turn/start`。進み具合は通知で、ツールの許可は Codex からの要求で届く。

pub mod link;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use acz_core_domain::ProviderKind;
use acz_provider_traits::ShellOrigin;
use acz_provider_traits::jsonrpc::{Incoming, JsonRpcPeer};
use acz_provider_traits::quota::{FIVE_HOUR_MINS, WEEKLY_MINS, epoch_to_ms};
use acz_provider_traits::stdio::{LaunchSpec, StdioProcess, read_lines};
use acz_provider_traits::{
    ApprovalResponse, ContextUsage, EventChannel, EventStream, NormalizedStreamEvent as Event,
    ProviderAdapter, ProviderError, ProviderQuotaSnapshot, QuotaStatus, QuotaWindow,
    RateLimitSignal, SessionConfig, SessionHandle, SessionTable, ToolIntent, TurnInput,
    TurnStopReason, Usage, new_handle_id,
};
use serde_json::{Value, json};

const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// Windows のアプリのパッケージの名前と、その中の実行ファイルの場所。
const APP_PACKAGE: &str = "OpenAI.Codex";
const APP_PACKAGE_EXECUTABLE: &[&str] = &["app", "resources", "codex.exe"];

/// `codex` の起動方法。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CodexConfig {
    /// 実行ファイル。指定しなければ、PATH、次にアプリのパッケージの中を探す。
    pub program: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        dir.join(name).is_file()
            || dir
                .join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
                .is_file()
    })
}

/// 起動する実行ファイルを決める。
///
/// 設定に書かれていればそれを使う。無ければ PATH の `codex`、それも無ければ、アプリの
/// パッケージの中の実行ファイルを探す（`find_package` はパッケージの置き場所を返す関数）。
pub fn resolve_program(
    config: &CodexConfig,
    codex_on_path: bool,
    find_package: impl FnOnce(&str) -> Option<PathBuf>,
) -> Result<String, ProviderError> {
    if let Some(program) = &config.program {
        return Ok(program.clone());
    }
    if codex_on_path {
        return Ok("codex".into());
    }
    let packaged = find_package(APP_PACKAGE).map(|root| {
        APP_PACKAGE_EXECUTABLE
            .iter()
            .fold(root, |path, part| path.join(part))
    });
    match packaged {
        Some(path) if path.is_file() => Ok(path.to_string_lossy().into_owned()),
        _ => Err(ProviderError::Spawn(
            "codex の実行ファイルが見つかりません。設定で場所を指定してください".into(),
        )),
    }
}

fn text_of(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_string)
}

/// ファイルの変更の並びから、何をしようとしているかを読み取る。
fn intent_of_changes(changes: &[(String, bool)]) -> ToolIntent {
    let mut intents: Vec<ToolIntent> = changes
        .iter()
        .map(|(path, delete)| match delete {
            true => ToolIntent::FileDelete { path: path.clone() },
            false => ToolIntent::FileWrite { path: path.clone() },
        })
        .collect();
    match intents.len() {
        0 => ToolIntent::Other,
        1 => intents.remove(0),
        _ => ToolIntent::Batch { intents },
    }
}

/// `fileChange` の項目から、変更するパスと、削除かどうかを取り出す。
fn changes_of(item: &Value) -> Vec<(String, bool)> {
    item["changes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|change| Some((text_of(change, "path")?, change["kind"]["type"] == "delete")))
        .collect()
}

/// 利用上限に達したことを示すエラーか。再試行される一時的な制限は含めない。
fn is_limit_error(error: &Value, will_retry: bool) -> bool {
    match error["codexErrorInfo"].as_str() {
        Some("usageLimitExceeded" | "sessionBudgetExceeded") => true,
        Some("rateLimitExceeded") => !will_retry,
        _ => false,
    }
}

/// 利用枠の読み取りの名前。
const RATE_LIMITS_READ: &str = "account/rateLimits/read";

/// `rateLimits` の中の、知らせてきた利用枠だけを取り出す。
pub fn quota_windows_of(rate_limits: &Value) -> Vec<QuotaWindow> {
    ["primary", "secondary"]
        .iter()
        .filter_map(|slot| {
            let window = rate_limits.get(slot).filter(|window| window.is_object())?;
            let window_mins = window.get("windowDurationMins").and_then(Value::as_i64);
            let label = match window_mins {
                Some(FIVE_HOUR_MINS) => "5h".to_string(),
                Some(WEEKLY_MINS) => "weekly".to_string(),
                _ => slot.to_string(),
            };
            let used_percent = window.get("usedPercent").and_then(Value::as_f64);
            let status = QuotaStatus::of_percent(used_percent);
            Some(QuotaWindow {
                label,
                window_mins,
                used_percent,
                resets_at_ms: window
                    .get("resetsAt")
                    .and_then(Value::as_i64)
                    .map(epoch_to_ms),
                status,
            })
        })
        .collect()
}

/// アカウントの利用枠の、いま分かっている様子。セッションをまたいで持つ。
#[derive(Default)]
struct QuotaBook {
    known: Mutex<Option<ProviderQuotaSnapshot>>,
}

impl QuotaBook {
    /// 届いた `rateLimits` を重ねて、重ねたあとの様子を返す。枠が 1 つも無ければ `None`。
    fn absorb(
        &self,
        rate_limits: &Value,
        source: &str,
        replace: bool,
    ) -> Option<ProviderQuotaSnapshot> {
        let windows = quota_windows_of(rate_limits);
        if windows.is_empty() {
            return None;
        }
        let update = ProviderQuotaSnapshot {
            provider: "codex".into(),
            windows,
            observed_at_ms: acz_core_domain::now_ms(),
            source: source.to_string(),
        };
        let mut known = self.known.lock().unwrap_or_else(|p| p.into_inner());
        let merged = match known.as_ref() {
            Some(earlier) if !replace => earlier.merged_with(&update),
            _ => update,
        };
        *known = Some(merged.clone());
        Some(merged)
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Totals {
    input: Option<i64>,
    cached: Option<i64>,
    output: Option<i64>,
    cache_write: Option<i64>,
}

impl Totals {
    fn of(value: &Value) -> Self {
        let number = |key: &str| value.get(key).and_then(Value::as_i64);
        Self {
            input: number("inputTokens"),
            cached: number("cachedInputTokens"),
            output: number("outputTokens"),
            cache_write: number("cacheWriteInputTokens"),
        }
    }

    /// 前の累計からの増分。前の値が無い欄は、いまの値をそのまま使う。
    fn since(&self, earlier: &Totals) -> Totals {
        let diff = |now: Option<i64>, before: Option<i64>| {
            now.map(|now| (now - before.unwrap_or(0)).max(0))
        };
        Totals {
            input: diff(self.input, earlier.input),
            cached: diff(self.cached, earlier.cached),
            output: diff(self.output, earlier.output),
            cache_write: diff(self.cache_write, earlier.cache_write),
        }
    }

    /// 使用量にする。Codex の入力トークンはキャッシュから読んだ分を含むので、分けて数える。
    fn usage(&self, model: Option<String>) -> Usage {
        Usage {
            model,
            input_tokens: match (self.input, self.cached) {
                (Some(input), Some(cached)) => Some((input - cached).max(0)),
                (input, _) => input,
            },
            output_tokens: self.output,
            cache_read_tokens: self.cached,
            cache_write_tokens: self.cache_write,
            cost_usd: None,
        }
    }
}

/// 回答を待っている許可の要求。
struct PendingApproval {
    rpc_id: Value,
    /// 古い形式の要求か。回答の書き方が違う。
    legacy: bool,
}

// 同じ接続で子の通知も届く。変更内容は要求元の項目だけを参照する。
#[derive(Hash, PartialEq, Eq)]
struct ChangeKey {
    thread: String,
    turn: String,
    item: String,
}

impl ChangeKey {
    fn from_params(params: &Value, item: &str) -> Option<Self> {
        let thread = text_of(params, "threadId")?;
        let turn = text_of(params, "turnId")?;
        if thread.is_empty() || turn.is_empty() || item.is_empty() {
            return None;
        }
        Some(Self {
            thread,
            turn,
            item: item.to_owned(),
        })
    }
}

#[derive(Default)]
struct State {
    thread_id: String,
    model: Option<String>,
    turn_id: Option<String>,
    completed_turn_id: Option<String>,
    staged: HashMap<i64, (String, TurnInput)>,
    /// 文字の差分をすでに渡したメッセージ。
    streamed_items: Vec<String>,
    compactions: HashMap<String, acz_provider_traits::CompactionPhase>,
    directories: HashMap<ChangeKey, Value>,
    /// `fileChange` の項目ごとの、変更するパス。許可の要求にはパスが入っていないので、ここから引く。
    file_changes: HashMap<ChangeKey, Vec<(String, bool)>>,
    pending: HashMap<String, PendingApproval>,
    usage_seen: Option<Totals>,
    limit_signalled: bool,
}

fn context_of(usage: &Value) -> Option<ContextUsage> {
    ContextUsage::new(
        usage["last"]["totalTokens"].as_i64()?,
        usage["modelContextWindow"].as_i64()?,
    )
}

struct Session {
    scratch: Option<PathBuf>,
    peer: JsonRpcPeer,
    events: EventChannel,
    state: Mutex<State>,
    next_request: AtomicU64,
    resumed: AtomicBool,
    /// 努力度。ターンを始めるときに渡す。
    effort: Option<String>,
    quota: Arc<QuotaBook>,
}

impl Session {
    fn start_input(session: &Arc<Self>, input: TurnInput) -> Result<(), ProviderError> {
        let thread_id = session.state().begin_turn();
        let items = user_items(&input);
        let mut params = json!({ "threadId": thread_id, "input": items });
        // 再開したセッションにも、現在のスレッドの置き場所だけを追加する。
        if let Some(dir) = &session.scratch {
            params["sandboxPolicy"] = json!({
                "type": "workspaceWrite",
                "writableRoots": [dir],
                "networkAccess": false,
            });
        }
        if let Some(effort) = &session.effort {
            params["effort"] = json!(effort);
        }
        let on_started = session.clone();
        session
            .peer
            .request("turn/start", params, move |reply| match reply {
                Ok(value) => on_started.state().turn_id = text_of(&value["turn"], "id"),
                // ターンを始められなかったときは、ここでターンの終わりを伝える。
                Err(error) => {
                    if is_limit_error(&error.data.unwrap_or(Value::Null), false) {
                        on_started.signal_limit(Some(error.message));
                    }
                    on_started.events.emit(Event::TurnCompleted {
                        stop_reason: TurnStopReason::Error,
                    });
                }
            })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn signal_limit(&self, message: Option<String>) {
        if !std::mem::replace(&mut self.state().limit_signalled, true) {
            self.events.emit(Event::RateLimitReached {
                signal: RateLimitSignal {
                    resets_at_ms: None,
                    message,
                },
            });
        }
    }

    fn ask(&self, rpc_id: Value, legacy: bool, tool_name: &str, input: Value, intent: ToolIntent) {
        let request_id = format!("a{}", self.next_request.fetch_add(1, Ordering::Relaxed) + 1);
        self.state()
            .pending
            .insert(request_id.clone(), PendingApproval { rpc_id, legacy });
        self.events.emit(Event::ApprovalRequest {
            request_id,
            tool_name: tool_name.to_string(),
            input,
            intent,
        });
    }

    fn on_request(&self, id: Value, method: &str, params: Value) {
        match method {
            "item/commandExecution/requestApproval" => {
                let intent = match text_of(&params, "command") {
                    Some(command) => ToolIntent::Shell {
                        command,
                        cwd: self.state().shell_origin(&params),
                    },
                    None => ToolIntent::Other,
                };
                self.ask(id, false, "shell", params, intent);
            }
            "item/fileChange/requestApproval" => {
                let item_id = text_of(&params, "itemId").unwrap_or_default();
                let changes = ChangeKey::from_params(&params, &item_id)
                    .and_then(|key| self.state().file_changes.get(&key).cloned())
                    .unwrap_or_default();
                self.ask(
                    id,
                    false,
                    "apply_patch",
                    params,
                    intent_of_changes(&changes),
                );
            }
            "execCommandApproval" => {
                let words: Vec<&str> = params["command"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let intent = match words.is_empty() {
                    true => ToolIntent::Other,
                    false => ToolIntent::Shell {
                        command: words.join(" "),
                        cwd: self.state().shell_origin(&params),
                    },
                };
                self.ask(id, true, "shell", params, intent);
            }
            "applyPatchApproval" => {
                let changes: Vec<(String, bool)> = params["fileChanges"]
                    .as_object()
                    .into_iter()
                    .flatten()
                    .map(|(path, change)| (path.clone(), change.get("delete").is_some()))
                    .collect();
                self.ask(id, true, "apply_patch", params, intent_of_changes(&changes));
            }
            // 追加の権限の付与や、利用者への入力の依頼など、ここで扱わない要求は断る。
            _ => {
                let _ = self.peer.respond_error(&id, -32601, "Method not found");
            }
        }
    }

    fn on_notification(&self, method: &str, params: &Value) {
        // 子のツール操作も記録し、許可の要求には通常どおり応答する。
        // 文章・使用量・エラー・完了は、起動したスレッドの現在のターンだけに限る。
        let tool = matches!(method, "item/started" | "item/completed")
            && matches!(
                params["item"]["type"].as_str(),
                Some("commandExecution" | "fileChange")
            );
        if !tool && method != "account/rateLimits/updated" {
            let mut state = self.state();
            let turn = if method == "turn/completed" {
                params["turn"]["id"].as_str()
            } else {
                params["turnId"].as_str()
            };
            let thread = params["threadId"].as_str();
            if method == "turn/completed" {
                state.directories.retain(|key, _| {
                    Some(key.thread.as_str()) != thread || Some(key.turn.as_str()) != turn
                });
                state.file_changes.retain(|key, _| {
                    Some(key.thread.as_str()) != thread || Some(key.turn.as_str()) != turn
                });
            }
            if thread != Some(state.thread_id.as_str())
                || turn.is_none()
                || turn != state.turn_id.as_deref()
            {
                return;
            }
        }
        if matches!(method, "item/started" | "item/completed")
            && params["item"]["type"] == "contextCompaction"
            && let Some(id) = text_of(&params["item"], "id")
        {
            use acz_provider_traits::CompactionPhase::*;
            let phase = match (method, params["item"]["status"].as_str()) {
                ("item/started", _) => Started,
                (_, Some("failed")) => Failed,
                (_, None | Some("completed")) => Completed,
                _ => return,
            };
            let mut state = self.state();
            match state.compactions.get(&id) {
                None => {}
                Some(Started) if phase != Started => {}
                _ => return,
            }
            state.compactions.insert(id, phase);
            drop(state);
            if phase == Completed {
                self.events.emit(Event::ContextUpdate { context: None });
            }
            self.events.emit(Event::Compaction { phase });
            return;
        }
        match method {
            "item/agentMessage/delta" => {
                if let Some(text) = text_of(params, "delta") {
                    let item_id = text_of(params, "itemId").unwrap_or_default();
                    let mut state = self.state();
                    if !state.streamed_items.contains(&item_id) {
                        state.streamed_items.push(item_id);
                    }
                    drop(state);
                    self.events.emit(Event::TextDelta { text });
                }
            }
            "item/started" => {
                let item = &params["item"];
                let id = text_of(item, "id").unwrap_or_default();
                match item["type"].as_str() {
                    Some("commandExecution") => {
                        if let Some(key) = ChangeKey::from_params(params, &id) {
                            self.state().directories.insert(key, item["cwd"].clone());
                        }
                        self.events.emit(Event::ToolCall {
                            shell: None,
                            call_id: id,
                            name: "shell".into(),
                            input: json!({ "command": item["command"], "cwd": item["cwd"] }),
                        });
                    }
                    Some("fileChange") => {
                        let changes = changes_of(item);
                        let paths: Vec<&str> =
                            changes.iter().map(|(path, _)| path.as_str()).collect();
                        self.events.emit(Event::ToolCall {
                            shell: None,
                            call_id: id.clone(),
                            name: "apply_patch".into(),
                            input: json!({ "paths": paths }),
                        });
                        if let Some(key) = ChangeKey::from_params(params, &id) {
                            self.state().file_changes.insert(key, changes);
                        }
                    }
                    _ => {}
                }
            }
            "item/completed" => {
                let item = &params["item"];
                let id = text_of(item, "id").unwrap_or_default();
                if let Some(key) = ChangeKey::from_params(params, &id) {
                    self.state().directories.remove(&key);
                }
                let failed = matches!(item["status"].as_str(), Some("failed" | "declined"));
                match item["type"].as_str() {
                    // 差分で渡していないメッセージは、全文を 1 回で渡す。
                    Some("agentMessage") => {
                        let streamed = self.state().streamed_items.contains(&id);
                        if let (false, Some(text)) = (streamed, text_of(item, "text")) {
                            self.events.emit(Event::TextDelta { text });
                        }
                    }
                    Some("commandExecution") => self.events.emit(Event::ToolResult {
                        call_id: id,
                        output: json!({ "exit_code": item["exitCode"], "output": item["aggregatedOutput"] }),
                        is_error: Some(failed),
                    }),
                    Some("fileChange") => self.events.emit(Event::ToolResult {
                        call_id: id,
                        output: json!({ "status": item["status"] }),
                        is_error: Some(failed),
                    }),
                    _ => {}
                }
            }
            "thread/tokenUsage/updated" => {
                let usage = &params["tokenUsage"];
                self.events.emit(Event::ContextUpdate {
                    context: context_of(usage),
                });
                let total = Totals::of(&usage["total"]);
                let mut state = self.state();
                let increment = match state.usage_seen {
                    Some(earlier) => total.since(&earlier),
                    // 再開したスレッドの累計は、前の会話の分を含む。最初は直近の分だけを数える。
                    None if self.resumed.load(Ordering::SeqCst) => Totals::of(&usage["last"]),
                    None => total,
                };
                state.usage_seen = Some(total);
                let model = state.model.clone();
                drop(state);
                self.events.emit(Event::UsageUpdate {
                    usage: increment.usage(model),
                });
            }
            "error" => {
                let will_retry = params["willRetry"].as_bool().unwrap_or(false);
                if is_limit_error(&params["error"], will_retry) {
                    self.signal_limit(text_of(&params["error"], "message"));
                }
            }
            "account/rateLimits/updated" => {
                // 変わった枠だけが届くので、前に分かっていた分に重ねる。
                if let Some(snapshot) =
                    self.quota
                        .absorb(&params["rateLimits"], "account/rateLimits/updated", false)
                {
                    self.events.emit(Event::QuotaUpdate { snapshot });
                }
                if let Some(kind) = text_of(&params["rateLimits"], "rateLimitReachedType") {
                    self.signal_limit(Some(kind));
                }
            }
            "turn/completed" => {
                let turn = &params["turn"];
                let stop_reason = match turn["status"].as_str() {
                    Some("completed") => TurnStopReason::EndTurn,
                    Some("interrupted") => TurnStopReason::Cancelled,
                    _ => {
                        if is_limit_error(&turn["error"], false) {
                            self.signal_limit(text_of(&turn["error"], "message"));
                        }
                        TurnStopReason::Error
                    }
                };
                {
                    let mut state = self.state();
                    state.finish_turn(stop_reason);
                    state.streamed_items.clear();
                    state.compactions.clear();
                    state.limit_signalled = false;
                }
                self.events.emit(Event::TurnCompleted { stop_reason });
            }
            _ => {}
        }
    }
}

fn user_items(input: &TurnInput) -> Vec<Value> {
    let mut text = input.text.clone();
    for (file, body) in input.files() {
        file.append_hint(&mut text);
        if let Some(body) = body {
            text.push('\n');
            text.push_str(&body);
        }
    }
    let mut items = vec![json!({"type":"text","text":text})];
    // 画像は、ファイルの場所で渡す。
    items.extend(
        input
            .attachments
            .iter()
            .filter(|file| file.is_image())
            .map(|attachment| json!({ "type": "localImage", "path": attachment.path })),
    );
    items
}

impl State {
    fn shell_origin(&self, params: &Value) -> ShellOrigin {
        let directory = if params["cwd"].is_null() {
            ChangeKey::from_params(params, params["itemId"].as_str().unwrap_or_default())
                .and_then(|key| self.directories.get(&key).cloned())
                .unwrap_or_default()
        } else {
            params["cwd"].clone()
        };
        match directory.as_str() {
            Some(path) if !path.trim().is_empty() => ShellOrigin::Directory(path.into()),
            _ => ShellOrigin::Unknown,
        }
    }

    fn finish_turn(&mut self, reason: TurnStopReason) {
        self.completed_turn_id = self
            .turn_id
            .take()
            .filter(|id| reason == TurnStopReason::EndTurn && !id.trim().is_empty());
    }

    fn begin_turn(&mut self) -> String {
        // turn/start 自体が失敗しても前回の境界を再利用しない。
        self.completed_turn_id = None;
        self.thread_id.clone()
    }
}

#[derive(Clone, Copy)]
enum Launch<'a> {
    New,
    Resume(&'a str),
    Fork { source: &'a str, through: &'a str },
}

impl Launch<'_> {
    fn request(self, params: &mut Value) -> &'static str {
        match self {
            Self::New => "thread/start",
            Self::Resume(id) => {
                params["threadId"] = json!(id);
                "thread/resume"
            }
            Self::Fork { source, through } => {
                params["threadId"] = json!(source);
                params["lastTurnId"] = json!(through);
                "thread/fork"
            }
        }
    }

    // 未対応のサーバーが lastTurnId を無視しても、取り消した発言を含む
    // 履歴を次の入力に使わない。元スレッドの履歴は一切変更しない。
    fn validate(self, thread: &Value) -> Result<(), ProviderError> {
        let Self::Fork { source, through } = self else {
            return Ok(());
        };
        let id = thread["id"].as_str().unwrap_or_default();
        let turns = thread["turns"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let exact_end = turns.split_last().is_some_and(|(last, earlier)| {
            last["id"] == through
                && last["status"] == "completed"
                && earlier.iter().all(|turn| turn["id"] != through)
        });
        if id.trim().is_empty() || id == source || thread["forkedFromId"] != source || !exact_end {
            return Err(ProviderError::Protocol(
                "Codex の分岐元と保持するターンの境界を確認できませんでした".into(),
            ));
        }
        Ok(())
    }
}

pub struct CodexAdapter {
    config: CodexConfig,
    sessions: SessionTable<Session>,
    next: AtomicU64,
    quota: Arc<QuotaBook>,
}

impl CodexAdapter {
    pub fn new(config: CodexConfig) -> Self {
        Self {
            config,
            sessions: SessionTable::default(),
            next: AtomicU64::new(0),
            quota: Arc::new(QuotaBook::default()),
        }
    }

    /// 起動して、最初の挨拶までを済ませる。出来事を読む係も動かす。
    fn connect(
        &self,
        cwd: &str,
        env: &[(String, String)],
        session: &dyn Fn(JsonRpcPeer) -> Arc<Session>,
    ) -> Result<Arc<Session>, ProviderError> {
        let program = resolve_program(
            &self.config,
            on_path("codex"),
            acz_os_platform::find_app_package_location,
        )?;
        let (process, reader) = StdioProcess::spawn(&LaunchSpec {
            program,
            args: vec!["app-server".into(), "--stdio".into()],
            cwd: cwd.to_string(),
            env: env.to_vec(),
        })?;
        let session = session(JsonRpcPeer::new(Arc::new(process), false));
        {
            let session = session.clone();
            std::thread::spawn(move || {
                read_lines(reader, |line| match session.peer.dispatch(line) {
                    Some(Incoming::Request { id, method, params }) => {
                        session.on_request(id, &method, params);
                    }
                    Some(Incoming::Notification { method, params }) => {
                        session.on_notification(&method, &params);
                    }
                    None => {}
                });
                session.peer.fail_pending("プロセスが終了しました");
                session.events.emit(Event::SessionClosed {
                    reason: (!session.peer.process().was_stopped())
                        .then(|| "プロセスが終了しました".to_string()),
                });
            });
        }
        let greeted = session
            .peer
            .call(
                "initialize",
                json!({
                    "clientInfo": { "name": "acz", "version": env!("CARGO_PKG_VERSION") },
                    "capabilities": { "experimentalApi": true },
                }),
                HANDSHAKE_TIMEOUT,
            )
            .and_then(|_| session.peer.notify("initialized", Value::Null));
        if let Err(error) = greeted {
            session.peer.process().stop();
            return Err(error);
        }
        Ok(session)
    }

    fn new_session(
        &self,
        peer: JsonRpcPeer,
        resumed: bool,
        effort: Option<String>,
        scratch: Option<PathBuf>,
    ) -> Arc<Session> {
        Arc::new(Session {
            scratch,
            peer,
            events: EventChannel::default(),
            state: Mutex::new(State::default()),
            next_request: AtomicU64::new(0),
            resumed: AtomicBool::new(resumed),
            effort,
            quota: self.quota.clone(),
        })
    }

    fn launch(
        &self,
        config: &SessionConfig,
        launch: Launch<'_>,
    ) -> Result<SessionHandle, ProviderError> {
        let effort = config.effort.clone().or_else(|| self.config.effort.clone());
        let session = self.connect(&config.cwd, &config.env, &|peer| {
            let scratch = config
                .env
                .iter()
                .find(|(key, _)| key == "ACZ_SCRATCH_DIR")
                .map(|(_, path)| PathBuf::from(path))
                .filter(|path| path.is_absolute() && path.parent().is_some());
            self.new_session(
                peer,
                !matches!(launch, Launch::New),
                effort.clone(),
                scratch,
            )
        })?;

        let model = config.model.clone().or_else(|| self.config.model.clone());
        let handshake = || -> Result<Value, ProviderError> {
            let mut params = json!({
                "cwd": config.cwd,
                "approvalPolicy": "on-request",
                "sandbox": "workspace-write",
                // 許可の審査を、Codex の自動審査ではなく、こちら（利用者の側）へ回す。
                "approvalsReviewer": "user",
            });
            if let Some(model) = &model {
                params["model"] = json!(model);
            }
            let method = launch.request(&mut params);
            let result = session.peer.call(method, params, HANDSHAKE_TIMEOUT)?;
            launch.validate(&result["thread"])?;
            Ok(result)
        };
        let started = match handshake() {
            Ok(started) => started,
            Err(error) => {
                session.peer.process().stop();
                return Err(error);
            }
        };
        let Some(thread_id) = text_of(&started["thread"], "id") else {
            session.peer.process().stop();
            return Err(ProviderError::Protocol(
                "スレッドの ID が返りませんでした".into(),
            ));
        };
        let model = text_of(&started, "model").or(model);
        {
            let mut state = session.state();
            state.thread_id = thread_id.clone();
            state.model = model.clone();
        }
        session.events.emit(Event::SessionStarted {
            native_session_id: thread_id,
            model,
            effort: session.effort.clone(),
        });
        // 利用枠を読んでおく。答えが来たら、出来事として渡す。
        let on_read = session.clone();
        let _ = session
            .peer
            .request(RATE_LIMITS_READ, Value::Null, move |reply| {
                if let Ok(value) = reply
                    && let Some(snapshot) =
                        on_read
                            .quota
                            .absorb(&value["rateLimits"], RATE_LIMITS_READ, true)
                {
                    on_read.events.emit(Event::QuotaUpdate { snapshot });
                }
            });

        let id = new_handle_id(&self.next);
        self.sessions.insert(&id, session);
        Ok(SessionHandle { id })
    }
}

impl ProviderAdapter for CodexAdapter {
    fn kind(&self) -> ProviderKind {
        ProviderKind::CodexNative
    }

    fn provider_id(&self) -> &str {
        "codex"
    }

    fn start_session(&self, config: &SessionConfig) -> Result<SessionHandle, ProviderError> {
        self.launch(config, Launch::New)
    }

    fn resume_session(
        &self,
        native_session_id: &str,
        config: &SessionConfig,
    ) -> Result<SessionHandle, ProviderError> {
        self.launch(config, Launch::Resume(native_session_id))
    }

    fn fork_session(
        &self,
        native_session_id: &str,
        last_turn_id: &str,
        config: &SessionConfig,
    ) -> Result<SessionHandle, ProviderError> {
        if native_session_id.trim().is_empty() || last_turn_id.trim().is_empty() {
            return Err(ProviderError::Protocol(
                "Codex の分岐元またはターンが未指定です".into(),
            ));
        }
        self.launch(
            config,
            Launch::Fork {
                source: native_session_id,
                through: last_turn_id,
            },
        )
    }

    fn last_completed_turn_id(&self, handle: &SessionHandle) -> Option<String> {
        self.sessions
            .get(handle)
            .ok()?
            .state()
            .completed_turn_id
            .clone()
    }

    fn steer(
        &self,
        handle: &SessionHandle,
        input: TurnInput,
        id: &str,
    ) -> Result<bool, ProviderError> {
        let session = self.sessions.get(handle)?;
        let (thread, turn) = {
            let state = session.state();
            (state.thread_id.clone(), state.turn_id.clone())
        };
        let Some(turn) = turn else { return Ok(false) };
        let params = json!({
            "threadId": thread, "expectedTurnId": turn,
            "input": user_items(&input), "clientUserMessageId": id
        });
        let (tx, rx) = std::sync::mpsc::channel();
        session.peer.request("turn/steer", params, move |reply| {
            let _ = tx.send(reply);
        })?;
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Ok(v)) if v["turnId"] == turn => Ok(true),
            // 切断時にも -32000 が返る。受信の有無が分からない入力を重複送信しない。
            Ok(Err(error)) if error.code != -32000 => Ok(false),
            _ => Err(ProviderError::Transport(
                "追加入力の受信を確認できません".into(),
            )),
        }
    }

    fn stage(
        &self,
        handle: &SessionHandle,
        input: TurnInput,
        seq: i64,
        id: &str,
        _first: bool,
    ) -> Result<bool, ProviderError> {
        let session = self.sessions.get(handle)?;
        let thread = session.state().thread_id.clone();
        let value = session.peer.call(
            "thread/queue/add",
            json!({"threadId":thread,"input":user_items(&input),"clientUserMessageId":id}),
            Duration::from_secs(5),
        )?;
        let item = &value["queuedSubmission"];
        if item["clientUserMessageId"] != id {
            return Ok(false);
        }
        let Some(key) = text_of(item, "id").filter(|s| !s.is_empty()) else {
            return Ok(false);
        };
        session.state().staged.insert(seq, (key, input));
        Ok(true)
    }

    fn send_staged(
        &self,
        handle: &SessionHandle,
        input: TurnInput,
        seq: i64,
    ) -> Result<(), ProviderError> {
        let session = self.sessions.get(handle)?;
        let staged = session.state().staged.remove(&seq);
        let Some((id, original)) = staged else {
            return self.send_turn(handle, input);
        };
        let thread = session.state().begin_turn();
        let params = json!({"threadId":thread,"queuedSubmissionId":id});
        // 保存指示が変わったら予約を使わず、最新の入力を渡す。
        if original != input {
            session
                .peer
                .request("thread/queue/delete", params, |_| {})?;
            return self.send_turn(handle, input);
        }
        let started = session.clone();
        session.peer.request(
            "thread/queue/start",
            params.clone(),
            move |reply| match reply {
                Ok(value) => started.state().turn_id = text_of(&value["turn"], "id"),
                Err(error) if error.code == -32000 => {
                    started.events.emit(Event::TurnCompleted {
                        stop_reason: TurnStopReason::Error,
                    });
                }
                Err(_) => {
                    let _ = started.peer.request("thread/queue/delete", params, |_| {});
                    if Session::start_input(&started, input).is_err() {
                        started.events.emit(Event::TurnCompleted {
                            stop_reason: TurnStopReason::Error,
                        });
                    }
                }
            },
        )
    }

    fn send_turn(&self, handle: &SessionHandle, input: TurnInput) -> Result<(), ProviderError> {
        let session = self.sessions.get(handle)?;
        Session::start_input(&session, input)
    }

    fn respond_approval(
        &self,
        handle: &SessionHandle,
        request_id: &str,
        response: ApprovalResponse,
    ) -> Result<(), ProviderError> {
        let session = self.sessions.get(handle)?;
        let pending = session
            .state()
            .pending
            .remove(request_id)
            .ok_or_else(|| ProviderError::Protocol("回答を待っていない要求です".into()))?;
        let decision = match (&response, pending.legacy) {
            (ApprovalResponse::Allow, false) => json!("accept"),
            (ApprovalResponse::Deny { .. }, false) => json!("decline"),
            (ApprovalResponse::Allow, true) => json!("approved"),
            (ApprovalResponse::Deny { reason }, true) => json!({
                "denied": { "rejection": reason.clone().unwrap_or_else(|| "拒否されました".into()) }
            }),
        };
        session
            .peer
            .respond(&pending.rpc_id, json!({ "decision": decision }))
    }

    fn cancel(&self, handle: &SessionHandle) -> Result<(), ProviderError> {
        let session = self.sessions.get(handle)?;
        let (thread_id, turn_id) = {
            let state = session.state();
            (state.thread_id.clone(), state.turn_id.clone())
        };
        match turn_id {
            Some(turn_id) => session.peer.request(
                "turn/interrupt",
                json!({ "threadId": thread_id, "turnId": turn_id }),
                |_| {},
            ),
            // 処理中のターンが無ければ、やめるものも無い。
            None => Ok(()),
        }
    }

    fn shutdown(&self, handle: &SessionHandle) -> Result<(), ProviderError> {
        if let Some(session) = self.sessions.remove(handle) {
            let (thread, entries) = {
                let mut state = session.state();
                (state.thread_id.clone(), std::mem::take(&mut state.staged))
            };
            for (id, _) in entries.into_values() {
                let _ = session.peer.request(
                    "thread/queue/delete",
                    json!({"threadId":thread,"queuedSubmissionId":id}),
                    |_| {},
                );
            }
            session.peer.process().stop();
        }
        Ok(())
    }

    fn stream_events(&self, handle: &SessionHandle) -> Result<EventStream, ProviderError> {
        self.sessions.get(handle)?.events.take()
    }

    fn supports_quota_read(&self) -> bool {
        true
    }

    /// 利用枠を読む。動いているセッションがあればそれに尋ね、無ければ、尋ねるためだけに
    /// 短い間だけ起動する。モデルは呼ばない。
    fn read_quota(&self) -> Result<Option<ProviderQuotaSnapshot>, ProviderError> {
        let (session, temporary) = match self.sessions.any() {
            Some(session) => (session, false),
            None => {
                let cwd = std::env::temp_dir().to_string_lossy().into_owned();
                let session =
                    self.connect(&cwd, &[], &|peer| self.new_session(peer, false, None, None))?;
                (session, true)
            }
        };
        let reply = session
            .peer
            .call(RATE_LIMITS_READ, Value::Null, HANDSHAKE_TIMEOUT);
        if temporary {
            session.peer.process().stop();
        }
        Ok(self
            .quota
            .absorb(&reply?["rateLimits"], RATE_LIMITS_READ, true))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fork_keeps_execution_settings_and_requires_the_exact_history_boundary() {
        let launch = Launch::Fork {
            source: "parent",
            through: "keep",
        };
        let mut params = json!({"sandbox":"workspace-write","approvalPolicy":"on-request","approvalsReviewer":"user","model":"chosen"});
        assert_eq!(launch.request(&mut params), "thread/fork");
        assert_eq!(
            params,
            json!({"threadId":"parent","lastTurnId":"keep","sandbox":"workspace-write","approvalPolicy":"on-request","approvalsReviewer":"user","model":"chosen"})
        );
        let good = json!({"id":"new","forkedFromId":"parent","turns":[{"id":"first","status":"completed"},{"id":"keep","status":"completed"}]});
        launch.validate(&good).unwrap();
        for (path, value) in [
            ("/id", json!("parent")),
            ("/id", json!("")),
            ("/forkedFromId", json!("other")),
            ("/forkedFromId", Value::Null),
            ("/turns", json!([])),
            ("/turns/1/id", json!("later")),
            ("/turns/0/id", json!("keep")),
            ("/turns/1/status", json!("inProgress")),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(path).unwrap() = value;
            assert!(launch.validate(&bad).is_err(), "{path}");
        }
        let mut full = good;
        full["turns"]
            .as_array_mut()
            .unwrap()
            .push(json!({"id":"discarded","status":"completed"}));
        assert!(launch.validate(&full).is_err());
    }

    #[test]
    fn shell_origin_uses_only_the_matching_item() {
        let mut state = State::default();
        let mut params = json!({"threadId":"t","turnId":"a","itemId":"i"});
        state
            .directories
            .insert(ChangeKey::from_params(&params, "i").unwrap(), json!("src"));
        assert_eq!(
            state.shell_origin(&params),
            ShellOrigin::Directory("src".into())
        );
        for field in ["threadId", "turnId", "itemId"] {
            let mut different = params.clone();
            different[field] = json!("other");
            assert_eq!(state.shell_origin(&different), ShellOrigin::Unknown);
        }
        params["cwd"] = json!("lib");
        assert_eq!(
            state.shell_origin(&params),
            ShellOrigin::Directory("lib".into())
        );
        params["cwd"] = json!([]);
        assert_eq!(state.shell_origin(&params), ShellOrigin::Unknown);
    }

    #[test]
    fn only_the_last_successful_turn_can_supply_a_boundary() {
        let mut state = State {
            turn_id: Some("kept".into()),
            ..State::default()
        };
        state.finish_turn(TurnStopReason::EndTurn);
        assert_eq!(state.completed_turn_id.as_deref(), Some("kept"));
        state.begin_turn();
        assert_eq!(state.completed_turn_id, None);
        for reason in [TurnStopReason::Error, TurnStopReason::Cancelled] {
            state.turn_id = Some("failed".into());
            state.finish_turn(reason);
            assert_eq!(state.completed_turn_id, None);
        }
    }

    #[test]
    fn the_program_is_resolved_in_a_fixed_order() {
        let explicit = CodexConfig {
            program: Some("custom-codex".into()),
            ..CodexConfig::default()
        };
        let never = |_: &str| -> Option<PathBuf> { panic!("設定があれば探さない") };
        assert_eq!(
            resolve_program(&explicit, true, never).unwrap(),
            "custom-codex"
        );

        let unset = CodexConfig::default();
        assert_eq!(resolve_program(&unset, true, |_| None).unwrap(), "codex");

        // PATH に無ければ、アプリのパッケージの中を探す。
        let dir = tempfile::tempdir().unwrap();
        let executable = dir.path().join("app").join("resources");
        std::fs::create_dir_all(&executable).unwrap();
        std::fs::write(executable.join("codex.exe"), "").unwrap();
        let found = resolve_program(&unset, false, |name| {
            assert_eq!(name, "OpenAI.Codex");
            Some(dir.path().to_path_buf())
        })
        .unwrap();
        assert!(found.ends_with("codex.exe"), "{found}");

        let empty = tempfile::tempdir().unwrap();
        assert!(resolve_program(&unset, false, |_| Some(empty.path().to_path_buf())).is_err());
        assert!(resolve_program(&unset, false, |_| None).is_err());
    }

    #[test]
    fn file_changes_become_one_intent_per_path() {
        let item = json!({ "type": "fileChange", "id": "i1", "changes": [
            { "path": "src/a.rs", "kind": { "type": "update" }, "diff": "" },
            { "path": "old.txt", "kind": { "type": "delete" }, "diff": "" },
        ]});
        let changes = changes_of(&item);
        assert_eq!(
            intent_of_changes(&changes),
            ToolIntent::Batch {
                intents: vec![
                    ToolIntent::FileWrite {
                        path: "src/a.rs".into()
                    },
                    ToolIntent::FileDelete {
                        path: "old.txt".into()
                    },
                ]
            }
        );
        assert_eq!(
            intent_of_changes(&changes[..1]),
            ToolIntent::FileWrite {
                path: "src/a.rs".into()
            }
        );
        // パスが分からない変更は、規則にかけずに人へ回す。
        assert_eq!(intent_of_changes(&[]), ToolIntent::Other);
    }

    #[test]
    fn context_reads_only_the_latest_report() {
        let mut value = json!({"total":{"totalTokens":5000},"modelContextWindow":1000});
        assert_eq!(context_of(&value), None);
        value["last"] = json!({"totalTokens":55});
        assert_eq!(context_of(&value), ContextUsage::new(55, 1000));
        for invalid in [Value::Null, json!(0), json!(-1)] {
            value["modelContextWindow"] = invalid;
            assert_eq!(context_of(&value), None);
        }
    }

    #[test]
    fn usage_is_counted_as_increments_and_cached_input_is_separated() {
        let first =
            Totals::of(&json!({ "inputTokens": 100, "cachedInputTokens": 40, "outputTokens": 10 }));
        let usage = first.usage(Some("m".into()));
        assert_eq!(
            usage.input_tokens,
            Some(60),
            "キャッシュから読んだ分は入力から除く"
        );
        assert_eq!(usage.cache_read_tokens, Some(40));
        assert_eq!(usage.cache_write_tokens, None, "報告されない欄は None");
        assert_eq!(usage.cost_usd, None);

        let second =
            Totals::of(&json!({ "inputTokens": 250, "cachedInputTokens": 90, "outputTokens": 25 }));
        let increment = second.since(&first).usage(None);
        assert_eq!(increment.input_tokens, Some(100));
        assert_eq!(increment.cache_read_tokens, Some(50));
        assert_eq!(increment.output_tokens, Some(15));

        assert!(Totals::of(&json!({})).usage(None).is_unreported());
    }

    #[test]
    fn only_real_limits_are_signalled() {
        assert!(is_limit_error(
            &json!({ "codexErrorInfo": "usageLimitExceeded" }),
            true
        ));
        assert!(is_limit_error(
            &json!({ "codexErrorInfo": "rateLimitExceeded" }),
            false
        ));
        // 自動で再試行される一時的な制限は、上限到達として扱わない。
        assert!(!is_limit_error(
            &json!({ "codexErrorInfo": "rateLimitExceeded" }),
            true
        ));
        assert!(!is_limit_error(
            &json!({ "codexErrorInfo": "serverOverloaded" }),
            false
        ));
        assert!(!is_limit_error(
            &json!({ "codexErrorInfo": { "httpConnectionFailed": {} } }),
            false
        ));
        assert!(!is_limit_error(&Value::Null, false));
    }

    #[test]
    fn rate_limit_snapshots_become_quota_windows() {
        let full = json!({
            "primary": { "usedPercent": 42, "windowDurationMins": 300, "resetsAt": 1_800_000_000 },
            "secondary": { "usedPercent": 100, "windowDurationMins": 10080, "resetsAt": null },
        });
        let windows = quota_windows_of(&full);
        assert_eq!(windows[0].label, "5h");
        assert_eq!(windows[0].used_percent, Some(42.0));
        assert_eq!(windows[0].resets_at_ms, Some(1_800_000_000_000));
        assert_eq!(windows[0].status, QuotaStatus::Ok);
        assert_eq!(windows[1].label, "weekly");
        assert_eq!(windows[1].resets_at_ms, None);
        assert_eq!(windows[1].status, QuotaStatus::Exhausted);

        // 長さの分からない枠は、位置の名前で呼ぶ。無い枠は作らない。
        let sparse = json!({ "primary": { "usedPercent": 5 }, "secondary": null });
        let windows = quota_windows_of(&sparse);
        assert_eq!(windows.len(), 1);
        assert_eq!(windows[0].label, "primary");
        assert_eq!(windows[0].window_mins, None);
        assert!(quota_windows_of(&Value::Null).is_empty());

        // 変わった枠だけの知らせは、前に分かっていた分に重ねる。
        let book = QuotaBook::default();
        assert!(book.absorb(&Value::Null, "read", true).is_none());
        book.absorb(&full, "read", true).unwrap();
        let update = json!({ "primary": { "usedPercent": 55, "windowDurationMins": 300 } });
        let merged = book.absorb(&update, "updated", false).unwrap();
        assert_eq!(merged.source, "updated");
        assert_eq!(merged.windows[0].used_percent, Some(55.0));
        assert_eq!(merged.windows[1].used_percent, Some(100.0));
    }
}
