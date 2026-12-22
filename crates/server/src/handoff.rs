//! プロバイダの切替と、引継ぎパケットの材料集め。
//!
//! 引継ぎの文章は、切替元のプロバイダに要約させず、保存してある記録、作業場所の Git の状態、
//! 作業管理の文脈から組み立てる。

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use acz_core_domain::handoff::{
    AttachmentKind, HandoffInput, HandoffLimits, HandoffPacket, HandoffTurn, build_delta,
    build_handoff,
};
use acz_core_domain::{AgentRunStatus, ApprovalKind, Thread, ThreadEvent, event_kind};
use acz_workspace_git::{GitCli, WorkspaceVcs};
use axum::http::StatusCode;
use serde_json::{Value, json};

use crate::driver::{close_session, launch_choice};
use crate::error::ApiError;
use crate::providers::LaunchChoice;
use crate::state::AppState;
use crate::threads;

/// 引継ぎの材料として読む、直近のイベントの数。
const EVENTS_TO_READ: i64 = 3000;
/// 自動で切り替えるまでの猶予の既定（秒）。
const DEFAULT_GRACE_SECONDS: f64 = 10.0;

/// プロジェクトの設定のうち、引継ぎと切替に関わる部分。
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectPolicy {
    /// 利用上限に達したとき、次のプロバイダへ自動で切り替えるか。既定は切り替えない。
    pub auto_fallback: bool,
    /// 自動で切り替える先の順番。
    pub fallback_order: Vec<String>,
    pub grace: Duration,
    pub limits: HandoffLimits,
}

fn strings(value: &Value) -> Vec<String> {
    value
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_string)
        .collect()
}

/// スレッドが属するプロジェクトの設定を読む。
pub fn project_policy(state: &AppState, thread: &Thread) -> ProjectPolicy {
    let config = state
        .store()
        .get_project(&thread.project_id)
        .map(|project| project.config_json)
        .unwrap_or(Value::Null);
    let grace = config["fallback_grace_seconds"]
        .as_f64()
        .unwrap_or(DEFAULT_GRACE_SECONDS)
        .clamp(0.0, 600.0);
    ProjectPolicy {
        auto_fallback: config["auto_fallback"].as_bool().unwrap_or(false),
        fallback_order: strings(&config["fallback_order"]),
        grace: Duration::from_secs_f64(grace),
        limits: match config["handoff_max_tokens"].as_u64() {
            Some(max) => HandoffLimits::with_max_tokens(max as usize),
            None => HandoffLimits::default(),
        },
    }
}

/// 引継ぎパケットの種類。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PacketMode {
    /// 状況の全体を伝える。
    Full,
    /// 相手が覚えている会話の続きとして、この番号より後の出来事だけを伝える。
    Delta { since_seq: i64 },
}

impl PacketMode {
    pub fn as_str(self) -> &'static str {
        match self {
            PacketMode::Full => "full",
            PacketMode::Delta { .. } => "delta",
        }
    }
}

fn text_of(value: &Value, key: &str) -> String {
    value[key].as_str().unwrap_or_default().to_string()
}

fn compact(value: &Value, max_chars: usize) -> String {
    threads::summarize(&value.to_string(), max_chars)
}

/// ツールの出力を、文章として取り出す。
fn output_text(output: &Value) -> String {
    match output {
        Value::String(text) => text.clone(),
        Value::Object(map) => map
            .get("output")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| output.to_string()),
        other => other.to_string(),
    }
}

