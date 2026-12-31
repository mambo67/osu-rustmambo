use std::net::SocketAddr;

use osu_aio_core::{Database, ServerConfig, PRIV_FULL_OWNER};
use osu_aio_server::{build_router, multiplayer::MpDrainOutcome, state::AppState};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!(
            "osu!RustMambo {} ({})",
            env!("CARGO_PKG_VERSION"),
            env!("OSU_GIT_COMMIT")
        );
        return Ok(());
    }

    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| {
        EnvFilter::new("osu_aio_server=info,osu_aio_core=info,tower_http=info")
    });
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let config = ServerConfig::load_or_default("config.toml")?;
    std::fs::create_dir_all(&config.data_dir)?;

    let db = Database::connect(&config.database_url).await?;

    // Optional CLI flags: `--migrate-only` and `--promote-owner <username>`.
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        if arg == "--migrate-only" {
            return Ok(());
        }
        if arg == "--rebuild-stats" {
            db.rebuild_stats_now().await?;
            info!("Stats rebuild complete");
            return Ok(());
        }
        if arg == "--recalc-all-pp" {
            let summary =
                osu_aio_server::recalculate_all_ranked_pp_offline(&db, &config.data_dir).await?;
            info!(?summary, "Bulk PP recalculation complete");
            return Ok(());
        }
        if arg == "--promote-owner" {
            let username = iter
                .next()
                .ok_or_else(|| anyhow::anyhow!("--promote-owner requires a username"))?;
            promote_owner_user(&db, &username).await?;
            return Ok(());
        }
    }

    if let Some(ref owner_name) = config.owner_username {
        if !owner_name.trim().is_empty() {
            if let Err(e) = promote_owner_user(&db, owner_name).await {
                warn!(username = %owner_name, "owner_username bootstrap skipped: {e}");
            }
        }
    }

    let bind_addr = config.bind_addr();
    let server_name = config.server_name.clone();
    let _ = osu_aio_server::replay_availability::recover_pending_replays(&config, &db).await;
    match db.reconcile_missing_medals().await {
        Ok(0) => {}
        Ok(reconciled) => info!(reconciled, "reconciled missing medals on startup"),
        Err(e) => warn!(error = %e, "startup medal reconciliation failed"),
    }
    let state = AppState::new(config, db);
    match state.db.reconcile_missing_replay_stealing_flags().await {
        Ok(0) => {}
        Ok(reconciled) => {
            state
                .score_flags_recorded_total
                .fetch_add(reconciled as u64, std::sync::atomic::Ordering::Relaxed);
            info!(
                reconciled,
                "reconciled missing replay_stealing flags on startup"
            );
        }
        Err(e) => {
            state
                .score_flag_reconcile_failed_total
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            warn!(
                error = %e,
                "startup replay_stealing flag reconciliation failed"
            );
        }
    }

    // Background maintenance: reap stale Bancho sessions and sweep
    // expired in-memory state.
    {
        let state = state.clone();
        let mut shutdown_rx = state.subscribe_shutdown();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
            let mut sweep_counter = 0u32;
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown_rx.changed() => break,
                    _ = tick.tick() => {}
                }
                let reaped = state.reap_stale_sessions(chrono::Duration::seconds(90));
                if reaped > 0 {
                    info!(reaped, "reaped stale Bancho sessions");
                }
                sweep_counter += 1;
                if sweep_counter.is_multiple_of(2) {
                    state.sweep_expired_state();
                    let _ = state.db.delete_expired_web_sessions().await;
                }
            }
        });
    }

    let app = build_router(state.clone());

    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
    info!(
        commit = env!("OSU_GIT_COMMIT"),
        "{server_name} all-in-one server listening on http://{bind_addr}"
    );
    info!("osu!stable client launch flag: -devserver {bind_addr}");

    let shutdown_state = state.clone();
    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        shutdown_state.signal_shutdown();
    })
    .await?;

    match state
        .drain_mp_persistence(std::time::Duration::from_secs(30))
        .await
    {
        MpDrainOutcome::Success => {}
        MpDrainOutcome::PersistenceFailed => {
            tracing::error!("match history persistence failed permanently");
            anyhow::bail!("match history persistence failed");
        }
        MpDrainOutcome::Timeout => {
            tracing::error!("match history persistence did not drain within 30s");
            anyhow::bail!("match history persistence drain timed out");
        }
    }
    Ok(())
}

async fn promote_owner_user(db: &Database, username: &str) -> anyhow::Result<()> {
    let user = db
        .get_user_by_name(username)
        .await?
        .ok_or_else(|| anyhow::anyhow!("user '{username}' not found"))?;
    if user.id == 1 {
        anyhow::bail!("cannot promote BanchoBot");
    }
    db.update_user_privileges(user.id, PRIV_FULL_OWNER).await?;
    info!(username = %user.username, user_id = user.id, "Promoted account to Owner");
    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        let mut sigterm =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(signal) => signal,
                Err(_) => {
                    let _ = tokio::signal::ctrl_c().await;
                    info!("Shutdown signal received, stopping server...");
                    return;
                }
            };
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = sigterm.recv() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
    info!("Shutdown signal received, stopping server...");
}
