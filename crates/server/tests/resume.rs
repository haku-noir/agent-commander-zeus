use acz_core_domain::{
    ApprovalKind, NewApprovalItem, NewProject, NewThread, ProviderKind, ThreadRole, event_kind,
};
use acz_provider_traits::*;
use acz_server::{AppState, ProviderRegistry, local_router, resume, spawn_driver, threads};
use acz_storage::{PassiveQuota, Store};
use axum::{body::Body, http::Request};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering::SeqCst},
};
use std::time::Duration;
use tower::ServiceExt;

const NOW: i64 = 1_000_000;
const AT: i64 = NOW + 40_000;

#[derive(Default)]
struct Fake<const ACTIVE: bool> {
    events: EventChannel,
    now: AtomicI64,
    quota: Mutex<Option<ProviderQuotaSnapshot>>,
    reads: AtomicUsize,
    inputs: Mutex<Vec<String>>,
    limited: AtomicBool,
    fail: AtomicBool,
    block: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    signal: AtomicI64,
    native: AtomicBool,
}
impl<const ACTIVE: bool> ProviderAdapter for Fake<ACTIVE> {
    fn provider_id(&self) -> &str {
        "agy"
    }
    fn kind(&self) -> ProviderKind {
        if self.native.load(SeqCst) {
            ProviderKind::CodexNative
        } else {
            ProviderKind::Acp
        }
    }
    fn start_session(&self, _: &SessionConfig) -> Result<SessionHandle, ProviderError> {
        if self.fail.load(SeqCst) {
            return Err(ProviderError::Spawn("test".into()));
        }
        Ok(SessionHandle { id: "s".into() })
    }
    fn resume_session(&self, _: &str, c: &SessionConfig) -> Result<SessionHandle, ProviderError> {
        self.start_session(c)
    }
    fn send_turn(&self, _: &SessionHandle, input: TurnInput) -> Result<(), ProviderError> {
        self.inputs.lock().unwrap().push(input.text);
        if self.limited.load(SeqCst) {
            let reset = self.signal.load(SeqCst);
            self.events.emit(NormalizedStreamEvent::RateLimitReached {
                signal: RateLimitSignal {
                    resets_at_ms: (reset > 0).then_some(reset),
                    message: None,
                },
            });
        }
        self.events.emit(NormalizedStreamEvent::TurnCompleted {
            stop_reason: TurnStopReason::EndTurn,
        });
        Ok(())
    }
    fn respond_approval(
        &self,
        _: &SessionHandle,
        _: &str,
        _: ApprovalResponse,
    ) -> Result<(), ProviderError> {
        unreachable!()
    }
    fn cancel(&self, _: &SessionHandle) -> Result<(), ProviderError> {
        Ok(())
    }
    fn shutdown(&self, _: &SessionHandle) -> Result<(), ProviderError> {
        Ok(())
    }
    fn stream_events(&self, _: &SessionHandle) -> Result<EventStream, ProviderError> {
        self.events.take()
    }
    fn supports_quota_read(&self) -> bool {
        ACTIVE
    }
    fn read_quota(&self) -> Result<Option<ProviderQuotaSnapshot>, ProviderError> {
        self.reads.fetch_add(1, SeqCst);
        assert!(ACTIVE, "受動取得では読みに行かない");
        if let Some(rx) = self.block.lock().unwrap().take() {
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
        }
        Ok(self.quota.lock().unwrap().clone())
    }
}
fn snapshot(
    now: i64,
    short: Option<i64>,
    used: f64,
    weekly: &[Option<f64>],
) -> ProviderQuotaSnapshot {
    let mut windows = vec![QuotaWindow {
        label: "5h".into(),
        window_mins: Some(300),
        used_percent: Some(used),
        resets_at_ms: short,
        status: QuotaStatus::of_percent(Some(used)),
    }];
    for (i, p) in weekly.iter().enumerate() {
        windows.push(QuotaWindow {
            label: format!("model {i} / weekly"),
            window_mins: None,
            used_percent: *p,
            resets_at_ms: None,
            status: QuotaStatus::of_percent(*p),
        });
    }
    ProviderQuotaSnapshot {
        provider: "agy".into(),
        windows,
        observed_at_ms: now,
        source: "test".into(),
    }
}
type Fx = Fixture<true>;
type PassiveFx = Fixture<false>;

