//! エージェント向けの制御 API。ローカル口だけに出す。
//!
//! 呼び出しごとに、トークンから呼び出し元のスレッドと役割を引き、役割がそのコマンドを
//! 使えるかを確かめてから処理する。ほかのスレッドを指す操作は、自分が起動した子スレッド
//! だけを対象にできる。直接のやり取りは統括同士か兄弟ワーカー同士に限る。

use std::time::Duration;

use acz_cli::{
    AgentCommand, AskRequest, HEADER_THREAD_ID, MessageRequest, ReadRequest, SendRequest,
    SpawnRequest, ThreadTarget, WaitRequest, authorize,
};
use acz_core_domain::{ApprovalKind, NewApprovalItem, NewThread, Thread, ThreadRole, event_kind};
use acz_workspace_git::{GitCli, WorkspaceVcs};
use axum::extract::{Path, State};
use axum::http::header::AUTHORIZATION;
use axum::http::{HeaderMap, Method, StatusCode};
use axum::routing::post;
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::config::resolve_launch;
use crate::error::ApiError;
use crate::gateway::Delivery;
use crate::state::{AppState, ServerEvent};
use crate::threads::{self, Speaker};
use crate::tokens::TokenGrant;

/// 1 回の `read` で返すイベントの上限。
const READ_LIMIT: i64 = 500;
/// `wait` で待つ時間の既定と上限（秒）。
const WAIT_DEFAULT_SECONDS: u64 = 60;
const WAIT_MAX_SECONDS: u64 = 600;
/// 起動した子スレッドの題に使う、最初の指示の長さ（文字）。
const TITLE_CHARS: usize = 40;
/// `status` で返す編集中のファイルの数の上限。
const MAX_EDITED_FILES: usize = 200;

pub fn router() -> Router<AppState> {
    Router::new().route("/agent/v1/{command}", post(dispatch).get(dispatch_read))
}

/// 2 つのスレッドの間柄。直接やり取りできない間柄なら `None`。
fn peer_relation(me: &Thread, other: &Thread) -> Option<&'static str> {
    use ThreadRole::{Coordinator, Worker};
    if me.thread_id == other.thread_id {
        return None;
    }
    let sibling = (me.parent_thread_id.is_some() && me.parent_thread_id == other.parent_thread_id)
        .then_some("sibling");
    match (me.role, other.role) {
        (Worker, Worker) => sibling,
        (Coordinator, Coordinator) if me.project_id == other.project_id => Some("workspace"),
        (Coordinator, Coordinator) => sibling,
        _ => None,
    }
}

