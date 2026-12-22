//! スレッドの実行を進める。
//!
//! 処理待ちの入力があるスレッドを見つけ、そのスレッドのプロバイダを起動（または動いている
//! セッションを再利用）して、入力を 1 件ずつ処理する。プロバイダからの出来事は、記録に追記し、
//! 画面へ知らせる。ツールの許可の要求は、承認の入口（Approval Gateway）を通す。
//! プロバイダを切り替えた直後の入力では、引継ぎの文章を組み立てて、新しいプロバイダへ渡す。

use std::sync::Arc;
use std::time::Duration;

use acz_cli::{ENV_THREAD_ID, ENV_TOKEN, ENV_URL};
use acz_core_domain::{
    AgentRunStatus, NewAgentRun, NewUsageRecord, Thread, ThreadEvent, event_kind,
};
use acz_provider_traits::ShellOrigin;
use acz_provider_traits::{
    ApprovalResponse, NormalizedStreamEvent as Event, ProviderError, SessionConfig, ToolIntent,
    TurnInput, Usage,
};
use acz_storage::usage_status_for;
use acz_tool_rules::{Cwds, EvalContext, FileOp, SCRATCH_ENV, ToolRequest};
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::agent_api::issue_token_for;
use crate::error::ApiError;
use crate::gateway::{GateRequest, ToolOutcome};
use crate::handoff::{self, PacketMode};
use crate::providers::{ActiveSession, LaunchChoice};
use crate::state::{AppState, ServerEvent};
use crate::threads;

/// エージェント用トークンの有効期間。セッションを閉じると、その前に無効になる。
const TOKEN_TTL_MS: i64 = 100 * 60 * 60 * 1000;
const TOKEN_REFRESH_MARGIN_MS: i64 = 60 * 60 * 1000;

/// スレッドが使うプロバイダを決める。
///
/// スレッドの記録にある直近の指定（統括の起動、作成時の選択、切替）を使い、無ければ既定の
/// プロバイダを使う。有効でないプロバイダなら `None`。
pub fn launch_choice(state: &AppState, thread_id: &str) -> Option<LaunchChoice> {
    launch_choice_upto(state, thread_id, i64::MAX)
}

/// `max_seq` の時点で、スレッドが使うことになっていたプロバイダを決める。
pub fn launch_choice_upto(state: &AppState, thread_id: &str, max_seq: i64) -> Option<LaunchChoice> {
    let chosen = state
        .store()
        .latest_event_of_kind_upto(
            thread_id,
            &[event_kind::THREAD_SPAWNED, event_kind::PROVIDER_SELECTED],
            max_seq,
        )
        .ok()
        .flatten();
    choice_from_selection(state, chosen.as_ref().map(|event| &event.payload_json))
}

pub(crate) fn choice_from_selection(
    state: &AppState,
    selection: Option<&Value>,
) -> Option<LaunchChoice> {
    let text = |key: &str| {
        selection
            .and_then(|payload| payload.get(key))
            .and_then(Value::as_str)
            .map(str::to_string)
    };
    let mut choice =
        state
            .providers
            .complete(text("provider").as_deref(), text("model"), text("effort"))?;
    choice.profile = text("profile");
    Some(choice)
}

pub(crate) mod shell_location;
use shell_location::ShellLocation;

/// 許可を求められた操作を、ツールの規則にかける形にする。読み取れないものは `None`。
fn tool_requests(intent: &ToolIntent, location: &mut ShellLocation) -> Option<Vec<ToolRequest>> {
    let file = |op, path: &String| {
        Some(vec![ToolRequest::File {
            op,
            path: path.clone(),
        }])
    };
    match intent {
        ToolIntent::Shell { command, cwd } => Some(vec![ToolRequest::Shell {
            cwd: match cwd {
                ShellOrigin::Session => Some(location.root()),
                ShellOrigin::Directory(path) => Some(Cwds::from_directory(&location.ctx, path)),
                ShellOrigin::Unknown => {
                    let mut c = location.root();
                    c.mark_unknown();
                    Some(c)
                }
                ShellOrigin::Tracked { call_id } => {
                    Some(location.origin(call_id.as_deref(), command))
                }
            },
            command: command.clone(),
        }]),
        ToolIntent::FileSearch { path } => file(FileOp::Search, path),
        ToolIntent::FileRead { path } => file(FileOp::Read, path),
        ToolIntent::FileWrite { path } => file(FileOp::Write, path),
        ToolIntent::FileDelete { path } => file(FileOp::Delete, path),
        ToolIntent::Batch { intents } => {
            let mut all = Vec::new();
            for intent in intents {
                all.extend(tool_requests(intent, location)?);
            }
            (!all.is_empty()).then_some(all)
        }
        ToolIntent::Other => None,
    }
}

async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ApiError> {
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|_| ApiError::internal("処理が中断されました"))
}

fn provider_failure(error: ProviderError) -> ApiError {
    ApiError::new(
        axum::http::StatusCode::BAD_GATEWAY,
        "provider_failed",
        error.to_string(),
    )
}

/// セッションの用意のしかた。
#[derive(Debug, Clone, Default)]
struct SessionRequest {
    /// 引継ぎで起動するときの、切替元の実行。
    handoff_from: Option<String>,
    /// 前のセッションの続きから始めるのを試さない。
    fresh_only: bool,
    fork_point: Option<(String, String)>,
}

