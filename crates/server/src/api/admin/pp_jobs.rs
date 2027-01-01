//! Owner-only bulk PP tracking. Never hold the progress lock across an await.
use super::{
    recalc_beatmap_pp_once, BulkPpRecalcSummary, MapRecalcGuard, MapRecalcOutcome as Outcome,
    ReverifyGuard,
};
use crate::api::{json_error, require_staff, with_private_no_store};
use crate::state::AppState;
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashSet},
    sync::{atomic::Ordering, MutexGuard},
};

type Failure = (StatusCode, String);

#[derive(Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Phase {
    Running,
    Cancelling,
    Finalizing,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Serialize)]
struct Progress {
    id: String,
    actor_id: i64,
    started_at: i64,
    phase: Phase,
    cancellable: bool,
    processed: usize,
    current_map: Option<i64>,
    #[serde(flatten)]
    summary: BulkPpRecalcSummary,

    audit_failed: bool,
}

#[derive(Default)]
pub(crate) struct Tracker {
    current: Option<Progress>,
    mismatch: BTreeMap<String, i64>,
    failed: BTreeMap<String, i64>,
    missing: BTreeMap<String, i64>,
}

fn tracker(state: &AppState) -> MutexGuard<'_, Tracker> {
    state
        .pp_jobs
        .lock()
        .unwrap_or_else(|error| error.into_inner())
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Retry {
    Failed,
    Missing,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    #[serde(default)]
    fetch_missing: bool,
    retry: Option<Retry>,
    job_id: Option<String>,
}

struct Run {
    state: AppState,
    _guard: ReverifyGuard,
    id: String,
    actor: i64,
    request: Start,
    subset: Option<HashSet<String>>,
}

impl Drop for Run {
    fn drop(&mut self) {
        if let Some(job) = tracker(&self.state).current.as_mut() {
            if matches!(
                job.phase,
                Phase::Running | Phase::Cancelling | Phase::Finalizing
            ) {
                job.phase = Phase::Failed;
                job.current_map = None;
            }
        }
    }
}

impl Run {
    fn reserve(
        state: &AppState,
        actor: i64,
        request: Start,
        background: bool,
    ) -> Result<Self, Failure> {
        state
            .bulk_pp_recalc_inflight
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .map_err(|_| {
                (
                    StatusCode::CONFLICT,
                    "bulk PP recalculation is already running".into(),
                )
            })?;
        let guard = ReverifyGuard(state.bulk_pp_recalc_inflight.clone());
        let mut progress = tracker(state);
        let subset = match (&request.retry, &request.job_id) {
            (None, None) => None,
            (Some(kind), Some(id)) => {
                let maps = match kind {
                    Retry::Failed => &progress.failed,
                    Retry::Missing => &progress.missing,
                };
                if maps.is_empty() || !progress.current.as_ref().is_some_and(|job| job.id == *id) {
                    return Err((
                        StatusCode::CONFLICT,
                        "No matching retry list. Refresh the dashboard.".into(),
                    ));
                }
                Some(maps.keys().cloned().collect())
            }
            _ => {
                return Err((
                    StatusCode::BAD_REQUEST,
                    "Retry requires a job ID and a category.".into(),
                ))
            }
        };
        let id = uuid::Uuid::new_v4().to_string();
        if subset.is_none() {
            progress.failed.clear();
            progress.mismatch.clear();
            progress.missing.clear();
        }
        progress.current = Some(Progress {
            id: id.clone(),
            actor_id: actor,
            started_at: chrono::Utc::now().timestamp(),
            phase: Phase::Running,
            cancellable: background,
            processed: 0,
            current_map: None,
            summary: Default::default(),

            audit_failed: false,
        });
        Ok(Self {
            state: state.clone(),
            _guard: guard,
            id,
            actor,
            request,
            subset,
        })
    }

