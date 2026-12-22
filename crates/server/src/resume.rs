//! 利用上限の解除後も、通常の入力と同じセッション・ターン起動経路を使う。
use crate::{
    driver,
    error::ApiError,
    quota,
    state::{AppState, ServerEvent},
    threads,
};
use acz_core_domain::{AgentRunStatus, ProviderKind, event_kind};
use acz_provider_traits::{
    ProviderQuotaSnapshot, QuotaStatus, QuotaWindow,
    quota::{FIVE_HOUR_MINS, WEEKLY_MINS},
};
use acz_storage::{PassiveQuota, Resume, ResumePolicy, ResumeResult};
use axum::{
    Json,
    extract::{Path, State, rejection::JsonRejection},
    http::StatusCode,
};
use serde::{Deserialize, Deserializer};
use serde_json::{Value, json};
use std::time::Duration;

const MARGIN: i64 = 30_000;
const LIMIT: &str = "自動再開が連続3回に達しました。手動で続きを送ってください。";
const UNKNOWN: &str = "週間枠の使用率が未取得です。";
const RESET: &str = "5時間枠の解除時刻が不明です。";
const MISSING: &str = "最新の利用枠を取得できませんでした。";
const FULL: &str = "5時間枠をまだ使い切っています。";
const PASSED: &str = "5時間枠の解除時刻をすでに過ぎています。そのまま手動で続きを送れます。";
const WAITING: &str = "利用枠の情報がまだ届いていません。解除後に、手動で続きを送ってください。";
const HIGH: &str = "週間枠の使用率が設定したしきい値以上です。";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PolicyBody {
    rate_limit_action: String,
    #[serde(default, deserialize_with = "percent")]
    auto_resume_weekly_limit_percent: Option<u8>,
}

fn percent<'de, D: Deserializer<'de>>(d: D) -> Result<Option<u8>, D::Error> {
    let value = u8::deserialize(d)?;
    if value > 100 {
        return Err(serde::de::Error::custom("割合が範囲外です"));
    }
    Ok(Some(value))
}

pub(crate) async fn update_policy(
    State(state): State<AppState>,
    Path(id): Path<String>,
    body: Result<Json<PolicyBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(body) = body.map_err(|_| ApiError::bad_request("利用上限の設定を確認してください"))?;
    let action = body.rate_limit_action.as_str();
    if !matches!(action, "manual" | "auto_resume" | "auto_fallback") {
        return Err(ApiError::bad_request("利用上限時の動作が不正です"));
    }
    let thread = threads::writable(&state, &id)?;
    let (policy, run, signal) = {
        let mut store = state.store();
        if !store.set_resume_policy(&id, action, body.auto_resume_weekly_limit_percent)? {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "thread_archived",
                "閲覧専用のスレッドです",
            ));
        }
        if action != "auto_fallback" {
            state.fallbacks.cancel(&id);
        }
        let last = store.latest_event_of_kind(
            &id,
            &[
                event_kind::RATE_LIMIT_REACHED,
                event_kind::USER_MESSAGE,
                event_kind::PROVIDER_SELECTED,
                event_kind::THREAD_STOPPED,
                event_kind::CONVERSATION_REWOUND,
            ],
        )?;
        (
            store.resume_policy(&id)?,
            store.latest_agent_run(&id)?,
            last,
        )
    };
    state.publish_status(&id);
    if action == "auto_resume"
        && let Some(run) = run.filter(|r| r.status == AgentRunStatus::RateLimited)
        && signal
            .as_ref()
            .is_none_or(|e| e.kind == event_kind::RATE_LIMIT_REACHED)
    {
        let reset = signal.and_then(|e| e.payload_json["resets_at_ms"].as_i64());
        schedule(&state, &id, &run.provider_id, policy, reset).await?;
    }
    Ok(Json(json!({"thread":threads::thread_view(&state,&thread)})))
}

pub(crate) fn is_auto_resume(event: &acz_core_domain::ThreadEvent) -> bool {
    event.kind == event_kind::USER_MESSAGE
        && (event.payload_json["speaker"] == "auto_resume"
            || event.payload_json["auto_resume"] == true)
}

/// 自動切替の候補からは、解除前（または解除時刻が不明）の使い切った枠だけを除く。
pub(crate) fn quota_exhausted(state: &AppState, provider: &str) -> bool {
    let now = (state.resume_clock)();
    state.quota.snapshot(provider).is_some_and(|q| {
        q.windows
            .iter()
            .any(|w| exhausted(w) && w.resets_at_ms.is_none_or(|at| at >= now))
    })
}

