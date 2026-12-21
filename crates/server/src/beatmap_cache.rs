use std::path::PathBuf;

use osu_aio_core::BeatmapRecord;
use serde::Deserialize;
use tracing::{debug, info, warn};

use crate::state::{AppState, NegativeCacheKind};

#[derive(Debug, Deserialize)]
struct MirrorBeatmapSet {
    #[serde(default)]
    id: i64,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    creator: String,
    #[serde(default)]
    ranked: Option<i64>,
    #[serde(default)]
    status: Option<String>,
}

#[derive(Debug, Deserialize)]
struct MirrorBeatmapResponse {
    id: i64,
    #[serde(alias = "set_id", default)]
    beatmapset_id: i64,
    #[serde(default)]
    checksum: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
    #[serde(default)]
    version: String,
    #[serde(default)]
    creator: String,
    #[serde(default)]
    mode_int: i64,
    #[serde(default)]
    ranked: Option<i64>,
    #[serde(default)]
    status: Option<String>,
    #[serde(default)]
    difficulty_rating: f64,
    #[serde(default)]
    bpm: f64,
    #[serde(default)]
    max_combo: i64,
    #[serde(alias = "beatmapset", default)]
    set: Option<MirrorBeatmapSet>,
}

const MAX_MIRROR_JSON_BYTES: usize = 2 * 1024 * 1024; // 2 MiB
const MAX_OSU_FILE_BYTES: usize = 5 * 1024 * 1024; // 5 MiB

/// Outcome of querying every configured mirror for one resource.
///
/// The distinction matters for negative caching: `NotFound` means every
/// mirror explicitly answered 404/410 (safe to cache for minutes), while
/// `TransientError` covers network/timeout failures, 429, 5xx, and parse
/// failures (cache only briefly, if at all).
#[derive(Debug)]
enum MirrorOutcome<T> {
    Found(T),
    NotFound,
    TransientError,
}

/// Per-mirror vote tally used to aggregate a [`MirrorOutcome`].
#[derive(Debug, Default)]
struct OutcomeVotes {
    attempts: usize,
    not_found: usize,
    transient: bool,
}

impl OutcomeVotes {
    fn note_not_found(&mut self) {
        self.attempts += 1;
        self.not_found += 1;
    }

    fn note_transient(&mut self) {
        self.attempts += 1;
        self.transient = true;
    }

    fn note_status(&mut self, status: reqwest::StatusCode) {
        // Only an explicit 404/410 is a definitive "does not exist" vote;
        // 429/5xx/other statuses are treated as transient failures.
        if matches!(status.as_u16(), 404 | 410) {
            self.note_not_found();
        } else {
            self.note_transient();
        }
    }

    fn finish<T>(self) -> MirrorOutcome<T> {
        if self.attempts > 0 && !self.transient && self.not_found == self.attempts {
            MirrorOutcome::NotFound
        } else {
            MirrorOutcome::TransientError
        }
    }
}

fn negative_kind(outcome: &MirrorOutcome<impl Sized>) -> NegativeCacheKind {
    match outcome {
        MirrorOutcome::NotFound => NegativeCacheKind::NotFound,
        // Callers only invoke this for non-`Found` outcomes.
        MirrorOutcome::Found(_) | MirrorOutcome::TransientError => {
            NegativeCacheKind::TransientError
        }
    }
}

fn md5_negative_key(md5: &str) -> String {
    format!("md5:{}", md5.trim().to_ascii_lowercase())
}

fn id_negative_key(beatmap_id: i64) -> String {
    format!("id:{beatmap_id}")
}

fn osu_negative_key(beatmap_id: i64) -> String {
    format!("osu:{beatmap_id}")
}

fn set_negative_key(set_id: i64) -> String {
    format!("set:{set_id}")
}

fn osu_file_urls(mirrors: &[String], beatmap_id: i64) -> Vec<String> {
    let mut v: Vec<String> = mirrors
        .iter()
        .map(|m| format!("{m}/osu/{beatmap_id}"))
        .collect();
    v.push(format!("https://osu.ppy.sh/osu/{beatmap_id}"));
    v
}

async fn read_bounded_bytes(mut resp: reqwest::Response, max_bytes: usize) -> Option<Vec<u8>> {
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            warn!(len, max_bytes, "mirror response exceeded max byte limit");
            return None;
        }
    }

    let mut buf = Vec::new();
    while let Ok(Some(chunk)) = resp.chunk().await {
        if buf.len() + chunk.len() > max_bytes {
            warn!(max_bytes, "mirror stream exceeded max byte limit");
            return None;
        }
        buf.extend_from_slice(&chunk);
    }
    Some(buf)
}