/// 用意したセッションと、その始まり方。
struct Prepared {
    session: Arc<ActiveSession>,
    /// 前のセッションの続きから始めたか。
    resumed: bool,
    forked: bool,
    /// 前の実行があるのに、ID が無いか再開を断られて新規になったか。
    resume_failed: bool,
    /// この用意で、新しく起動したか（動いていたものを使ったのではないか）。
    launched: bool,
}

/// スレッドのセッションを用意する。動いているものがあれば使い、無ければ起動する。
async fn ensure_session(
    state: &AppState,
    thread: &Thread,
    choice: &LaunchChoice,
    request: &SessionRequest,
) -> Result<Prepared, ApiError> {
    if let Some(session) = state.sessions.get(&thread.thread_id) {
        if session.provider == choice.provider
            && state.tokens.has_remaining(
                &session.control_token,
                state.tokens.now(),
                TOKEN_REFRESH_MARGIN_MS,
            )
        {
            return Ok(Prepared {
                session,
                resumed: false,
                forked: false,
                resume_failed: false,
                launched: false,
            });
        }
        // プロバイダ変更時と期限が近いときは、再発行の前に旧セッションを閉じる。
        close_session(state, &thread.thread_id, AgentRunStatus::Stopped);
    }
    let adapter = state
        .providers
        .adapter(&choice.provider)
        .ok_or_else(|| ApiError::internal("プロバイダが有効ではありません"))?;

    // エージェントがアプリの制御 CLI を使えるよう、接続先とトークンを渡す。
    let control_token = issue_token_for(state, thread, TOKEN_TTL_MS);
    let mut env = vec![
        (ENV_TOKEN.to_string(), control_token.clone()),
        (ENV_THREAD_ID.to_string(), thread.thread_id.clone()),
    ];
    if let Some(path) = &state.agent_path {
        env.push(("PATH".into(), path.to_string()));
    }
    if let Some(url) = state.local_url.get() {
        env.push((ENV_URL.to_string(), url.clone()));
    }
    // 一時ファイルの置き場所。作業フォルダを汚さずに、使い捨てのファイルを置ける。
    if let Some(dir) = state.scratch_dir_of(&thread.thread_id) {
        env.push((SCRATCH_ENV.to_string(), dir.to_string_lossy().into_owned()));
    }
    let config = SessionConfig {
        cwd: thread.cwd.clone(),
        model: choice.model.clone(),
        effort: choice.effort.clone(),
        env,
    };

    // 同じプロバイダの前のセッションがあれば、続きから始める。
    let previous = if request.fresh_only {
        None
    } else {
        state
            .store()
            .latest_run_of_provider(&thread.thread_id, &choice.provider)?
    };
    let had_previous = previous.is_some();
    let previous = previous.and_then(|run| run.native_session_id);
    let fork_point = request
        .fork_point
        .clone()
        .filter(|_| !request.fresh_only && previous.is_none());
    let forking = fork_point.is_some();
    let (handle, events, resumed) = {
        let adapter = adapter.clone();
        blocking(move || {
            let resumed = if let Some((source, turn)) = fork_point {
                adapter.fork_session(&source, &turn, &config).ok()
            } else {
                previous
                    .as_deref()
                    .and_then(|native| adapter.resume_session(native, &config).ok())
            };
            let (handle, resumed) = match resumed {
                Some(handle) => (handle, true),
                None => (adapter.start_session(&config)?, false),
            };
            let events = adapter.stream_events(&handle)?;
            Ok::<_, ProviderError>((handle, events, resumed))
        })
        .await?
        .map_err(|error| {
            state.tokens.revoke(&control_token);
            provider_failure(error)
        })?
    };

    let run = state.store().start_agent_run(NewAgentRun {
        thread_id: thread.thread_id.clone(),
        provider_kind: adapter.kind(),
        provider_id: choice.provider.clone(),
        model: choice.model.clone().unwrap_or_else(|| "default".into()),
        native_session_id: None,
        handoff_from_run_id: request.handoff_from.clone(),
    })?;

    // プロバイダの出来事は別のスレッドで受け取り、非同期の側へ渡す。
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for event in events {
            if sender.send(event).is_err() {
                break;
            }
        }
    });
    let session = Arc::new(ActiveSession {
        shell: std::sync::Mutex::new(ShellLocation::new(
            {
                let mut ctx = EvalContext::new(&thread.cwd);
                ctx.scratch_root = state.scratch_dir_of(&thread.thread_id);
                ctx
            },
            resumed,
        )),
        control_token,
        provider: choice.provider.clone(),
        adapter,
        handle,
        run_id: run.run_id,
        model: std::sync::Mutex::new(None),
        effort: std::sync::Mutex::new(None),
        context: std::sync::Mutex::new(None),
        events: Arc::new(tokio::sync::Mutex::new(receiver)),
    });
    {
        // 起動中の役割変更も取りこぼさないよう、変更 API と同じロックで登録する。
        let store = state.store();
        // 起動を待つ間に停止・削除されたセッションは登録しない。
        let current = store.get_thread(&thread.thread_id);
        if !matches!(&current, Ok(t) if t.status != acz_core_domain::ThreadStatus::Archived)
            || state
                .tokens
                .resolve(&session.control_token, state.tokens.now())
                .is_none()
        {
            drop(store);
            let _ = state
                .store()
                .set_agent_run_status(&session.run_id, AgentRunStatus::Stopped);
            std::thread::spawn(move || {
                let _ = session.adapter.shutdown(&session.handle);
            });
            return Err(ApiError::not_found("起動中にスレッドが停止しました"));
        }
        if thread.role == acz_core_domain::ThreadRole::Free
            && current?.role == acz_core_domain::ThreadRole::Coordinator
        {
            state.tokens.promote_current(
                &thread.thread_id,
                &session.control_token,
                state.tokens.now(),
            );
        }
        state.sessions.insert(&thread.thread_id, session.clone());
    }
    Ok(Prepared {
        session,
        resumed,
        forked: forking && resumed,
        resume_failed: had_previous && !resumed,
        launched: true,
    })
}

