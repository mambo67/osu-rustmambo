#[allow(unused_imports)]
use std::sync::atomic::Ordering;

#[allow(unused_imports)]
use bancho_protocol::{
    MatchData, PacketWriter, SLOT_COMPLETE, SLOT_HAS_USER_MASK, SLOT_LOCKED, SLOT_NOT_READY,
    SLOT_NO_MAP, SLOT_OPEN, SLOT_PLAYING, SLOT_READY,
};

use crate::state::AppState;

#[allow(unused_imports)]
use super::{
    constant_time_eq, members_of, parse_score_frame, sanitize_name, MpDrainOutcome, MpWorkerGuard,
    MultiplayerMatch, PendingMatchGame, RoundParticipant, MAX_MULTIPLAYER_MATCHES,
};

impl AppState {
    pub(super) fn history_snapshot(
        room: &MultiplayerMatch,
    ) -> (
        Option<i64>,
        MatchData,
        Vec<osu_aio_core::NewMatchScore>,
        u64,
        u64,
    ) {
        // Participant state captured at round start: disconnect, slot
        // reuse or team/mods changes cannot corrupt team/mods/failed/frame.
        let scores = room
            .round_participants
            .iter()
            .map(|participant| {
                let frame = participant.frame.unwrap_or_default();
                osu_aio_core::NewMatchScore {
                    user_id: i64::from(participant.user_id),
                    slot: participant.slot as i64,
                    team: i64::from(participant.team),
                    mods: i64::from(participant.mods),
                    score: frame.score,
                    max_combo: frame.max_combo,
                    count_300: frame.count_300,
                    count_100: frame.count_100,
                    count_50: frame.count_50,
                    count_miss: frame.count_miss,
                    passed: frame.passed && !participant.failed,
                }
            })
            .collect();
        (
            room.db_match_id,
            room.data.clone(),
            scores,
            room.round_id,
            room.generation,
        )
    }

    pub(super) fn persist_match_history(
        &self,
        match_id: i32,
        history: (
            Option<i64>,
            MatchData,
            Vec<osu_aio_core::NewMatchScore>,
            u64,
            u64,
        ),
    ) {
        let (existing, data, scores, round_id, generation) = history;
        if scores.is_empty() {
            return;
        }
        let state_entry = self
            .mp_persist_locks
            .entry((match_id, generation))
            .or_insert_with(|| {
                std::sync::Arc::new(std::sync::Mutex::new(crate::state::MpPersistState {
                    db_match_id: existing,
                    ..Default::default()
                }))
            })
            .clone();
        // Synchronous enqueue: queue order is exactly round-finish order,
        // independent of Tokio task scheduling.
        {
            let mut persist = state_entry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if persist.persisted_rounds.contains(&round_id)
                || persist.in_flight_rounds.contains(&round_id)
                || persist.queue.iter().any(|g| g.round_id == round_id)
            {
                return;
            }
            if persist.db_match_id.is_none() {
                persist.db_match_id = existing;
            }
            persist.queue.push_back(PendingMatchGame {
                round_id,
                data,
                scores,
            });
            if persist.worker_running {
                return;
            }
            persist.worker_running = true;
        }
        let db = self.db.clone();
        let state = self.clone();
        let mut guard = MpWorkerGuard::register(self);
        tokio::spawn(async move {
            // Single worker per room lifetime drains the queue in finish
            // order; db_match_id lives here, not in the live room, so
            // disband cannot split one room into multiple matches.
            loop {
                let game = {
                    let mut persist = state_entry
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    match persist.queue.pop_front() {
                        Some(game) => {
                            persist.in_flight_rounds.insert(game.round_id);
                            Some(game)
                        }
                        None => {
                            persist.worker_running = false;
                            None
                        }
                    }
                };
                let Some(game) = game else {
                    let (closed, db_id) = {
                        let persist = state_entry
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        (persist.closed, persist.db_match_id)
                    };
                    if closed {
                        state.mp_persist_locks.remove(&(match_id, generation));
                        if let Some(db_id) = db_id {
                            if let Err(error) = db.end_match_history(db_id).await {
                                tracing::error!(match_id, %error, "failed to close match history");
                                state
                                    .mp_persist_failed
                                    .store(true, std::sync::atomic::Ordering::SeqCst);
                            }
                        }
                    }
                    guard.complete();
                    return;
                };
                let existing = state_entry
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .db_match_id;
                let mut result = Err(String::new());
                for attempt in 0..3 {
                    result = db
                        .record_match_game(
                            existing,
                            i64::from(match_id),
                            &game.data.name,
                            i64::from(game.data.mode),
                            i64::from(game.data.team_type),
                            i64::from(game.data.win_condition),
                            i64::from(game.data.beatmap_id),
                            &game.data.beatmap_md5,
                            &game.data.beatmap_name,
                            i64::from(game.data.mods),
                            game.data.freemods,
                            &game.scores,
                        )
                        .await
                        .map_err(|e| e.to_string());
                    if result.is_ok() {
                        break;
                    }
                    tracing::warn!(
                        match_id,
                        round_id = game.round_id,
                        attempt,
                        "match history write failed; retrying"
                    );
                    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                }
                match result {
                    Ok(db_id) => {
                        {
                            let mut persist = state_entry
                                .lock()
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                            persist.db_match_id = Some(db_id);
                            persist.in_flight_rounds.remove(&game.round_id);
                            persist.persisted_rounds.insert(game.round_id);
                        }
                        if let Some(mut room) = state.matches.get_mut(&match_id) {
                            if room.generation == generation {
                                room.db_match_id = Some(db_id);
                                if game.round_id > room.persisted_round {
                                    room.persisted_round = game.round_id;
                                }
                            }
                        }
                    }
                    Err(message) => {
                        state_entry
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .in_flight_rounds
                            .remove(&game.round_id);
                        state
                            .mp_persist_failed
                            .store(true, std::sync::atomic::Ordering::SeqCst);
                        tracing::error!(
                            match_id,
                            round_id = game.round_id,
                            "match history persistence failed: {message}"
                        );
                    }
                }
            }
        });
    }