fn authenticate(state: &AppState, headers: &HeaderMap) -> Result<TokenGrant, ApiError> {
    let token = headers
        .get(AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .ok_or_else(|| ApiError::unauthorized("トークンがありません"))?;
    let grant = state
        .tokens
        .resolve(token, state.tokens.now())
        .ok_or_else(|| ApiError::unauthorized("トークンが無効か、期限が切れています"))?;
    let claimed = headers.get(HEADER_THREAD_ID).and_then(|v| v.to_str().ok());
    if claimed != Some(grant.thread_id.as_str()) {
        return Err(ApiError::forbidden("トークンとスレッドが一致しません"));
    }
    state.store().get_thread(&grant.thread_id)?;
    Ok(grant)
}

fn parse<T: DeserializeOwned>(body: Value) -> Result<T, ApiError> {
    serde_json::from_value(body).map_err(|e| ApiError::bad_request(e.to_string()))
}

/// 対象が、呼び出し元の起動した子スレッドであることを確かめる。
fn child_of(state: &AppState, parent: &TokenGrant, thread_id: &str) -> Result<Thread, ApiError> {
    let thread = state.store().get_thread(thread_id)?;
    if thread.parent_thread_id.as_deref() != Some(parent.thread_id.as_str()) {
        return Err(ApiError::forbidden(
            "自分が起動したスレッドだけを操作できます",
        ));
    }
    Ok(thread)
}

/// 作業フォルダの、コミットしていない変更のあるファイル。Git で読めなければ `None`。
async fn edited_files(cwd: String) -> Option<Vec<String>> {
    tokio::task::spawn_blocking(move || {
        if !std::path::Path::new(&cwd).is_dir() {
            return None;
        }
        let files = GitCli::new(&cwd).status().ok()?;
        Some(
            files
                .into_iter()
                .take(MAX_EDITED_FILES)
                .map(|file| file.path)
                .collect(),
        )
    })
    .await
    .ok()
    .flatten()
}

/// 子は親のセッションではなく、永続的なスレッド ID に属する。
pub(crate) fn children_of(state: &AppState, parent: &str) -> Result<Vec<Thread>, ApiError> {
    Ok(state
        .store()
        .list_threads()?
        .into_iter()
        .filter(|child| child.parent_thread_id.as_deref() == Some(parent))
        .collect())
}

/// 自動で再送せず、統括が重複作業を避けて次の操作を選べるようにする。
pub(crate) fn recovery(state: &AppState, child: &Thread, open: usize) -> Value {
    let id = &child.thread_id;
    let runtime = state.runtimes.snapshot(id);
    let action = if child.status == acz_core_domain::ThreadStatus::Archived {
        "read_only"
    } else if open > 0 {
        "await_human"
    } else if !runtime.is_quiescent() || state.fallbacks.is_pending(id) {
        "wait"
    } else if runtime.stopped {
        "resume_with_send"
    } else {
        "inspect_reply"
    };
    json!({ "next": action })
}

/// 統括に返す、子スレッドの状態。
async fn child_status(
    state: &AppState,
    thread: &Thread,
    include_reply: bool,
) -> Result<Value, ApiError> {
    let mut view = threads::thread_view(state, thread);
    let (latest, open) = {
        let store = state.store();
        // 巻き戻された発言を再開時の回答として扱わない。
        let mut until = i64::MAX;
        let latest = loop {
            let event = store.latest_event_of_kind_upto(
                &thread.thread_id,
                &[
                    event_kind::ASSISTANT_MESSAGE,
                    event_kind::USER_MESSAGE,
                    event_kind::CONVERSATION_REWOUND,
                ],
                until,
            )?;
            match event {
                Some(marker) if marker.kind == event_kind::CONVERSATION_REWOUND => {
                    until = marker.payload_json["to_seq"]
                        .as_i64()
                        .unwrap_or(0)
                        .min(marker.seq - 1);
                }
                other => break other,
            }
        };
        (latest, store.open_approvals_of(&thread.thread_id)?)
    };
    if include_reply {
        view["latest_reply"] = latest
            .as_ref()
            .filter(|event| event.kind == event_kind::ASSISTANT_MESSAGE)
            .map(|event| json!({"seq": event.seq, "text": event.payload_json.get("text")}))
            .unwrap_or(Value::Null);
    }
    view["latest_message"] = match latest {
        Some(event) => json!({
            "speaker": event.payload_json.get("speaker"),
            "summary": threads::summarize(
                event.payload_json.get("text").and_then(Value::as_str).unwrap_or_default(),
                200,
            ),
        }),
        None => Value::Null,
    };
    let questions = open
        .iter()
        .filter(|item| item.kind == ApprovalKind::Question)
        .count();
    view["recovery"] = recovery(state, thread, open.len());
    view["open_questions"] = json!(questions);
    view["open_tool_permissions"] = json!(open.len() - questions);
    view["edited_files"] = json!(edited_files(thread.cwd.clone()).await);
    Ok(view)
}

async fn dispatch(
    State(state): State<AppState>,
    Path(command): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    handle(&state, Method::POST, &command, &headers, body).await
}

/// 読むだけのコマンドの入口。
async fn dispatch_read(
    State(state): State<AppState>,
    Path(command): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    handle(&state, Method::GET, &command, &headers, json!({})).await
}

async fn handle(
    state: &AppState,
    method: Method,
    command: &str,
    headers: &HeaderMap,
    body: Value,
) -> Result<Json<Value>, ApiError> {
    let state = state.clone();
    let grant = authenticate(&state, headers)?;
    let command = AgentCommand::parse(command)
        .ok_or_else(|| ApiError::not_found(format!("知らないコマンドです: {command}")))?;
    authorize(grant.role, command).map_err(|e| ApiError::forbidden(e.to_string()))?;
    // 読むだけのコマンドは GET、それ以外は POST で受ける。
    if command.is_read_only() != (method == Method::GET) {
        return Err(ApiError::new(
            StatusCode::METHOD_NOT_ALLOWED,
            "method_not_allowed",
            "このコマンドには使えないメソッドです",
        ));
    }

    match command {
        AgentCommand::Peers => {
            let me = state.store().get_thread(&grant.thread_id)?;
            let threads = state.store().list_threads()?;
            let mut peers = Vec::new();
            for other in &threads {
                let Some(relation) = peer_relation(&me, other) else {
                    continue;
                };
                let current = threads::current_of(&state, &other.thread_id);
                peers.push(json!({
                    "thread_id": other.thread_id,
                    "title": other.title,
                    "role": other.role,
                    "relation": relation,
                    "activity": state.activity_of(&other.thread_id),
                    "provider": current.provider,
                }));
            }
            Ok(Json(json!({ "peers": peers })))
        }
        AgentCommand::Message => {
            let request: MessageRequest = parse(body)?;
            let me = state.store().get_thread(&grant.thread_id)?;
            let target = state.store().get_thread(&request.thread)?;
            if peer_relation(&me, &target).is_none() {
                return Err(ApiError::forbidden(
                    "直接送信できるのは、ワークスペースか親が同じ統括同士か、兄弟ワーカー同士です",
                ));
            }
            let event = threads::post_message(
                &state,
                &target.thread_id,
                Speaker::Peer(me.title.clone()),
                &request.message,
                Some(&me.thread_id),
            )?;
            let queued = state.runtimes.snapshot(&target.thread_id).queued;
            Ok(Json(
                json!({ "thread_id": target.thread_id, "seq": event.seq, "queued": queued }),
            ))
        }
        AgentCommand::Notify => {
            #[derive(serde::Deserialize)]
            struct Notify {
                title: String,
                body: String,
                #[serde(default = "default_level")]
                level: String,
            }
            fn default_level() -> String {
                "info".into()
            }
            let n: Notify = parse(body)?;
            let title = n.title.trim();
            let body = n.body.trim();
            if !(1..=200).contains(&title.len()) || !(1..=16384).contains(&body.len()) {
                return Err(ApiError::bad_request(
                    "題は1〜200バイト、本文は1〜16384バイトで指定してください",
                ));
            }
            if !matches!(n.level.as_str(), "info" | "warn" | "action") {
                return Err(ApiError::bad_request("不正な通知レベルです"));
            }
            let (id, created_at) =
                state
                    .store()
                    .create_notification(&grant.thread_id, &n.level, title, body)?;
            state.publish(ServerEvent::NotificationCreated {
                notification_id: id.clone(),
                thread_id: grant.thread_id,
                level: n.level,
            });
            Ok(Json(json!({"notification_id":id,"created_at":created_at})))
        }
        AgentCommand::Ask => {
            let request: AskRequest = parse(body)?;
            // 問いを出した実行を刻む。
            let run_id = state
                .store()
                .latest_agent_run(&grant.thread_id)?
                .map(|run| run.run_id);
            let item = state.store().create_approval(NewApprovalItem {
                thread_id: grant.thread_id.clone(),
                run_id,
                kind: ApprovalKind::Question,
                payload_json: json!({
                    "title": request.title,
                    "summary": request.summary,
                    "questions": request.questions,
                    "adoption": request.adoption,
                }),
            })?;
            state.publish(ServerEvent::ApprovalCreated {
                item_id: item.item_id.clone(),
                thread_id: grant.thread_id.clone(),
                kind: ApprovalKind::Question,
            });
            state.publish_status(&grant.thread_id);
            threads::notify_parent(&state, &grant.thread_id, Some(&item));
            Ok(Json(
                json!({ "item_id": item.item_id, "version": item.version }),
            ))
        }
        AgentCommand::Read => {
            let request: ReadRequest = parse(body)?;
            if request.from_seq > request.to_seq {
                return Err(ApiError::bad_request(
                    "from_seq は to_seq 以下にしてください",
                ));
            }
            let events = state.store().read_events(
                &grant.thread_id,
                request.from_seq,
                request.to_seq,
                READ_LIMIT,
            )?;
            Ok(Json(json!({ "events": events, "limit": READ_LIMIT })))
        }
        AgentCommand::Status => {
            let target: ThreadTarget = parse(body)?;
            let children = match target.thread {
                Some(thread_id) => vec![child_of(&state, &grant, &thread_id)?],
                None => children_of(&state, &grant.thread_id)?,
            };
            let mut summaries = Vec::with_capacity(children.len());
            for child in &children {
                summaries.push(child_status(&state, child, false).await?);
            }
            Ok(Json(json!({ "threads": summaries })))
        }
        AgentCommand::Spawn => spawn(&state, &grant, parse(body)?).await,
        AgentCommand::Send => {
            let request: SendRequest = parse(body)?;
            child_of(&state, &grant, &request.thread)?;
            let event = threads::post_message(
                &state,
                &request.thread,
                Speaker::Coordinator,
                &request.message,
                Some(&grant.thread_id),
            )?;
            let queued = state.runtimes.snapshot(&request.thread).queued;
            Ok(Json(
                json!({ "thread_id": request.thread, "seq": event.seq, "queued": queued }),
            ))
        }
        AgentCommand::Wait => {
            let request: WaitRequest = parse(body)?;
            let child = child_of(&state, &grant, &request.thread)?;
            let seconds = request
                .timeout_seconds
                .unwrap_or(WAIT_DEFAULT_SECONDS)
                .min(WAIT_MAX_SECONDS);
            let runtimes = state.runtimes.clone();
            let thread_id = child.thread_id.clone();
            // 処理中のターンも処理待ちの入力も無くなるまで待つ。
            // そのとき子スレッドは、回答待ち、何もしていない、止まっている、のどれかになっている。
            let quiescent = runtimes
                .wait_until(Duration::from_secs(seconds), || {
                    runtimes.snapshot(&thread_id).is_quiescent()
                })
                .await;
            let mut status = child_status(&state, &child, quiescent).await?;
            status["quiescent"] = json!(quiescent);
            status["timed_out"] = json!(!quiescent);
            Ok(Json(status))
        }
        AgentCommand::Stop => {
            let target: ThreadTarget = parse(body)?;
            let thread_id = target
                .thread
                .ok_or_else(|| ApiError::bad_request("対象のスレッドを指定してください"))?;
            let child = child_of(&state, &grant, &thread_id)?;
            stop_thread(
                &state,
                &child,
                format!("coordinator:{}", grant.thread_id).as_str(),
            )?;
            Ok(Json(child_status(&state, &child, false).await?))
        }
    }
}

pub enum StopReason<'a> {
    Manual(&'a str),
    Archive,
}

impl<'a> From<&'a str> for StopReason<'a> {
    fn from(actor: &'a str) -> Self {
        Self::Manual(actor)
    }
}