/// セッションを用意し、前のターンのあとに閉じていたら起動し直す。
async fn ready_session(
    state: &AppState,
    seq: i64,
    thread: &Thread,
    choice: &LaunchChoice,
    request: &SessionRequest,
) -> Result<Prepared, ApiError> {
    let prepared = ensure_session(state, thread, choice, request).await?;
    // 自動実行される予約では、すでに次の返信や承認要求が届いていても捨てない。
    if prepared
        .session
        .adapter
        .starts_automatically(&prepared.session.handle, seq)
    {
        return Ok(prepared);
    }
    let mut closed = false;
    {
        let mut events = prepared.session.events.lock().await;
        while let Ok(mut event) = events.try_recv() {
            prepared.session.observe_shell(&mut event).await;
            match event {
                Event::SessionClosed { .. } => closed = true,
                Event::SessionStarted {
                    native_session_id,
                    model,
                    effort,
                } => note_session(
                    state,
                    &thread.thread_id,
                    &prepared.session,
                    &native_session_id,
                    model,
                    effort,
                ),
                Event::Warning { message } => note_warning(state, &thread.thread_id, &message),
                Event::QuotaUpdate { snapshot } => state.accept_quota(snapshot),
                _ => {}
            }
        }
    }
    if !closed {
        return Ok(prepared);
    }
    state.tokens.revoke(&prepared.session.control_token);
    state
        .sessions
        .remove_if_same(&thread.thread_id, &prepared.session);
    let _ = state
        .store()
        .set_agent_run_status(&prepared.session.run_id, AgentRunStatus::Failed);
    ensure_session(state, thread, choice, request).await
}

/// スレッドのセッションを閉じ、子プロセスとその子孫を止める。
pub fn close_session(state: &AppState, thread_id: &str, status: AgentRunStatus) {
    let Some(session) = state.sessions.take(thread_id) else {
        return;
    };
    state.tokens.revoke(&session.control_token);
    let _ = state.store().set_agent_run_status(&session.run_id, status);
    // 止めるのに時間がかかることがあるので、呼び出し側を待たせない。
    std::thread::spawn(move || {
        let _ = session.adapter.cancel(&session.handle);
        let _ = session.adapter.shutdown(&session.handle);
    });
}

fn record_usage(state: &AppState, session: &ActiveSession, usage: &Usage) {
    let model = usage
        .model
        .clone()
        .or_else(|| {
            session
                .model
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
        })
        .or_else(|| {
            state
                .store()
                .get_agent_run(&session.run_id)
                .ok()
                .map(|run| run.model)
        })
        .unwrap_or_else(|| "default".into());
    let status = usage_status_for(
        usage.input_tokens,
        usage.output_tokens,
        usage.cache_read_tokens,
        usage.cache_write_tokens,
        usage.cost_usd,
    );
    // 不正な値は保存しない。報告が無かった欄は、無いまま残す。
    let keep = status == acz_core_domain::UsageStatus::Reported;
    let _ = state.store().record_usage(NewUsageRecord {
        run_id: session.run_id.clone(),
        model,
        input_tokens: usage.input_tokens.filter(|_| keep),
        output_tokens: usage.output_tokens.filter(|_| keep),
        cache_read_tokens: usage.cache_read_tokens.filter(|_| keep),
        cache_write_tokens: usage.cache_write_tokens.filter(|_| keep),
        cost_usd: usage.cost_usd.filter(|_| keep),
        status,
    });
}

/// 許可の要求を承認の入口に通し、結論をプロバイダへ返す。
fn handle_approval(
    state: &AppState,
    thread_id: &str,
    session: &Arc<ActiveSession>,
    request_id: String,
    tool_name: String,
    input: Value,
    intent: ToolIntent,
) {
    let state = state.clone();
    let thread_id = thread_id.to_string();
    let session = session.clone();
    // イベント列のこの時点で起点を固定する。次の通知と承認タスクの競合を避ける。
    let requests = tool_requests(
        &intent,
        &mut session.shell.lock().unwrap_or_else(|p| p.into_inner()),
    );
    tokio::spawn(async move {
        let request = match requests {
            Some(requests) => GateRequest::Rules(requests),
            None => GateRequest::Unreadable { tool_name, input },
        };
        let outcome = state
            .request_permission(&thread_id, Some(&session.run_id), request)
            .await;
        let response = match outcome {
            Ok(ToolOutcome::Allowed { .. }) => ApprovalResponse::Allow,
            Ok(ToolOutcome::Denied { reason, .. }) => ApprovalResponse::Deny {
                reason: Some(reason),
            },
            Err(_) => ApprovalResponse::Deny {
                reason: Some("許可を確かめられませんでした".into()),
            },
        };
        if !matches!(response, ApprovalResponse::Allow)
            && let ToolIntent::Shell {
                cwd: ShellOrigin::Tracked { call_id },
                ..
            } = intent
        {
            session
                .shell
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .retain_alternatives(call_id.as_deref());
        }
        let _ = blocking(move || {
            session
                .adapter
                .respond_approval(&session.handle, &request_id, response)
        })
        .await;
    });
}

