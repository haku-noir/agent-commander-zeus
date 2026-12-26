//! 利用枠と、使用量を読む口。どちらも、持っている値を返すだけで、プロバイダへは読みに行かない。

use acz_runner::{Runner, Told};
use acz_store::{Total, time_text};
use axum::Router;
use axum::routing::get;
use serde::Serialize;

use crate::desk::http::{Hub, Json, Refused, Screen, blocking};

pub(super) fn router() -> Router<Hub> {
    Router::new()
        .route("/api/v1/quota", get(quota))
        .route("/api/v1/usage", get(usage))
}

#[derive(Serialize)]
struct Window {
    label: String,
    /// 枠の長さ（分）
    window_mins: Option<i64>,
    used_percent: Option<f64>,
    resets_at: Option<String>,
    /// `ok`、`warning`、`exhausted`、`unknown`
    status: acz_provider_traits::QuotaStatus,
    /// この値を知らされた時刻
    seen_at: Option<String>,
}

impl From<Told> for Window {
    fn from(told: Told) -> Self {
        let window = told.window;
        Self {
            label: window.label,
            window_mins: window.window_mins,
            used_percent: window.used_percent,
            resets_at: window.resets_at_ms.map(time_text),
            status: window.status,
            seen_at: told.seen_at_ms.map(time_text),
        }
    }
}

#[derive(Serialize)]
struct Provider {
    provider: String,
    windows: Vec<Window>,
}

#[derive(Serialize)]
struct Quota {
    providers: Vec<Provider>,
}

async fn quota(screen: Screen) -> Result<Json<Quota>, Refused> {
    let work = move || {
        let told = screen.desk.talks.ask(Runner::told_quotas);
        let told = told.ok_or_else(Refused::unavailable)?;
        let providers = told.into_iter().map(|(provider, windows)| Provider {
            provider,
            windows: windows.into_iter().map(Window::from).collect(),
        });
        let providers = providers.collect();
        Ok::<_, Refused>(Json(Quota { providers }))
    };
    blocking(work).await?
}

#[derive(Serialize)]
struct Of<K: Serialize> {
    #[serde(flatten)]
    of: K,
    #[serde(flatten)]
    total: Total,
}

#[derive(Serialize)]
struct Thread {
    thread: String,
}

#[derive(Serialize)]
struct By {
    provider: String,
}

#[derive(Serialize)]
struct Day {
    day: String,
}

#[derive(Serialize)]
struct Usage {
    threads: Vec<Of<Thread>>,
    providers: Vec<Of<By>>,
    days: Vec<Of<Day>>,
}

async fn usage(screen: Screen) -> Result<Json<Usage>, Refused> {
    let work = move || {
        let totals = screen.desk.read(|reader| reader.usage_totals())?;
        let threads = totals.threads.into_iter().map(|(thread, total)| {
            let of = Thread { thread };
            Of { of, total }
        });
        let providers = totals.providers.into_iter().map(|(provider, total)| {
            let of = By { provider };
            Of { of, total }
        });
        let days = totals.days.into_iter().map(|(day, total)| {
            let of = Day { day };
            Of { of, total }
        });
        Ok::<_, Refused>(Json(Usage {
            threads: threads.collect(),
            providers: providers.collect(),
            days: days.collect(),
        }))
    };
    blocking(work).await?
}
