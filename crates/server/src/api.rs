//! 画面向けの API。どちらの口にも出す。

use std::path::Path as FsPath;

use acz_core_domain::{ApprovalKind, ApprovalState, NewProject, NewThread, ThreadRole, event_kind};
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{delete, get, patch, post};
use axum::{Extension, Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;

use crate::error::ApiError;
use crate::gateway::{Delivery, ToolAnswer};
use crate::guard::Caller;
use crate::state::{AppState, ServerEvent};
use crate::threads::{self, Speaker};

/// 1 回に返すイベントの数の上限。
const EVENTS_LIMIT: i64 = 500;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/notifications", get(notifications))
        .route(
            "/api/notifications/{notification_id}/read",
            post(read_notification),
        )
        .route("/api/notifications/read-all", post(read_all_notifications))
        .route("/api/health", get(health))
        .route("/api/projects", get(projects))
        .route("/api/projects/{project_id}", delete(delete_project))
        .route("/api/threads", get(list_threads).post(create_thread))
        .route(
            "/api/threads/{thread_id}",
            patch(rename_thread).delete(delete_thread),
        )
        .route("/api/threads/{thread_id}/archive", post(archive_thread))
        .route("/api/threads/{thread_id}/unarchive", post(unarchive_thread))
        .route("/api/threads/{thread_id}/events", get(thread_events))
        .route("/api/threads/{thread_id}/messages", post(post_message))
        .route(
            "/api/threads/{thread_id}/switch-provider",
            post(switch_provider),
        )
        .route("/api/threads/{thread_id}/promote", post(promote))
        .route(
            "/api/threads/{thread_id}/rate-limit-policy",
            patch(crate::resume::update_policy),
        )
        .route("/api/threads/{thread_id}/hold", post(hold))
        .route("/api/threads/{thread_id}/rewind", post(rewind))
        .route("/api/threads/{thread_id}/fork", post(fork))
        .route("/api/threads/{thread_id}/stop", post(stop))
        .route("/api/approvals", get(approvals))
        .route("/api/approvals/{item_id}/respond", post(respond_approval))
        .route("/ws", get(websocket))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PromoteRequest {
    confirm: bool,
}

async fn promote(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(thread_id): Path<String>,
    headers: axum::http::HeaderMap,
    Json(body): Json<PromoteRequest>,
) -> Result<Json<Value>, ApiError> {
    use axum::http::header::{AUTHORIZATION, HOST, ORIGIN};
    let same_origin = match caller {
        Caller::Local => headers
            .get(HOST)
            .and_then(|host| host.to_str().ok())
            .is_some_and(|host| {
                headers
                    .get(ORIGIN)
                    .is_some_and(|origin| origin == format!("http://{host}").as_str())
            }),
        // Tailscale 口では guard が設定の origin と照合済み。
        Caller::Tailscale { .. } => true,
    };
    if !body.confirm
        || !same_origin
        || headers.contains_key(AUTHORIZATION)
        || headers.contains_key(acz_cli::HEADER_THREAD_ID)
        || headers
            .get("sec-fetch-site")
            .is_none_or(|site| site != "same-origin")
    {
        return Err(ApiError::forbidden(
            "画面から統括への変更を確認してください",
        ));
    }

    let seq = {
        let mut store = state.store();
        store.get_thread(&thread_id)?;
        let seq = store
            .promote_thread(&thread_id, &caller.actor())?
            .ok_or_else(|| {
                ApiError::new(
                    StatusCode::CONFLICT,
                    "not_free",
                    "統括に変更できるフリーのスレッドではありません",
                )
            })?;
        if let Some(session) = state.sessions.get(&thread_id) {
            state
                .tokens
                .promote_current(&thread_id, &session.control_token, state.tokens.now());
        }
        seq
    };
    state.publish(ServerEvent::ThreadEvent {
        thread_id: thread_id.clone(),
        seq,
        kind: event_kind::THREAD_PROMOTED.into(),
    });
    state.publish_status(&thread_id);
    Ok(Json(json!({"role": "coordinator"})))
}

async fn health(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
) -> Json<Value> {
    let profiles = state.profiles.resolve(None).profiles;
    Json(json!({
        "status": "ok",
        "version": env!("CARGO_PKG_VERSION"),
        "caller": caller,
        "providers": state.providers.names(),
        "default_provider": state.providers.default_provider(),
        // プロバイダごとの、選べるモデルと努力度。
        "provider_options": state.providers.options(&profiles),
        // 切替の欄で選べる、役割の名前。
        "profiles": profiles.keys().collect::<Vec<_>>(),
    }))
}

async fn projects(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let projects = state.store().list_projects()?;
    let projects = projects.iter().map(project_view).collect::<Vec<_>>();
    Ok(Json(json!({ "projects": projects })))
}

fn project_view(project: &acz_core_domain::Project) -> Value {
    let mut view = json!(project);
    view["is_git_repo"] = json!(crate::fs_browse::is_git_repo(FsPath::new(
        &project.root_path
    )));
    view
}

#[derive(Deserialize)]
struct ThreadQuery {
    include_archived: Option<bool>,
}

async fn list_threads(
    State(state): State<AppState>,
    Query(query): Query<ThreadQuery>,
) -> Result<Json<Value>, ApiError> {
    let views = threads::list_thread_views(&state, query.include_archived.unwrap_or(true))?;
    Ok(Json(json!({ "threads": views })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateThread {
    /// 題。省略するか空にすると、仮の題で作る。
    #[serde(default)]
    title: Option<String>,
    /// 作業フォルダ（絶対パス）。
    cwd: String,
    #[serde(default)]
    role: Option<ThreadRole>,
    /// 使うプロバイダ。指定しなければ、既定のプロバイダを使う。
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
}

/// 作業フォルダに使える場所か。
pub(crate) fn existing_dir(root: &str) -> Result<&FsPath, ApiError> {
    let cwd = FsPath::new(root);
    if !cwd.is_absolute() || !cwd.is_dir() {
        return Err(ApiError::bad_request(
            "作業フォルダは、存在するフォルダの絶対パスで指定してください",
        ));
    }
    Ok(cwd)
}

async fn create_thread(
    State(state): State<AppState>,
    Json(body): Json<CreateThread>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let title = body.title.as_deref().unwrap_or_default().trim();
    if title.len() > threads::MAX_TITLE_BYTES {
        return Err(ApiError::bad_request(
            "題は 200 バイトまでで指定してください",
        ));
    }
    let cwd = existing_dir(&body.cwd)?;

    if let Some(provider) = &body.provider
        && !state.providers.contains(provider)
    {
        return Err(ApiError::bad_request("有効になっていないプロバイダです"));
    }

    let thread = {
        let mut store = state.store();
        let project = store.ensure_project(NewProject {
            name: cwd
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| body.cwd.clone()),
            root_path: body.cwd.clone(),
            config_json: json!({}),
        })?;
        store.create_thread(NewThread {
            project_id: project.project_id,
            parent_thread_id: None,
            role: body.role.unwrap_or(ThreadRole::Free),
            title: match title.is_empty() {
                false => title.to_string(),
                true => threads::PROVISIONAL_TITLE.to_string(),
            },
            cwd: body.cwd.clone(),
        })?
    };
    if body.provider.is_some() || body.model.is_some() || body.effort.is_some() {
        threads::append_event(
            &state,
            &thread.thread_id,
            event_kind::PROVIDER_SELECTED,
            json!({ "provider": body.provider, "model": body.model, "effort": body.effort }),
        )?;
    }
    state.publish(ServerEvent::ThreadCreated {
        thread_id: thread.thread_id.clone(),
    });
    Ok((
        StatusCode::CREATED,
        Json(json!({ "thread": threads::thread_view(&state, &thread) })),
    ))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RenameBody {
    title: String,
}

/// スレッドの題を変える。
async fn rename_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(body): Json<RenameBody>,
) -> Result<Json<Value>, ApiError> {
    let title = body.title.trim();
    if title.is_empty() || title.len() > threads::MAX_TITLE_BYTES {
        return Err(ApiError::bad_request(
            "題は 1〜200 バイトで指定してください",
        ));
    }
    let thread = match threads::rename(&state, &thread_id, title, None)? {
        Some(thread) => thread,
        None => state.store().get_thread(&thread_id)?,
    };
    Ok(Json(
        json!({ "thread": threads::thread_view(&state, &thread) }),
    ))
}

#[derive(Debug, Deserialize)]
struct EventsQuery {
    /// この番号より後のイベントを返す。
    after_seq: Option<i64>,
    before_seq: Option<i64>,
    tail: Option<bool>,
    limit: Option<i64>,
}

async fn thread_events(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Query(query): Query<EventsQuery>,
) -> Result<Json<Value>, ApiError> {
    let tail = query.tail.unwrap_or(false);
    if matches!(
        (query.after_seq, query.before_seq, tail),
        (Some(_), Some(_), _) | (Some(_), _, true) | (_, Some(_), true)
    ) {
        return Err(ApiError::bad_request(
            "after_seq、before_seq、tail=true は併用できません",
        ));
    }
    let limit = query.limit.unwrap_or(EVENTS_LIMIT).clamp(1, EVENTS_LIMIT);
    let (thread, events, has_more_before, stream) = {
        let store = state.store();
        let thread = store.get_thread(&thread_id)?;
        let (events, more) = if tail {
            store.read_latest_events(&thread_id, limit)?
        } else if let Some(before) = query.before_seq {
            store.read_events_before(&thread_id, before, limit)?
        } else {
            (
                store.read_events_after(&thread_id, query.after_seq.unwrap_or(0), limit)?,
                false,
            )
        };
        let stream = state.runtimes.draft(&thread_id);
        (thread, events, more, stream)
    };
    Ok(Json(json!({
        "thread": threads::thread_view(&state, &thread),
        "events": events,
        "stream": stream,
        "limit": limit,
        "has_more_before": has_more_before,
    })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MessageBody {
    #[serde(default)]
    delivery: Option<MessageDelivery>,
    #[serde(default)]
    text: String,
    /// 添える画像の ID。先に `/api/threads/{id}/attachments` へ送っておく。
    #[serde(default, alias = "attachments")]
    attachment_ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum MessageDelivery {
    Queue,
    Now,
}

async fn post_message(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(body): Json<MessageBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    crate::threads::writable(&state, &thread_id)?;
    let attachments = crate::attachments::resolve(&state, &thread_id, &body.attachment_ids)?;
    if let Some(mode) = body.delivery {
        let event = threads::record_message(
            &state,
            &thread_id,
            Speaker::User,
            &body.text,
            None,
            attachments,
        )?;
        if !state
            .runtimes
            .reserve(&thread_id, event.seq, matches!(mode, MessageDelivery::Now))
        {
            state.runtimes.enqueue(&thread_id, event.seq);
            state.publish_status(&thread_id);
            return Ok((
                StatusCode::CREATED,
                Json(json!({"event":event,"delivery":"queued"})),
            ));
        }
        state.publish_status(&thread_id);
        let copy = event.clone();
        let delivery = tokio::spawn(async move {
            crate::driver::deliver(
                &state,
                &thread_id,
                &copy,
                matches!(mode, MessageDelivery::Now),
            )
            .await
        })
        .await
        .map_err(|_| ApiError::internal("送信結果を取得できません"))?;
        return Ok((
            StatusCode::CREATED,
            Json(json!({"event":event,"delivery":delivery})),
        ));
    }
    let event = threads::post_message_with(
        &state,
        &thread_id,
        Speaker::User,
        &body.text,
        None,
        attachments,
    )?;
    Ok((StatusCode::CREATED, Json(json!({ "event": event }))))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SwitchBody {
    /// 切り替える先のプロバイダ。`profile` から決まるなら省略できる。
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
    /// 役割の名前。プロバイダ・モデル・努力度の既定値を引く。
    #[serde(default)]
    profile: Option<String>,
}

/// スレッドのプロバイダを切り替える。いまのセッションを閉じ、新しいプロバイダへ引き継ぐ。
async fn switch_provider(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(body): Json<SwitchBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let thread = crate::threads::writable(&state, &thread_id)?;
    let profiles = state
        .profiles
        .resolve(Some(std::path::Path::new(&thread.cwd)))
        .profiles;
    let launch = crate::config::resolve_launch(
        &profiles,
        body.profile.as_deref(),
        body.provider.as_deref(),
        body.model.as_deref(),
    )
    .map_err(|code| {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            code,
            "切替の指定が正しくありません",
        )
    })?;
    // 指定しなかった欄には、このスレッドでそのプロバイダを最後に使ったときの指定を引き継ぐ。
    // 同じプロバイダのまま変えるときは、いまの指定がそれにあたる。役割を選んだときは、
    // 役割の表の値を使う。
    let remembered = match body.profile {
        Some(_) => None,
        None => state
            .store()
            .latest_selection_of_provider(&thread_id, &launch.provider)?,
    };
    let kept = |key: &str| {
        remembered
            .as_ref()
            .and_then(|event| event.payload_json[key].as_str())
            .map(str::to_string)
    };
    let (kept_model, kept_effort) = (kept("model"), kept("effort"));
    let mut target = state
        .providers
        .complete(
            Some(&launch.provider),
            launch.model.or(kept_model),
            body.effort.or(launch.effort).or(kept_effort),
        )
        .ok_or_else(|| ApiError::bad_request("有効になっていないプロバイダです"))?;
    target.profile = launch.profile;
    let result = crate::handoff::switch_provider(
        &state,
        &thread,
        target,
        "manual",
        body.profile.as_deref(),
    )?;
    Ok((StatusCode::ACCEPTED, Json(result)))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RewindBody {
    /// この番号までを残す。これより後の会話を取り消す。
    to_seq: i64,
}

/// 会話を巻き戻す。記録は消さず、取り消した範囲として扱う。
async fn rewind(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(thread_id): Path<String>,
    Json(body): Json<RewindBody>,
) -> Result<Json<Value>, ApiError> {
    let thread = crate::threads::writable(&state, &thread_id)?;
    let result = crate::rewind::rewind(&state, &thread, body.to_seq, &caller.actor())?;
    Ok(Json(result))
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct ForkBody {
    /// この番号までの会話を写す。省略すると、いまの最後まで。
    #[serde(default)]
    at_seq: Option<i64>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    effort: Option<String>,
}

/// スレッドを分岐する。閲覧専用のスレッドからも分岐できる。
async fn fork(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
    Json(body): Json<ForkBody>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let source = state.store().get_thread(&thread_id)?;
    let thread = crate::rewind::fork(
        &state,
        &source,
        crate::rewind::ForkRequest {
            at_seq: body.at_seq,
            provider: body.provider,
            model: body.model,
            effort: body.effort,
        },
    )?;
    Ok((
        StatusCode::CREATED,
        Json(json!({ "thread": threads::thread_view(&state, &thread) })),
    ))
}

/// 自動の切替を取りやめて、いまのプロバイダのまま待つ。
async fn hold(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    crate::threads::writable(&state, &thread_id)?;
    let cancelled = crate::handoff::hold(&state, &thread_id)?;
    Ok(Json(json!({ "cancelled": cancelled })))
}

/// スレッドを止める。処理中のターンと処理待ちの入力を捨てる。次の入力で、また動き出す。
async fn stop(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(thread_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let thread = crate::threads::writable(&state, &thread_id)?;
    crate::agent_api::stop_thread(&state, &thread, caller.actor().as_str())?;
    Ok(Json(
        json!({ "thread": threads::thread_view(&state, &thread) }),
    ))
}

#[derive(Debug, Deserialize)]
struct ApprovalsQuery {
    /// `open`（既定）、`answered`、`cancelled`、`all`。
    state: Option<String>,
}

async fn approvals(
    State(state): State<AppState>,
    Query(query): Query<ApprovalsQuery>,
) -> Result<Json<Value>, ApiError> {
    let filter = match query.state.as_deref().unwrap_or("open") {
        "all" => None,
        text => Some(ApprovalState::parse(text).ok_or_else(|| {
            ApiError::bad_request(format!("state の値が正しくありません: {text}"))
        })?),
    };
    let approvals = state.store().list_approvals(filter)?;
    Ok(Json(json!({ "approvals": approvals })))
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RespondBody {
    /// 画面が見ていた版。古ければ回答は通らない。
    version: i64,
    /// ツールの許可では `{"decision": "allow" | "deny", "reason"?}`。問いでは回答の内容。
    resolution: Value,
}

/// 承認・問いに回答する。先に確定した 1 件だけが通り、後の回答と古い版への回答は 409 になる。
async fn respond_approval(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(item_id): Path<String>,
    Json(body): Json<RespondBody>,
) -> Result<Json<Value>, ApiError> {
    let current = state.store().get_approval(&item_id)?;
    let tool_answer = match current.kind {
        ApprovalKind::ToolPermission => Some(
            serde_json::from_value::<ToolAnswer>(body.resolution.clone()).map_err(|_| {
                ApiError::bad_request(
                    "ツールの許可には decision（allow か deny）で回答してください",
                )
            })?,
        ),
        ApprovalKind::Question => {
            if !body.resolution.is_object() {
                return Err(ApiError::bad_request(
                    "問いへの回答はオブジェクトで指定してください",
                ));
            }
            None
        }
    };

    let actor = caller.actor();
    let item =
        state
            .store()
            .answer_approval(&item_id, body.version, body.resolution.clone(), &actor)?;

    match tool_answer {
        // 回答を待っているプロバイダへ届ける。
        Some(answer) => state
            .gateway
            .deliver(&item_id, Delivery::Answered { answer, by: actor }),
        // 問いへの回答は、スレッドへの入力として記録し、処理待ちに積む。
        None => {
            let event = threads::append_event(
                &state,
                &item.thread_id,
                event_kind::QUESTION_ANSWERED,
                json!({
                    "item_id": item.item_id,
                    "title": item.payload_json.get("title"),
                    "resolution": body.resolution,
                    "answered_by": actor,
                }),
            )?;
            state.runtimes.enqueue(&item.thread_id, event.seq);
        }
    }
    state.publish(ServerEvent::ApprovalResolved {
        item_id: item.item_id.clone(),
        thread_id: item.thread_id.clone(),
        state: item.state.as_str().into(),
    });
    state.publish_status(&item.thread_id);
    Ok(Json(json!({ "approval": item })))
}

async fn websocket(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    upgrade: WebSocketUpgrade,
) -> Response {
    upgrade.on_upgrade(move |socket| subscribe(socket, state, caller))
}

/// 接続したらまず `hello` を送り、その後はサーバーの知らせを流し続ける。
async fn subscribe(mut socket: WebSocket, state: AppState, caller: Caller) {
    let mut events = state.subscribe();
    let hello = json!({ "type": "hello", "version": env!("CARGO_PKG_VERSION"), "caller": caller });
    if socket
        .send(Message::Text(hello.to_string().into()))
        .await
        .is_err()
    {
        return;
    }
    let mut visible = false;
    loop {
        tokio::select! {
            event = events.recv() => {
                let text = match event {
                    Ok(event) => match serde_json::to_string(&event) {
                        Ok(text) => text,
                        Err(_) => continue,
                    },
                    // 取りこぼしたら、画面に読み直しを促す。
                    Err(RecvError::Lagged(_)) => json!({ "type": "resync" }).to_string(),
                    Err(RecvError::Closed) => break,
                };
                if socket.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
            incoming = socket.recv() => {
                match incoming {
                    Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                    Some(Ok(Message::Text(text))) => {
                        match serde_json::from_str::<ClientMessage>(text.as_str()) {
                            Ok(ClientMessage::Visibility { state: shown }) => {
                                state.viewers.set_visible(&mut visible, shown == Visibility::Visible);
                                state.quota.poke();
                            }
                            Ok(ClientMessage::QuotaRefresh) => state.quota.request_refresh(),
                            // 知らない種類の通知は読み飛ばす。
                            Err(_) => {}
                        }
                    }
                    Some(Ok(_)) => {}
                }
            }
        }
    }
    // 切れた接続は、表示していないものとして数える。
    state.viewers.set_visible(&mut visible, false);
    state.quota.poke();
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Visibility {
    Visible,
    Hidden,
}

/// 画面からサーバーへの通知。
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
enum ClientMessage {
    /// 画面が見えているか。見えている接続が無い間は、定期的な読み直しを止める。
    #[serde(rename = "client.visibility")]
    Visibility { state: Visibility },
    /// プロバイダの利用枠をすぐに読み直す。
    #[serde(rename = "quota.refresh")]
    QuotaRefresh,
}

#[derive(Deserialize)]
struct NotificationQuery {
    #[serde(default)]
    unread_only: bool,
    limit: Option<i64>,
}

async fn notifications(
    State(state): State<AppState>,
    Query(q): Query<NotificationQuery>,
) -> Result<Json<Value>, ApiError> {
    let store = state.store();
    let notifications =
        store.list_notifications(q.unread_only, q.limit.unwrap_or(100).clamp(1, 200))?;
    let unread_count = store.unread_notification_count()?;
    drop(store);
    Ok(Json(
        json!({ "notifications":notifications,"unread_count":unread_count }),
    ))
}

async fn read_notification(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let mut store = state.store();
    let notification = store.mark_notification_read(&id)?;
    let unread_count = store.unread_notification_count()?;
    drop(store);
    state.publish(ServerEvent::NotificationRead {
        notification_id: Some(id),
    });
    Ok(Json(
        json!({"notification":notification,"unread_count":unread_count}),
    ))
}

async fn read_all_notifications(State(state): State<AppState>) -> Result<Json<Value>, ApiError> {
    let updated = state.store().mark_all_notifications_read()?;
    state.publish(ServerEvent::NotificationRead {
        notification_id: None,
    });
    Ok(Json(json!({"updated":updated,"unread_count":0})))
}

fn stop_before_archive(state: &AppState, thread: &acz_core_domain::Thread) -> Result<(), ApiError> {
    if thread.status != acz_core_domain::ThreadStatus::Archived {
        crate::agent_api::stop_thread(state, thread, crate::agent_api::StopReason::Archive)?;
    }
    Ok(())
}

fn publish_cancelled(state: &AppState, id: &str, items: Vec<String>, actor: &str) {
    state.publish_status(id);
    for item_id in items {
        state
            .gateway
            .deliver(&item_id, Delivery::Cancelled { by: actor.into() });
        state.publish(ServerEvent::ApprovalResolved {
            item_id,
            thread_id: id.into(),
            state: "cancelled".into(),
        });
    }
}

async fn archive_thread(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(thread_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let actor = caller.actor();
    let thread = state.store().get_thread(&thread_id)?;
    stop_before_archive(&state, &thread)?;
    let (thread, items) = state.store().archive_thread(&thread_id, &actor)?;
    publish_cancelled(&state, &thread_id, items, &actor);
    state.publish(ServerEvent::ThreadArchived {
        thread_id,
        archived: true,
    });
    Ok(Json(json!({"thread":threads::thread_view(&state,&thread)})))
}

async fn unarchive_thread(
    State(state): State<AppState>,
    Path(thread_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let thread = state.store().unarchive_thread(&thread_id)?;
    state.publish(ServerEvent::ThreadArchived {
        thread_id,
        archived: false,
    });
    Ok(Json(json!({"thread":threads::thread_view(&state,&thread)})))
}

async fn delete_thread(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(thread_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let actor = caller.actor();
    let thread = state.store().get_thread(&thread_id)?;
    stop_before_archive(&state, &thread)?;
    let items = state.store().delete_thread(&thread_id, &actor)?;
    publish_cancelled(&state, &thread_id, items, &actor);
    let body = json!({"deleted":true,"thread_id":thread_id});
    state.publish(ServerEvent::ThreadDeleted { thread_id });
    Ok(Json(body))
}

async fn delete_project(
    State(state): State<AppState>,
    Extension(caller): Extension<Caller>,
    Path(project_id): Path<String>,
) -> Result<Json<Value>, ApiError> {
    let actor = caller.actor();
    let threads = state.store().list_threads()?;
    for thread in threads.iter().filter(|t| t.project_id == project_id) {
        stop_before_archive(&state, thread)?;
    }
    let archived = state
        .store()
        .delete_project_and_archive_threads(&project_id, &actor)?;
    let archived_threads = archived.len();
    for (id, items) in archived {
        publish_cancelled(&state, &id, items, &actor);
    }
    let body = json!({"deleted":true,"project_id":project_id,"archived_threads":archived_threads});
    state.publish(ServerEvent::ProjectDeleted {
        project_id,
        archived_threads,
    });
    Ok(Json(body))
}
