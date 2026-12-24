//! ACZ のサーバー。
//!
//! 待ち受ける口は 2 つで、どちらも `127.0.0.1` だけにバインドする。
//!
//! - ローカル口: この PC の中のブラウザと、エージェントの制御 CLI が使う。常に開く。
//! - Tailscale 口: Tailscale Serve から転送された要求だけを受ける。設定に `remote` が
//!   書かれているときだけ開く。エージェント向けの制御 API はこの口には出さない。

pub mod agent_api;
pub mod api;
pub mod approval_mode;
pub mod attachments;
pub mod config;
pub mod desk;
pub mod driver;
pub mod error;
pub mod fs_browse;
pub mod gateway;
pub mod guard;
pub mod handoff;
pub mod instructions;
pub mod profiles;
pub mod providers;
pub mod quota;
pub mod resume;
pub mod rewind;
pub mod runtime;
pub mod state;
mod templates;
pub mod threads;
pub mod tokens;
pub mod workspace;

use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::middleware;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tower_http::services::{ServeDir, ServeFile};

pub use approval_mode::ApprovalModeHub;
pub use config::{ConfigError, Profile, ProviderConfig, RemoteConfig, ServerConfig};
pub use driver::spawn_driver;
pub use gateway::GateRequest;
pub use gateway::{ToolAnswer, ToolAnswerKind, ToolOutcome};
pub use providers::ProviderRegistry;
pub use quota::spawn_quota_scheduler;
pub use runtime::{RuntimeSnapshot, ThreadActivity};
pub use state::{AppState, ServerEvent};

/// ビルド済みの Web UI を配る設定を足す。知らないパスには `index.html` を返す。
fn with_web_ui(router: Router<AppState>, web_dist: Option<&Path>) -> Router<AppState> {
    match web_dist {
        Some(dist) if dist.join("index.html").is_file() => router.fallback_service(
            ServeDir::new(dist).fallback(ServeFile::new(dist.join("index.html"))),
        ),
        _ => router,
    }
}

/// ローカル口のルーター。画面向けの API と、エージェント向けの制御 API を出す。
pub fn local_router(state: AppState, web_dist: Option<&Path>) -> Router {
    with_web_ui(
        api::router()
            .merge(attachments::router())
            .merge(quota::router())
            .merge(approval_mode::router())
            .merge(instructions::router())
            .merge(templates::router())
            .merge(fs_browse::router())
            .merge(workspace::router())
            .merge(agent_api::router()),
        web_dist,
    )
    .layer(middleware::from_fn(guard::local_guard))
    .layer(middleware::from_fn(attachments::protect_download))
    .with_state(state)
}

/// Tailscale 口のルーター。画面向けの API だけを出す。
pub fn remote_router(state: AppState, remote: RemoteConfig, web_dist: Option<&Path>) -> Router {
    with_web_ui(
        api::router()
            .merge(attachments::router())
            .merge(quota::router())
            .merge(approval_mode::router())
            .merge(instructions::router())
            .merge(templates::router())
            .merge(fs_browse::router())
            .merge(workspace::router()),
        web_dist,
    )
    .layer(middleware::from_fn_with_state(
        Arc::new(remote),
        guard::remote_guard,
    ))
    .layer(middleware::from_fn(attachments::protect_download))
    .with_state(state)
}

/// 起動した口。
pub struct RunningServer {
    pub local_addr: SocketAddr,
    pub remote_addr: Option<SocketAddr>,
    /// 口ごとの待ち受け。
    pub tasks: Vec<JoinHandle<std::io::Result<()>>>,
    /// スレッドの実行を進める係。
    pub driver: JoinHandle<()>,
    /// 編集の衝突を調べ直す係。
    pub conflict_watcher: JoinHandle<()>,
    /// 期限を迎えた自動再開の予約を確認する係。
    pub resume_scheduler: JoinHandle<()>,
    /// プロバイダの利用枠を読みに行く段取り。
    pub quota_scheduler: JoinHandle<()>,
}

async fn bind_loopback(port: u16) -> std::io::Result<TcpListener> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await
}

/// 設定に従って口を開く。ポートに 0 を指定すると、空いているポートを使う。
pub async fn start(config: &ServerConfig, state: AppState) -> std::io::Result<RunningServer> {
    let web_dist = config.web_dist.as_deref();

    let local = bind_loopback(config.local_port).await?;
    let local_addr = local.local_addr()?;
    // エージェントに渡す、制御 CLI の接続先。
    let _ = state.local_url.set(format!("http://{local_addr}"));
    let driver = spawn_driver(state.clone());
    let conflict_watcher = workspace::spawn_conflict_watcher(state.clone());
    let local_app = local_router(state.clone(), web_dist);
    let state_for_schedulers = state.clone();
    let mut tasks = vec![tokio::spawn(
        async move { axum::serve(local, local_app).await },
    )];

    let mut remote_addr = None;
    if let Some(remote) = &config.remote {
        let listener = bind_loopback(remote.port).await?;
        remote_addr = Some(listener.local_addr()?);
        let remote_app = remote_router(state, remote.clone(), web_dist);
        tasks.push(tokio::spawn(async move {
            axum::serve(listener, remote_app).await
        }));
    }

    let quota_scheduler = spawn_quota_scheduler(
        state_for_schedulers.clone(),
        Duration::from_secs(config.quota_poll_seconds),
    );

    Ok(RunningServer {
        resume_scheduler: resume::spawn_scheduler(state_for_schedulers),
        quota_scheduler,
        driver,
        conflict_watcher,
        local_addr,
        remote_addr,
        tasks,
    })
}