    async fn process(&self) -> Result<(), Failure> {
        let mut maps = self
            .state
            .db
            .list_ranked_beatmaps_for_pp_recalc()
            .await
            .map_err(|e| {
                tracing::error!("bulk pp recalc list beatmaps failed: {e}");
                (StatusCode::INTERNAL_SERVER_ERROR, "request failed".into())
            })?;
        if let Some(subset) = &self.subset {
            maps.retain(|(_, md5)| subset.contains(md5));
            // Drop retry targets that no longer qualify for ranked recalculation.
            let eligible: HashSet<_> = maps.iter().map(|(_, md5)| md5).collect();
            let mut locked = tracker(&self.state);
            locked
                .mismatch
                .retain(|key, _| !subset.contains(key) || eligible.contains(key));
            locked
                .failed
                .retain(|key, _| !subset.contains(key) || eligible.contains(key));
            locked
                .missing
                .retain(|key, _| !subset.contains(key) || eligible.contains(key));
        }
        tracker(&self.state)
            .current
            .as_mut()
            .unwrap()
            .summary
            .maps_scanned = maps.len();
        for (id, md5) in maps {
            {
                let mut locked = tracker(&self.state);
                let job = locked.current.as_mut().unwrap();
                if job.phase == Phase::Cancelling {
                    break;
                }
                job.current_map = Some(id);
            }
            let outcome = recalc_map(&self.state, id, &md5, self.request.fetch_missing).await;
            let mut locked = tracker(&self.state);
            let Tracker {
                current,
                mismatch,
                failed,
                missing,
            } = &mut *locked;
            let job = current.as_mut().unwrap();
            job.processed += 1;
            job.current_map = None;
            if !matches!(outcome, Outcome::StatusChanged | Outcome::AlreadyInflight) {
                failed.remove(&md5);
                mismatch.remove(&md5);
                missing.remove(&md5);
            }
            match outcome {
                Outcome::Updated(count) => {
                    job.summary.maps_updated += 1;
                    job.summary.scores_updated += count;
                }
                Outcome::StatusChanged => job.summary.maps_skipped_status_changed += 1,
                Outcome::AlreadyInflight => job.summary.maps_skipped_inflight += 1,
                Outcome::NoScores => (),
                Outcome::MissingFile => {
                    job.summary.maps_skipped_missing_file += 1;
                    missing.insert(md5, id);
                }
                Outcome::Md5Mismatch => {
                    tracing::warn!(beatmap_id = id, "beatmap MD5 mismatch");
                    job.summary.maps_failed += 1;
                    mismatch.insert(md5.clone(), id);
                    failed.insert(md5, id);
                }
                Outcome::Failed(error) => {
                    tracing::warn!(beatmap_id=id, %error,"bulk PP recalculation failed");
                    job.summary.maps_failed += 1;
                    failed.insert(md5, id);
                }
            }
        }
        Ok(())
    }

    async fn execute(self) -> Result<BulkPpRecalcSummary, Failure> {
        let scope = match self.request.retry {
            None => "all",
            Some(Retry::Failed) => "failed",
            Some(Retry::Missing) => "missing",
        };
        let result = self.process().await;
        let (summary, processed, phase) = {
            let mut locked = tracker(&self.state);
            let job = locked.current.as_mut().unwrap();
            let phase = if result.is_err() {
                Phase::Failed
            } else if job.phase == Phase::Cancelling {
                Phase::Cancelled
            } else {
                Phase::Completed
            };
            job.phase = Phase::Finalizing;
            (job.summary.clone(), job.processed, phase)
        };
        let status = match phase {
            Phase::Cancelled => "cancelled",
            Phase::Failed => "failed",
            _ => "completed",
        };
        let details = format!(
            "maps_scanned={} maps_updated={} scores_updated={} missing={} status_changed={} \
             inflight={} failed={} fetch_missing={} status={status} processed={processed} scope={scope} \
             job={} parent={}",
            summary.maps_scanned,
            summary.maps_updated,
            summary.scores_updated,
            summary.maps_skipped_missing_file,
            summary.maps_skipped_status_changed,
            summary.maps_skipped_inflight,
            summary.maps_failed,
            self.request.fetch_missing,
            self.id,
            self.request.job_id.as_deref().unwrap_or("-"),
        );
        let audit = self
            .state
            .db
            .insert_audit_log(self.actor, "recalculate_all_pp", "scores", "all", &details)
            .await;
        if let Err(ref e) = audit {
            tracing::error!("bulk PP audit write failed: {e}");
        }
        let mut locked = tracker(&self.state);
        let job = locked.current.as_mut().unwrap();
        job.audit_failed = audit.is_err();
        job.phase = phase;
        result.map(|_| summary)
    }
}

async fn recalc_map(state: &AppState, id: i64, md5: &str, fetch_missing: bool) -> Outcome {
    if !state.pp_recalc_inflight.insert(md5.to_owned()) {
        return Outcome::AlreadyInflight;
    }
    let _map_guard = MapRecalcGuard {
        inflight: state.pp_recalc_inflight.clone(),
        md5: md5.to_owned(),
    };
    recalc_beatmap_pp_once(
        Some(state),
        &state.db,
        &state.config.data_dir,
        id,
        md5,
        fetch_missing,
    )
    .await
}

pub(crate) async fn execute_bulk_pp_recalc(
    state: &AppState,
    actor_id: i64,
    fetch_missing: bool,
) -> Result<BulkPpRecalcSummary, Failure> {
    let run = Run::reserve(
        state,
        actor_id,
        Start {
            fetch_missing,
            ..Default::default()
        },
        false,
    )?;
    let details = format!("scope=all fetch_missing={fetch_missing}");
    if let Err(error) = state
        .db
        .insert_audit_log(actor_id, "start_pp_job", "scores", &run.id, &details)
        .await
    {
        tracing::error!(error = %error, "start PP audit failed");
        return Err((
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal server error".into(),
        ));
    }
    run.execute().await
}