/// 記録から、会話と、ツールの足跡を取り出す。
fn from_events(events: &[ThreadEvent], input: &mut HandoffInput) {
    let mut commands: HashMap<String, String> = HashMap::new();
    for event in events {
        let payload = &event.payload_json;
        match event.kind.as_str() {
            event_kind::USER_MESSAGE | event_kind::ASSISTANT_MESSAGE => {
                use crate::attachments::Category;
                let attachments = payload["attachments"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .map(
                        |meta| match crate::attachments::recorded(meta).map(|k| k.category) {
                            Some(Category::Image) => AttachmentKind::Image,
                            Some(Category::Audio) => AttachmentKind::Audio,
                            Some(Category::Video) => AttachmentKind::Video,
                            Some(Category::Pdf | Category::Office) => AttachmentKind::Document,
                            Some(Category::Text) => AttachmentKind::Text,
                            None => AttachmentKind::Other,
                        },
                    )
                    .collect();
                input.turns.push(HandoffTurn {
                    seq: event.seq,
                    speaker: text_of(payload, "speaker"),
                    text: text_of(payload, "text"),
                    attachments,
                });
            }
            event_kind::QUESTION_ANSWERED => {
                let line = format!(
                    "問い「{}」への回答: {}",
                    text_of(payload, "title"),
                    compact(&payload["resolution"], 300)
                );
                input.recent_decisions.push(line.clone());
                input.turns.push(HandoffTurn {
                    seq: event.seq,
                    speaker: "user".into(),
                    text: line,
                    attachments: Vec::new(),
                });
            }
            event_kind::TOOL_CALL => {
                if let Some(command) = payload["input"]["command"].as_str() {
                    commands.insert(text_of(payload, "call_id"), command.to_string());
                }
            }
            event_kind::TOOL_RESULT => {
                let Some(command) = commands.get(&text_of(payload, "call_id")) else {
                    continue;
                };
                if payload["is_error"] == true && !input.failed_commands.contains(command) {
                    input.failed_commands.push(command.clone());
                }
                if command.contains("test") {
                    input.test_output = Some(output_text(&payload["output"]));
                }
            }
            _ => {}
        }
    }
    // 古いものを落として、直近のものだけを残す。
    let keep = |items: &mut Vec<String>, count: usize| {
        let extra = items.len().saturating_sub(count);
        items.drain(..extra);
    };
    keep(&mut input.recent_decisions, 3);
    keep(&mut input.failed_commands, 5);
}

/// 接続先は永続的な親子関係から判定する。別の統括の子は渡さない。
fn parallel_children(state: &AppState, parent: &Thread) -> Vec<String> {
    if parent.role != acz_core_domain::ThreadRole::Coordinator {
        return vec![];
    }
    let Ok(mut children) = crate::agent_api::children_of(state, &parent.thread_id) else {
        return vec!["子の状態は未取得。acz status で確認してください。".into()];
    };
    if children.is_empty() {
        return vec![];
    }
    let mut lines = vec!["既存の子を acz status で確認し、wait で返信を読み、必要な場合だけ send で再開してください。".into()];
    // 文章量の上限に当たる場合は、進行中の子と新しい子を優先する。
    children.reverse();
    children.sort_by_cached_key(|child| {
        (
            child.status == acz_core_domain::ThreadStatus::Archived,
            state.runtimes.snapshot(&child.thread_id).is_quiescent(),
        )
    });
    for child in children {
        let id = &child.thread_id;
        let open = state
            .store()
            .open_approvals_of(id)
            .ok()
            .map(|items| items.len());
        let Some(n) = open else {
            lines.push(format!("子 {id} 状態未取得"));
            continue;
        };
        let runtime = state.runtimes.snapshot(id);
        let info = crate::agent_api::recovery(state, &child, n);
        lines.push(format!(
            "子 {id} 題 {} 状態 {} 処理待ち {} 承認待ち {n} 次の操作 {}",
            threads::summarize(&child.title, 120),
            json!(runtime.activity(n)),
            runtime.queued,
            info["next"]
        ));
    }
    lines
}

/// 引継ぎパケットの材料を集める。Git を呼ぶので、止まってもよい場所から呼ぶこと。
/// 巻き戻しで取り消した記録は、材料にしない。
pub fn gather(state: &AppState, thread: &Thread, from: &str, to: &str) -> HandoffInput {
    gather_until(state, thread, from, to, None)
}

/// `until_seq` を指定すると、その番号までの記録だけを材料にする（これから渡す入力そのものを、
/// 会話に重ねて載せないため）。
pub fn gather_until(
    state: &AppState,
    thread: &Thread,
    from: &str,
    to: &str,
    until_seq: Option<i64>,
) -> HandoffInput {
    let mut input = HandoffInput {
        from_provider: from.to_string(),
        to_provider: to.to_string(),
        cwd: thread.cwd.clone(),
        parallel: parallel_children(state, thread),
        first_seq: 1,
        ..HandoffInput::default()
    };
    {
        let store = state.store();
        if let Ok(Some((first, _))) = store.event_seq_range(&thread.thread_id) {
            input.first_seq = first;
        }
        if let Ok(events) = store.read_recent_events(&thread.thread_id, EVENTS_TO_READ) {
            let discarded = crate::rewind::discarded_ranges(&store, &thread.thread_id);
            let until = until_seq.unwrap_or(i64::MAX);
            let events: Vec<ThreadEvent> = events
                .into_iter()
                .filter(|event| {
                    event.seq <= until && !crate::rewind::is_discarded(&discarded, event.seq)
                })
                .collect();
            from_events(&events, &mut input);
        }
        if let Ok(open) = store.open_approvals_of(&thread.thread_id) {
            input.open_items = open
                .iter()
                .map(|item| {
                    let kind = match item.kind {
                        ApprovalKind::Question => "問い",
                        ApprovalKind::ToolPermission => "ツールの許可",
                    };
                    format!("{kind}: {}", text_of(&item.payload_json, "title"))
                })
                .collect();
        }
    }
    if std::path::Path::new(&thread.cwd).is_dir() {
        let git = GitCli::new(&thread.cwd);
        input.branch = git.current_branch().ok().flatten();
        // 同じリポジトリの公開された Git メタデータだけを読む。他の作業場所に入らない。
        if let Ok(trees) = git.worktrees() {
            let mut jobs = trees
                .into_iter()
                .filter_map(|tree| {
                    let branch = tree.branch?;
                    let work = branch.strip_prefix("work/")?;
                    if work.is_empty() || input.branch.as_deref() == Some(&branch) {
                        return None;
                    }
                    let head = tree
                        .head
                        .as_deref()
                        .and_then(|s| s.get(..12))
                        .unwrap_or("未取得");
                    Some(format!(
                        "{} HEAD {head} {}",
                        threads::summarize(&branch, 96),
                        threads::summarize(&tree.path, 240)
                    ))
                })
                .peekable();
            if jobs.peek().is_some() {
                input.parallel.push("同じリポジトリの作業場所（稼働・完了は未確認）。全件は git worktree list で確認してください。".into());
                input.parallel.extend(jobs.take(32));
            }
        }
        input.git_status = git.status_short().unwrap_or_default();
        input.git_diff_stat = git.diff_stat().unwrap_or_default();
        input.recent_commits = git.recent_commits(5);
        input.changed_files = git
            .status()
            .map(|files| files.into_iter().map(|file| file.path).collect())
            .unwrap_or_default();
    }
    input
}

/// 引継ぎパケットを作る。
pub fn build_packet(
    state: &AppState,
    thread: &Thread,
    from: &str,
    to: &str,
    mode: PacketMode,
) -> HandoffPacket {
    build_packet_until(state, thread, from, to, mode, None)
}

/// 引継ぎパケットを、`until_seq` までの記録から作る。
pub fn build_packet_until(
    state: &AppState,
    thread: &Thread,
    from: &str,
    to: &str,
    mode: PacketMode,
    until_seq: Option<i64>,
) -> HandoffPacket {
    let input = gather_until(state, thread, from, to, until_seq);
    let limits = project_policy(state, thread).limits;
    match mode {
        PacketMode::Full => build_handoff(&input, limits),
        PacketMode::Delta { since_seq } => build_delta(&input, since_seq, limits),
    }
}

/// 指定したプロバイダから離れたときの、最後のイベントの番号。離れたことが無ければ `None`。
pub fn last_seen_seq(state: &AppState, thread_id: &str, provider: &str) -> Option<i64> {
    let events = state
        .store()
        .read_recent_events(thread_id, EVENTS_TO_READ)
        .ok()?;
    events
        .iter()
        .rev()
        .filter(|event| event.kind == event_kind::PROVIDER_SELECTED)
        .find(|event| event.payload_json["from_provider"] == provider)
        .and_then(|event| event.payload_json["from_last_seq"].as_i64())
}

/// 自動の切替の予約。スレッドごとに世代を数え、予約のあとで世代が進んでいたら取りやめる。
#[derive(Default)]
pub struct Fallbacks {
    generations: Mutex<HashMap<String, u64>>,
    pending: Mutex<HashMap<String, u64>>,
}

impl Fallbacks {
    fn bump(&self, thread_id: &str) -> u64 {
        let mut generations = self.generations.lock().unwrap_or_else(|p| p.into_inner());
        let generation = generations.entry(thread_id.to_string()).or_insert(0);
        *generation += 1;
        *generation
    }

    fn reserve(&self, thread_id: &str) -> u64 {
        let generation = self.bump(thread_id);
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(thread_id.to_string(), generation);
        generation
    }

    /// 予約を取りやめる。予約があったなら `true`。
    pub fn cancel(&self, thread_id: &str) -> bool {
        self.bump(thread_id);
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(thread_id)
            .is_some()
    }

    /// 予約がまだ生きていれば、取り出す。
    fn take_if_current(&self, thread_id: &str, generation: u64) -> bool {
        let mut pending = self.pending.lock().unwrap_or_else(|p| p.into_inner());
        if pending.get(thread_id) == Some(&generation) {
            pending.remove(thread_id);
            true
        } else {
            false
        }
    }

    pub fn is_pending(&self, thread_id: &str) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .contains_key(thread_id)
    }
}