struct Fixture<const ACTIVE: bool> {
    dir: Arc<tempfile::TempDir>,
    state: AppState,
    fake: Arc<Fake<ACTIVE>>,
    id: String,
    driver: tokio::task::JoinHandle<()>,
}
impl<const ACTIVE: bool> Drop for Fixture<ACTIVE> {
    fn drop(&mut self) {
        self.driver.abort();
        if !ACTIVE {
            assert_eq!(self.fake.reads.load(SeqCst), 0);
        }
    }
}
impl<const ACTIVE: bool> Fixture<ACTIVE> {
    fn new() -> Self {
        let dir = Arc::new(tempfile::tempdir().unwrap());
        let mut db = Store::open(&dir.path().join("db")).unwrap();
        let cwd = dir.path().to_string_lossy().to_string();
        let p = db
            .create_project(NewProject {
                name: "test".into(),
                root_path: cwd.clone(),
                config_json: json!({}),
            })
            .unwrap();
        let id = db
            .create_thread(NewThread {
                project_id: p.project_id,
                parent_thread_id: None,
                cwd,
                role: ThreadRole::Free,
                title: "test".into(),
            })
            .unwrap()
            .thread_id;
        Self::open(dir, id, db, NOW)
    }
    fn open(dir: Arc<tempfile::TempDir>, id: String, db: Store, now: i64) -> Self {
        let fake = Arc::new(Fake::default());
        fake.now.store(now, SeqCst);
        let mut registry = ProviderRegistry::default();
        registry.register("agy", fake.clone(), None, None);
        registry.set_default("agy");
        let mut state = AppState::new(db).with_providers(registry);
        let clock = fake.clone();
        state.resume_clock = Arc::new(move || clock.now.load(SeqCst));
        let driver = spawn_driver(state.clone());
        Self {
            dir,
            state,
            id,
            fake,
            driver,
        }
    }
    fn restart(self, now: i64) -> Self {
        let id = self.id.clone();
        let path = self.dir.path().join("db");
        let dir = self.dir.clone();
        drop(self);
        Self::open(dir, id, Store::open(&path).unwrap(), now)
    }
    async fn call(&self, method: &str, action: &str, body: Value) -> (u16, Value) {
        let req = Request::builder()
            .method(method)
            .uri(format!("/api/threads/{}/{action}", self.id))
            .header("host", "127.0.0.1:4420")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = local_router(self.state.clone(), None)
            .oneshot(req)
            .await
            .unwrap();
        let status = response.status().as_u16();
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
    async fn policy(&self, action: &str) -> Value {
        let (code, v) = self
            .call(
                "PATCH",
                "rate-limit-policy",
                json!({"rate_limit_action":action}),
            )
            .await;
        assert_eq!(code, 200, "{v}");
        v["thread"].clone()
    }
    fn send(&self) {
        threads::post_message(
            &self.state,
            &self.id,
            threads::Speaker::User,
            "続けて",
            None,
        )
        .unwrap();
    }
    async fn settle(&self) {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let changed = self.state.runtimes.changed();
                tokio::pin!(changed);
                changed.as_mut().enable();
                if self.state.runtimes.snapshot(&self.id).is_quiescent() {
                    break;
                }
                changed.await;
            }
        })
        .await
        .unwrap()
    }
    fn due(&self) -> Option<i64> {
        self.state
            .store()
            .due_resumes(i64::MAX)
            .unwrap()
            .first()
            .map(|r| r.resume_at_ms)
    }
    fn notices(&self) -> Vec<String> {
        self.state
            .store()
            .list_notifications(false, 10)
            .unwrap()
            .into_iter()
            .map(|n| n.body)
            .collect()
    }
    async fn limited(&self, q: ProviderQuotaSnapshot) {
        self.policy("auto_resume").await;
        self.state.accept_quota(q);
        self.fake.limited.store(true, SeqCst);
        self.send();
        self.settle().await;
        self.fake.limited.store(false, SeqCst);
    }
    async fn book(&self) {
        self.limited(snapshot(NOW, Some(NOW + 10_000), 100., &[Some(40.)]))
            .await;
        assert_eq!(self.due(), Some(AT));
    }
    fn ready(&self, now: i64) {
        self.fake.now.store(now, SeqCst);
        self.state
            .accept_quota(snapshot(now, Some(now + 10_000), 1., &[Some(40.)]));
    }
    async fn tick(&self) {
        resume::tick(&self.state).await.unwrap();
        self.settle().await;
    }
}

