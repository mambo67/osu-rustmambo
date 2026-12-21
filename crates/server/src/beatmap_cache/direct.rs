use super::*;

/// Child difficulty returned inside a `catboy.best` beatmapset object.
#[derive(Debug, Clone, Deserialize)]
pub struct DirectChildBeatmap {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub mode_int: i64,
    #[serde(default)]
    pub difficulty_rating: f64,
    #[serde(default)]
    pub cs: f64,
    #[serde(default)]
    pub accuracy: f64,
    #[serde(default)]
    pub ar: f64,
    #[serde(default)]
    pub drain: f64,
}

/// Beatmapset summary returned by `catboy.best` search/set endpoints for osu!direct.
#[derive(Debug, Clone, Deserialize)]
pub struct DirectBeatmapSet {
    pub id: i64,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub creator: String,
    #[serde(default)]
    pub ranked: Option<i64>,
    #[serde(default)]
    pub status: Option<String>,
    #[serde(default)]
    pub last_updated: String,
    #[serde(default)]
    pub video: bool,
    #[serde(default)]
    pub beatmaps: Vec<DirectChildBeatmap>,
}

/// Searches beatmapsets from Bancho mirrors for osu!direct (`/web/osu-search.php`).
pub async fn search_beatmapsets(
    state: &AppState,
    query: &str,
    ranked_status: i64,
    mode: i64,
    page: i64,
) -> Result<Vec<DirectBeatmapSet>, String> {
    let mut params: Vec<(&str, String)> = vec![
        ("limit", "100".to_string()),
        ("offset", (page.max(0) * 100).to_string()),
    ];

    let trimmed = query.trim();
    if !trimmed.is_empty()
        && !matches!(
            trimmed.to_ascii_lowercase().as_str(),
            "newest" | "top rated" | "most played"
        )
    {
        params.push(("query", trimmed.to_string()));
    }

    // osu!direct ranked filter: 0/7=Ranked, 2=Pending, 3=Qualified, 4=All, 5=Pending, 6=Graveyard, 8=Loved
    match ranked_status {
        0 | 7 => params.push(("status", "1".to_string())),
        2 | 5 => params.push(("status", "0".to_string())),
        3 => params.push(("status", "3".to_string())),
        6 => params.push(("status", "-2".to_string())),
        8 => params.push(("status", "4".to_string())),
        _ => {}
    }

    if (0..=3).contains(&mode) {
        params.push(("mode", mode.to_string()));
    }

    for mirror in state.config.valid_mirrors() {
        let base = format!("{mirror}/api/v2/search");
        let Ok(resp) = state.http.get(&base).query(&params).send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        if let Some(sets) = fetch_json_bounded::<Vec<DirectBeatmapSet>>(resp, &base).await {
            return Ok(sets);
        }
    }

    Err("mirror search unavailable".to_string())
}

/// Fetches a single beatmapset by `set_id`, `beatmap_id`, or `md5` for `/web/osu-search-set.php`.
///
/// Set lookups consult the negative cache (`set:<set_id>`) before hitting the
/// mirrors so nonexistent sets are not re-queried on every osu!direct request.
pub async fn fetch_beatmapset_for_direct(
    state: &AppState,
    set_id: Option<i64>,
    beatmap_id: Option<i64>,
    md5: Option<&str>,
) -> Option<DirectBeatmapSet> {
    let bases: Vec<String> = state
        .config
        .valid_mirrors()
        .iter()
        .map(|m| format!("{m}/api/v2/s"))
        .collect();
    fetch_beatmapset_for_direct_from_bases(state, set_id, beatmap_id, md5, &bases).await
}

pub(super) async fn fetch_beatmapset_for_direct_from_bases(
    state: &AppState,
    set_id: Option<i64>,
    beatmap_id: Option<i64>,
    md5: Option<&str>,
    set_bases: &[String],
) -> Option<DirectBeatmapSet> {
    if let Some(sid) = set_id.filter(|&id| id > 0) {
        if let MirrorOutcome::Found(set) = fetch_direct_set_from_bases(state, sid, set_bases).await
        {
            return Some(set);
        }
    }

    let resolved_set_id = if let Some(bid) = beatmap_id.filter(|&id| id > 0) {
        ensure_beatmap_by_id(state, bid)
            .await
            .map(|(b, _)| b.set_id)
    } else if let Some(hash) = md5.map(str::trim).filter(|s| !s.is_empty()) {
        ensure_beatmap(state, hash).await.map(|(b, _)| b.set_id)
    } else {
        None
    };

    if let Some(sid) = resolved_set_id.filter(|&id| id > 0) {
        if let MirrorOutcome::Found(set) = fetch_direct_set_from_bases(state, sid, set_bases).await
        {
            return Some(set);
        }
    }

    None
}

async fn fetch_direct_set_from_bases(
    state: &AppState,
    set_id: i64,
    bases: &[String],
) -> MirrorOutcome<DirectBeatmapSet> {
    let set_key = set_negative_key(set_id);
    if state.negative_cache_get(&set_key).is_some() {
        return MirrorOutcome::TransientError;
    }

    let mut votes = OutcomeVotes::default();
    for base in bases {
        let url = format!("{base}/{set_id}");
        match state.http.get(&url).send().await {
            Ok(resp) if resp.status().is_success() => {
                if let Some(set) = fetch_json_bounded::<DirectBeatmapSet>(resp, &url).await {
                    state.negative_cache_evict(&set_key);
                    return MirrorOutcome::Found(set);
                }
                votes.note_transient();
            }
            Ok(resp) => votes.note_status(resp.status()),
            Err(e) => {
                warn!(%url, "beatmapset lookup failed: {e}");
                votes.note_transient();
            }
        }
    }

    let outcome = votes.finish();
    state.negative_cache_put(set_key, negative_kind(&outcome));
    outcome
}