fn note_session(
    state: &AppState,
    thread_id: &str,
    session: &ActiveSession,
    native_session_id: &str,
    model: Option<String>,
    effort: Option<String>,
) {
    let _ =
        state
            .store()
            .set_agent_run_session(&session.run_id, native_session_id, model.as_deref());
    if model.is_some() {
        *session.model.lock().unwrap_or_else(|p| p.into_inner()) = model;
    }
    if effort.is_some() {
        *session.effort.lock().unwrap_or_else(|p| p.into_inner()) = effort;
    }
    // いまのモデルと努力度を、画面へ知らせる。
    state.publish_status(thread_id);
}

/// プロバイダからの警告を、スレッドの記録に残す。
fn note_warning(state: &AppState, thread_id: &str, message: &str) {
    let _ = threads::append_event(
        state,
        thread_id,
        event_kind::SYSTEM_NOTICE,
        json!({ "text": message, "level": "warning" }),
    );
}

/// 1 回のターンの終わり方。
#[derive(Debug, Clone, Copy, Default)]
struct TurnEnd {
    completed: bool,
    /// セッションが閉じて終わったか。
    closed: bool,
    /// プロバイダから何か（文章、ツールの実行、許可の要求）が届いたか。
    produced: bool,
    limited: bool,
}

/// 実行中の入力の送信結果を確定する。
pub(crate) async fn deliver(
    state: &AppState,
    thread_id: &str,
    event: &ThreadEvent,
    now: bool,
) -> &'static str {
    let seq = event.seq;
    let mut input = TurnInput {
        text: input_text(event),
        attachments: crate::attachments::of_event(state, event),
    };
    let mut outcome = "queued";
    if let Some(session) = state.sessions.get(thread_id)
        && crate::instructions::apply(state, thread_id, &mut input.text).is_ok()
    {
        let first = state.runtimes.snapshot(thread_id).queued == 1;
        let result = blocking(move || {
            let id = uuid::Uuid::new_v4().to_string();
            if now {
                session.adapter.steer(&session.handle, input, &id)
            } else {
                session
                    .adapter
                    .stage(&session.handle, input, seq, &id, first)
            }
        })
        .await;
        match result {
            Ok(Ok(true)) => outcome = if now { "steered" } else { "staged" },
            Ok(Ok(false)) => {}
            _ if now => {
                note_warning(
                    state,
                    thread_id,
                    "即時送信の受信を確認できません。重複を避けるため再送していません。",
                );
                outcome = "unknown";
            }
            _ => {}
        }
    }
    state.runtimes.resolve_delivery(
        thread_id,
        seq,
        matches!(outcome, "steered" | "unknown"),
        now,
    );
    state.publish_status(thread_id);
    outcome
}