#[tokio::test]
async fn passive_late_toggle_books_old_snapshot_and_resumes_once() {
    let f = PassiveFx::new();
    f.policy("manual").await;
    let reset = NOW + 300_000;
    let mut q = snapshot(NOW, Some(reset), 100., &[Some(12.), Some(42.5)]);
    q.windows[2].label = "weekly (opus)".into();
    f.state.accept_quota(q);
    f.fake.limited.store(true, SeqCst);
    f.send();
    f.settle().await;
    f.fake.limited.store(false, SeqCst);
    f.fake.now.store(NOW + 180_000, SeqCst);
    let due = reset + 30_000;
    assert_eq!(f.policy("auto_resume").await["resume_scheduled_at"], due);
    let r = f.state.store().due_resumes(due).unwrap().remove(0);
    assert_eq!(
        r.passive,
        Some(PassiveQuota {
            weekly_used_percent: 42.5,
            snapshot_observed_at_ms: NOW
        })
    );
    acz_server::quota::refresh_all(&f.state).await;
    f.fake.now.store(due - 1, SeqCst);
    f.tick().await;
    assert_eq!(f.due(), Some(due));
    f.fake.now.store(due, SeqCst);
    f.tick().await;
    f.tick().await;
    assert_eq!(f.due(), None);
    assert!(f.fake.inputs.lock().unwrap()[1].starts_with("ACZ からの自動再開です。"));
    assert_eq!(f.fake.inputs.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn passive_restart_rechecks_saved_weekly_against_current_limit() {
    for limit in [40, 41] {
        let f = PassiveFx::new();
        f.book().await;
        let f = f.restart(AT);
        assert!(f.state.quota.snapshot("agy").is_none());
        // 通常の設定 API による予約の取り直しとは別に、実行時の再比較を検査する。
        f.state
            .store()
            .raw_connection()
            .execute(
                "UPDATE threads SET auto_resume_weekly_limit_percent=?",
                [limit],
            )
            .unwrap();
        f.tick().await;
        assert_eq!(f.due(), None);
        assert_eq!(f.fake.inputs.lock().unwrap().len(), usize::from(limit > 40));
        if limit == 40 {
            assert!(f.notices()[0].contains("しきい値"));
        }
    }
    let f = PassiveFx::new();
    f.book().await;
    assert_eq!(
        f.call(
            "PATCH",
            "rate-limit-policy",
            json!({
                "rate_limit_action":"auto_resume","auto_resume_weekly_limit_percent":39
            })
        )
        .await
        .0,
        200
    );
    assert_eq!(f.due(), None);
    assert!(f.notices()[0].contains("しきい値"));
}

#[tokio::test]
async fn passive_newer_notice_for_same_exhausted_window_does_not_block() {
    for reset in [NOW + 10_000, AT] {
        let f = PassiveFx::new();
        f.book().await;
        // 同じプロバイダを使う別スレッドから共有の QuotaHub へ再通知。
        f.state
            .accept_quota(snapshot(NOW + 1, Some(reset), 100., &[Some(41.)]));
        f.fake.now.store(AT, SeqCst);
        f.tick().await;
        assert_eq!(f.due(), None);
        assert!(f.notices().is_empty());
        assert_eq!(f.fake.inputs.lock().unwrap().len(), 2);
    }
}

#[tokio::test]
async fn passive_defers_new_exhaustion_then_starts_or_yields_to_manual() {
    for manual in [false, true] {
        let f = PassiveFx::new();
        f.book().await;
        let old = f.state.store().due_resumes(AT).unwrap().remove(0);
        let reset = AT + 180_000;
        let mut q = snapshot(AT - 1, Some(reset), 100., &[Some(60.), Some(65.)]);
        q.windows[0].used_percent = None;
        f.state.accept_quota(q);
        f.fake.now.store(AT, SeqCst);
        let mut events = f.state.subscribe();
        let (a, b) = tokio::join!(resume::tick(&f.state), resume::tick(&f.state));
        a.unwrap();
        b.unwrap();
        assert!(std::iter::from_fn(|| events.try_recv().ok()).any(
            |event| matches!(event, acz_server::ServerEvent::ThreadStatus { thread_id, .. }
                if thread_id == f.id)
        ));
        let next = reset + 30_000;
        assert_eq!(f.due(), Some(next));
        let r = f.state.store().due_resumes(next).unwrap().remove(0);
        assert_eq!((r.generation, r.attempts), (old.generation, 0));
        assert_eq!(
            r.passive,
            Some(PassiveQuota {
                weekly_used_percent: 65.,
                snapshot_observed_at_ms: AT - 1
            })
        );
        assert!(f.notices().is_empty());
        if manual {
            f.send();
            f.settle().await;
            assert_eq!(f.due(), None);
        }
        f.fake.now.store(next, SeqCst);
        f.tick().await;
        assert_eq!(f.due(), None);
        let inputs = f.fake.inputs.lock().unwrap();
        assert_eq!(inputs.len(), 2);
        assert_eq!(inputs[1].starts_with("ACZ からの自動再開です。"), !manual);
    }
}

#[tokio::test]
async fn manual_wins_after_tick_loads_passive_reservation() {
    let f = PassiveFx::new();
    f.book().await;
    f.state
        .accept_quota(snapshot(AT - 1, Some(AT + 1000), 100., &[Some(20.)]));
    f.fake.now.store(AT, SeqCst);
    // 単一スレッドで tick が対象を読み、再予約タスクへ制御が移る前に手動入力する。
    let (tick, ()) = tokio::join!(biased; resume::tick(&f.state), async { f.send() });
    tick.unwrap();
    f.settle().await;
    assert_eq!(f.due(), None);
    assert!(f.notices().is_empty());
    let inputs = f.fake.inputs.lock().unwrap();
    assert_eq!(inputs.len(), 2);
    assert!(!inputs[1].starts_with("ACZ からの自動再開です。"));
}

#[tokio::test]
async fn passive_booking_requires_future_reset_and_complete_weekly() {
    for (reset, weekly) in [
        (None, vec![Some(40.)]),
        (Some(AT), vec![]),
        (Some(AT), vec![None, Some(10.)]),
        (Some(AT), vec![Some(20.), Some(85.)]),
    ] {
        let f = PassiveFx::new();
        f.limited(snapshot(NOW, reset, 100., &weekly)).await;
        assert_eq!(f.due(), None);
        assert_eq!(f.notices().len(), 1);
    }
}

#[tokio::test]
async fn passive_partial_updates_and_weekly_variants() {
    for case in [
        "missing",
        "unknown",
        "expired",
        "opus",
        "unknown_short",
        "equal_time",
        "partial_high",
    ] {
        let f = PassiveFx::new();
        f.book().await;
        let mut q = snapshot(NOW + 1, Some(AT + 10_000), 5., &[Some(10.), Some(20.)]);
        q.windows[0].used_percent = None;
        q.windows[2].label = "weekly (opus)".into();
        match case {
            "missing" => q.windows.truncate(1),
            "unknown" => q.windows[1].used_percent = None,
            "expired" => {
                q.windows[1].used_percent = Some(99.);
                q.windows[1].resets_at_ms = Some(AT);
            }
            "unknown_short" => q.windows[0].status = QuotaStatus::Unknown,
            _ => {
                q.windows[2].used_percent = Some(85.);
                if case == "equal_time" {
                    q.observed_at_ms = NOW;
                }
                if case == "partial_high" {
                    q.windows[1].used_percent = None;
                }
            }
        }
        f.state.accept_quota(q);
        f.fake.now.store(AT, SeqCst);
        f.tick().await;
        let skip = matches!(case, "opus" | "unknown_short" | "partial_high");
        assert_eq!(
            f.fake.inputs.lock().unwrap().len(),
            if skip { 1 } else { 2 },
            "{case}"
        );
        assert_eq!(f.notices().len(), usize::from(skip), "{case}");
    }
}

#[tokio::test]
async fn passive_toggle_guidance_uses_reset_or_elapsed_time_since_limit() {
    for elapsed in [None, Some(18_000_000), Some(17_999_999)] {
        let f = PassiveFx::new();
        f.book().await;
        f.policy("manual").await;
        let created = f
            .state
            .store()
            .latest_event_of_kind(&f.id, &[event_kind::RATE_LIMIT_REACHED])
            .unwrap()
            .unwrap()
            .created_at;
        let f = if let Some(ms) = elapsed {
            f.restart(created + ms)
        } else {
            f.fake.now.store(NOW + 10_000, SeqCst);
            f
        };
        f.policy("auto_resume").await;
        assert_eq!(f.due(), None);
        let expected = if elapsed == Some(17_999_999) {
            "まだ届いていません"
        } else {
            "すでに過ぎています"
        };
        assert!(f.notices()[0].contains(expected));
    }
}

#[tokio::test]
async fn active_still_requires_fresh_quota_after_restart() {
    let f = Fx::new();
    f.book().await;
    let f = f.restart(AT);
    f.tick().await;
    assert_eq!(f.fake.reads.load(SeqCst), 1);
    assert!(f.fake.inputs.lock().unwrap().is_empty());
    assert!(f.notices()[0].contains("最新の利用枠を取得できませんでした"));
}

#[tokio::test]
async fn api_contract_and_revalidation() {
    let f = Fx::new();
    for invalid in [
        json!({}),
        json!({"rate_limit_action":"x"}),
        json!({"rate_limit_action":"manual","extra":1}),
    ] {
        assert_eq!(f.call("PATCH", "rate-limit-policy", invalid).await.0, 400);
    }
    for n in [json!(null), json!(101), json!(-1), json!(1.5), json!("3")] {
        assert_eq!(
            f.call(
                "PATCH",
                "rate-limit-policy",
                json!({"rate_limit_action":"manual","auto_resume_weekly_limit_percent":n})
            )
            .await
            .0,
            400
        );
    }
    assert_eq!(
        f.policy("manual").await["auto_resume_weekly_limit_percent"],
        85
    );
    f.book().await;
    for action in ["manual", "auto_fallback"] {
        assert_eq!(f.policy(action).await["resume_scheduled_at"], Value::Null);
        assert_eq!(f.policy("auto_resume").await["resume_scheduled_at"], AT);
    }
    for n in [0, 100] {
        assert_eq!(
            f.call(
                "PATCH",
                "rate-limit-policy",
                json!({"rate_limit_action":"manual","auto_resume_weekly_limit_percent":n})
            )
            .await
            .0,
            200
        );
        assert_eq!(
            f.policy("auto_resume").await["auto_resume_weekly_limit_percent"],
            n
        );
    }
    let (_, body) = f.call("POST", "archive", Value::Null).await;
    assert_eq!(body["thread"]["rate_limit_action"], "auto_resume");
    assert_eq!(body["thread"]["auto_resume_weekly_limit_percent"], 100);
    assert_eq!(body["thread"]["resume_scheduled_at"], Value::Null);
    assert_eq!(
        f.call(
            "PATCH",
            "rate-limit-policy",
            json!({"rate_limit_action":"manual"})
        )
        .await
        .0,
        409
    );
    f.state.store().delete_thread(&f.id, "test").unwrap();
    assert_eq!(
        f.call(
            "PATCH",
            "rate-limit-policy",
            json!({"rate_limit_action":"manual"})
        )
        .await
        .0,
        404
    );
}

#[tokio::test]
async fn due_once_with_and_without_weekly() {
    for weekly in [vec![], vec![Some(84.)]] {
        let f = Fx::new();
        f.limited(snapshot(NOW, Some(NOW + 10_000), 100., &weekly))
            .await;
        assert_eq!(f.due(), Some(AT));
        f.fake.now.store(AT - 1, SeqCst);
        f.tick().await;
        assert_eq!(f.due(), Some(AT));
        f.fake.now.store(AT, SeqCst);
        *f.fake.quota.lock().unwrap() = Some(snapshot(AT, Some(AT + 2000), 2., &weekly));
        let (a, b) = tokio::join!(resume::tick(&f.state), resume::tick(&f.state));
        a.unwrap();
        b.unwrap();
        f.settle().await;
        assert_eq!(f.due(), None);
        assert_eq!(f.fake.reads.load(SeqCst), 1);
        assert_eq!(f.state.store().resume_policy(&f.id).unwrap().attempts, 0);
        let prompts = f.fake.inputs.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[1].starts_with("ACZ からの自動再開です。"));
        assert!(prompts[1].contains("利用上限が解除されたため自動で再開"));
    }
}

#[tokio::test]
async fn skip_unknown_high_stale_and_deduplicate() {
    for (reset, weekly, reason) in [
        (Some(AT), vec![Some(5.), Some(85.)], "しきい値"),
        (Some(AT), vec![None], "未取得"),
        (Some(AT), vec![], "未取得"),
        (None, vec![Some(10.)], "解除時刻"),
        (Some(NOW - 1), vec![Some(10.)], "解除時刻"),
    ] {
        let f = Fx::new();
        f.fake.native.store(true, SeqCst);
        f.limited(snapshot(NOW, reset, 100., &weekly)).await;
        if reset == Some(NOW - 1) {
            assert_eq!(f.fake.reads.load(SeqCst), 1);
        }
        f.policy("auto_resume").await;
        assert_eq!(f.due(), None);
        assert_eq!(f.notices().len(), 1);
        assert!(f.notices()[0].contains(reason));
        let event = f
            .state
            .store()
            .latest_event_of_kind(&f.id, &[event_kind::SYSTEM_NOTICE])
            .unwrap()
            .unwrap();
        assert_eq!(event.payload_json["text"], f.notices()[0]);
    }
}

#[tokio::test]
async fn stale_reset_refresh_and_signal_fallback() {
    for stale in [true, false] {
        let f = Fx::new();
        f.fake.signal.store(NOW + 10_000, SeqCst);
        *f.fake.quota.lock().unwrap() = Some(snapshot(NOW, Some(NOW + 10_000), 100., &[]));
        f.limited(snapshot(NOW, stale.then_some(NOW - 1), 100., &[]))
            .await;
        assert_eq!(f.due(), Some(AT));
        assert_eq!(f.fake.reads.load(SeqCst), usize::from(stale));
    }
}

#[tokio::test]
async fn restored_overdue_rechecks_and_limits_three_across_restarts() {
    let mut f = Fx::new();
    f.book().await;
    for n in 1..=3 {
        let now = f.due().unwrap() + 1000;
        f = f.restart(now);
        f.ready(now);
        f.fake.limited.store(true, SeqCst);
        f.tick().await;
        assert_eq!(f.state.store().resume_policy(&f.id).unwrap().attempts, n);
        assert_eq!(f.fake.inputs.lock().unwrap().len(), 1);
    }
    assert_eq!(f.due(), None);
    assert!(f.notices()[0].contains("連続3回"));
    f.send();
    f.settle().await;
    assert_eq!(f.state.store().resume_policy(&f.id).unwrap().attempts, 0);
    assert!(f.due().is_some());
}

#[tokio::test]
async fn guards_on_restore_and_launch_failure() {
    for case in [
        "weekly",
        "full",
        "missing",
        "lost_weekly",
        "approval",
        "busy",
        "fail",
    ] {
        let f = Fx::new();
        f.book().await;
        let f = f.restart(AT);
        f.ready(AT);
        match case {
            "weekly" => f
                .state
                .accept_quota(snapshot(AT, Some(AT + 1), 1., &[Some(85.)])),
            "full" => f
                .state
                .accept_quota(snapshot(AT, Some(AT + 1), 100., &[Some(1.)])),
            "lost_weekly" => f.state.accept_quota(snapshot(AT, Some(AT + 1), 1., &[])),
            "missing" => f.state.accept_quota(snapshot(NOW, None, 0., &[])),
            "approval" => {
                f.state
                    .store()
                    .create_approval(NewApprovalItem {
                        thread_id: f.id.clone(),
                        run_id: None,
                        kind: ApprovalKind::Question,
                        payload_json: json!({}),
                    })
                    .unwrap();
            }
            "busy" => {
                f.driver.abort();
                f.state.runtimes.enqueue(&f.id, 1);
            }
            _ => f.fake.fail.store(true, SeqCst),
        }
        resume::tick(&f.state).await.unwrap();
        if case != "busy" {
            f.settle().await;
        }
        assert_eq!(f.due(), None);
        assert!(f.fake.inputs.lock().unwrap().is_empty());
        assert_eq!(f.notices().len(), 1, "{case}");
    }
}

#[tokio::test]
async fn manual_hold_stop_delete_and_workspace_cancel() {
    for case in ["manual", "hold", "stop", "delete", "workspace"] {
        let f = Fx::new();
        f.book().await;
        match case {
            "manual" => {
                f.send();
                f.settle().await;
            }
            "hold" => {
                for expected in [true, false] {
                    assert_eq!(
                        f.call("POST", "hold", Value::Null).await.1,
                        json!({"cancelled":expected})
                    );
                }
            }
            "stop" => {
                assert_eq!(f.call("POST", "stop", Value::Null).await.0, 200);
            }
            "delete" => {
                f.state.store().delete_thread(&f.id, "test").unwrap();
            }
            _ => {
                let p = f.state.store().get_thread(&f.id).unwrap().project_id;
                f.state
                    .store()
                    .delete_project_and_archive_threads(&p, "test")
                    .unwrap();
            }
        }
        assert_eq!(f.due(), None, "{case}");
    }
}

#[tokio::test]
async fn manual_wins_during_shared_read_without_store_lock() {
    let f = Fx::new();
    f.book().await;
    f.fake.now.store(AT, SeqCst);
    *f.fake.quota.lock().unwrap() = Some(snapshot(AT, Some(AT + 100), 0., &[]));
    let (tx, rx) = std::sync::mpsc::channel();
    *f.fake.block.lock().unwrap() = Some(rx);
    let state = f.state.clone();
    let task = tokio::spawn(async move { resume::tick(&state).await.unwrap() });
    tokio::time::timeout(Duration::from_secs(5), async {
        while f.fake.reads.load(SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let state = f.state.clone();
    let refresh = tokio::spawn(async move { acz_server::quota::refresh_all(&state).await });
    tokio::task::yield_now().await;
    f.send();
    assert_eq!(f.due(), None);
    tx.send(()).unwrap();
    task.await.unwrap();
    refresh.await.unwrap();
    f.settle().await;
    assert_eq!(f.fake.reads.load(SeqCst), 1);
    assert_eq!(f.fake.inputs.lock().unwrap().len(), 2);
    assert!(f.notices().is_empty());
}

#[tokio::test]
async fn switch_and_rewind_invalidate_the_booking() {
    for action in ["switch-provider", "rewind"] {
        let f = Fx::new();
        f.book().await;
        let body = if action == "rewind" {
            json!({"to_seq":0})
        } else {
            json!({"provider":"agy","model":"other"})
        };
        let (code, reply) = f.call("POST", action, body).await;
        assert!((200..300).contains(&code), "{reply}");
        assert_eq!(f.due(), None);
    }
}

#[tokio::test]
async fn hold_during_initial_read_prevents_late_booking() {
    let f = Fx::new();
    f.policy("auto_resume").await;
    f.fake.limited.store(true, SeqCst);
    *f.fake.quota.lock().unwrap() = Some(snapshot(NOW, Some(AT), 100., &[]));
    let (tx, rx) = std::sync::mpsc::channel();
    *f.fake.block.lock().unwrap() = Some(rx);
    f.send();
    tokio::time::timeout(Duration::from_secs(5), async {
        while f.fake.reads.load(SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(f.call("POST", "hold", Value::Null).await.0, 200);
    tx.send(()).unwrap();
    f.settle().await;
    assert_eq!(f.due(), None);
}

#[tokio::test]
async fn startup_checks_overdue_immediately() {
    let f = Fx::new();
    f.book().await;
    let f = f.restart(AT);
    f.ready(AT);
    let scheduler = resume::spawn_scheduler(f.state.clone());
    tokio::time::timeout(Duration::from_secs(5), async {
        while f.due().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    f.settle().await;
    scheduler.abort();
    let inputs = f.fake.inputs.lock().unwrap();
    assert_eq!(inputs.len(), 1);
    assert!(inputs[0].contains("# ACZ による自動再開"));
    assert!(!inputs[0].contains("# 利用者からの新しい入力"));
}

#[tokio::test]
async fn expired_reset_cannot_be_replaced_by_an_old_signal() {
    let f = Fx::new();
    f.fake.signal.store(AT, SeqCst);
    *f.fake.quota.lock().unwrap() = Some(snapshot(NOW, None, 100., &[]));
    f.limited(snapshot(NOW, Some(NOW - 1), 100., &[])).await;
    assert_eq!(f.fake.reads.load(SeqCst), 1);
    assert_eq!(f.due(), None);
    assert!(f.notices()[0].contains("解除時刻"));
}

#[tokio::test]
async fn auto_resume_is_not_a_human_instruction_or_rewind_target() {
    use acz_server::handoff;
    let f = Fx::new();
    f.policy("auto_resume").await;
    f.state
        .accept_quota(snapshot(NOW, Some(NOW + 10_000), 100., &[]));
    f.fake.limited.store(true, SeqCst);
    threads::post_message(
        &f.state,
        &f.id,
        threads::Speaker::Coordinator,
        "作業依頼",
        None,
    )
    .unwrap();
    f.settle().await;
    assert_eq!(f.due(), Some(AT));
    f.fake.limited.store(false, SeqCst);
    f.ready(AT);
    f.tick().await;
    let thread = f.state.store().get_thread(&f.id).unwrap();
    let event = f
        .state
        .store()
        .latest_event_of_kind(&f.id, &[event_kind::USER_MESSAGE])
        .unwrap()
        .unwrap();
    assert_eq!(event.payload_json["speaker"], "auto_resume");
    assert_eq!(event.payload_json["auto_resume"], true);
    let packet =
        handoff::build_packet(&f.state, &thread, "agy", "codex", handoff::PacketMode::Full);
    assert!(packet.text.contains("[ACZ 自動再開] 利用上限が解除"));
    assert!(!packet.text.contains("[User]"));
    let target = json!({"to_seq":event.seq-1});
    assert_eq!(f.call("POST", "rewind", target.clone()).await.0, 400);
    threads::append_event(
        &f.state,
        &f.id,
        event_kind::ASSISTANT_MESSAGE,
        json!({"speaker":"agy","text":"完了"}),
    )
    .unwrap();
    assert_eq!(f.call("POST", "rewind", target).await.0, 400);
    assert!(
        f.state
            .store()
            .events_of_kind(&f.id, event_kind::CONVERSATION_REWOUND)
            .unwrap()
            .is_empty()
    );
    f.send();
    f.settle().await;
}
