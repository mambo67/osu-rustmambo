mod api;
mod assets;
mod bancho;
mod beatmap_cache;
pub mod multiplayer;
pub mod replay_availability;
pub mod state;
mod web_osu;

pub use api::{recalculate_all_ranked_pp_offline, BulkPpRecalcSummary};
use axum::{
    extract::State,
    http::{header, HeaderMap, HeaderValue, Method, Uri},
    response::{IntoResponse, Response},
    routing::{delete, get, patch, post},
    Router,
};
use osu_aio_core::ServerConfig;
use tower_http::{
    cors::{AllowOrigin, CorsLayer},
    trace::TraceLayer,
};

use crate::state::AppState;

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
            "default-src 'self'; script-src 'self'; style-src-elem 'self'; style-src-attr 'unsafe-inline'; font-src 'self'; img-src 'self' data: https://assets.ppy.sh; media-src 'self' https://b.ppy.sh; connect-src 'self'; object-src 'none'; base-uri 'self'; frame-ancestors 'none'",
        ));
    res
}

pub fn build_router(state: AppState) -> Router {
    let cors = build_cors_layer(&state.config);

    let api_routes = Router::new()
        .route("/health", get(api::health))
        .route("/stats", get(api::server_stats))
        .route("/online", get(api::online_players))
        .route("/leaderboard", get(api::leaderboard))
        .route("/scores/recent", get(api::recent_scores))
        .route("/scores/{id}", get(api::score_detail))
        .route("/replays/{score_id}", get(api::download_replay))
        .route("/replays/{score_id}/data", get(api::replay_data))
        .route("/scores/stream", get(api::scores_stream))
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
        .route("/users/me/export", get(api::export_my_data))
        .route("/users/me", delete(api::delete_my_account))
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
        .route("/admin/users/{id}", get(api::admin_get_user))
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
        .route(
            "/admin/scores/reverify",
            post(api::admin_reverify_legacy_scores),
        )
        .route(
            "/admin/pp-jobs",
            get(api::pp_status).post(api::start_pp_job),
        )
        .route("/admin/pp-jobs/history", get(api::pp_history))
        .route("/admin/pp-jobs/{id}/cancel", post(api::cancel_pp_job))
        .route(
            "/admin/recalculate-all-pp",
            post(api::admin_recalculate_all_pp),
        )
        .fallback(api::not_found);

    let osu_web_routes = Router::new()
        .route("/osu-getfriends.php", get(web_osu::get_friends))
        .route("/bancho_connect.php", get(web_osu::bancho_connect))
        .route("/check-updates.php", get(web_osu::check_updates))
        .route("/osu-osz2-getscores.php", get(web_osu::get_scores))
        .route(
            "/osu-submit-modular-selector.php",
            post(web_osu::submit_score)
                .layer(axum::extract::DefaultBodyLimit::max(11 * 1024 * 1024)),
        )
        .route("/osu-getreplay.php", get(web_osu::get_replay))
        .route("/osu-search.php", get(web_osu::osu_direct_search))
        .route("/osu-search-set.php", get(web_osu::osu_direct_search_set));

    Router::new()
        // Root handles both Web UI (GET browser) and Bancho protocol (POST / c.* host / osu! UA).
        .route("/", get(root_get).post(bancho::handle_bancho_post))
        .nest("/api", api_routes)
        .nest("/web", osu_web_routes)
        .route("/metrics", get(api::metrics))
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