async fn run_one(
    state: &AppState,
    thread_id: &str,
    session: &Arc<ActiveSession>,
    input: TurnInput,
    seq: i64,
    owner: i64,
) -> Result<TurnEnd, ApiError> {
    let mut events = session.events.clone().lock_owned().await;
    let mut input = input;
    crate::instructions::apply(state, thread_id, &mut input.text)?;
    {
        let session = session.clone();
        let sent =
            blocking(move || session.adapter.send_staged(&session.handle, input, seq)).await?;
        if sent.is_err() {
            // 送れないのは、相手がすでに閉じているとき。
            return Ok(TurnEnd {
                closed: true,
                ..TurnEnd::default()
            });
        }
    }
    let _ = state
        .store()
        .set_agent_run_status(&session.run_id, AgentRunStatus::Running);

    let mut end = TurnEnd::default();
    use threads::Boundary;
    let mut usage_reported = false;

    let mut deadline = None;
    let flush = |boundary| threads::flush_reply(state, thread_id, owner, boundary);
    loop {
        // 使用量等の通知が続いても、最後の本文からの時間で確定する。
        let event = match deadline {
            None => events.recv().await,
            Some(at) => match tokio::time::timeout_at(at, events.recv()).await {
                Ok(event) => event,
                Err(_) => {
                    flush(Boundary::Quiet)?;
                    deadline = None;
                    continue;
                }
            },
        };
        let Some(mut event) = event else {
            end.closed = true;
            break;
        };
        session.observe_shell(&mut event).await;
        match event {
            Event::StreamGap => {}
            Event::SessionStarted {
                native_session_id,
                model,
                effort,
            } => note_session(state, thread_id, session, &native_session_id, model, effort),
            Event::Warning { message } => note_warning(state, thread_id, &message),
            Event::QuotaUpdate { snapshot } => state.accept_quota(snapshot),
            Event::TextDelta { text } => {
                end.produced = true;
                state.runtimes.with_draft(thread_id, |draft, active| {
                    if active != Some(owner) {
                        return;
                    }
                    let offset = draft.offset;
                    draft.offset += text.encode_utf16().count();
                    draft.text.push_str(&text);
                    draft.speaker = session.adapter.speaker().to_owned();
                    state.publish(ServerEvent::ThreadDelta {
                        thread_id: thread_id.to_string(),
                        generation: draft.generation,
                        offset,
                        text,
                    });
                });
                deadline = Some(tokio::time::Instant::now() + Duration::from_secs(15));
            }
            Event::ToolCall {
                shell: _,
                call_id,
                name,
                input,
            } => {
                end.produced = true;
                flush(Boundary::Intermediate)?;
                deadline = None;
                threads::append_event(
                    state,
                    thread_id,
                    event_kind::TOOL_CALL,
                    json!({ "call_id": call_id, "name": name, "input": input }),
                )?;
            }
            Event::ToolResult {
                call_id,
                output,
                is_error,
            } => {
                flush(Boundary::Intermediate)?;
                deadline = None;
                threads::append_event(
                    state,
                    thread_id,
                    event_kind::TOOL_RESULT,
                    json!({ "call_id": call_id, "output": output, "is_error": is_error }),
                )?;
            }
            Event::ApprovalRequest {
                request_id,
                tool_name,
                input,
                intent,
            } => {
                end.produced = true;
                flush(Boundary::Intermediate)?;
                deadline = None;
                handle_approval(
                    state, thread_id, session, request_id, tool_name, input, intent,
                );
            }
            Event::ContextUpdate { context } => {
                *session.context.lock().unwrap_or_else(|p| p.into_inner()) = context;
                state.publish_status(thread_id);
            }
            Event::UsageUpdate { usage } => {
                usage_reported = true;
                record_usage(state, session, &usage);
            }
            Event::Compaction { phase } => {
                use acz_provider_traits::CompactionPhase::*;
                flush(Boundary::Intermediate)?;
                deadline = None;
                let text = match phase {
                    Started => "コンテキストの圧縮を開始しました。",
                    Completed => "コンテキストの圧縮が完了しました。",
                    Failed => "コンテキストの圧縮に失敗しました。",
                };
                threads::append_event(
                    state,
                    thread_id,
                    event_kind::SYSTEM_NOTICE,
                    json!({"text":text, "compaction":phase, "provider":session.provider,
                           "level": if phase == Failed {"warning"} else {"info"}}),
                )?;
            }
            Event::RateLimitReached { signal } => {
                if end.limited {
                    continue;
                }
                end.limited = true;
                end.produced = true;
                let (policy, limit_seq) = {
                    let mut store = state.store();
                    let seq = store.record_limit(
                        thread_id,
                        &session.run_id,
                        json!({
                            "provider": session.provider,
                            "message": signal.message,
                            "resets_at_ms": signal.resets_at_ms,
                            "run_id": session.run_id,
                        }),
                    )?;
                    (store.resume_policy(thread_id)?, seq)
                };
                state.publish(ServerEvent::ThreadEvent {
                    thread_id: thread_id.into(),
                    seq: limit_seq,
                    kind: event_kind::RATE_LIMIT_REACHED.into(),
                });
                state.publish(ServerEvent::ThreadRateLimited {
                    thread_id: thread_id.to_string(),
                    provider: session.provider.clone(),
                });
                if policy.action.as_deref() == Some("auto_resume") {
                    crate::resume::schedule(
                        state,
                        thread_id,
                        &session.provider,
                        policy,
                        signal.resets_at_ms,
                    )
                    .await?;
                } else if policy.action.as_deref() != Some("manual") {
                    handoff::schedule_auto_fallback(state, thread_id, &session.provider);
                }
            }
            Event::TurnCompleted { stop_reason } => {
                end.completed = stop_reason == acz_provider_traits::TurnStopReason::EndTurn;
                break;
            }
            Event::SessionClosed { .. } => {
                end.closed = true;
                break;
            }
        }
    }
    // 途中のツール呼び出し前に表示した返信を完了点にしない。
    let final_seq = flush(Boundary::End)?;
    if end.completed
        && !end.limited
        && state.runtimes.snapshot(thread_id).queued == 0
        && let Some(seq) = final_seq
        && let Some(turn) = session.adapter.last_completed_turn_id(&session.handle)
    {
        state
            .store()
            .save_history_point(seq, &session.run_id, &turn)?;
    }
    // 使用量が 1 件も無かったターンは、「報告なし」として記録する。
    // 何も返さずに閉じたセッションには、数える使用量が無い。
    if !usage_reported && (end.produced || !end.closed) {
        record_usage(state, session, &Usage::default());
    }
    Ok(end)
}

/// ターンが終わったあとの、実行の記録とセッションの後始末。
fn settle(state: &AppState, thread_id: &str, session: &Arc<ActiveSession>, end: TurnEnd) {
    // 閉じたセッションの遅い通知で、再接続後の状態を変えない。
    if state
        .sessions
        .get(thread_id)
        .is_some_and(|current| !Arc::ptr_eq(&current, session))
    {
        return;
    }
    // 止められた、または切替のために閉じたスレッドの実行は、閉じた側が状態を決めている。
    let snapshot = state.runtimes.snapshot(thread_id);
    let stopped = snapshot.stopped;
    let switching = state.take_switching(thread_id);
    if end.completed && !end.limited && !stopped && !switching && snapshot.queued == 0 {
        threads::notify_parent(state, thread_id, None);
    }
    if stopped {
        let _ = state
            .store()
            .set_agent_run_status(&session.run_id, AgentRunStatus::Stopped);
    }
    if end.closed {
        state.sessions.remove_if_same(thread_id, session);
        if !stopped && !switching {
            state.tokens.revoke(&session.control_token);
            if end.limited {
                return;
            }
            let _ = state
                .store()
                .set_agent_run_status(&session.run_id, AgentRunStatus::Failed);
            let _ = threads::append_event(
                state,
                thread_id,
                event_kind::SYSTEM_NOTICE,
                json!({ "text": "プロバイダのセッションが終了しました。" }),
            );
        }
    } else if end.completed && !end.limited && !stopped && !switching {
        let _ = state.store().complete_turn(thread_id, &session.run_id);
    } else if !end.limited && !stopped && !switching {
        let _ = state
            .store()
            .set_agent_run_status(&session.run_id, AgentRunStatus::Idle);
    }
}