/// プロバイダはそのままで、モデルと努力度を変える。
///
/// いまのセッションを閉じて、指定を記録する。次の入力で、同じ会話の続きから、新しい指定で
/// 始める。同じプロバイダの会話は続いているので、引継ぎの文章は渡さない。
fn reconfigure(state: &AppState, thread: &Thread, target: LaunchChoice) -> Result<Value, ApiError> {
    let thread_id = &thread.thread_id;
    // 役割の指定は、変えなければ引き継ぐ。
    let using_profile = launch_choice(state, thread_id).and_then(|using| using.profile);
    if state.runtimes.snapshot(thread_id).turn_active {
        state.mark_switching(thread_id);
    }
    close_session(state, thread_id, AgentRunStatus::Stopped);
    threads::append_event(
        state,
        thread_id,
        event_kind::PROVIDER_SELECTED,
        json!({
            "provider": target.provider,
            "model": target.model,
            "effort": target.effort,
            "profile": target.profile.clone().or_else(|| using_profile.clone()),
            "reason": "reconfigure",
            "handoff": false,
        }),
    )?;
    state.publish_status(thread_id);
    Ok(json!({
        "thread": threads::thread_view(state, thread),
        "handoff": false,
        "provider": target.provider,
    }))
}

/// スレッドのプロバイダを切り替える。
///
/// いまのセッションを閉じ、切替を記録して、引継ぎを次の入力として先頭に積む。
/// 引継ぎの文章は、新しいプロバイダを起動するときに組み立てる。
pub fn switch_provider(
    state: &AppState,
    thread: &Thread,
    target: LaunchChoice,
    reason: &str,
    profile: Option<&str>,
) -> Result<Value, ApiError> {
    let thread_id = &thread.thread_id;
    if !state.providers.contains(&target.provider) {
        return Err(ApiError::bad_request("有効になっていないプロバイダです"));
    }
    let using = launch_choice(state, thread_id);
    if let Some(using) = using
        .as_ref()
        .filter(|using| using.provider == target.provider)
    {
        if using.same_settings(&target) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "already_using",
                "すでにそのプロバイダを、同じモデルと努力度で使っています",
            ));
        }
        state.fallbacks.cancel(thread_id);
        return reconfigure(state, thread, target);
    }
    let current = using.map(|choice| choice.provider);
    state.fallbacks.cancel(thread_id);

    // 切替元の実行。会話をしたことがあるときだけ、引き継ぐものがある。
    let from_run = match &current {
        Some(provider) => state.store().latest_run_of_provider(thread_id, provider)?,
        None => None,
    };
    let from_last_seq = state
        .store()
        .event_seq_range(thread_id)?
        .map(|(_, last)| last);

    // 処理中のターンがあれば、切替のために閉じる。利用上限に達した実行は、その状態を残す。
    if state.runtimes.snapshot(thread_id).turn_active {
        state.mark_switching(thread_id);
    }
    let closing_status = match &from_run {
        Some(run) if run.status == AgentRunStatus::RateLimited => AgentRunStatus::RateLimited,
        _ => AgentRunStatus::Stopped,
    };
    close_session(state, thread_id, closing_status);

    let handoff = from_run.is_some();
    let event = threads::append_event(
        state,
        thread_id,
        event_kind::PROVIDER_SELECTED,
        json!({
            "provider": target.provider,
            "model": target.model,
            "effort": target.effort,
            "profile": profile,
            "reason": reason,
            "handoff": handoff,
            "from_provider": current,
            "from_run_id": from_run.as_ref().map(|run| run.run_id.clone()),
            "from_last_seq": from_last_seq,
        }),
    )?;
    if handoff {
        state.runtimes.enqueue_front(thread_id, event.seq);
    }
    state.publish_status(thread_id);
    Ok(json!({
        "thread": threads::thread_view(state, thread),
        "from_provider": current,
        "provider": target.provider,
        "handoff": handoff,
    }))
}

