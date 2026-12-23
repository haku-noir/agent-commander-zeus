//! AI プロバイダをつなぐ共通の口。
//!
//! プロバイダごとの違い（ACP、各 CLI の独自プロトコル）はアダプタの中に閉じ込め、
//! スレッド側は `NormalizedStreamEvent` だけを見る。どのアダプタも、プロバイダの公式の
//! 実行ファイルを子プロセスとして起動し、標準入出力で直接やり取りする。

pub mod jsonrpc;
pub mod link;
pub mod oneshot;
pub mod quota;
pub mod stdio;

use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

use acz_core_domain::ProviderKind;
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use quota::{ProviderQuotaSnapshot, QuotaStatus, QuotaWindow};

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("プロバイダに接続していません: {0}")]
    NotConnected(String),
    #[error("プロバイダの起動に失敗しました: {0}")]
    Spawn(String),
    #[error("プロバイダとの通信に失敗しました: {0}")]
    Transport(String),
    #[error("プロバイダの応答を解釈できません: {0}")]
    Protocol(String),
    #[error("このプロバイダでは使えない操作です: {0}")]
    Unsupported(&'static str),
}

/// 1 回分の使用量。プロバイダが返さなかった欄は `None` のままにし、0 にしない。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Usage {
    pub model: Option<String>,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
}

impl Usage {
    /// どの欄にも値が無いか。
    pub fn is_unreported(&self) -> bool {
        self.input_tokens.is_none()
            && self.output_tokens.is_none()
            && self.cache_read_tokens.is_none()
            && self.cache_write_tokens.is_none()
            && self.cost_usd.is_none()
    }
}

/// 利用上限に達したという知らせ。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitSignal {
    /// 上限が解ける時刻（UNIX エポックからのミリ秒）。分からなければ `None`。
    pub resets_at_ms: Option<i64>,
    pub message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TurnStopReason {
    EndTurn,
    Cancelled,
    MaxTokens,
    Refused,
    Error,
}

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellOrigin {
    #[default]
    Session,
    Directory(String),
    Unknown,
    Tracked {
        call_id: Option<String>,
    },
}

/// 永続シェルの移動を追跡するための入力。出力や表示名からは推定しない。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShellCall {
    pub command: Option<String>,
    pub uncertain: bool,
}

/// 許可を求められている操作の中身。ツールの規則にかけるために、アダプタが読み取る。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ToolIntent {
    Shell {
        command: String,
        #[serde(default)]
        cwd: ShellOrigin,
    },
    FileRead {
        path: String,
    },
    FileSearch {
        path: String,
    },
    FileWrite {
        path: String,
    },
    FileDelete {
        path: String,
    },
    /// 複数の操作をまとめた要求。どれか 1 つでも確認が要れば、全体を確認に回す。
    Batch {
        intents: Vec<ToolIntent>,
    },
    /// 中身を読み取れなかった。規則では判定できないので、必ず人に確認する。
    Other,
}

/// 直近の一回のコンテキスト。累計の使用量とは別に扱う。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContextUsage {
    pub used: i64,
    pub limit: i64,
}

impl ContextUsage {
    pub fn new(used: i64, limit: i64) -> Option<Self> {
        (used >= 0 && limit > 0).then_some(Self { used, limit })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CompactionPhase {
    Started,
    Completed,
    Failed,
}

/// プロバイダからの出来事を、プロバイダによらない形にそろえたもの。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NormalizedStreamEvent {
    /// プロバイダ側のセッションが決まった。この ID で後から再開できる。
    SessionStarted {
        native_session_id: String,
        model: Option<String>,
        /// いまの努力度。プロバイダが知らせてこなければ `None`。
        #[serde(default)]
        effort: Option<String>,
    },
    /// 落とすほどではない不具合の知らせ（指定を適用できなかった、など）。
    Warning {
        message: String,
    },
    /// 契約の利用枠の、いまの様子。
    QuotaUpdate {
        snapshot: ProviderQuotaSnapshot,
    },
    TextDelta {
        text: String,
    },
    StreamGap,
    ToolCall {
        #[serde(default)]
        shell: Option<ShellCall>,
        call_id: String,
        name: String,
        input: Value,
    },
    ToolResult {
        call_id: String,
        output: Value,
        /// 省略されたとき、シェルの移動成功は仮定しない。
        is_error: Option<bool>,
    },
    ApprovalRequest {
        request_id: String,
        tool_name: String,
        input: Value,
        intent: ToolIntent,
    },
    ContextUpdate {
        context: Option<ContextUsage>,
    },
    UsageUpdate {
        usage: Usage,
    },
    Compaction {
        phase: CompactionPhase,
    },
    RateLimitReached {
        signal: RateLimitSignal,
    },
    TurnCompleted {
        stop_reason: TurnStopReason,
    },
    SessionClosed {
        reason: Option<String>,
    },
}

/// セッションを始めるときの指定。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionConfig {
    pub cwd: String,
    pub model: Option<String>,
    /// 努力度。対応していないプロバイダは無視する。
    #[serde(default)]
    pub effort: Option<String>,
    /// 子プロセスに渡す追加の環境変数（アプリの制御 CLI 用の接続先など）。
    pub env: Vec<(String, String)>,
}