    /// Wait for pending match-history writes (bounded).
    pub async fn drain_mp_persistence(&self, timeout: std::time::Duration) -> MpDrainOutcome {
        let deadline = tokio::time::Instant::now() + timeout;
        let timed_out = loop {
            // Register before checking the count so the last drop cannot be missed.
            let notified = self.mp_workers_done.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let idle = self.mp_workers.load(Ordering::SeqCst) == 0;
            // A ready notification can win over Tokio's timer even after the
            // deadline. Only accept completion observed strictly before it.
            if tokio::time::Instant::now() >= deadline {
                break true;
            }
            if idle {
                break false;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                break true;
            }
        };
        if self.mp_persist_failed.load(Ordering::SeqCst) {
            MpDrainOutcome::PersistenceFailed
        } else if timed_out {
            MpDrainOutcome::Timeout
        } else {
            MpDrainOutcome::Success
        }
    }

    pub(super) fn spawn_tracked_close(&self, db_id: i64) {
        let db = self.db.clone();
        let state = self.clone();
        let mut guard = MpWorkerGuard::register(self);
        tokio::spawn(async move {
            if let Err(error) = db.end_match_history(db_id).await {
                tracing::error!(%error, "failed to close match history");
                state
                    .mp_persist_failed
                    .store(true, std::sync::atomic::Ordering::SeqCst);
            }
            guard.complete();
        });
    }

    pub fn mp_persist_close(&self, match_id: i32, generation: u64, db_match_id: Option<i64>) {
        let Some(entry) = self
            .mp_persist_locks
            .get(&(match_id, generation))
            .map(|e| e.value().clone())
        else {
            if let Some(db_id) = db_match_id {
                self.spawn_tracked_close(db_id);
            }
            return;
        };
        // Synchronous mark: drain can never miss the close.
        let (drained, db_id) = {
            let mut persist = entry
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            persist.closed = true;
            if persist.db_match_id.is_none() {
                persist.db_match_id = db_match_id;
            }
            (
                persist.queue.is_empty() && !persist.worker_running,
                persist.db_match_id,
            )
        };
        if drained {
            self.mp_persist_locks.remove(&(match_id, generation));
            if let Some(db_id) = db_id {
                self.spawn_tracked_close(db_id);
            }
        }
    }
}