fn exhausted(w: &QuotaWindow) -> bool {
    w.status == QuotaStatus::Exhausted || w.used_percent.is_some_and(|p| p >= 100.)
}
fn weekly(w: &QuotaWindow) -> bool {
    w.window_mins == Some(WEEKLY_MINS) || w.label.to_ascii_lowercase().contains("weekly")
}
fn short(w: &QuotaWindow) -> bool {
    w.window_mins == Some(FIVE_HOUR_MINS) || w.label.to_ascii_lowercase().ends_with("5h")
}

// 予約時は解除時刻、実行時は解除済みを確認する。複数の枠は一つでも不明なら通さない。
fn check(
    q: &ProviderQuotaSnapshot,
    now: i64,
    weekly_required: bool,
    limit: u8,
    signal: Option<i64>,
    due: Option<i64>,
) -> Result<i64, &'static str> {
    if !(0..=60_000).contains(&now.saturating_sub(q.observed_at_ms))
        || due.is_some_and(|at| q.observed_at_ms < at.saturating_sub(MARGIN))
    {
        return Err(MISSING);
    }
    if q.windows.is_empty() {
        return Err(MISSING);
    }
    let mut found = false;
    for w in q.windows.iter().filter(|w| weekly(w)) {
        found = true;
        let Some(p) = w.used_percent.filter(|p| p.is_finite() && *p >= 0.) else {
            return Err(UNKNOWN);
        };
        if w.resets_at_ms.is_some_and(|t| t <= now) {
            return Err(UNKNOWN);
        }
        if p >= f64::from(limit) || exhausted(w) {
            return Err(HIGH);
        }
    }
    if weekly_required && !found {
        return Err(UNKNOWN);
    }
    let mut reset = None;
    let mut has_short = false;
    for w in q.windows.iter().filter(|w| short(w)) {
        has_short = true;
        if w.resets_at_ms.is_some_and(|at| at <= now) {
            return Err(RESET);
        }
        reset = reset.max(w.resets_at_ms);
        if due.is_some() {
            if exhausted(w) {
                return Err(FULL);
            }
            if !w.used_percent.is_some_and(|p| (0.0..100.0).contains(&p)) {
                return Err(MISSING);
            }
        }
    }
    if due.is_some() {
        return if has_short { Ok(now) } else { Err(MISSING) };
    }
    reset
        .or(signal)
        .filter(|t| *t > now)
        .and_then(|t| t.checked_add(MARGIN))
        .ok_or(RESET)
}

async fn quota_check(
    state: &AppState,
    name: &str,
    limit: u8,
    signal: Option<i64>,
    reservation: Option<&Resume>,
) -> Result<(i64, bool), &'static str> {
    let due = reservation.map(|r| r.resume_at_ms);
    let adapter = state.providers.adapter(name).ok_or(MISSING)?;
    let cached = state.quota.snapshot(name);
    let required = reservation.is_some_and(|r| r.weekly_required)
        || matches!(
            adapter.kind(),
            ProviderKind::ClaudeNative | ProviderKind::CodexNative
        )
        || cached
            .as_ref()
            .is_some_and(|q| q.windows.iter().any(weekly));
    let evaluate = |q: &ProviderQuotaSnapshot| {
        check(q, (state.resume_clock)(), required, limit, signal, due)
            .map(|at| (at, required || q.windows.iter().any(weekly)))
    };
    let previous = cached
        .as_ref()
        .filter(|_| !state.quota.read_failed(name))
        .map(evaluate);
    if let Some(result) = previous
        && !matches!(result, Err(MISSING | RESET | UNKNOWN | FULL))
    {
        return result;
    }
    match quota::read_one(state, name).await {
        // 過去の解除時刻を再取得しても枠が欠けた場合、古い上限通知で補わない。
        Some(q)
            if cached.as_ref().is_some_and(|old| {
                old.windows.iter().any(|w| {
                    short(w) && w.resets_at_ms.is_some_and(|t| t <= (state.resume_clock)())
                })
            }) && due.is_none()
                && !q
                    .windows
                    .iter()
                    .any(|w| short(w) && w.resets_at_ms.is_some()) =>
        {
            Err(RESET)
        }
        Some(q) => evaluate(&q),
        None => previous.unwrap_or(Err(MISSING)),
    }
}