/// アダプタの中のセッションを指す値。プロバイダ側のセッション ID とは別物。
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct SessionHandle {
    pub id: String,
}

/// ターンに添えるファイル。中身はアプリのデータ領域のファイルにあり、アダプタが送る直前に読む。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnAttachment {
    pub id: String,
    /// 保存時に検証した MIME。
    pub mime: String,
    pub filename: String,
    /// 保存したファイルの絶対パス。
    pub path: String,
}

impl TurnAttachment {
    pub fn is_image(&self) -> bool {
        self.mime.starts_with("image/")
    }
    pub fn is_audio(&self) -> bool {
        self.mime.starts_with("audio/")
    }
    pub fn is_pdf(&self) -> bool {
        self.mime == "application/pdf"
    }
    pub fn is_text_like(&self) -> bool {
        self.mime.starts_with("text/")
            || matches!(
                self.mime.as_str(),
                "application/json" | "application/toml" | "application/yaml" | "application/xml"
            )
    }
    pub fn fits(&self, max_bytes: u64) -> bool {
        std::fs::metadata(&self.path).is_ok_and(|m| m.len() <= max_bytes)
    }
    pub fn read_utf8_if_small(&self, max_bytes: usize) -> Option<String> {
        use std::io::Read;
        if !self.is_text_like() || !self.fits(max_bytes as u64) {
            return None;
        }
        let mut text = String::new();
        std::fs::File::open(&self.path)
            .ok()?
            .take((max_bytes as u64).saturating_add(1))
            .read_to_string(&mut text)
            .ok()?;
        (text.len() <= max_bytes && !text.contains('\0')).then_some(text)
    }
    pub fn append_hint(&self, text: &mut String) {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(&format!(
            "[添付ファイル: {} ({}) パス: {}]",
            self.filename, self.mime, self.path
        ));
    }

    /// ファイルを読んで、base64 にする。
    pub fn read_base64(&self) -> Result<String, ProviderError> {
        std::fs::read(&self.path)
            .map(|bytes| encode_base64(&bytes))
            .map_err(|e| ProviderError::Transport(format!("添付を読めません: {e}")))
    }
}

/// 標準の base64（詰め物あり）。
pub fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        let at = |shift: u32| TABLE[((n >> shift) & 63) as usize] as char;
        out.push(at(18));
        out.push(at(12));
        out.push(if chunk.len() > 1 { at(6) } else { '=' });
        out.push(if chunk.len() > 2 { at(0) } else { '=' });
    }
    out
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnInput {
    pub text: String,
    /// 添えるファイル。
    #[serde(default)]
    pub attachments: Vec<TurnAttachment>,
}

impl TurnInput {
    /// 添付順に、1 件 64 KiB、合計 128 KiB に収まるテキストだけを読み込む。
    pub fn files(&self) -> impl Iterator<Item = (&TurnAttachment, Option<String>)> {
        let mut remaining = 128 * 1024;
        self.attachments.iter().map(move |file| {
            let text = file.read_utf8_if_small(remaining.min(64 * 1024));
            remaining -= text.as_ref().map_or(0, String::len);
            (file, text)
        })
    }

    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            attachments: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalResponse {
    Allow,
    Deny { reason: Option<String> },
}

/// 出来事を受け取る口。セッションが閉じると送り手側が切れる。
pub type EventStream = Receiver<NormalizedStreamEvent>;

/// AI プロバイダ 1 種類ぶんのアダプタ。
pub trait ProviderAdapter: Send + Sync {
    fn kind(&self) -> ProviderKind;

