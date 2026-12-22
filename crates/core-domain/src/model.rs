use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    AgentRunStatus, ApprovalKind, ApprovalState, ProviderKind, ThreadRole, ThreadStatus,
    TimestampMs, UsageStatus,
};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub project_id: String,
    pub name: String,
    pub root_path: String,
    pub config_json: Value,
    pub created_at: TimestampMs,
    pub updated_at: TimestampMs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewProject {
    pub name: String,
    pub root_path: String,
    pub config_json: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub thread_id: String,
    pub project_id: String,
    pub parent_thread_id: Option<String>,
    pub role: ThreadRole,
    pub title: String,
    pub cwd: String,
    pub status: ThreadStatus,
    pub created_at: TimestampMs,
    pub updated_at: TimestampMs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewThread {
    pub project_id: String,
    pub parent_thread_id: Option<String>,
    pub role: ThreadRole,
    pub title: String,
    pub cwd: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRun {
    pub run_id: String,
    pub thread_id: String,
    pub provider_kind: ProviderKind,
    pub provider_id: String,
    pub model: String,
    pub native_session_id: Option<String>,
    pub handoff_from_run_id: Option<String>,
    pub status: AgentRunStatus,
    pub started_at: TimestampMs,
    pub ended_at: Option<TimestampMs>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewAgentRun {
    pub thread_id: String,
    pub provider_kind: ProviderKind,
    pub provider_id: String,
    pub model: String,
    pub native_session_id: Option<String>,
    pub handoff_from_run_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ThreadEvent {
    pub seq: i64,
    pub thread_id: String,
    pub run_id: Option<String>,
    pub kind: String,
    pub payload_json: Value,
    pub created_at: TimestampMs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewThreadEvent {
    pub thread_id: String,
    pub run_id: Option<String>,
    pub kind: String,
    pub payload_json: Value,
}

/// 使用量 1 件。取れなかった欄は `None` のまま保存し、0 にしない。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UsageRecord {
    pub id: i64,
    pub run_id: String,
    pub model: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
    pub status: UsageStatus,
    pub recorded_at: TimestampMs,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewUsageRecord {
    pub run_id: String,
    pub model: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub cache_read_tokens: Option<i64>,
    pub cache_write_tokens: Option<i64>,
    pub cost_usd: Option<f64>,
    pub status: UsageStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalItem {
    pub item_id: String,
    pub thread_id: String,
    pub run_id: Option<String>,
    pub kind: ApprovalKind,
    /// 内容が変わるたびに 1 増える。回答はこの値を添えて出す。
    pub version: i64,
    pub state: ApprovalState,
    pub payload_json: Value,
    pub resolution_json: Option<Value>,
    pub resolved_by: Option<String>,
    pub created_at: TimestampMs,
    pub resolved_at: Option<TimestampMs>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NewApprovalItem {
    pub thread_id: String,
    pub run_id: Option<String>,
    pub kind: ApprovalKind,
    pub payload_json: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Notification {
    pub notification_id: String,
    pub thread_id: String,
    pub thread_title: String,
    pub level: String,
    pub title: String,
    pub body: String,
    pub created_at: i64,
    pub read_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateFields {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub role: ThreadRole,
    pub profile: Option<String>,
    pub default_title: String,
    pub instruction: String,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateMember {
    pub slot: String,
    pub template_id: String,
    pub title: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetFields {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub members: Vec<TemplateMember>,
}
#[derive(Debug, Clone, Serialize)]
pub struct ThreadTemplate {
    pub template_id: String,
    #[serde(flatten)]
    pub fields: TemplateFields,
    pub created_at: TimestampMs,
}
#[derive(Debug, Clone, Serialize)]
pub struct TemplateSet {
    pub set_id: String,
    #[serde(flatten)]
    pub fields: SetFields,
    pub created_at: TimestampMs,
}