async fn fetch_json_bounded<T: serde::de::DeserializeOwned>(
    resp: reqwest::Response,
    url: &str,
) -> Option<T> {
    let bytes = read_bounded_bytes(resp, MAX_MIRROR_JSON_BYTES).await?;
    match serde_json::from_slice::<T>(&bytes) {
        Ok(val) => Some(val),
        Err(e) => {
            warn!(%url, "failed to parse mirror json: {e}");
            None
        }
    }
}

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

/// Converts osu! API v2 / Bancho mirror status (`ranked` int or `status` string)
/// into osu!stable client status integer (`0`=Pending/WIP/Graveyard, `2`=Ranked,
/// `3`=Approved, `4`=Qualified, `5`=Loved).
pub fn mirror_status_to_osu_stable(ranked: Option<i64>, status: Option<&str>) -> i64 {
    if let Some(s) = status {
        match s.to_ascii_lowercase().as_str() {
            "ranked" => return 2,
            "approved" => return 3,
            "qualified" => return 4,
            "loved" => return 5,
            "pending" | "wip" | "graveyard" => return 0,
            _ => {}
        }
    }

    match ranked.unwrap_or(0) {
        1 => 2,
        2 => 3,
        3 => 4,
        4 => 5,
        _ => 0,
    }
}