pub async fn pp_status(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_staff(&state, &headers, true).await {
        return r;
    }
    let data = {
        let t = tracker(&state);
        serde_json::json!({
            "job": t.current,
            "failed": t.failed.values().take(50).collect::<Vec<_>>(),
            "missing": t.missing.values().take(50).collect::<Vec<_>>(),
            "mismatch_count":t.mismatch.len(),
            "mismatch":t.mismatch.values().take(50).collect::<Vec<_>>(),
            "failed_count":t.failed.len(),
            "missing_count":t.missing.len(),
        })
    };
    with_private_no_store(Json(data).into_response())
}

pub async fn pp_history(State(state): State<AppState>, headers: HeaderMap) -> Response {
    if let Err(r) = require_staff(&state, &headers, true).await {
        return r;
    }
    match state.db.pp_job_history().await {
        Ok(rows) => with_private_no_store(Json(rows).into_response()),
        Err(e) => super::internal_error("PP job history", e),
    }
}

pub async fn start_pp_job(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    let actor = match require_staff(&state, &headers, true).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    let Ok(req) = serde_json::from_slice::<Start>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid PP job request");
    };
    let run = match Run::reserve(&state, actor.id, req, true) {
        Ok(r) => r,
        Err((code, msg)) => return json_error(code, msg),
    };
    let id = run.id.clone();
    let action = match run.request.retry {
        None => "all",
        Some(Retry::Failed) => "failed",
        Some(Retry::Missing) => "missing",
    };
    let details = format!("scope={action} fetch_missing={}", run.request.fetch_missing);
    if let Err(error) = state
        .db
        .insert_audit_log(actor.id, "start_pp_job", "scores", &id, &details)
        .await
    {
        return super::internal_error("start PP audit", error);
    }
    tokio::spawn(run.execute());
    (StatusCode::ACCEPTED, Json(serde_json::json!({"id":id}))).into_response()
}

pub async fn cancel_pp_job(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    let actor = match require_staff(&state, &headers, true).await {
        Ok(u) => u,
        Err(r) => return r,
    };
    if !tracker(&state).cancel(&id) {
        return json_error(StatusCode::CONFLICT, "No matching active dashboard run");
    }
    let audit_failed = if let Err(e) = state
        .db
        .insert_audit_log(
            actor.id,
            "cancel_pp_job",
            "scores",
            &id,
            "Stop after current beatmap",
        )
        .await
    {
        tracing::error!("PP cancellation audit failed: {e}");
        true
    } else {
        false
    };
    Json(serde_json::json!({"id": id, "audit_failed": audit_failed})).into_response()
}

impl Tracker {
    fn cancel(&mut self, id: &str) -> bool {
        let Some(job) = self
            .current
            .as_mut()
            .filter(|j| j.id == id && j.cancellable && j.phase == Phase::Running)
        else {
            return false;
        };
        job.phase = Phase::Cancelling;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use osu_aio_core::{Database, ServerConfig};

    #[tokio::test]
    async fn one_guard_for_dashboard_legacy_and_chat_and_retries() {
        let db = Database::connect("sqlite::memory:").await.unwrap();
        let state = AppState::new(ServerConfig::default(), db);
        let run = Run::reserve(&state, 2, Start::default(), true).unwrap();
        assert!(matches!(
            Run::reserve(&state, 2, Start::default(), false),
            Err((StatusCode::CONFLICT, _))
        ));
        assert!(!tracker(&state).cancel("stale-id"));
        assert!(tracker(&state).cancel(&run.id));
        assert!(!tracker(&state).cancel(&run.id));
        run.execute().await.unwrap();
        assert!(matches!(
            tracker(&state).current.as_ref().unwrap().phase,
            Phase::Cancelled
        ));
        let legacy = Run::reserve(&state, 2, Start::default(), false).unwrap();
        assert!(!tracker(&state).cancel(&legacy.id));
        let parent = legacy.id.clone();
        drop(legacy);
        assert!(matches!(
            tracker(&state).current.as_ref().unwrap().phase,
            Phase::Failed
        ));
        tracker(&state).failed.insert("a".into(), 1);
        tracker(&state).missing.insert("b".into(), 2);
        let retry = Run::reserve(
            &state,
            2,
            Start {
                job_id: Some(parent),
                retry: Some(Retry::Failed),
                fetch_missing: false,
            },
            true,
        )
        .unwrap();
        assert_eq!(retry.subset, Some(HashSet::from(["a".to_string()])));
        retry.execute().await.unwrap();
        assert!(tracker(&state).failed.is_empty());
        assert_eq!(tracker(&state).missing.len(), 1);
    }
}
