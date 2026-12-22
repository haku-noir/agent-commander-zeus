use std::path::PathBuf;
use std::process::ExitCode;

use acz_os_platform::{FileLock, default_data_dir};
use acz_server::{AppState, ServerConfig, start};
use acz_storage::Store;

/// 設定ファイルの場所。引数、環境変数 `ACZ_CONFIG` の順に見る。
fn config_path() -> Option<PathBuf> {
    std::env::args_os()
        .nth(1)
        .or_else(|| std::env::var_os("ACZ_CONFIG").filter(|v| !v.is_empty()))
        .map(PathBuf::from)
}

async fn run() -> Result<(), String> {
    let config = match config_path() {
        Some(path) => ServerConfig::load(&path).map_err(|e| e.to_string())?,
        None => ServerConfig::default(),
    };
    let data_dir = config
        .data_dir
        .clone()
        .or_else(default_data_dir)
        .ok_or("データの置き場所を決められません。設定の data_dir を指定してください")?;
    std::fs::create_dir_all(&data_dir)
        .map_err(|e| format!("{} を作れません: {e}", data_dir.display()))?;

    // 同じデータを 2 つのサーバーが同時に使わないようにする。
    let _lock = FileLock::try_acquire(&data_dir.join("server.lock"))
        .map_err(|e| format!("{} はほかのサーバーが使っています: {e}", data_dir.display()))?;
    let store = Store::open(&data_dir.join("acz.sqlite3")).map_err(|e| e.to_string())?;

    let browse = acz_server::fs_browse::BrowseSettings {
        roots: config.browse_roots.clone(),
    };

    let mut state = AppState::new(store)
        .with_approval_mode(acz_server::ApprovalModeHub::new(
            config.approval_mode,
            Some(data_dir.clone()),
        ))
        .with_data_dir(data_dir.clone())
        .with_profile_files(config.profiles.clone(), config.profiles_file.clone())
        .with_browse(browse)
        .with_providers(acz_server::ProviderRegistry::from_config(
            &config.providers,
            config.default_provider.as_deref(),
        ));
    state.agent_path = acz_os_platform::agent_search_path().map(Into::into);
    for warning in state.profiles.resolve(None).warnings {
        eprintln!("{warning}");
    }
    let state_for_shutdown = state.clone();
    let running = start(&config, state)
        .await
        .map_err(|e| format!("待ち受けを始められません: {e}"))?;
    println!("ローカル口: http://{}", running.local_addr);
    if let (Some(addr), Some(remote)) = (running.remote_addr, &config.remote) {
        println!(
            "Tailscale 口: http://{addr}（公開する URL: {}）",
            remote.origin
        );
    }

    let providers = state_for_shutdown.providers.names().join("、");
    println!(
        "プロバイダ: {}",
        if providers.is_empty() {
            "なし"
        } else {
            &providers
        }
    );

    tokio::signal::ctrl_c().await.map_err(|e| e.to_string())?;
    running.quota_scheduler.abort();
    running.resume_scheduler.abort();
    running.driver.abort();
    running.conflict_watcher.abort();
    // 動いているプロバイダを止めてから終わる。
    for thread_id in state_for_shutdown.runtimes.known_threads() {
        let limited = state_for_shutdown
            .store()
            .latest_agent_run(&thread_id)
            .ok()
            .flatten()
            .is_some_and(|r| r.status == acz_core_domain::AgentRunStatus::RateLimited);
        acz_server::driver::close_session(
            &state_for_shutdown,
            &thread_id,
            if limited {
                acz_core_domain::AgentRunStatus::RateLimited
            } else {
                acz_core_domain::AgentRunStatus::Stopped
            },
        );
    }
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    for task in running.tasks {
        task.abort();
    }
    Ok(())
}

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}