// 一部の週間枠だけが不明なときも、分かっている枠の超過を見落とさない。
fn passive_weekly(
    q: &ProviderQuotaSnapshot,
    now: i64,
    limit: u8,
    saved: Option<f64>,
) -> Result<f64, &'static str> {
    let mut maximum: Option<f64> = None;
    let mut incomplete = false;
    for w in q.windows.iter().filter(|w| weekly(w)) {
        let Some(p) = w
            .used_percent
            .filter(|p| p.is_finite() && *p >= 0. && w.resets_at_ms.is_none_or(|at| at > now))
        else {
            incomplete = true;
            continue;
        };
        if exhausted(w) || p >= f64::from(limit) {
            return Err(HIGH);
        }
        maximum = Some(maximum.map_or(p, |m| m.max(p)));
    }
    if incomplete || maximum.is_none() {
        let previous = saved.ok_or(UNKNOWN)?;
        if previous >= f64::from(limit) {
            return Err(HIGH);
        }
        return Ok(maximum.map_or(previous, |m| m.max(previous)));
    }
    maximum.ok_or(UNKNOWN)
}

fn passive_booking(
    state: &AppState,
    id: &str,
    provider: &str,
    limit: u8,
) -> Result<(i64, PassiveQuota), &'static str> {
    let now = (state.resume_clock)();
    let Some(q) = state.quota.snapshot(provider) else {
        let last = state
            .store()
            .latest_event_of_kind(id, &[event_kind::RATE_LIMIT_REACHED])
            .map_err(|_| WAITING)?;
        return Err(
            if last.is_some_and(|e| now.saturating_sub(e.created_at) >= FIVE_HOUR_MINS * 60_000) {
                PASSED
            } else {
                WAITING
            },
        );
    };
    let reset = q
        .windows
        .iter()
        .filter(|w| short(w))
        .filter_map(|w| w.resets_at_ms)
        .max()
        .ok_or(RESET)?;
    if reset <= now {
        return Err(PASSED);
    }
    let quota = PassiveQuota {
        weekly_used_percent: passive_weekly(&q, now, limit, None)?,
        snapshot_observed_at_ms: q.observed_at_ms,
    };
    Ok((reset.checked_add(MARGIN).ok_or(RESET)?, quota))
}

enum Due {
    Start,
    Defer(i64, PassiveQuota),
}

/// `saved` は、予約したときの根拠。新しい知らせがなければ、これだけで判断する。
fn passive_due(
    state: &AppState,
    provider: &str,
    saved: PassiveQuota,
    limit: u8,
) -> Result<Due, &'static str> {
    let now = (state.resume_clock)();
    let Some(q) = state
        .quota
        .snapshot(provider)
        .filter(|q| q.observed_at_ms > saved.snapshot_observed_at_ms)
    else {
        // 期限は due_resumes と consume_resume の両方で確認する。
        return if saved.weekly_used_percent >= f64::from(limit) {
            Err(HIGH)
        } else {
            Ok(Due::Start)
        };
    };
    let percent = passive_weekly(&q, now, limit, Some(saved.weekly_used_percent))?;
    let mut found = false;
    let mut next = None;
    for w in q.windows.iter().filter(|w| short(w)) {
        found = true;
        let reset = w.resets_at_ms.ok_or(RESET)?;
        // 別のスレッドから同じ使い切りが届いても、終了した枠の状態は使わない。
        if reset <= now {
            continue;
        }
        if exhausted(w) {
            next = next.max(Some(reset));
        } else if w.status == QuotaStatus::Unknown
            && !w.used_percent.is_some_and(|p| (0.0..100.0).contains(&p))
        {
            return Err(WAITING);
        }
    }
    if !found {
        return Err(WAITING);
    }
    if let Some(reset) = next {
        return Ok(Due::Defer(
            reset.checked_add(MARGIN).ok_or(RESET)?,
            PassiveQuota {
                weekly_used_percent: percent,
                snapshot_observed_at_ms: q.observed_at_ms,
            },
        ));
    }
    Ok(Due::Start)
}

pub(crate) async fn schedule(
    state: &AppState,
    id: &str,
    provider: &str,
    policy: ResumePolicy,
    signal: Option<i64>,
) -> Result<(), ApiError> {
    let runtime = state.runtimes.snapshot(id);
    if runtime.stopped
        || runtime.queued > 0
        || driver::launch_choice(state, id).is_none_or(|c| c.provider != provider)
    {
        return Ok(());
    }
    let result = if policy.attempts >= 3 {
        Err(LIMIT)
    } else if state
        .providers
        .adapter(provider)
        .is_some_and(|a| !a.supports_quota_read())
    {
        passive_booking(state, id, provider, policy.weekly_limit)
            .map(|(at, quota)| (at, true, Some(quota)))
    } else {
        quota_check(state, provider, policy.weekly_limit, signal, None)
            .await
            .map(|(at, required)| (at, required, None))
    };
    match result {
        Ok((at, weekly_required, passive)) => {
            state.store().schedule_resume(
                id,
                policy.generation,
                provider,
                at,
                weekly_required,
                passive,
            )?;
        }
        Err(reason) => {
            let outcome = state.store().skip_resume(id, policy.generation, reason)?;
            publish(state, id, outcome);
        }
    }
    state.publish_status(id);
    Ok(())
}