/// 入力のイベントから、プロバイダへ渡す文章を作る。
fn input_text(event: &ThreadEvent) -> String {
    let payload = &event.payload_json;
    match event.kind.as_str() {
        event_kind::QUESTION_ANSWERED => format!(
            "問い「{}」への回答:\n{}",
            payload["title"].as_str().unwrap_or_default(),
            serde_json::to_string_pretty(&payload["resolution"]).unwrap_or_default()
        ),
        _ => {
            let text = payload["text"].as_str().unwrap_or_default();
            if crate::resume::is_auto_resume(event) {
                return format!("ACZ からの自動再開です。\n{text}");
            }
            // ピアからの発言には、誰からのものかと、返事の送り先を添える。
            if payload["speaker"]
                .as_str()
                .is_some_and(|s| s.starts_with(threads::CHILD_PREFIX))
            {
                return format!("子ワーカーからの自動通知です。\n{text}");
            }
            match payload["speaker"]
                .as_str()
                .and_then(|speaker| speaker.strip_prefix(threads::PEER_PREFIX))
            {
                Some(title) => format!(
                    "スレッド「{title}」からのメッセージ（返信先 thread: {}）:\n{text}",
                    payload["from_thread_id"].as_str().unwrap_or_default()
                ),
                None => text.to_string(),
            }
        }
    }
}

/// 新しいセッションの最初の入力に添える、一時ファイルの置き場所の案内。
///
/// 環境変数だけでは、エージェントは置き場所があることに気付かない。前のセッションの続きから
/// 始めたときは、すでに伝えてあるので添えない。置き場所が無ければ、空の文字列。
fn scratch_note(state: &AppState, thread_id: &str, prepared: &Prepared) -> String {
    if !prepared.launched || (prepared.resumed && !prepared.forked) {
        return String::new();
    }
    match state.scratch_dir_of(thread_id) {
        Some(dir) => format!(
            "\n\n---\n（ACZ からの案内: 一時ファイル（使い捨てのスクリプト、確認用のデータなど）は、\
             このスレッド専用のフォルダ {} に置いてください。環境変数 {SCRATCH_ENV} でも参照できます。\
             作業フォルダの外ですが、確認なしで読み書きと削除ができ、中身はセッションをまたいで残ります。）",
            dir.display()
        ),
        None => String::new(),
    }
}

/// 引継ぎの文章を組み立てて記録し、その文章を返す。
async fn inject_handoff(
    state: &AppState,
    thread: &Thread,
    session: &Arc<ActiveSession>,
    from_provider: &str,
    mode: PacketMode,
    fallback: bool,
    until_seq: Option<i64>,
) -> Result<String, ApiError> {
    let packet = {
        let (state, thread) = (state.clone(), thread.clone());
        let (from, to) = (from_provider.to_string(), session.provider.clone());
        blocking(move || handoff::build_packet_until(&state, &thread, &from, &to, mode, until_seq))
            .await?
    };
    threads::append_event(
        state,
        &thread.thread_id,
        event_kind::HANDOFF_INJECTED,
        json!({
            "from_provider": from_provider,
            "to_provider": session.provider,
            "run_id": session.run_id,
            "mode": mode.as_str(),
            // 続きからの再開に失敗して、全体の引継ぎに切り替えたか。
            "fallback": fallback,
            "estimated_tokens": packet.estimated_tokens,
            "bytes": packet.bytes,
            "omitted": packet.omitted,
            "included_turns": packet.included_turns,
            "packet": packet.text,
        }),
    )?;
    Ok(packet.text)
}

/// プロバイダを切り替えた直後の入力を処理する。
///
/// 切替先のプロバイダに前のセッションが残っていれば、続きから始めて、離れていた間の出来事
/// だけを渡す。続きから始められなければ、状況の全体を渡す。
async fn drive_handoff(
    state: &AppState,
    thread: &Thread,
    event: &ThreadEvent,
    choice: &LaunchChoice,
) -> Result<(), ApiError> {
    let thread_id = &thread.thread_id;
    let payload = &event.payload_json;
    let from_provider = payload["from_provider"].as_str().unwrap_or_default();
    let mut request = SessionRequest {
        handoff_from: payload["from_run_id"].as_str().map(str::to_string),
        fresh_only: false,
        fork_point: None,
    };

    let prepared = ready_session(state, 0, thread, choice, &request).await?;
    let since = handoff::last_seen_seq(state, thread_id, &choice.provider);
    let mode = match (prepared.resumed, since) {
        (true, Some(since_seq)) => PacketMode::Delta { since_seq },
        _ => PacketMode::Full,
    };
    let text = inject_handoff(
        state,
        thread,
        &prepared.session,
        from_provider,
        mode,
        false,
        None,
    )
    .await?;
    let text = format!("{text}{}", scratch_note(state, thread_id, &prepared));
    let end = run_one(
        state,
        thread_id,
        &prepared.session,
        TurnInput::text(text),
        0,
        event.seq,
    )
    .await?;

    // 続きから始めたはずのセッションが何も返さずに閉じたら、全体の引継ぎでやり直す。
    let resume_failed = matches!(mode, PacketMode::Delta { .. })
        && end.closed
        && !end.produced
        && !state.runtimes.snapshot(thread_id).stopped;
    if !resume_failed {
        settle(state, thread_id, &prepared.session, end);
        return Ok(());
    }
    state.tokens.revoke(&prepared.session.control_token);
    state.sessions.remove_if_same(thread_id, &prepared.session);
    let _ = state
        .store()
        .set_agent_run_status(&prepared.session.run_id, AgentRunStatus::Failed);
    request.fresh_only = true;
    let fresh = ready_session(state, 0, thread, choice, &request).await?;
    let text = inject_handoff(
        state,
        thread,
        &fresh.session,
        from_provider,
        PacketMode::Full,
        true,
        None,
    )
    .await?;
    let text = format!("{text}{}", scratch_note(state, thread_id, &fresh));
    let end = run_one(
        state,
        thread_id,
        &fresh.session,
        TurnInput::text(text),
        0,
        event.seq,
    )
    .await?;
    settle(state, thread_id, &fresh.session, end);
    Ok(())
}

