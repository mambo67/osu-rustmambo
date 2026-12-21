use super::*;

/// `/d/{set_id}` — redirects beatmap download requests to a public osu! mirror.
pub async fn beatmap_download(State(state): State<AppState>, Path(set_id): Path<i64>) -> Response {
    let target = format!("{}/d/{set_id}", state.config.download_mirror());
    Redirect::temporary(&target).into_response()
}

#[derive(Debug, Deserialize)]
pub struct DirectSearchQuery {
    pub u: String,
    pub h: String,
    #[serde(default = "default_direct_ranked")]
    pub r: i64,
    #[serde(default)]
    pub q: String,
    #[serde(default = "default_direct_mode")]
    pub m: i64,
    #[serde(default)]
    pub p: i64,
}

fn default_direct_ranked() -> i64 {
    0
}

fn default_direct_mode() -> i64 {
    -1
}

/// `/web/osu-search.php` — osu!direct beatmapset search with short-lived cache and rate limit.
pub async fn osu_direct_search(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<DirectSearchQuery>,
) -> Response {
    let user = match state
        .authenticate_bancho(&client_ip(&state, peer_addr, &headers), &q.u, &q.h)
        .await
    {
        Ok(u) => u,
        Err(e) => return (auth_status(&e), "").into_response(),
    };

    let cache_key = format!(
        "{}|{}|{}|{}",
        q.r,
        q.m,
        q.p,
        q.q.trim().to_ascii_lowercase()
    );
    let now = std::time::Instant::now();
    if let Some(cached) = state.direct_search_cache.get(&cache_key) {
        if cached.expires_at > now {
            return (StatusCode::OK, cached.body.clone()).into_response();
        }
    }

    if !state.allow_mirror_request(user.id).await {
        return (
            StatusCode::OK,
            "-1\nRate limit exceeded. Please wait a moment before searching again.",
        )
            .into_response();
    }

    let sets = match beatmap_cache::search_beatmapsets(&state, &q.q, q.r, q.m, q.p).await {
        Ok(s) => s,
        Err(_) => {
            return (
                StatusCode::OK,
                "-1\nFailed to retrieve data from the beatmap mirror.",
            )
                .into_response()
        }
    };

    let count_header = if sets.len() >= 100 { 101 } else { sets.len() };
    let mut lines = Vec::with_capacity(sets.len() + 1);
    lines.push(count_header.to_string());
    for set in &sets {
        lines.push(format_direct_set_line(set, true));
    }
    let body = lines.join("\n");

    state.direct_search_cache.insert(
        cache_key,
        crate::state::CachedDirectSearch {
            expires_at: now + std::time::Duration::from_secs(60),
            body: body.clone(),
        },
    );

    (StatusCode::OK, body).into_response()
}

#[derive(Debug, Deserialize)]
pub struct DirectSetQuery {
    pub u: String,
    pub h: String,
    pub s: Option<i64>,
    pub b: Option<i64>,
    pub c: Option<String>,
}

/// `/web/osu-search-set.php` — osu!direct single-set lookup by set ID, beatmap ID, or MD5.
pub async fn osu_direct_search_set(
    State(state): State<AppState>,
    ConnectInfo(peer_addr): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    Query(q): Query<DirectSetQuery>,
) -> Response {
    let user = match state
        .authenticate_bancho(&client_ip(&state, peer_addr, &headers), &q.u, &q.h)
        .await
    {
        Ok(u) => u,
        Err(e) => return (auth_status(&e), "").into_response(),
    };

    if !state.allow_mirror_request(user.id).await {
        return (StatusCode::TOO_MANY_REQUESTS, "").into_response();
    }

    let Some(set) =
        beatmap_cache::fetch_beatmapset_for_direct(&state, q.s, q.b, q.c.as_deref()).await
    else {
        return (StatusCode::OK, "").into_response();
    };

    (StatusCode::OK, format_direct_set_line(&set, false)).into_response()
}

fn format_direct_set_line(set: &beatmap_cache::DirectBeatmapSet, include_diffs: bool) -> String {
    let status = beatmap_cache::mirror_status_to_osu_stable(set.ranked, set.status.as_deref());
    let has_video = if set.video { 1 } else { 0 };
    let last_updated = if set.last_updated.is_empty() {
        "2026-01-01T00:00:00Z".to_string()
    } else {
        set.last_updated.clone()
    };

    let artist = sanitize_direct_field(&set.artist);
    let title = sanitize_direct_field(&set.title);
    let creator = sanitize_direct_field(&set.creator);

    let base = format!(
        "{}.osz|{}|{}|{}|{}|10.0|{}|{}|0|{}|0|0|0",
        set.id, artist, title, creator, status, last_updated, set.id, has_video
    );

    if !include_diffs {
        return base;
    }

    let diffs: Vec<String> = set
        .beatmaps
        .iter()
        .map(|bm| {
            let diff_name = sanitize_direct_field(&bm.version).replace([',', '@'], " ");
            format!(
                "[{:.2}*] {} {{cs: {} / od: {} / ar: {} / hp: {}}}@{}",
                bm.difficulty_rating, diff_name, bm.cs, bm.accuracy, bm.ar, bm.drain, bm.mode_int
            )
        })
        .collect();

    format!("{base}|{}", diffs.join(","))
}

fn sanitize_direct_field(s: &str) -> String {
    s.replace('|', " ").replace(['\r', '\n'], " ")
}