    /// 設定の中でこのプロバイダを指す名前。
    fn provider_id(&self) -> &str;

    /// 画面に出す話者の名前（`claude`、`codex`、`agy` など）。
    fn speaker(&self) -> &str {
        self.provider_id()
    }

    fn start_session(&self, config: &SessionConfig) -> Result<SessionHandle, ProviderError>;

    /// 保存しておいたプロバイダ側のセッション ID で、前の会話を続ける。
    fn resume_session(
        &self,
        native_session_id: &str,
        config: &SessionConfig,
    ) -> Result<SessionHandle, ProviderError>;

    /// 元を変えず、指定した完了ターンまでを含む独立した会話を作る。
    fn fork_session(
        &self,
        _native_session_id: &str,
        _last_turn_id: &str,
        _config: &SessionConfig,
    ) -> Result<SessionHandle, ProviderError> {
        Err(ProviderError::Unsupported("履歴の分岐"))
    }

    /// 直近の正常終了したターンを一意に指定できる場合だけ返す。
    fn last_completed_turn_id(&self, _handle: &SessionHandle) -> Option<String> {
        None
    }

    fn send_turn(&self, session: &SessionHandle, input: TurnInput) -> Result<(), ProviderError>;

    /// 実行中のターンへ追加入力する。未対応や明示的な拒否は false。
    fn steer(
        &self,
        _session: &SessionHandle,
        _input: TurnInput,
        _id: &str,
    ) -> Result<bool, ProviderError> {
        Ok(false)
    }

    /// プロバイダにも予約を作る。実行の順序と停止は ACZ が管理する。
    fn stage(
        &self,
        _session: &SessionHandle,
        _input: TurnInput,
        _seq: i64,
        _id: &str,
        _first: bool,
    ) -> Result<bool, ProviderError> {
        Ok(false)
    }

    /// 自動で始まる予約の出力が、既に届いている可能性がある。
    fn starts_automatically(&self, _session: &SessionHandle, _seq: i64) -> bool {
        false
    }

    fn send_staged(
        &self,
        session: &SessionHandle,
        input: TurnInput,
        _seq: i64,
    ) -> Result<(), ProviderError> {
        self.send_turn(session, input)
    }

    fn respond_approval(
        &self,
        session: &SessionHandle,
        request_id: &str,
        response: ApprovalResponse,
    ) -> Result<(), ProviderError>;

    /// 処理中のターンをやめるよう、プロバイダに伝える。
    fn cancel(&self, session: &SessionHandle) -> Result<(), ProviderError>;

    /// セッションを閉じ、子プロセスとその子孫を止める。
    fn shutdown(&self, session: &SessionHandle) -> Result<(), ProviderError>;

    /// セッションの出来事の受け取り口を得る。1 つのセッションにつき 1 回だけ呼べる。
    fn stream_events(&self, session: &SessionHandle) -> Result<EventStream, ProviderError>;

    /// セッションからの知らせを待たず、利用枠を読みに行けるか。
    fn supports_quota_read(&self) -> bool {
        false
    }

    /// 契約の利用枠を、モデルを呼ばずに読む。読む手段の無いプロバイダは `None`。
    /// そのプロバイダの枠は、セッションの出来事（`QuotaUpdate`）で届く分だけが分かる。
    fn read_quota(&self) -> Result<Option<ProviderQuotaSnapshot>, ProviderError> {
        Ok(None)
    }
}

/// 出来事の送り口と、まだ渡していない受け取り口。アダプタがセッションごとに 1 つ持つ。
pub struct EventChannel {
    sender: Mutex<Sender<NormalizedStreamEvent>>,
    receiver: Mutex<Option<EventStream>>,
}

impl Default for EventChannel {
    fn default() -> Self {
        let (sender, receiver) = std::sync::mpsc::channel();
        Self {
            sender: Mutex::new(sender),
            receiver: Mutex::new(Some(receiver)),
        }
    }
}

impl EventChannel {
    pub fn emit(&self, event: NormalizedStreamEvent) {
        // 受け取る側が居なくなっていても、失敗にはしない。
        let _ = self
            .sender
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .send(event);
    }