fn publish(state: &AppState, id: &str, result: ResumeResult) {
    let (seq, kind) = match result {
        ResumeResult::Obsolete | ResumeResult::Rescheduled => return,
        ResumeResult::Started(seq) => (seq, event_kind::USER_MESSAGE),
        ResumeResult::Skipped {
            seq,
            notification_id,
        } => {
            state.publish(ServerEvent::NotificationCreated {
                thread_id: id.into(),
                notification_id,
                level: "warn".into(),
            });
            (seq, event_kind::SYSTEM_NOTICE)
        }
    };
    state.publish(ServerEvent::ThreadEvent {
        thread_id: id.into(),
        seq,
        kind: kind.into(),
    });
}

pub(crate) fn still_current(state: &AppState, id: &str, seq: i64) -> Result<bool, ApiError> {
    let store = state.store();
    Ok(!state.runtimes.snapshot(id).stopped
        && store.open_approvals_of(id)?.is_empty()
        && store.resume_policy(id)?.action.as_deref() == Some("auto_resume")
        && store
            .latest_event_of_kind(
                id,
                &[
                    event_kind::USER_MESSAGE,
                    event_kind::PROVIDER_SELECTED,
                    event_kind::THREAD_STOPPED,
                ],
            )?
            .is_some_and(|e| e.seq == seq))
}

pub(crate) fn launch_failed(state: &AppState, id: &str, seq: i64) -> bool {
    let result = {
        let mut store = state.store();
        if !store
            .read_events(id, seq, seq, 1)
            .is_ok_and(|rows| rows.first().is_some_and(is_auto_resume))
        {
            return false;
        }
        let Ok(policy) = store.resume_policy(id) else {
            return false;
        };
        store.skip_resume(
            id,
            policy.generation,
            "プロバイダの起動または送信に失敗しました。",
        )
    };
    if let Ok(result) = result {
        publish(state, id, result);
        true
    } else {
        false
    }
}

async fn resume(state: &AppState, r: Resume) -> Result<(), ApiError> {
    let id = &r.thread_id;
    let policy = state.store().resume_policy(id)?;
    if policy.generation != r.generation {
        return Ok(());
    }
    let choice = driver::launch_choice(state, id).filter(|c| c.provider == r.provider);
    let decision = if choice.is_none() || policy.action.as_deref() != Some("auto_resume") {
        Err("プロバイダまたは設定が変更されています。")
    } else if policy.attempts >= 3 || r.attempts >= 3 {
        Err(LIMIT)
    } else if !state.store().open_approvals_of(id)?.is_empty() {
        Err("未回答の承認または問いがあります。")
    } else if let Some(saved) = r.passive {
        passive_due(state, &r.provider, saved, policy.weekly_limit)
    } else {
        quota_check(state, &r.provider, policy.weekly_limit, None, Some(&r))
            .await
            .map(|_| Due::Start)
    };
    let outcome = {
        let mut store = state.store();
        state.runtimes.begin_resume(id, |idle| {
            let now = (state.resume_clock)();
            if idle && let Ok(Due::Defer(at, quota)) = decision {
                return store.reschedule_resume(&r, now, at, quota);
            }
            store.consume_resume(
                &r,
                now,
                decision
                    .err()
                    .or((!idle).then_some("処理中、入力待ち、または停止中です。")),
            )
        })?
    };
    let start = match &outcome {
        ResumeResult::Started(seq) => Some(*seq),
        _ => None,
    };
    publish(state, id, outcome);
    if let (Some(seq), Some(choice)) = (start, choice) {
        tokio::spawn(driver::run_turn(state.clone(), id.clone(), seq, choice));
    }
    state.publish_status(id);
    Ok(())
}

/// 起動直後と各巡回時に壁時計で検索する。休止中に期限が来た分も同じ判定を通す。
pub async fn tick(state: &AppState) -> Result<(), ApiError> {
    let rows = state.store().due_resumes((state.resume_clock)())?;
    let mut tasks = tokio::task::JoinSet::new();
    for row in rows {
        let state = state.clone();
        tasks.spawn(async move { resume(&state, row).await });
    }
    let mut result = Ok(());
    while let Some(done) = tasks.join_next().await {
        if let Err(error) =
            done.unwrap_or_else(|_| Err(ApiError::internal("予約の確認に失敗しました")))
        {
            result = Err(error);
        }
    }
    result
}

pub fn spawn_scheduler(state: AppState) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            if tick(&state).await.is_err() {
                eprintln!("自動再開の予約を確認できませんでした。");
            }
            tokio::time::sleep(Duration::from_secs(20)).await;
        }
    })
}
