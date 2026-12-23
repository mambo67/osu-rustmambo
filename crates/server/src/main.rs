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
    recover_pending_replays(&config, &db).await;
    let state = AppState::new(config, db);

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

/// Safe startup replay recovery (two-phase, order-independent):
/// discover+validate all journals/staged payloads first, copy (never rename
/// or overwrite) to every eligible destination, verify, then cleanup only
/// when every destination for a payload is complete.
async fn recover_pending_replays(config: &ServerConfig, db: &Database) {
    use std::collections::{BTreeMap, BTreeSet};
    let replays = std::path::PathBuf::from(&config.data_dir).join("replays");
    let staging = replays.join(".staging");
    let Ok(entries) = std::fs::read_dir(&staging) else {
        return;
    };
    let mut journals: Vec<(i64, std::path::PathBuf, String)> = Vec::new();
    let mut staged_files: Vec<std::path::PathBuf> = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else { continue };
        if entry.file_type().map(|t| t.is_symlink()).unwrap_or(true) {
            continue;
        }
        let path = entry.path();
        match path.extension().and_then(|e| e.to_str()) {
            Some("pending") => {
                let Some(id) = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .and_then(|s| s.parse::<i64>().ok())
                else {
                    continue;
                };
                let Ok(content) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let name = content.trim().to_string();
                if name.contains('/') || name.contains('\\') || !name.ends_with(".staged") {
                    continue;
                }
                journals.push((id, path, name));
            }
            Some("staged") => staged_files.push(path),
            _ => {}
        }
    }
    // Group payloads by verified content hash.
    let mut payloads: BTreeMap<String, Vec<std::path::PathBuf>> = BTreeMap::new();
    for path in &staged_files {
        let Some(hash) = hash_file(path) else {
            continue;
        };
        payloads.entry(hash).or_default().push(path.clone());
    }
    let (mut recovered, mut already, mut deferred, mut conflicts, mut failed) = (0, 0, 0, 0, 0);
    let mut done_hashes: BTreeSet<String> = BTreeSet::new();
    let mut journal_done: BTreeSet<std::path::PathBuf> = BTreeSet::new();
    // Phase 1+2: for each payload, resolve ALL eligible scores, then copy.
    for (hash, files) in &payloads {
        let ids = match db.score_ids_by_replay_hash(hash).await {
            Ok(ids) => ids,
            Err(err) => {
                warn!(error=%err, "replay recovery DB error");
                failed += 1;
                continue;
            }
        };
        if ids.is_empty() {
            deferred += 1;
            continue;
        }
        let mut complete = true;
        for id in &ids {
            let dest = replays.join(format!("{id}.osr"));
            match write_replay_no_overwrite(&dest, &files[0], hash) {
                Ok(true) => recovered += 1,
                Ok(false) => already += 1,
                Err(()) => {
                    conflicts += 1;
                    complete = false;
                }
            }
        }
        if complete {
            done_hashes.insert(hash.clone());
        }
    }
    // Journals: complete only if destination verified against DB hash.
    for (id, jpath, name) in &journals {
        let dest = replays.join(format!("{id}.osr"));
        let db_hash = match db.score_replay_hash(*id).await {
            Ok(v) => v.flatten(),
            Err(_) => {
                failed += 1;
                continue;
            }
        };
        let dest_ok = match (&db_hash, hash_file(&dest)) {
            (Some(expected), Some(actual)) => &actual == expected,
            _ => false,
        };
        if dest_ok {
            journal_done.insert(jpath.clone());
        } else if !staging.join(name).exists() && !dest.exists() {
            deferred += 1; // missing payload: keep journal as evidence
        } else if dest.exists() {
            conflicts += 1;
        } else {
            deferred += 1;
        }
    }
    // Phase 3: cleanup only proven-complete payloads and journals.
    let mut cleanup_failed = 0;
    for hash in &done_hashes {
        if let Some(files) = payloads.get(hash) {
            for f in files {
                if std::fs::remove_file(f).is_err() {
                    cleanup_failed += 1;
                }
            }
        }
    }
    for j in &journal_done {
        if std::fs::remove_file(j).is_err() {
            cleanup_failed += 1;
        }
    }
    let pending_remaining = std::fs::read_dir(&staging)
        .map(|e| {
            e.flatten()
                .filter(|x| x.path().extension().is_some_and(|x| x == "pending"))
                .count()
        })
        .unwrap_or(0);
    if recovered + already + deferred + conflicts + failed > 0 {
        info!(
            recovered,
            already_finalized = already,
            deferred,
            conflicts,
            failed,
            cleanup_failed,
            pending_remaining,
            "replay recovery summary"
        );
    }
}

const MAX_RECOVERY_REPLAY_BYTES: u64 = 10 * 1024 * 1024;

fn hash_file(path: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() || meta.len() > MAX_RECOVERY_REPLAY_BYTES {
        return None;
    }
    let f = std::fs::File::open(path).ok()?;
    osu_aio_core::auth::sha256_reader(f.take(MAX_RECOVERY_REPLAY_BYTES + 1)).ok()
}

/// Atomic no-replace publication via hard_link; Ok(true)=created,
/// Ok(false)=already identical, Err=conflict (existing preserved).
fn write_replay_no_overwrite(
    dest: &std::path::Path,
    staged: &std::path::Path,
    hash: &str,
) -> Result<bool, ()> {
    if dest
        .symlink_metadata()
        .map(|m| m.file_type().is_symlink() || !m.is_file())
        .unwrap_or(false)
    {
        return Err(());
    }
    match std::fs::hard_link(staged, dest) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => match hash_file(dest) {
            Some(h) if h == hash => Ok(false),
            _ => Err(()),
        },
        Err(_) => Err(()),
    }
}