    /// 受け取り口を渡す。2 回目からは失敗。
    pub fn take(&self) -> Result<EventStream, ProviderError> {
        self.receiver
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
            .ok_or(ProviderError::Unsupported(
                "出来事の受け取り口は 1 回しか渡せません",
            ))
    }
}

/// アダプタの中のセッションの表。
pub struct SessionTable<S> {
    sessions: Mutex<std::collections::HashMap<String, Arc<S>>>,
}

impl<S> Default for SessionTable<S> {
    fn default() -> Self {
        Self {
            sessions: Mutex::new(std::collections::HashMap::new()),
        }
    }
}

impl<S> SessionTable<S> {
    pub fn insert(&self, id: &str, session: Arc<S>) {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id.to_string(), session);
    }

    pub fn get(&self, handle: &SessionHandle) -> Result<Arc<S>, ProviderError> {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&handle.id)
            .cloned()
            .ok_or_else(|| ProviderError::NotConnected("閉じたセッションです".into()))
    }

    /// 動いているセッションのどれか 1 つ。
    pub fn any(&self) -> Option<Arc<S>> {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .next()
            .cloned()
    }

    pub fn remove(&self, handle: &SessionHandle) -> Option<Arc<S>> {
        self.sessions
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&handle.id)
    }
}

/// アダプタの中で使う、新しいセッションの名前。
pub fn new_handle_id(next: &std::sync::atomic::AtomicU64) -> String {
    format!(
        "s{}",
        next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usage_without_values_is_unreported_not_zero() {
        let usage = Usage::default();
        assert!(usage.is_unreported());
        let json = serde_json::to_value(&usage).unwrap();
        assert!(json["input_tokens"].is_null());

        let zero = Usage {
            input_tokens: Some(0),
            ..Usage::default()
        };
        assert!(!zero.is_unreported());
    }

    #[test]
    fn events_serialize_with_a_type_tag() {
        let event = NormalizedStreamEvent::RateLimitReached {
            signal: RateLimitSignal::default(),
        };
        let json = serde_json::to_value(&event).unwrap();
        assert_eq!(json["type"], "rate_limit_reached");

        let event = NormalizedStreamEvent::TurnCompleted {
            stop_reason: TurnStopReason::EndTurn,
        };
        let back: NormalizedStreamEvent =
            serde_json::from_value(serde_json::to_value(&event).unwrap()).unwrap();
        assert_eq!(back, event);
    }

    #[test]
    fn effort_is_optional_in_a_session_config() {
        let config: SessionConfig =
            serde_json::from_str(r#"{"cwd":".","model":null,"env":[]}"#).unwrap();
        assert_eq!(config.effort, None);
        let config: SessionConfig =
            serde_json::from_str(r#"{"cwd":".","model":"m","effort":"high","env":[]}"#).unwrap();
        assert_eq!(config.effort.as_deref(), Some("high"));
    }

    #[test]
    fn base64_matches_the_standard_encoding() {
        assert_eq!(encode_base64(b""), "");
        assert_eq!(encode_base64(b"f"), "Zg==");
        assert_eq!(encode_base64(b"fo"), "Zm8=");
        assert_eq!(encode_base64(b"foo"), "Zm9v");
        assert_eq!(encode_base64(b"foobar"), "Zm9vYmFy");
        assert_eq!(encode_base64(&[0xff, 0xfe, 0xfd]), "//79");
    }

    #[test]
    fn the_event_stream_is_handed_out_once() {
        let channel = EventChannel::default();
        channel.emit(NormalizedStreamEvent::TextDelta { text: "a".into() });
        let stream = channel.take().unwrap();
        assert!(channel.take().is_err());
        assert_eq!(
            stream.recv().unwrap(),
            NormalizedStreamEvent::TextDelta { text: "a".into() }
        );
    }
}
