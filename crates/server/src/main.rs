mod api;
mod assets;
mod bancho;
mod beatmap_cache;
mod multiplayer;
mod state;
mod web_osu;

use std::net::SocketAddr;

use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderValue, Method, Uri},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
    Router,
};
use osu_aio_core::{Database, ServerConfig, PRIV_FULL_OWNER};
use tower_http::{
    cors::{AllowOrigin, CorsLayer},
    trace::TraceLayer,
};
use tracing::{info, warn};
use tracing_subscriber::EnvFilter;

use crate::state::AppState;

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
    let state = AppState::new(config, db);

    // Background maintenance: reap stale Bancho sessions and sweep
    // expired in-memory state.
    {
        let state = state.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(std::time::Duration::from_secs(30));
            let mut sweep_counter = 0u32;
            loop {
                tick.tick().await;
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

    axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown_signal())
    .await?;

    match state
        .drain_mp_persistence(std::time::Duration::from_secs(30))
        .await
    {
        crate::multiplayer::MpDrainOutcome::Success => {}
        crate::multiplayer::MpDrainOutcome::PersistenceFailed => {
            tracing::error!("match history persistence failed permanently");
            anyhow::bail!("match history persistence failed");
        }
        crate::multiplayer::MpDrainOutcome::Timeout => {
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

fn default_allowed_origins(config: &ServerConfig) -> Vec<String> {
    if !config.allowed_origins.is_empty() {
        return config
            .allowed_origins
            .iter()
            .map(|o| o.trim().trim_end_matches('/').to_ascii_lowercase())
            .collect();
    }

    let domain = config.domain.trim().to_ascii_lowercase();
    if domain == "localhost" || domain == "127.0.0.1" {
        vec![
            format!("http://localhost:{}", config.port),
            format!("http://127.0.0.1:{}", config.port),
            "http://localhost:5173".to_string(),
        ]
    } else {
        vec![format!("https://{domain}"), format!("https://osu.{domain}")]
    }
}

fn is_origin_allowed(origin: &str, allowed: &[String]) -> bool {
    let normalized = origin.trim().trim_end_matches('/').to_ascii_lowercase();
    allowed.iter().any(|entry| entry == &normalized)
}

fn build_cors_layer(config: &ServerConfig) -> CorsLayer {
    let allowed = default_allowed_origins(config);
    CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin: &HeaderValue, _| {
            origin
                .to_str()
                .map(|o| is_origin_allowed(o, &allowed))
                .unwrap_or(false)
        }))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([header::AUTHORIZATION, header::CONTENT_TYPE])
}

async fn security_headers(
    req: axum::extract::Request,
    next: axum::middleware::Next,
) -> axum::response::Response {
    let mut res = next.run(req).await;
    let h = res.headers_mut();
    use axum::http::{header, HeaderValue};
    h.entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert(HeaderValue::from_static("nosniff"));
    h.entry(header::X_FRAME_OPTIONS)
        .or_insert(HeaderValue::from_static("DENY"));
    h.entry(header::REFERRER_POLICY)
        .or_insert(HeaderValue::from_static("strict-origin-when-cross-origin"));
    h.entry("permissions-policy")
        .or_insert(HeaderValue::from_static(
            "camera=(), microphone=(), geolocation=()",
        ));
    h.entry(header::CONTENT_SECURITY_POLICY)
        .or_insert(HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src-elem 'self' https://fonts.googleapis.com; style-src-attr 'unsafe-inline'; font-src 'self' https://fonts.gstatic.com; img-src 'self' data: https://assets.ppy.sh; media-src 'self' https://b.ppy.sh; connect-src 'self'; object-src 'none'; base-uri 'self'; frame-ancestors 'none'",
        ));
    res
}