/// 利用上限に達したあとの、自動の切替を予約する。
///
/// スレッドで明示した場合のみ、空の順番を役割の候補と有効なプロバイダで補う。
/// 猶予の間に、手で切り替えたり、待つことを選んだりすれば、取りやめになる。
pub fn schedule_auto_fallback(state: &AppState, thread_id: &str, current: &str) {
    let Ok(thread) = state.store().get_thread(thread_id) else {
        return;
    };
    let mut policy = project_policy(state, &thread);
    let Ok(settings) = state.store().resume_policy(thread_id) else {
        return;
    };
    let supplement = policy.fallback_order.is_empty();
    if settings.action.as_deref() == Some("auto_fallback") {
        if policy.fallback_order.is_empty() {
            if let Some(profile) = launch_choice(state, thread_id).and_then(|c| c.profile)
                && let Some(role) = state
                    .profiles
                    .resolve(Some(std::path::Path::new(&thread.cwd)))
                    .profiles
                    .get(&profile)
            {
                policy.fallback_order = role.fallback.clone().unwrap_or_default();
            }
            policy
                .fallback_order
                .extend(state.providers.names().into_iter().map(str::to_owned));
        }
    } else if settings.action.is_some() || !policy.auto_fallback {
        return;
    }
    // 順番のうち、有効で、いまのプロバイダではなく、上限に達していない最初のもの。
    let next = policy
        .fallback_order
        .iter()
        .map(|spec| {
            if supplement && let Some((name, model)) = spec.split_once(':') {
                return (name, Some(model.to_owned()));
            }
            (spec.as_str(), None)
        })
        .find(|(name, _)| {
            *name != current
                && state.providers.contains(name)
                && !crate::resume::quota_exhausted(state, name)
                && !state
                    .store()
                    .latest_run_of_provider(thread_id, name)
                    .ok()
                    .flatten()
                    .is_some_and(|run| run.status == AgentRunStatus::RateLimited)
        });
    let Some((next, model)) = next else {
        return;
    };
    let Some(target) = state.providers.complete(Some(next), model, None) else {
        return;
    };
    let generation = state.fallbacks.reserve(thread_id);
    let _ = threads::append_event(
        state,
        thread_id,
        event_kind::AUTO_FALLBACK_SCHEDULED,
        json!({ "from_provider": current, "provider": next, "grace_seconds": policy.grace.as_secs_f64() }),
    );
    state.publish_status(thread_id);

    let state = state.clone();
    let current = current.to_string();
    tokio::spawn(async move {
        tokio::time::sleep(policy.grace).await;
        if !state
            .fallbacks
            .take_if_current(&thread.thread_id, generation)
        {
            return;
        }
        // 猶予の間に別のプロバイダへ切り替わっていたら、何もしない。
        let still = launch_choice(&state, &thread.thread_id)
            .is_some_and(|choice| choice.provider == current);
        state.publish_status(&thread.thread_id);
        if still && !crate::resume::quota_exhausted(&state, &target.provider) {
            let _ = switch_provider(&state, &thread, target, "auto_fallback", None);
        }
    });
}

/// 自動の切替を取りやめて、いまのプロバイダのまま待つ。
pub fn hold(state: &AppState, thread_id: &str) -> Result<bool, ApiError> {
    let resume = state.store().cancel_resume(thread_id)?;
    let cancelled = state.fallbacks.cancel(thread_id) || resume;
    if cancelled {
        threads::append_event(
            state,
            thread_id,
            event_kind::SYSTEM_NOTICE,
            json!({ "text": if resume {"自動再開を取りやめました。"} else {"自動の切替を取りやめました。上限が解けるまで待ちます。"} }),
        )?;
        state.publish_status(thread_id);
    }
    Ok(cancelled)
}