/// 1 件の入力を処理する。
async fn drive(
    state: &AppState,
    thread_id: &str,
    seq: i64,
    choice: &LaunchChoice,
) -> Result<(), ApiError> {
    let thread = crate::threads::writable(state, thread_id)?;
    let event = state
        .store()
        .read_events(thread_id, seq, seq, 1)?
        .into_iter()
        .next()
        .ok_or_else(|| ApiError::internal("入力のイベントがありません"))?;
    if event.kind == event_kind::PROVIDER_SELECTED {
        return drive_handoff(state, &thread, &event, choice).await;
    }
    let mut request = SessionRequest::default();
    if state.sessions.get(thread_id).is_none() {
        request.fork_point = crate::rewind::fork_point(state, thread_id, &choice.provider)?;
    }
    let prepared = ready_session(state, seq, &thread, choice, &request).await?;
    let input = TurnInput {
        text: input_text(&event),
        attachments: crate::attachments::of_event(state, &event),
    };

    // 巻き戻しや分岐のあとで、新しいセッションから始めるときは、残した記録から組み立てた
    // 状況を、入力の前に添える。前のセッションの続きから始められたなら、添えない。
    let restart = (prepared.launched && !prepared.resumed)
        .then(|| crate::rewind::pending_restart(state, thread_id))
        .flatten();
    // 同じプロバイダを再開するときも、以前の子を新規に起動し直さないよう案内する。
    let recovery_note = if prepared.launched
        && restart.is_none()
        && !prepared.resume_failed
        && thread.role == acz_core_domain::ThreadRole::Coordinator
        && !crate::agent_api::children_of(state, thread_id)?.is_empty()
    {
        "\n\n（ACZ の子スレッドがあります。新規起動の前に acz status で状態と題を確認し、既存の子に wait または send で接続してください。）"
    } else {
        ""
    };
    let first = match &restart {
        Some(marker) => {
            let from = marker.payload_json["provider"]
                .as_str()
                .unwrap_or(&choice.provider);
            with_packet(state, &thread, &prepared, from, false, &input, &event).await?
        }
        None if prepared.resume_failed => {
            with_packet(
                state,
                &thread,
                &prepared,
                &choice.provider,
                true,
                &input,
                &event,
            )
            .await?
        }
        None => TurnInput {
            text: format!(
                "{}{}{recovery_note}",
                input.text,
                scratch_note(state, thread_id, &prepared)
            ),
            attachments: input.attachments.clone(),
        },
    };
    if crate::resume::is_auto_resume(&event)
        && !crate::resume::still_current(state, thread_id, seq)?
    {
        return Ok(());
    }
    let end = run_one(state, thread_id, &prepared.session, first, seq, seq).await?;
    if prepared.forked && end.produced && !end.closed {
        threads::append_event(
            state,
            thread_id,
            event_kind::HISTORY_RESTORED,
            json!({"provider":choice.provider}),
        )?;
    }

    // 続きから始めたはずのセッションが何も返さずに閉じたら、新しいセッションに状況を渡して
    // やり直す。プロバイダ側のセッションが無くなっていても、会話を続けられる。
    if crate::resume::is_auto_resume(&event) && end.closed && !end.produced {
        crate::resume::launch_failed(state, thread_id, seq);
    }
    let resume_failed = !crate::resume::is_auto_resume(&event)
        && prepared.resumed
        && end.closed
        && !end.produced
        && !state.runtimes.snapshot(thread_id).stopped;
    if !resume_failed {
        settle(state, thread_id, &prepared.session, end);
        return Ok(());
    }
    state.tokens.revoke(&prepared.session.control_token);
    state.sessions.remove_if_same(thread_id, &prepared.session);
    let _ = state
        .store()
        .set_agent_run_status(&prepared.session.run_id, AgentRunStatus::Failed);
    request.fresh_only = true;
    let fresh = ready_session(state, 0, &thread, choice, &request).await?;
    let retry = with_packet(
        state,
        &thread,
        &fresh,
        &choice.provider,
        true,
        &input,
        &event,
    )
    .await?;
    let end = run_one(state, thread_id, &fresh.session, retry, 0, seq).await?;
    settle(state, thread_id, &fresh.session, end);
    Ok(())
}