/// スレッドを止める。処理中のターンと処理待ちの入力を捨て、待っているツールの許可を取り下げる。
pub fn stop_thread<'a>(
    state: &AppState,
    thread: &Thread,
    reason: impl Into<StopReason<'a>>,
) -> Result<(), ApiError> {
    state.fallbacks.cancel(&thread.thread_id);
    state.runtimes.stop(&thread.thread_id);
    {
        // 起動中のセッション登録と失効を直列化する。
        let _store = state.store();
        state.tokens.revoke_thread(&thread.thread_id);
    }
    // 動いているプロバイダに取消を伝え、子プロセスとその子孫を止める。
    crate::driver::close_session(
        state,
        &thread.thread_id,
        acz_core_domain::AgentRunStatus::Stopped,
    );
    // アーカイブと削除では、許可と問いの取り下げを状態変更と同じトランザクションで確定する。
    let StopReason::Manual(stopped_by) = reason.into() else {
        return Ok(());
    };
    let open = state.store().open_approvals_of(&thread.thread_id)?;
    for item in open
        .iter()
        .filter(|item| item.kind == ApprovalKind::ToolPermission)
    {
        let cancelled = state
            .store()
            .cancel_approval(&item.item_id, item.version, stopped_by);
        if cancelled.is_ok() {
            state.gateway.deliver(
                &item.item_id,
                Delivery::Cancelled {
                    by: stopped_by.to_string(),
                },
            );
            state.publish(ServerEvent::ApprovalResolved {
                item_id: item.item_id.clone(),
                thread_id: thread.thread_id.clone(),
                state: "cancelled".into(),
            });
        }
    }
    threads::append_event(
        state,
        &thread.thread_id,
        event_kind::THREAD_STOPPED,
        json!({ "stopped_by": stopped_by }),
    )?;
    state.publish_status(&thread.thread_id);
    Ok(())
}