fn build_router(state: AppState) -> Router {
    let cors = build_cors_layer(&state.config);

    let api_routes = Router::new()
        .route("/health", get(api::health))
        .route("/stats", get(api::server_stats))
        .route("/online", get(api::online_players))
        .route("/leaderboard", get(api::leaderboard))
        .route("/scores/recent", get(api::recent_scores))
        .route("/scores/{id}", get(api::score_detail))
        .route("/replays/{score_id}", get(api::download_replay))
        .route("/beatmaps", get(api::list_beatmaps))
        .route("/beatmaps/search", get(api::search_beatmaps))
        .route("/beatmaps/sync", post(api::sync_beatmaps))
        .route("/beatmaps/{md5}", get(api::beatmap_board))
        .route(
            "/beatmaps/{md5}/rank-request",
            post(api::create_rank_request),
        )
        .route("/users/search", get(api::search_players))
        .route(
            "/users/me/avatar",
            post(api::upload_avatar).delete(api::reset_avatar).layer(
                axum::extract::DefaultBodyLimit::max(api::AVATAR_LIMIT + 65536),
            ),
        )
        .route(
            "/users/me/banner",
            post(api::upload_banner).delete(api::reset_banner).layer(
                axum::extract::DefaultBodyLimit::max(api::BANNER_LIMIT + 65536),
            ),
        )
        .route("/users/me/profile", patch(api::update_my_profile))
        .route("/users/me/password", post(api::change_my_password))
        .route("/users/me/friends", get(api::my_friends))
        .route(
            "/users/{id}/friend",
            post(api::add_friend).delete(api::remove_friend),
        )
        .route("/multiplayer", get(api::list_multiplayer_rooms))
        .route("/matches", get(api::list_matches))
        .route("/matches/{id}", get(api::get_match))
        .route("/clans", get(api::list_clans).post(api::create_clan))
        .route("/clans/leave", post(api::leave_clan))
        .route("/clans/{id}", get(api::get_clan).delete(api::delete_clan))
        .route("/clans/{id}/join", post(api::join_clan))
        .route("/users/{id}", get(api::get_user))
        .route("/auth/register", post(api::register))
        .route("/auth/login", post(api::login))
        .route("/auth/reset-password", post(api::reset_password))
        .route("/auth/me", get(api::auth_me))
        .route("/auth/logout", post(api::auth_logout))
        .route("/admin/users", get(api::admin_list_users))
        .route("/admin/users/{id}/role", patch(api::admin_update_user_role))
        .route(
            "/admin/users/{id}/restrict",
            patch(api::admin_restrict_user),
        )
        .route("/admin/audit", get(api::admin_audit_log))
        .route(
            "/admin/invites",
            post(api::admin_create_invite).get(api::admin_list_invites),
        )
        .route("/admin/invites/{code}", delete(api::admin_revoke_invite))
        .route(
            "/admin/users/{id}/reset-token",
            post(api::admin_reset_token),
        )
        .route(
            "/admin/announcement",
            axum::routing::put(api::admin_set_announcement),
        )
        .route("/admin/rank-requests", get(api::admin_list_rank_requests))
        .route(
            "/admin/rank-requests/{id}/resolve",
            post(api::admin_resolve_rank_request),
        )
        .route("/admin/flags", get(api::admin_list_flags))
        .route("/admin/flags/{id}/resolve", post(api::admin_resolve_flag))
        .route(
            "/admin/beatmaps/{md5}/status",
            patch(api::admin_update_beatmap_status),
        )
        .fallback(api::not_found);

    let osu_web_routes = Router::new()
        .route("/osu-getfriends.php", get(web_osu::get_friends))
        .route("/bancho_connect.php", get(web_osu::bancho_connect))
        .route("/check-updates.php", get(web_osu::check_updates))
        .route("/osu-osz2-getscores.php", get(web_osu::get_scores))
        .route(
            "/osu-submit-modular-selector.php",
            post(web_osu::submit_score),
        )
        .route("/osu-getreplay.php", get(web_osu::get_replay))
        .route("/osu-search.php", get(web_osu::osu_direct_search))
        .route("/osu-search-set.php", get(web_osu::osu_direct_search_set));

    Router::new()
        // Root handles both Web UI (GET browser) and Bancho protocol (POST / c.* host / osu! UA).
        .route("/", get(root_get).post(bancho::handle_bancho_post))
        .nest("/api", api_routes)
        .nest("/web", osu_web_routes)
        .route("/d/{set_id}", get(web_osu::beatmap_download))
        .route("/a/{id}", get(assets::serve_avatar))
        .route("/b/{id}", get(assets::serve_banner))
        .fallback(assets::serve_spa)
        .layer(cors)
        .layer(axum::middleware::from_fn(security_headers))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

async fn root_get(State(state): State<AppState>, headers: HeaderMap, uri: Uri) -> Response {
    let host = headers
        .get("host")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    let user_agent = headers
        .get("user-agent")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();

    let is_bancho_host = host.starts_with("c.")
        || host.starts_with("c4.")
        || host.starts_with("c5.")
        || host.starts_with("c6.")
        || host.starts_with("ce.")
        || user_agent.eq_ignore_ascii_case("osu!");

    if is_bancho_host {
        bancho::handle_bancho_get(State(state))
            .await
            .into_response()
    } else {
        assets::serve_spa(State(state), headers, uri).await
    }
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

#[cfg(test)]
mod e2e_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn production_cors_allows_exact_origins_and_rejects_wildcards() {
        let cfg = ServerConfig {
            domain: "example.com".to_string(),
            ..Default::default()
        };
        let allowed = default_allowed_origins(&cfg);
        assert!(is_origin_allowed("https://example.com", &allowed));
        assert!(is_origin_allowed("https://osu.example.com", &allowed));
        assert!(!is_origin_allowed("https://evil.example.com", &allowed));
        assert!(!is_origin_allowed("http://example.com", &allowed));
        assert!(!is_origin_allowed("http://localhost:8080", &allowed));
        assert!(!is_origin_allowed("https://attacker.tld", &allowed));
    }
}
