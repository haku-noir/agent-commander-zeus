//! 契約の利用枠（5 時間の枠、週間の枠）の収集。
//!
//! 利用枠は 2 つの経路で届く。プロバイダのセッションが知らせてくるもの（出来事）と、
//! モデルを呼ばずに読みに行くもの（`read_quota`）。読みに行くのは、画面を表示している接続が
//! ある間の定期取得、画面の要求、自動再開の判定時。分からない値は `null` のまま返す。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;

use acz_provider_traits::ProviderQuotaSnapshot;
use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

use crate::state::{AppState, ServerEvent};

/// 定期的に読みに行く間隔の既定値（秒）。
pub const DEFAULT_QUOTA_POLL_SECONDS: u64 = 300;
/// 続けて読みに行くときに空ける、最短の間隔。
const MIN_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/quota", get(read))
        .route("/api/quota/refresh", post(refresh))
}

type QuotaRead = OnceCell<Option<ProviderQuotaSnapshot>>;

/// 利用枠の、いま分かっている様子。
#[derive(Default)]
pub struct QuotaHub {
    reads: Mutex<BTreeMap<String, Weak<QuotaRead>>>,
    snapshots: Mutex<BTreeMap<String, ProviderQuotaSnapshot>>,
    /// 直近に読みに行って失敗したプロバイダと、その理由。
    errors: Mutex<BTreeMap<String, String>>,
    last_refresh: Mutex<Option<Instant>>,
    requested: AtomicBool,
    wake: Notify,
}

impl QuotaHub {
    fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn snapshot(&self, provider: &str) -> Option<ProviderQuotaSnapshot> {
        Self::lock(&self.snapshots).get(provider).cloned()
    }

    /// 画面に残した前回の値を、取得に失敗した後の自動再開に使わない。
    pub(crate) fn read_failed(&self, provider: &str) -> bool {
        Self::lock(&self.errors).contains_key(provider)
    }

    /// 段取りの係に、状況を見直させる（表示・非表示が変わったとき）。
    pub fn poke(&self) {
        self.wake.notify_one();
    }

    /// すぐに 1 回読みに行くよう頼む。
    pub fn request_refresh(&self) {
        self.requested.store(true, Ordering::SeqCst);
        self.wake.notify_one();
    }

    fn since_refresh(&self) -> Option<Duration> {
        Self::lock(&self.last_refresh).map(|at| at.elapsed())
    }
}

impl AppState {
    /// 届いた利用枠を覚えて、画面へ知らせる。
    pub fn accept_quota(&self, snapshot: ProviderQuotaSnapshot) {
        let provider = snapshot.provider.clone();
        QuotaHub::lock(&self.quota.snapshots).insert(provider.clone(), snapshot);
        QuotaHub::lock(&self.quota.errors).remove(&provider);
        self.publish(ServerEvent::QuotaUpdated { provider });
    }
}

/// 画面に返す形。有効なプロバイダを、分かっていないものも含めて並べる。
pub fn view(state: &AppState) -> Value {
    let snapshots = QuotaHub::lock(&state.quota.snapshots);
    let errors = QuotaHub::lock(&state.quota.errors);
    let providers: Vec<Value> = state
        .providers
        .names()
        .into_iter()
        .map(|name| {
            json!({
                "provider": name,
                // まだ何も分かっていなければ `null`。
                "snapshot": snapshots.get(name),
                "error": errors.get(name),
            })
        })
        .collect();
    json!({ "providers": providers })
}

/// 有効なプロバイダの利用枠を、モデルを呼ばずに読みに行く。
pub async fn refresh_all(state: &AppState) {
    *QuotaHub::lock(&state.quota.last_refresh) = Some(Instant::now());
    let mut tasks = tokio::task::JoinSet::new();
    for name in state.providers.names() {
        if !state
            .providers
            .adapter(name)
            .is_some_and(|a| a.supports_quota_read())
        {
            continue;
        }
        let state = state.clone();
        let name = name.to_owned();
        tasks.spawn(async move { read_one(&state, &name).await });
    }
    while tasks.join_next().await.is_some() {}
    // 読むのに時間がかかっても、終わった直後の頼みで、もう一度読みに行かない
    *QuotaHub::lock(&state.quota.last_refresh) = Some(Instant::now());
}

/// 画面と予約が重なってもプロバイダごとに一度だけ読む。失敗時に旧値を返さない。
pub(crate) async fn read_one(state: &AppState, name: &str) -> Option<ProviderQuotaSnapshot> {
    let read = {
        let mut reads = QuotaHub::lock(&state.quota.reads);
        let entry = reads.entry(name.to_string()).or_default();
        entry.upgrade().unwrap_or_else(|| {
            let read = Arc::new(OnceCell::new());
            *entry = Arc::downgrade(&read);
            read
        })
    };
    read.get_or_init(|| async {
        let adapter = state.providers.adapter(name)?;
        match tokio::task::spawn_blocking(move || adapter.read_quota()).await {
            Ok(Ok(Some(snapshot))) if snapshot.provider == name => {
                state.accept_quota(snapshot.clone());
                Some(snapshot)
            }
            Ok(Err(error)) => {
                QuotaHub::lock(&state.quota.errors).insert(name.into(), error.to_string());
                state.publish(ServerEvent::QuotaUpdated {
                    provider: name.into(),
                });
                None
            }
            _ => None,
        }
    })
    .await
    .clone()
}

async fn read(State(state): State<AppState>) -> Json<Value> {
    Json(view(&state))
}

/// すぐに読みに行って、結果を返す。直前に読みに行ったばかりなら、読みに行かずに返す。
async fn refresh(State(state): State<AppState>) -> Json<Value> {
    let fresh = state
        .quota
        .since_refresh()
        .is_some_and(|elapsed| elapsed < MIN_REFRESH_INTERVAL);
    if !fresh {
        refresh_all(&state).await;
    }
    let mut body = view(&state);
    body["refreshed"] = json!(!fresh);
    Json(body)
}

/// 利用枠を読みに行く段取りをする。
///
/// - 画面を表示している接続が 1 つ以上ある間だけ、`interval` ごとに読みに行く。
///   表示している接続が無い間は、読みに行かない。
/// - 頼まれたら（`request_refresh`）、すぐに 1 回読みに行く。
pub fn spawn_quota_scheduler(state: AppState, interval: Duration) -> JoinHandle<()> {
    tokio::spawn(async move {
        if state.providers.is_empty() {
            return;
        }
        loop {
            let visible = state.viewers.visible() > 0;
            let wait = match state.quota.since_refresh() {
                Some(elapsed) => interval.saturating_sub(elapsed),
                None => Duration::ZERO,
            };
            tokio::select! {
                _ = state.quota.wake.notified() => {}
                _ = tokio::time::sleep(wait), if visible => {}
            }
            let requested = state.quota.requested.swap(false, Ordering::SeqCst);
            let due = state
                .quota
                .since_refresh()
                .is_none_or(|elapsed| elapsed >= interval);
            if requested || (state.viewers.visible() > 0 && due) {
                refresh_all(&state).await;
            }
        }
    })
}