/// 作業スレッドを、親と同じワークスペースに起動する。
async fn spawn(
    state: &AppState,
    grant: &TokenGrant,
    request: SpawnRequest,
) -> Result<Json<Value>, ApiError> {
    let parent = state.store().get_thread(&grant.thread_id)?;
    let profiles = state
        .profiles
        .resolve(Some(std::path::Path::new(&parent.cwd)))
        .profiles;
    let launch = resolve_launch(
        &profiles,
        request.profile.as_deref(),
        request.provider.as_deref(),
        request.model.as_deref(),
    )
    .map_err(|code| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            code,
            "起動の指定が正しくありません",
        )
    })?;
    if request.prompt.trim().is_empty() {
        return Err(ApiError::bad_request("最初の指示が空です"));
    }
    let child = state.store().create_thread(NewThread {
        project_id: parent.project_id.clone(),
        parent_thread_id: Some(parent.thread_id.clone()),
        role: ThreadRole::Worker,
        title: threads::summarize(&request.prompt, TITLE_CHARS),
        cwd: parent.cwd.clone(),
    })?;
    threads::append_event(
        state,
        &child.thread_id,
        event_kind::THREAD_SPAWNED,
        json!({
            "parent_thread_id": parent.thread_id,
            "provider": launch.provider,
            "model": launch.model,
            "effort": launch.effort,
            "profile": launch.profile,
        }),
    )?;
    state.publish(ServerEvent::ThreadCreated {
        thread_id: child.thread_id.clone(),
    });
    threads::post_message(
        state,
        &child.thread_id,
        Speaker::Coordinator,
        &request.prompt,
        Some(&parent.thread_id),
    )?;

    Ok(Json(json!({
        "child_thread_id": child.thread_id,
        "title": child.title,
        "provider": launch.provider,
        "model": launch.model,
        "effort": launch.effort,
        "profile": launch.profile,
        // プロバイダが有効でなければ、指示は記録されて処理待ちに積まれたままになる。
        "provider_attached": state.providers.contains(&launch.provider),
    })))
}

/// スレッドの役割から、エージェント用トークンを発行する。エージェントを起動するときに使う。
pub fn issue_token_for(state: &AppState, thread: &Thread, ttl_ms: i64) -> String {
    let role: ThreadRole = thread.role;
    state
        .tokens
        .issue(&thread.thread_id, role, state.tokens.now(), ttl_ms)
}
