mod api;
mod assets;
mod bancho;
mod beatmap_cache;
mod state;
mod web_osu;

use axum::{
    extract::State,
    http::{HeaderMap, Uri},
    response::{IntoResponse, Response},
    routing::{get, patch, post},
    Router,
};
use osu_aio_core::{Database, ServerConfig};
use tower_http::{cors::CorsLayer, trace::TraceLayer};
use tracing::info;
use tracing_subscriber::EnvFilter;

use crate::state::AppState;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("osu_aio_server=info,osu_aio_core=info,tower_http=info"));
    tracing_subscriber::fmt().with_env_filter(filter).init();

    let config = ServerConfig::load_or_default("config.toml")?;
    std::fs::create_dir_all(&config.data_dir)?;

    let db = Database::connect(&config.database_url).await?;
    let bind_addr = config.bind_addr();
    let server_name = config.server_name.clone();
    let state = AppState::new(config, db);

    let app = build_router(state);

    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
    info!("{server_name} all-in-one server listening on http://{bind_addr}");
    info!("osu!stable client launch flag: -devserver {bind_addr}");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    Ok(())
}

fn build_router(state: AppState) -> Router {
    let api_routes = Router::new()
        .route("/health", get(api::health))
        .route("/stats", get(api::server_stats))
        .route("/online", get(api::online_players))
        .route("/leaderboard", get(api::leaderboard))
        .route("/beatmaps", get(api::list_beatmaps))
        .route("/beatmaps/sync", post(api::sync_beatmaps))
        .route("/users/{id}", get(api::get_user))
        .route("/auth/register", post(api::register))
        .route("/auth/login", post(api::login))
        .route("/auth/me", get(api::auth_me))
        .route("/auth/logout", post(api::auth_logout))
        .route("/admin/users", get(api::admin_list_users))
        .route("/admin/users/{id}/role", patch(api::admin_update_user_role))
        .route(
            "/admin/beatmaps/{md5}/status",
            patch(api::admin_update_beatmap_status),
        );

    let osu_web_routes = Router::new()
        .route("/osu-getfriends.php", get(web_osu::get_friends))
        .route("/bancho_connect.php", get(web_osu::bancho_connect))
        .route("/check-updates.php", get(web_osu::check_updates))
        .route("/osu-osz2-getscores.php", get(web_osu::get_scores))
        .route("/osu-submit-modular-selector.php", post(web_osu::submit_score))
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
        .fallback(assets::serve_spa)
        .layer(CorsLayer::permissive())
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
        bancho::handle_bancho_get(State(state)).await.into_response()
    } else {
        assets::serve_spa(headers, uri).await
    }
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    info!("Shutdown signal received, stopping server...");
}
