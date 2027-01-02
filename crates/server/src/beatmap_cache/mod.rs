mod direct;
#[cfg(test)]
mod tests;

pub use direct::{fetch_beatmapset_for_direct, search_beatmapsets, DirectBeatmapSet};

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
    if !is_hex_md5(&md5) {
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

/// Manual sync bypasses negative entries. Only publish files after the audited commit.
pub async fn sync_beatmaps(
    state: &AppState,
    actor_id: i64,
    requested: Option<&str>,
) -> Result<(Vec<BeatmapRecord>, usize), osu_aio_core::CoreError> {
    sync_from_mirrors(state, actor_id, requested, &state.config.valid_mirrors()).await
}

async fn sync_from_mirrors(
    state: &AppState,
    actor_id: i64,
    requested: Option<&str>,
    mirrors: &[String],
) -> Result<(Vec<BeatmapRecord>, usize), osu_aio_core::CoreError> {
    let initial = if let Some(hash) = requested {
        let md5 = hash.trim().to_ascii_lowercase();
        state
            .db
            .get_beatmap_by_md5(&md5)
            .await?
            .map(|b| (md5, b.status))
            .into_iter()
            .collect()
    } else {
        state.db.beatmap_sync_statuses().await?
    };
    let hashes: Vec<_> = match requested {
        Some(hash) => vec![hash.to_owned()],
        None => initial.keys().cloned().collect(),
    };
    let selected = hashes.len();
    let mut maps = Vec::new();
    for hash in hashes {
        let md5 = hash.trim().to_ascii_lowercase();
        if md5.is_empty() {
            continue;
        }
        let urls: Vec<_> = mirrors
            .iter()
            .map(|m| format!("{m}/api/v2/md5/{md5}"))
            .collect();
        if let Some(record) = fetch_metadata_by_md5(state, &md5, &urls).await {
            maps.push(record);
        }
    }
    if requested.is_some() && maps.is_empty() {
        return Ok((maps, selected));
    }
    state
        .db
        .sync_beatmaps_with_audit(actor_id, requested.unwrap_or("all"), &maps, &initial)
        .await?;
    for record in &maps {
        evict_map_negatives(state, record);
        fetch_and_cache_osu_file_from_urls(
            state,
            record.id,
            &osu_file_urls(mirrors, record.id),
            true,
            Some(&record.md5),
        )
        .await;
    }
    Ok((maps, selected))
}

fn evict_map_negatives(state: &AppState, record: &BeatmapRecord) {
    state.negative_cache_evict(&md5_negative_key(&record.md5));
    if record.id > 0 {
        state.negative_cache_evict(&id_negative_key(record.id));
    }
}

async fn fetch_metadata_by_md5(
    state: &AppState,
    md5: &str,
    urls: &[String],
) -> Option<BeatmapRecord> {
    match fetch_mirror_metadata_from_urls(state, urls).await {
        MirrorOutcome::Found(meta) => Some(build_beatmap_record(md5, meta)),
        outcome @ (MirrorOutcome::NotFound | MirrorOutcome::TransientError) => {
            state.negative_cache_put(md5_negative_key(md5), negative_kind(&outcome));
            None
        }
    }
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

    let record = fetch_metadata_by_md5(state, &md5, urls).await?;
    match state.db.upsert_beatmap(&record).await {
        Ok(()) => {
            info!(
                beatmap_id = record.id,
                status = record.status,
                title = %format!("{} - {} [{}]", record.artist, record.title, record.version),
                "Synced beatmap from Bancho mirror"
            );
            evict_map_negatives(state, &record);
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