fn is_hex_md5(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
fn bytes_match_md5(bytes: &[u8], expected: Option<&str>) -> bool {
    match expected {
        Some(e) if is_hex_md5(e) => osu_aio_core::auth::md5_hex(bytes).eq_ignore_ascii_case(e),
        _ => true,
    }
}
async fn cached_file_valid(path: &std::path::Path, expected: Option<&str>) -> bool {
    if !matches!(expected, Some(e) if is_hex_md5(e)) {
        return true;
    }
    match tokio::fs::read(path).await {
        Ok(b) => bytes_match_md5(&b, expected),
        Err(_) => false,
    }
}

/// Returns the local filesystem path where a beatmap `.osu` file is cached.
pub fn cached_osu_path(data_dir: &str, beatmap_id: i64) -> PathBuf {
    PathBuf::from(data_dir)
        .join("beatmaps")
        .join(format!("{beatmap_id}.osu"))
}

/// Ensures beatmap metadata (in SQLite) and `.osu` file (on disk) are cached locally by MD5.
///
/// The MD5 is normalized to lowercase trim form, and a hit in the negative
/// cache (`md5:<md5>`) short-circuits the upstream mirror queries.
pub async fn ensure_beatmap(
    state: &AppState,
    md5: &str,
) -> Option<(BeatmapRecord, Option<PathBuf>)> {
    let md5 = md5.trim().to_ascii_lowercase();
    if md5.is_empty() {
        return None;
    }

    let existing = state.db.get_beatmap_by_md5(&md5).await.ok().flatten();
    if let Some(bm) = existing {
        if bm.id > 0 && bm.title != "Unknown Title" {
            let path = cached_osu_path(&state.config.data_dir, bm.id);
            if path.exists() && cached_file_valid(&path, Some(&bm.md5)).await {
                return Some((bm, Some(path)));
            }
            if path.exists() {
                warn!("cached .osu MD5 mismatch, refetching");
            }
            let downloaded = fetch_and_cache_osu_file(state, bm.id, Some(&bm.md5)).await;
            return Some((bm, downloaded));
        }
    }

    let urls: Vec<String> = state
        .config
        .valid_mirrors()
        .iter()
        .map(|m| format!("{m}/api/v2/md5/{md5}"))
        .collect();
    fetch_and_store_beatmap_by_md5_inner(state, &md5, &urls, false).await
}

/// Ensures beatmap metadata and `.osu` file are cached locally by numeric beatmap ID.
///
/// A hit in the negative cache (`id:<beatmap_id>`) short-circuits the
/// upstream mirror queries.
pub async fn ensure_beatmap_by_id(
    state: &AppState,
    beatmap_id: i64,
) -> Option<(BeatmapRecord, Option<PathBuf>)> {
    let urls: Vec<String> = state
        .config
        .valid_mirrors()
        .iter()
        .map(|m| format!("{m}/api/v2/b/{beatmap_id}"))
        .collect();
    ensure_beatmap_by_id_inner(state, beatmap_id, &urls).await
}

async fn ensure_beatmap_by_id_inner(
    state: &AppState,
    beatmap_id: i64,
    urls: &[String],
) -> Option<(BeatmapRecord, Option<PathBuf>)> {
    if beatmap_id <= 0 {
        return None;
    }

    if let Some(bm) = state.db.get_beatmap_by_id(beatmap_id).await.ok().flatten() {
        if bm.title != "Unknown Title" {
            let path = cached_osu_path(&state.config.data_dir, bm.id);
            if path.exists() && cached_file_valid(&path, Some(&bm.md5)).await {
                return Some((bm, Some(path)));
            }
            if path.exists() {
                warn!("cached .osu MD5 mismatch, refetching");
            }
            let downloaded = fetch_and_cache_osu_file(state, bm.id, Some(&bm.md5)).await;
            return Some((bm, downloaded));
        }
    }

    let id_key = id_negative_key(beatmap_id);
    if state.negative_cache_get(&id_key).is_some() {
        return None;
    }

    let meta = match fetch_mirror_metadata_from_urls(state, urls).await {
        MirrorOutcome::Found(meta) => meta,
        outcome @ (MirrorOutcome::NotFound | MirrorOutcome::TransientError) => {
            state.negative_cache_put(id_key, negative_kind(&outcome));
            return None;
        }
    };
    let checksum = meta.checksum.clone();
    let md5 = if checksum.is_empty() {
        format!("id:{beatmap_id}")
    } else {
        checksum.clone()
    };
    let record = build_beatmap_record(&md5, meta);
    match state.db.upsert_beatmap(&record).await {
        Ok(()) => {
            state.negative_cache_evict(&id_key);
            if !checksum.is_empty() {
                state.negative_cache_evict(&md5_negative_key(&checksum));
            }
        }
        Err(e) => {
            warn!(beatmap_id, "failed to store beatmap metadata: {e}");
            state.negative_cache_put(id_key, NegativeCacheKind::TransientError);
        }
    }
    let osu_path = fetch_and_cache_osu_file(state, record.id, Some(&record.md5)).await;
    Some((record, osu_path))
}

/// Fetches fresh beatmap metadata by MD5 from Bancho mirrors and updates SQLite.
///
/// This is the manual-refresh entry point (Bancho `!sync`, admin beatmap
/// sync): it **bypasses** the negative cache so an explicit re-sync always
/// re-queries the mirrors. A fresh failure still refreshes the negative
/// entry afterwards, and a successful fetch stored in the DB evicts both
/// the `md5:<md5>` and `id:<beatmap_id>` negative entries.
pub async fn fetch_and_store_beatmap_by_md5(
    state: &AppState,
    md5: &str,
) -> Option<(BeatmapRecord, Option<PathBuf>)> {
    let md5 = md5.trim().to_ascii_lowercase();
    let urls: Vec<String> = state
        .config
        .valid_mirrors()
        .iter()
        .map(|m| format!("{m}/api/v2/md5/{md5}"))
        .collect();
    fetch_and_store_beatmap_by_md5_inner(state, &md5, &urls, true).await
}

async fn fetch_and_store_beatmap_by_md5_inner(
    state: &AppState,
    md5: &str,
    urls: &[String],
    bypass_negative_cache: bool,
) -> Option<(BeatmapRecord, Option<PathBuf>)> {
    let md5 = md5.trim().to_ascii_lowercase();
    if md5.is_empty() {
        return None;
    }
    let md5_key = md5_negative_key(&md5);
    if !bypass_negative_cache && state.negative_cache_get(&md5_key).is_some() {
        return None;
    }

    let meta = match fetch_mirror_metadata_from_urls(state, urls).await {
        MirrorOutcome::Found(meta) => meta,
        outcome @ (MirrorOutcome::NotFound | MirrorOutcome::TransientError) => {
            state.negative_cache_put(md5_key, negative_kind(&outcome));
            return None;
        }
    };
    let record = build_beatmap_record(&md5, meta);

    match state.db.upsert_beatmap(&record).await {
        Ok(()) => {
            info!(
                beatmap_id = record.id,
                status = record.status,
                title = %format!("{} - {} [{}]", record.artist, record.title, record.version),
                "Synced beatmap from Bancho mirror"
            );
            state.negative_cache_evict(&md5_key);
            if record.id > 0 {
                state.negative_cache_evict(&id_negative_key(record.id));
            }
        }
        Err(e) => {
            warn!(md5, "failed to store beatmap metadata: {e}");
            state.negative_cache_put(md5_key, NegativeCacheKind::TransientError);
        }
    }

    let osu_path = fetch_and_cache_osu_file_from_urls(
        state,
        record.id,
        &osu_file_urls(&state.config.valid_mirrors(), record.id),
        bypass_negative_cache,
        Some(&record.md5),
    )
    .await;
    Some((record, osu_path))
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

async fn fetch_beatmapset_for_direct_from_bases(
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

async fn fetch_mirror_metadata_from_urls(
    state: &AppState,
    urls: &[String],
) -> MirrorOutcome<MirrorBeatmapResponse> {
    let mut votes = OutcomeVotes::default();
    for url in urls {
        let resp = match state.http.get(url).send().await {
            Ok(r) if r.status().is_success() => r,
            Ok(r) => {
                debug!(%url, status = %r.status(), "beatmap not found on mirror");
                votes.note_status(r.status());
                continue;
            }
            Err(e) => {
                warn!(%url, "mirror lookup failed: {e}");
                votes.note_transient();
                continue;
            }
        };

        match fetch_json_bounded::<MirrorBeatmapResponse>(resp, url).await {
            Some(meta) => return MirrorOutcome::Found(meta),
            // Parse failure / oversized body on a 2xx is a transient mirror
            // problem, not proof that the beatmap does not exist.
            None => votes.note_transient(),
        }
    }

    votes.finish()
}

fn build_beatmap_record(md5: &str, meta: MirrorBeatmapResponse) -> BeatmapRecord {
    let set_ref = meta.set.as_ref();
    let set_id = if meta.beatmapset_id > 0 {
        meta.beatmapset_id
    } else {
        set_ref.map(|s| s.id).unwrap_or(0)
    };

    let title = pick_non_empty(
        &meta.title,
        set_ref.map(|s| s.title.as_str()),
        "Unknown Title",
    );
    let artist = pick_non_empty(
        &meta.artist,
        set_ref.map(|s| s.artist.as_str()),
        "Unknown Artist",
    );
    let creator = pick_non_empty(&meta.creator, set_ref.map(|s| s.creator.as_str()), "");
    let version = if meta.version.is_empty() {
        "Normal".to_string()
    } else {
        meta.version
    };

    let ranked = meta.ranked.or_else(|| set_ref.and_then(|s| s.ranked));
    let status_str = meta
        .status
        .as_deref()
        .or_else(|| set_ref.and_then(|s| s.status.as_deref()));
    let osu_status = mirror_status_to_osu_stable(ranked, status_str);

    BeatmapRecord {
        id: meta.id,
        set_id,
        md5: md5.to_string(),
        title,
        artist,
        version,
        creator,
        mode: meta.mode_int,
        status: osu_status,
        stars: meta.difficulty_rating,
        bpm: meta.bpm,
        max_combo: meta.max_combo,
    }
}

fn pick_non_empty(primary: &str, secondary: Option<&str>, fallback: &str) -> String {
    if !primary.trim().is_empty() {
        return primary.to_string();
    }
    if let Some(sec) = secondary {
        if !sec.trim().is_empty() {
            return sec.to_string();
        }
    }
    fallback.to_string()
}

async fn fetch_and_cache_osu_file(
    state: &AppState,
    beatmap_id: i64,
    expected_md5: Option<&str>,
) -> Option<PathBuf> {
    fetch_and_cache_osu_file_from_urls(
        state,
        beatmap_id,
        &osu_file_urls(&state.config.valid_mirrors(), beatmap_id),
        false,
        expected_md5,
    )
    .await
}

/// Downloads a beatmap's `.osu` file from the given URLs into the local cache.
///
/// A negative-cache hit (`osu:<beatmap_id>`) short-circuits the download
/// unless `bypass_negative_cache` is set (manual refresh). A successful
/// download evicts the `osu:` entry; failures are cached as `NotFound` only
/// when every source explicitly answered 404/410, otherwise `TransientError`.
async fn fetch_and_cache_osu_file_from_urls(
    state: &AppState,
    beatmap_id: i64,
    urls: &[String],
    bypass_negative_cache: bool,
    expected_md5: Option<&str>,
) -> Option<PathBuf> {
    if beatmap_id <= 0 {
        return None;
    }
    let osu_key = osu_negative_key(beatmap_id);

    let path = cached_osu_path(&state.config.data_dir, beatmap_id);
    let stale = path.exists() && !cached_file_valid(&path, expected_md5).await;
    if path.exists() && !stale {
        state.negative_cache_evict(&osu_key);
        return Some(path);
    }
    if stale {
        warn!(beatmap_id, "cached .osu MD5 mismatch, refetching");
    }

    if !stale && !bypass_negative_cache && state.negative_cache_get(&osu_key).is_some() {
        return None;
    }

    if let Some(parent) = path.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }

    let mut votes = OutcomeVotes::default();
    for url in urls {
        let resp = match state.http.get(url).send().await {
            Ok(resp) => resp,
            Err(e) => {
                warn!(%url, "osu file download failed: {e}");
                votes.note_transient();
                continue;
            }
        };
        if !resp.status().is_success() {
            votes.note_status(resp.status());
            continue;
        }
        let Some(bytes) = read_bounded_bytes(resp, MAX_OSU_FILE_BYTES).await else {
            votes.note_transient();
            continue;
        };
        if !bytes_match_md5(&bytes, expected_md5) {
            warn!(%url, beatmap_id, "downloaded .osu MD5 mismatch");
            votes.note_transient();
            continue;
        }
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let tmp = path.with_file_name(format!(
            "{beatmap_id}.osu.tmp.{}.{}",
            std::process::id(),
            seq
        ));
        let write_res = async {
            tokio::fs::write(&tmp, &bytes).await?;
            tokio::fs::rename(&tmp, &path).await
        }
        .await;
        match write_res {
            Ok(()) => {
                state.negative_cache_evict(&osu_key);
                return Some(path);
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&tmp).await;
                warn!(%url, beatmap_id, "failed to write downloaded .osu file: {e}");
                votes.note_transient();
            }
        }
    }

    let outcome: MirrorOutcome<PathBuf> = votes.finish();
    state.negative_cache_put(osu_key, negative_kind(&outcome));
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_catboy_nested_beatmap_json() {
        let sample = r#"{
            "id": 75,
            "beatmapset_id": 1,
            "ranked": 1,
            "status": "ranked",
            "version": "Normal",
            "mode_int": 0,
            "difficulty_rating": 2.62,
            "bpm": 120.0,
            "max_combo": 314,
            "set": {
                "id": 1,
                "title": "DISCO PRINCE",
                "artist": "Kenji Ninuma",
                "creator": "peppy",
                "ranked": 1,
                "status": "ranked"
            }
        }"#;

        let parsed: MirrorBeatmapResponse = serde_json::from_str(sample).unwrap();
        let rec = build_beatmap_record("233f55099932d0696a3ef192041bc30d", parsed);
        assert_eq!(rec.id, 75);
        assert_eq!(rec.set_id, 1);
        assert_eq!(rec.title, "DISCO PRINCE");
        assert_eq!(rec.artist, "Kenji Ninuma");
        assert_eq!(rec.creator, "peppy");
        assert_eq!(rec.status, 2);
    }

    #[test]
    fn map_all_bancho_statuses() {
        assert_eq!(mirror_status_to_osu_stable(Some(1), Some("ranked")), 2);
        assert_eq!(mirror_status_to_osu_stable(Some(2), Some("approved")), 3);
        assert_eq!(mirror_status_to_osu_stable(Some(3), Some("qualified")), 4);
        assert_eq!(mirror_status_to_osu_stable(Some(4), Some("loved")), 5);
        assert_eq!(mirror_status_to_osu_stable(Some(0), Some("pending")), 0);
        assert_eq!(mirror_status_to_osu_stable(Some(-1), Some("wip")), 0);
        assert_eq!(mirror_status_to_osu_stable(Some(-2), Some("graveyard")), 0);
    }

    // ---- Negative-cache tests against a local mock mirror (no real network) ----

    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use osu_aio_core::{Database, ServerConfig};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use crate::state::{NegativeCacheEntry, NEGATIVE_CACHE_CAPACITY};

    struct MockMirror {
        base_url: String,
        responses: Arc<Mutex<HashMap<String, (u16, String)>>>,
        counts: Arc<Mutex<HashMap<String, usize>>>,
        handle: tokio::task::JoinHandle<()>,
    }

    impl Drop for MockMirror {
        fn drop(&mut self) {
            self.handle.abort();
        }
    }

    async fn spawn_mock_mirror() -> MockMirror {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let responses: Arc<Mutex<HashMap<String, (u16, String)>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let counts: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(HashMap::new()));
        let handle = tokio::spawn({
            let responses = Arc::clone(&responses);
            let counts = Arc::clone(&counts);
            async move {
                loop {
                    let Ok((mut sock, _)) = listener.accept().await else {
                        break;
                    };
                    let responses = Arc::clone(&responses);
                    let counts = Arc::clone(&counts);
                    tokio::spawn(async move {
                        let mut buf: Vec<u8> = Vec::new();
                        let mut chunk = [0u8; 2048];
                        loop {
                            match tokio::time::timeout(
                                Duration::from_secs(2),
                                sock.read(&mut chunk),
                            )
                            .await
                            {
                                Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                                Ok(Ok(n)) => {
                                    buf.extend_from_slice(&chunk[..n]);
                                    if String::from_utf8_lossy(&buf).contains("\r\n\r\n") {
                                        break;
                                    }
                                }
                            }
                        }
                        let request = String::from_utf8_lossy(&buf).into_owned();
                        let path = request.split_whitespace().nth(1).unwrap_or("/").to_string();
                        *counts.lock().unwrap().entry(path.clone()).or_default() += 1;
                        let (status, body) = responses
                            .lock()
                            .unwrap()
                            .get(&path)
                            .cloned()
                            .unwrap_or((404, String::new()));
                        let reason = match status {
                            200 => "OK",
                            404 => "Not Found",
                            410 => "Gone",
                            429 => "Too Many Requests",
                            500 => "Internal Server Error",
                            _ => "Status",
                        };
                        let response = format!(
                            "HTTP/1.1 {status} {reason}\r\ncontent-length: {}\r\ncontent-type: application/json\r\nconnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = sock.write_all(response.as_bytes()).await;
                        let _ = sock.shutdown().await;
                    });
                }
            }
        });
        MockMirror {
            base_url: format!("http://{addr}"),
            responses,
            counts,
            handle,
        }
    }

    impl MockMirror {
        fn set(&self, path: &str, status: u16, body: &str) {
            self.responses
                .lock()
                .unwrap()
                .insert(path.to_string(), (status, body.to_string()));
        }

        fn count(&self, path: &str) -> usize {
            self.counts.lock().unwrap().get(path).copied().unwrap_or(0)
        }
    }

    async fn negative_cache_test_state(label: &str) -> (AppState, std::path::PathBuf) {
        let unique = format!(
            "osu_negcache_{}_{}_{}",
            label,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let base_dir = std::env::temp_dir().join(unique);
        let data_dir = base_dir.join("data");
        std::fs::create_dir_all(data_dir.join("beatmaps")).unwrap();
        let config = ServerConfig {
            data_dir: data_dir.to_string_lossy().to_string(),
            database_url: format!("sqlite://{}", data_dir.join("test.db").display()),
            ..Default::default()
        };
        let db = Database::connect(&config.database_url).await.unwrap();
        let mut state = AppState::new(config, db);
        state.http = reqwest::Client::builder().no_proxy().build().unwrap();
        (state, base_dir)
    }

    fn sample_mirror_body(md5: &str) -> String {
        format!(
            r#"{{"id":75,"beatmapset_id":1,"checksum":"{md5}","title":"DISCO PRINCE","artist":"Kenji Ninuma","version":"Normal","creator":"peppy","mode_int":0,"ranked":1,"status":"ranked","difficulty_rating":2.62,"bpm":120.0,"max_combo":314}}"#
        )
    }

    fn precreate_osu_file(state: &AppState, beatmap_id: i64) {
        let path = cached_osu_path(&state.config.data_dir, beatmap_id);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, b"osu file format v14\n").unwrap();
    }

    #[tokio::test]
    async fn negative_cache_all_mirrors_404_second_call_skips_http() {
        let mock = spawn_mock_mirror().await;
        let (state, base_dir) = negative_cache_test_state("all404").await;
        let md5 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let path1 = format!("/m1/md5/{md5}");
        let path2 = format!("/m2/md5/{md5}");
        mock.set(&path1, 404, "");
        mock.set(&path2, 404, "");
        let urls = vec![
            format!("{}{}", mock.base_url, path1),
            format!("{}{}", mock.base_url, path2),
        ];

        assert!(fetch_and_store_beatmap_by_md5_inner(
            &state,
            &md5.to_ascii_uppercase(),
            &urls,
            false
        )
        .await
        .is_none());
        assert_eq!(mock.count(&path1), 1);
        assert_eq!(mock.count(&path2), 1);
        assert_eq!(
            state.negative_cache_get(&md5_negative_key(md5)),
            Some(NegativeCacheKind::NotFound)
        );

        // Second lookup is served from the negative cache (uppercase queries
        // normalize to the same key): no further HTTP requests are made.
        assert!(
            fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, false)
                .await
                .is_none()
        );
        assert_eq!(mock.count(&path1), 1);
        assert_eq!(mock.count(&path2), 1);
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn negative_cache_transient_errors_use_short_ttl() {
        let mock = spawn_mock_mirror().await;
        let (state, base_dir) = negative_cache_test_state("transient").await;

        for (status, label) in [(500u16, "five-hundred"), (429u16, "four-two-nine")] {
            let md5 = format!("{:032x}", 1000 + u32::from(status));
            let path1 = format!("/m1/md5/{md5}");
            let path2 = format!("/m2/md5/{md5}");
            mock.set(&path1, status, "oops");
            mock.set(&path2, status, "oops");
            let urls = vec![
                format!("{}{}", mock.base_url, path1),
                format!("{}{}", mock.base_url, path2),
            ];

            assert!(
                matches!(
                    fetch_mirror_metadata_from_urls(&state, &urls).await,
                    MirrorOutcome::TransientError
                ),
                "{status} must classify as TransientError"
            );
            assert!(
                fetch_and_store_beatmap_by_md5_inner(&state, &md5, &urls, false)
                    .await
                    .is_none()
            );
            let key = md5_negative_key(&md5);
            assert_eq!(
                state.negative_cache_get(&key),
                Some(NegativeCacheKind::TransientError),
                "status {status} ({label}) must cache as transient"
            );
            let entry = state.beatmap_negative_cache.get(&key).unwrap();
            let remaining = entry.expires_at.duration_since(Instant::now());
            assert!(
                remaining <= Duration::from_secs(31),
                "transient TTL must be ~30s, got {remaining:?} for status {status}"
            );
        }

        // Contrast: a definitive all-404 result gets the medium (15m) TTL.
        let md5 = "cccccccccccccccccccccccccccccccc";
        let path1 = format!("/m1/md5/{md5}");
        let path2 = format!("/m2/md5/{md5}");
        mock.set(&path1, 410, "");
        mock.set(&path2, 404, "");
        let urls = vec![
            format!("{}{}", mock.base_url, path1),
            format!("{}{}", mock.base_url, path2),
        ];
        assert!(
            fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, false)
                .await
                .is_none()
        );
        let key = md5_negative_key(md5);
        let entry = state.beatmap_negative_cache.get(&key).unwrap();
        let remaining = entry.expires_at.duration_since(Instant::now());
        assert!(
            remaining > Duration::from_secs(600),
            "NotFound TTL must be ~900s, got {remaining:?}"
        );
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn negative_cache_expiry_then_200_evicts_entries() {
        let mock = spawn_mock_mirror().await;
        let (state, base_dir) = negative_cache_test_state("expiry200").await;
        let md5 = "36f70c48e16e2b13c3c93609eafdaff9";
        let path1 = format!("/m1/md5/{md5}");
        let path2 = format!("/m2/md5/{md5}");
        mock.set(&path1, 404, "");
        mock.set(&path2, 410, "");
        let urls = vec![
            format!("{}{}", mock.base_url, path1),
            format!("{}{}", mock.base_url, path2),
        ];

        assert!(
            fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, false)
                .await
                .is_none()
        );
        assert_eq!(
            state.negative_cache_get(&md5_negative_key(md5)),
            Some(NegativeCacheKind::NotFound)
        );
        // Also seed an id: entry so the success path must evict both keys.
        state.negative_cache_put(id_negative_key(75), NegativeCacheKind::NotFound);

        // Force TTL expiry, then have the first mirror recover with a 200.
        {
            let mut entry = state
                .beatmap_negative_cache
                .get_mut(&md5_negative_key(md5))
                .unwrap();
            entry.expires_at = Instant::now() - Duration::from_secs(1);
        }
        precreate_osu_file(&state, 75);
        mock.set(&path1, 200, &sample_mirror_body(md5));

        let got = fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, false)
            .await
            .expect("expired negative entry must allow a fresh fetch");
        assert_eq!(got.0.id, 75);
        assert!(got.1.is_some(), "precreated .osu file must be reused");
        assert_eq!(mock.count(&path1), 2);
        assert_eq!(mock.count(&path2), 1);
        assert_eq!(state.negative_cache_get(&md5_negative_key(md5)), None);
        assert_eq!(state.negative_cache_get(&id_negative_key(75)), None);
        assert!(state.db.get_beatmap_by_md5(md5).await.unwrap().is_some());
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn negative_cache_bypass_forces_refetch_and_evicts() {
        let mock = spawn_mock_mirror().await;
        let (state, base_dir) = negative_cache_test_state("bypass").await;
        let md5 = "dddddddddddddddddddddddddddddddd";
        let path1 = format!("/m1/md5/{md5}");
        let path2 = format!("/m2/md5/{md5}");
        mock.set(&path1, 404, "");
        mock.set(&path2, 404, "");
        let urls = vec![
            format!("{}{}", mock.base_url, path1),
            format!("{}{}", mock.base_url, path2),
        ];

        assert!(
            fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, false)
                .await
                .is_none()
        );
        precreate_osu_file(&state, 75);
        mock.set(&path1, 200, &sample_mirror_body(md5));

        // Without bypass the cached NotFound still applies.
        assert!(
            fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, false)
                .await
                .is_none()
        );
        assert_eq!(mock.count(&path1), 1);
        assert_eq!(mock.count(&path2), 1);

        // Manual refresh (bypass) re-queries, succeeds, and evicts.
        let got = fetch_and_store_beatmap_by_md5_inner(&state, md5, &urls, true)
            .await
            .expect("bypass must force a fresh mirror fetch");
        assert_eq!(got.0.id, 75);
        assert_eq!(mock.count(&path1), 2);
        assert_eq!(mock.count(&path2), 1);
        assert_eq!(state.negative_cache_get(&md5_negative_key(md5)), None);
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn negative_cache_capacity_bound_and_expiry_prune() {
        let (state, base_dir) = negative_cache_test_state("capacity").await;
        let expired_at = Instant::now() - Duration::from_secs(1);
        for i in 0..10 {
            state.beatmap_negative_cache.insert(
                format!("md5:expired-{i}"),
                NegativeCacheEntry {
                    kind: NegativeCacheKind::NotFound,
                    expires_at: expired_at,
                },
            );
        }
        state.negative_cache_put("md5:fresh".to_string(), NegativeCacheKind::NotFound);
        assert_eq!(
            state.beatmap_negative_cache.len(),
            1,
            "inserting must prune expired entries"
        );

        for i in 0..(NEGATIVE_CACHE_CAPACITY + 32) {
            state.negative_cache_put(format!("md5:key-{i}"), NegativeCacheKind::NotFound);
        }
        assert!(
            state.beatmap_negative_cache.len() <= NEGATIVE_CACHE_CAPACITY,
            "cache must never exceed capacity, len={}",
            state.beatmap_negative_cache.len()
        );
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn osu_file_negative_cache_blocks_repeat_and_bypass_evicts() {
        let mock = spawn_mock_mirror().await;
        let (state, base_dir) = negative_cache_test_state("osufile").await;
        let path1 = "/m1/osu/999";
        let path2 = "/m2/osu/999";
        mock.set(path1, 404, "");
        mock.set(path2, 410, "");
        let urls = vec![
            format!("{}{}", mock.base_url, path1),
            format!("{}{}", mock.base_url, path2),
        ];

        assert!(
            fetch_and_cache_osu_file_from_urls(&state, 999, &urls, false, None)
                .await
                .is_none()
        );
        assert_eq!(mock.count(path1), 1);
        assert_eq!(
            state.negative_cache_get(&osu_negative_key(999)),
            Some(NegativeCacheKind::NotFound)
        );
        assert!(
            fetch_and_cache_osu_file_from_urls(&state, 999, &urls, false, None)
                .await
                .is_none()
        );
        assert_eq!(mock.count(path1), 1);
        assert_eq!(mock.count(path2), 1);

        mock.set(path1, 200, "osu file format v14\n");
        let got = fetch_and_cache_osu_file_from_urls(&state, 999, &urls, true, None)
            .await
            .expect("bypass must retry the .osu download");
        assert!(got.exists());
        assert_eq!(
            std::fs::read_to_string(&got).unwrap(),
            "osu file format v14\n"
        );
        assert_eq!(state.negative_cache_get(&osu_negative_key(999)), None);
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn beatmapset_negative_cache_blocks_repeat_and_evicts_on_200() {
        let mock = spawn_mock_mirror().await;
        let (state, base_dir) = negative_cache_test_state("beatmapset").await;
        let path1 = "/m1/s/555";
        let path2 = "/m2/s/555";
        mock.set(path1, 404, "");
        mock.set(path2, 404, "");
        let bases = [
            format!("{}/m1/s", mock.base_url),
            format!("{}/m2/s", mock.base_url),
        ];
        let base_refs = bases.clone();

        assert!(
            fetch_beatmapset_for_direct_from_bases(&state, Some(555), None, None, &base_refs)
                .await
                .is_none()
        );
        assert_eq!(mock.count(path1), 1);
        assert_eq!(
            state.negative_cache_get(&set_negative_key(555)),
            Some(NegativeCacheKind::NotFound)
        );
        assert!(
            fetch_beatmapset_for_direct_from_bases(&state, Some(555), None, None, &base_refs)
                .await
                .is_none()
        );
        assert_eq!(mock.count(path1), 1);
        assert_eq!(mock.count(path2), 1);

        {
            let mut entry = state
                .beatmap_negative_cache
                .get_mut(&set_negative_key(555))
                .unwrap();
            entry.expires_at = Instant::now() - Duration::from_secs(1);
        }
        mock.set(
            path1,
            200,
            r#"{"id":555,"title":"Some Set","artist":"Some Artist","creator":"Mapper","ranked":1,"status":"ranked","beatmaps":[]}"#,
        );
        let set = fetch_beatmapset_for_direct_from_bases(&state, Some(555), None, None, &base_refs)
            .await
            .expect("expired set entry must allow a fresh fetch");
        assert_eq!(set.id, 555);
        assert_eq!(state.negative_cache_get(&set_negative_key(555)), None);
        let _ = std::fs::remove_dir_all(&base_dir);
    }

    #[tokio::test]
    async fn osu_md5_fallback_and_stale_cache_refetch() {
        let mock = spawn_mock_mirror().await;
        let (state, base_dir) = negative_cache_test_state("md5cache").await;
        mock.set("/m1/osu/999", 200, "wrong content");
        mock.set("/m2/osu/999", 200, "osu file format v14\n");
        let urls = vec![
            format!("{}/m1/osu/999", mock.base_url),
            format!("{}/m2/osu/999", mock.base_url),
        ];
        let got = fetch_and_cache_osu_file_from_urls(
            &state,
            999,
            &urls,
            false,
            Some("36f70c48e16e2b13c3c93609eafdaff9"),
        )
        .await
        .expect("fallback");
        assert_eq!(
            std::fs::read_to_string(&got).unwrap(),
            "osu file format v14\n"
        );
        assert!(!std::fs::read_dir(got.parent().unwrap()).unwrap().any(|e| e
            .unwrap()
            .file_name()
            .to_string_lossy()
            .contains(".tmp.")));
        std::fs::write(&got, b"stale").unwrap();
        let got2 = fetch_and_cache_osu_file_from_urls(
            &state,
            999,
            &urls,
            false,
            Some("36f70c48e16e2b13c3c93609eafdaff9"),
        )
        .await
        .expect("refetch stale");
        assert_eq!(
            std::fs::read_to_string(&got2).unwrap(),
            "osu file format v14\n"
        );
        let _ = std::fs::remove_dir_all(&base_dir);
    }
}