/// 入力の前に、`event` より前の記録から組み立てた状況の全体を添える。
async fn with_packet(
    state: &AppState,
    thread: &Thread,
    prepared: &Prepared,
    from_provider: &str,
    fallback: bool,
    input: &TurnInput,
    event: &ThreadEvent,
) -> Result<TurnInput, ApiError> {
    let packet = inject_handoff(
        state,
        thread,
        &prepared.session,
        from_provider,
        PacketMode::Full,
        fallback,
        Some(event.seq - 1),
    )
    .await?;
    let heading = if crate::resume::is_auto_resume(event) {
        "ACZ による自動再開"
    } else {
        "利用者からの新しい入力"
    };
    Ok(TurnInput {
        text: format!(
            "{packet}\n\n---\n\n# {heading}\n{}{}",
            input.text,
            scratch_note(state, &thread.thread_id, prepared)
        ),
        attachments: input.attachments.clone(),
    })
}

pub(crate) async fn run_turn(state: AppState, thread_id: String, seq: i64, choice: LaunchChoice) {
    state.publish_status(&thread_id);
    if let Err(error) = drive(&state, &thread_id, seq, &choice).await
        && !crate::resume::launch_failed(&state, &thread_id, seq)
    {
        let _ = threads::append_event(
            &state,
            &thread_id,
            event_kind::SYSTEM_NOTICE,
            json!({
                "text": "プロバイダを実行できませんでした。",
                "error": error.body.get("error"),
                "detail": error.body.get("message"),
            }),
        );
    }
    state.runtimes.finish_if_current(&thread_id, Some(seq));
    state.publish_status(&thread_id);
    // ターンのあとは、編集中のファイルが変わっていることが多い。
    crate::workspace::refresh_conflicts_soon(&state);
}

/// 実行を進める係を動かす。有効なプロバイダが無ければ、何もしない。
pub fn spawn_driver(state: AppState) -> JoinHandle<()> {
    tokio::spawn(async move {
        if state.providers.is_empty() {
            return;
        }
        loop {
            // 状態の変化を待ち受けてから調べることで、調べたあとの変化を取りこぼさない。
            let changed = state.runtimes.changed();
            tokio::pin!(changed);
            changed.as_mut().enable();
            for thread_id in state.runtimes.ready_threads() {
                // 使えるプロバイダが決まらないスレッドの入力は、積んだままにする。
                let Some(choice) = launch_choice(&state, &thread_id) else {
                    continue;
                };
                if let Some(seq) = state.runtimes.begin_turn(&thread_id) {
                    tokio::spawn(run_turn(state.clone(), thread_id, seq, choice));
                }
            }
            // 変化の知らせを逃しても進めるよう、間を置いて調べ直す。
            let _ = tokio::time::timeout(Duration::from_secs(5), changed).await;
        }
    })
}

#[test]
fn acp_commands_reach_the_tool_rules() {
    use acz_tool_rules::{EvalContext, ToolRuleEngine, Verdict, rule};

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("work");
    let data = dir.path().join("app-data");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&data).unwrap();
    let ctx = EvalContext::new(&root).with_data_root(&data);
    let engine = ToolRuleEngine::default();
    let evaluate = |input: Value| {
        let intent = acz_provider_acp::intent_of(&json!({
            "kind":"execute", "rawInput":{"CommandLine":input}
        }));
        let requests = tool_requests(&intent, &mut ShellLocation::new(ctx.clone(), false)).unwrap();
        assert_eq!(requests.len(), 1);
        engine.evaluate(&ctx, &requests[0])
    };
    assert_eq!(evaluate(json!("git status")).verdict, Verdict::Allow);
    for (input, expected, verdict) in [
        (
            json!(["git", "push"]),
            rule::GIT_PUSH_FORBIDDEN,
            Verdict::Deny,
        ),
        (
            json!("rm -rf build"),
            rule::DESTRUCTIVE_DELETE,
            Verdict::RequireApproval,
        ),
        (
            json!("sqlite3 ../app-data/main.sqlite3 .tables"),
            rule::DATA_ACCESS,
            Verdict::Deny,
        ),
    ] {
        let decision = evaluate(input);
        assert_eq!(decision.verdict, verdict);
        assert!(
            decision.hits.iter().any(|hit| hit.rule == expected),
            "{decision:?}"
        );
    }
}

#[test]
fn late_settle_cannot_retire_the_replacement_session() {
    use acz_provider_claude::{ClaudeAdapter, ClaudeConfig};
    use acz_provider_traits::SessionHandle;
    let state = AppState::new(acz_storage::Store::open_in_memory().unwrap());
    let make = |id: &str| {
        Arc::new(ActiveSession {
            shell: std::sync::Mutex::new(ShellLocation::new(EvalContext::new("."), false)),
            control_token: state
                .tokens
                .issue("t", acz_core_domain::ThreadRole::Worker, 0, 100),
            provider: "fake".into(),
            adapter: Arc::new(ClaudeAdapter::new(ClaudeConfig {
                program: "unused".into(),
                model: None,
                effort: None,
            })),
            handle: SessionHandle { id: id.into() },
            run_id: id.into(),
            model: Default::default(),
            effort: Default::default(),
            context: Default::default(),
            events: Arc::new(tokio::sync::Mutex::new(
                tokio::sync::mpsc::unbounded_channel().1,
            )),
        })
    };
    let old = make("old");
    state.sessions.insert("t", old.clone());
    close_session(&state, "t", AgentRunStatus::Stopped);
    assert!(state.tokens.resolve(&old.control_token, 1).is_none());
    let new = make("new");
    state.sessions.insert("t", new.clone());
    settle(
        &state,
        "t",
        &old,
        TurnEnd {
            closed: true,
            ..Default::default()
        },
    );
    assert!(Arc::ptr_eq(&state.sessions.get("t").unwrap(), &new));
    assert!(state.tokens.resolve(&new.control_token, 1).is_some());
}
