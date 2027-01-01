use std::sync::atomic::Ordering;

use bancho_protocol::{SLOT_LOCKED, SLOT_NOT_READY, SLOT_READY};
use osu_aio_core::{Database, ServerConfig};

use super::*;
use crate::state::AppState;

async fn test_state(label: &str) -> AppState {
    let tmp = std::env::temp_dir().join(format!(
        "osu_rustmambo_mp_{label}_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let db = Database::connect(&format!("sqlite://{}", tmp.display()))
        .await
        .unwrap();
    AppState::new(ServerConfig::default(), db)
}

fn room_data(name: &str) -> MatchData {
    MatchData {
        name: name.to_string(),
        ..Default::default()
    }
}

fn only_room(state: &AppState) -> MatchData {
    let rooms = state.mp_list();
    assert_eq!(rooms.len(), 1);
    rooms.into_iter().next().unwrap()
}

#[tokio::test]
async fn host_leaves_mid_game_transfers_host() {
    let state = test_state("hostleave").await;
    state.mp_create(2, room_data("QA"));
    state.mp_join(3, 1, "");
    state.mp_set_status(3, SLOT_READY);
    state.mp_start(2);
    assert!(only_room(&state).in_progress);
    state.mp_leave(2);
    let room = only_room(&state);
    assert_eq!(room.host_id, 3);
    assert!(room.in_progress, "guest still playing");
}

#[tokio::test]
async fn last_unfinished_player_leaving_ends_game() {
    let state = test_state("lastleave").await;
    state.mp_create(2, room_data("QA"));
    state.mp_join(3, 1, "");
    state.mp_set_status(3, SLOT_READY);
    state.mp_start(2);
    state.mp_complete(2);
    assert!(only_room(&state).in_progress);
    state.mp_leave(3);
    let room = only_room(&state);
    assert!(!room.in_progress, "game auto-finishes");
    assert_eq!(room.slots_status[0], SLOT_NOT_READY);
}

#[tokio::test]
async fn lock_occupied_slot_kicks_player() {
    let state = test_state("lockkick").await;
    state.mp_create(2, room_data("QA"));
    state.mp_join(3, 1, "");
    state.mp_lock(2, 1);
    let room = only_room(&state);
    assert_eq!(room.slots_status[1], SLOT_LOCKED);
    assert!(!state.user_match.contains_key(&3));
}

#[tokio::test]
async fn full_room_rejects_seventeenth_player() {
    let state = test_state("full").await;
    state.mp_create(2, room_data("QA"));
    for user in 3..=17 {
        state.mp_join(user, 1, "");
    }
    assert_eq!(
        only_room(&state)
            .slots_user_id
            .iter()
            .filter(|&&u| u > 0)
            .count(),
        16
    );
    state.mp_join(18, 1, "");
    assert!(!state.user_match.contains_key(&18));
}

#[tokio::test]
async fn match_id_wraps_at_i16_max_skipping_used() {
    let state = test_state("wrap").await;
    state
        .next_match_id
        .store(i32::from(i16::MAX), Ordering::SeqCst);
    state.mp_create(2, room_data("Edge"));
    assert_eq!(only_room(&state).match_id, i16::MAX);
    // Next allocation wraps to 1.
    state.mp_create(3, room_data("Wrapped"));
    let ids: Vec<i16> = state.mp_list().iter().map(|r| r.match_id).collect();
    assert!(ids.contains(&1), "wrapped ids: {ids:?}");
    // Used id is skipped.
    state.next_match_id.store(1, Ordering::SeqCst);
    state.mp_create(4, room_data("Skip"));
    let ids: Vec<i16> = state.mp_list().iter().map(|r| r.match_id).collect();
    assert!(ids.contains(&2), "skip-used ids: {ids:?}");
}

#[tokio::test]
async fn settings_rejected_in_progress_and_freemods_off_clears_slot_mods() {
    let state = test_state("settings").await;
    state.mp_create(2, room_data("QA"));
    state.mp_join(3, 1, "");
    let mut settings = room_data("QA");
    settings.freemods = true;
    state.mp_change_settings(2, settings, false);
    state.mp_change_mods(3, 8);
    assert_eq!(only_room(&state).slot_mods[1], 8);
    let mut settings = room_data("QA2");
    settings.freemods = false;
    state.mp_change_settings(2, settings, false);
    let room = only_room(&state);
    assert!(!room.freemods);
    assert_eq!(room.slot_mods, [0; 16]);
    // In-progress guard.
    state.mp_set_status(3, SLOT_READY);
    state.mp_start(2);
    state.mp_change_settings(2, room_data("Nope"), false);
    assert_eq!(only_room(&state).name, "QA2");
}

#[tokio::test]
async fn invite_host_only_and_rate_limited() {
    let state = test_state("invite").await;
    state.mp_create(2, room_data("QA"));
    state.mp_join(3, 1, "");
    state.user_tokens.insert(9, "token9".to_string());
    // Non-host invite does nothing (and does not consume host quota).
    state.mp_invite(3, "Guest", 9);
    assert_eq!(
        state
            .mp_rate_limits
            .get("invite:3")
            .map(|d| d.len())
            .unwrap_or(0),
        1
    );
    for _ in 0..7 {
        state.mp_invite(2, "Host", 9);
    }
    assert_eq!(
        state
            .mp_rate_limits
            .get("invite:2")
            .map(|d| d.len())
            .unwrap_or(0),
        5,
        "invite rate limit caps at 5/30s"
    );
}

#[tokio::test]
async fn create_rate_limited() {
    let state = test_state("createrl").await;
    state.mp_create(2, room_data("One"));
    state.mp_create(2, room_data("Two"));
    assert_eq!(state.mp_list().len(), 1, "second create within 5s rejected");
}
#[tokio::test]
async fn referee_commands_and_hostrotate() {
    let state = test_state("referee").await;
    // Real DB users (ids 2,3,4) so match-history FK inserts succeed.
    for name in ["RefHostQA", "RefGuestQA", "KickMeQA"] {
        state
            .db
            .create_user(
                name,
                &format!("{name}@example.com"),
                "password123",
                "TH",
                false,
            )
            .await
            .unwrap();
    }
    state.mp_create(2, room_data("RefQA"));
    state.mp_join(3, 1, "");
    state.mp_join(4, 1, "");
    // Non-host denied, host allowed.
    assert!(!state.mp_set_mods_cmd(3, false, Some(8)));
    assert!(state.mp_set_mods_cmd(2, false, Some(8 | 16)));
    assert_eq!(only_room(&state).mods, 8 | 16);
    assert!(state.mp_set_mods_cmd(2, false, None));
    assert!(only_room(&state).freemods);
    assert!(state.mp_set_freemod(2, false, false));
    assert!(!only_room(&state).freemods);
    // Map change resets Ready.
    state.mp_set_status(3, SLOT_READY);
    assert!(state.mp_set_map(
        2,
        false,
        12345,
        "Artist - Title [Insane]".to_string(),
        "a".repeat(32),
        0,
    ));
    let room = only_room(&state);
    assert_eq!(room.beatmap_id, 12345);
    assert_eq!(room.slots_status[1], SLOT_NOT_READY);
    // Kick by name needs a session for name lookup.
    state.user_tokens.insert(4, "tok4".to_string());
    let mut session = AppState::build_session(
        4,
        "KickMeQA".to_string(),
        "TH".to_string(),
        0.0,
        0.0,
        7,
        1,
        0,
        0,
        100.0,
        0,
        0,
        0,
    );
    session.channels.insert("#multiplayer".to_string());
    state.sessions.insert("tok4".to_string(), session);
    assert_eq!(
        state.mp_kick_by_name(2, false, "KickMeQA").as_deref(),
        Some("KickMeQA")
    );
    assert_eq!(members_of(&only_room(&state)).len(), 2);
    // Hostrotate: finish a game, host moves 2 -> 3.
    assert!(state.mp_set_hostrotate(2, false, true));
    state.mp_set_status(3, SLOT_READY);
    assert!(state.mp_start_referee(2, false));
    // In-progress guards.
    assert!(!state.mp_set_map(2, false, 1, "x".to_string(), "b".repeat(32), 0));
    assert!(!state.mp_set_mods_cmd(2, false, Some(0)));
    // Score frame parsing + history persistence.
    let mut frame = vec![0u8; 29];
    frame[5..7].copy_from_slice(&10u16.to_le_bytes());
    frame[17..21].copy_from_slice(&900_000i32.to_le_bytes());
    frame[21..23].copy_from_slice(&10u16.to_le_bytes());
    frame[26] = 200;
    state.mp_score_update(3, &frame);
    state.mp_complete(2);
    state.mp_complete(3);
    assert_eq!(only_room(&state).host_id, 3, "host rotated");
    // History lands in DB asynchronously.
    let mut found = Vec::new();
    for _ in 0..40 {
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        found = state.db.list_match_history(10, 0).await.unwrap();
        if !found.is_empty() {
            break;
        }
    }
    assert_eq!(found.len(), 1);
    let detail = state
        .db
        .get_match_history(found[0].id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(detail.1.len(), 1);
    assert!(detail.2.iter().any(|s| s.score == 900_000));
}

#[test]
fn score_frame_parse_bounds() {
    assert!(parse_score_frame(&[0u8; 28]).is_none());
    let frame = vec![0u8; 29];
    let parsed = parse_score_frame(&frame).unwrap();
    assert!(!parsed.passed, "hp 0 means failed");
}

#[tokio::test]
async fn fast_rounds_share_one_match_and_disconnect_keeps_participant() {
    let state = test_state("fastrounds").await;
    for name in ["FastHostQA", "FastGuestQA"] {
        state
            .db
            .create_user(
                name,
                &format!("{name}@example.com"),
                "password123",
                "TH",
                false,
            )
            .await
            .unwrap();
    }
    state.mp_create(2, room_data("FastQA"));
    state.mp_join(3, 1, "");
    // Two rounds back-to-back without waiting for DB writes.
    for _ in 0..2 {
        state.mp_set_status(3, SLOT_READY);
        assert!(state.mp_start_referee(2, false));
        let mut frame = vec![0u8; 29];
        frame[17..21].copy_from_slice(&800_000i32.to_le_bytes());
        frame[26] = 200;
        state.mp_score_update(3, &frame);
        state.mp_failed(3);
        // Guest disconnects mid-game; participant state must survive.
        state.mp_leave(3);
        state.mp_complete(2);
        state.mp_join(3, 1, "");
    }
    // Disband immediately, before background persistence drains.
    state.mp_leave(3);
    state.mp_leave(2);
    assert!(state.matches.is_empty());
    // Poll history: exactly 1 match, 2 games.
    let mut found = None;
    for _ in 0..40 {
        let matches = state.db.list_match_history(10, 0).await.unwrap();
        if matches.len() == 1 && matches[0].game_count == 2 {
            found = Some(matches[0].id);
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let match_id = found.expect("one match with two games");
    let (_, games, scores) = state.db.get_match_history(match_id).await.unwrap().unwrap();
    assert_eq!(games.len(), 2);
    // Guest failed then disconnected: passed=false preserved.
    let guest: Vec<_> = scores.iter().filter(|s| s.user_id == 3).collect();
    assert_eq!(guest.len(), 2);
    assert!(guest.iter().all(|s| s.passed == 0));
    assert!(guest.iter().all(|s| s.score == 800_000));
    // ended_at set and persistence state cleaned up.
    let mut ended = false;
    for _ in 0..40 {
        let matches = state.db.list_match_history(10, 0).await.unwrap();
        if matches.len() == 1 && matches[0].ended_at.is_some() && state.mp_persist_locks.is_empty()
        {
            ended = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(ended, "ended_at set and no persistence locks left");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn ten_rounds_keep_finish_order() {
    let state = test_state("order10").await;
    for name in ["OrdHostQA", "OrdGuestQA"] {
        state
            .db
            .create_user(
                name,
                &format!("{name}@example.com"),
                "password123",
                "TH",
                false,
            )
            .await
            .unwrap();
    }
    state.mp_create(2, room_data("OrderQA"));
    state.mp_join(3, 1, "");
    let play_state = state.clone();
    tokio::spawn(async move {
        for round in 1..=10i32 {
            play_state.mp_set_status(3, SLOT_READY);
            assert!(play_state.mp_start_referee(2, false));
            let mut frame = vec![0u8; 29];
            frame[17..21].copy_from_slice(&(800_000 + round).to_le_bytes());
            frame[26] = 200;
            play_state.mp_score_update(3, &frame);
            play_state.mp_complete(3);
            play_state.mp_complete(2);
        }
    })
    .await
    .unwrap();
    let mut order = Vec::new();
    for _ in 0..60 {
        let matches = state.db.list_match_history(10, 0).await.unwrap();
        if matches.len() == 1 && matches[0].game_count == 10 {
            let (_, games, scores) = state
                .db
                .get_match_history(matches[0].id)
                .await
                .unwrap()
                .unwrap();
            order = games
                .iter()
                .map(|g| {
                    scores
                        .iter()
                        .find(|s| s.game_id == g.id && s.user_id == 3)
                        .unwrap()
                        .score
                })
                .collect();
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert_eq!(order, (1..=10).map(|r| 800_000 + r).collect::<Vec<_>>());
}

#[tokio::test]
async fn duplicate_in_flight_round_is_written_once_before_shutdown() {
    use sqlx::{Connection, SqliteConnection};
    use std::time::Duration;

    let path = std::env::temp_dir().join(format!("mp-{}.db", uuid::Uuid::new_v4()));
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect(&url).await.unwrap();
    db.create_user("DupHostQA", "dup@example.org", "password123", "TH", false)
        .await
        .unwrap();
    let state = AppState::new(ServerConfig::default(), db);
    state.mp_create(2, room_data("DuplicateQA"));
    state.mp_start(2);
    let history = AppState::history_snapshot(&state.matches.get(&1).unwrap());
    let (round, generation) = (history.3, history.4);

    // Hold the SQLite writer lock until the round is out of the queue.
    let mut writer = SqliteConnection::connect(&url).await.unwrap();
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut writer)
        .await
        .unwrap();
    state.mp_complete(2);
    let entry = state
        .mp_persist_locks
        .get(&(1, generation))
        .unwrap()
        .value()
        .clone();
    tokio::time::timeout(Duration::from_secs(2), async {
        while !entry
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .in_flight_rounds
            .contains(&round)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    state.persist_match_history(1, history);
    assert!(entry
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .queue
        .is_empty());
    state.mp_leave(2);
    sqlx::query("COMMIT").execute(&mut writer).await.unwrap();
    assert_eq!(
        state.drain_mp_persistence(Duration::from_secs(5)).await,
        MpDrainOutcome::Success
    );
    let matches = state.db.list_match_history(10, 0).await.unwrap();
    assert_eq!(matches.len(), 1);
    assert_eq!(matches[0].game_count, 1);
    assert!(matches[0].ended_at.is_some());
    assert!(state.mp_persist_locks.is_empty());
}

#[tokio::test]
async fn strict_deadline_rejects_late_notification() {
    use std::time::Duration;
    let state = test_state("late_notify").await;
    let mut guard = MpWorkerGuard::register(&state);
    let drain = state.drain_mp_persistence(Duration::from_millis(10));
    tokio::pin!(drain);
    // Poll once to register the waiter. Resume it only when both the
    // deadline and the worker notification are ready.
    tokio::select! {
        biased;
        outcome = &mut drain => panic!("drained with a pending worker: {outcome:?}"),
        _ = std::future::ready(()) => {}
    }
    tokio::time::sleep(Duration::from_millis(20)).await;
    guard.complete();
    drop(guard);
    assert_eq!(drain.await, MpDrainOutcome::Timeout);
}

#[tokio::test]
async fn strict_deadline_times_out_with_pending_worker() {
    let state = test_state("deadline").await;
    let mut guard = MpWorkerGuard::register(&state);
    assert_eq!(
        state
            .drain_mp_persistence(std::time::Duration::from_millis(5))
            .await,
        MpDrainOutcome::Timeout
    );
    guard.complete();
}

#[tokio::test]
async fn abnormal_worker_drop_reports_failure_without_leaking_count() {
    use std::sync::atomic::Ordering;
    for scenario in ["panic", "cancel_before_poll", "cancel_after_poll"] {
        let state = test_state(scenario).await;
        let guard = MpWorkerGuard::register(&state);
        let (started, ready) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(async move {
            let _guard = guard;
            started.send(()).unwrap();
            if scenario == "panic" {
                panic!("simulated worker failure");
            }
            std::future::pending::<()>().await;
        });
        if scenario != "cancel_before_poll" {
            ready.await.unwrap();
        }
        if scenario != "panic" {
            task.abort();
        }
        let error = task.await.unwrap_err();
        assert_eq!(error.is_panic(), scenario == "panic");
        assert_eq!(state.mp_workers.load(Ordering::SeqCst), 0);
        assert_eq!(
            state
                .drain_mp_persistence(std::time::Duration::from_secs(1))
                .await,
            MpDrainOutcome::PersistenceFailed
        );
    }
}

#[tokio::test]
async fn drain_waits_for_close_task_and_reports_failure() {
    let state = test_state("drainclose").await;
    // No pending: drain succeeds.
    assert_eq!(
        state
            .drain_mp_persistence(std::time::Duration::from_secs(2))
            .await,
        MpDrainOutcome::Success
    );
    // Permanent failure flag: drain must fail even with 0 workers.
    state
        .mp_persist_failed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        state
            .drain_mp_persistence(std::time::Duration::from_secs(2))
            .await,
        MpDrainOutcome::PersistenceFailed
    );
    state
        .mp_persist_failed
        .store(false, std::sync::atomic::Ordering::SeqCst);
    // Close task for a real match must be tracked by drain.
    state
        .db
        .create_user("DrainQA", "drain@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let db_id = state
        .db
        .record_match_game(
            None,
            1,
            "DrainRoom",
            0,
            0,
            0,
            0,
            "",
            "map",
            0,
            false,
            &[osu_aio_core::NewMatchScore {
                user_id: 2,
                slot: 0,
                team: 0,
                mods: 0,
                score: 1,
                max_combo: 1,
                count_300: 1,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                passed: true,
            }],
        )
        .await
        .unwrap();
    state.mp_persist_close(99, 4242, Some(db_id));
    assert_eq!(
        state
            .drain_mp_persistence(std::time::Duration::from_secs(5))
            .await,
        MpDrainOutcome::Success
    );
    let matches = state.db.list_match_history(10, 0).await.unwrap();
    assert_eq!(matches.len(), 1);
    assert!(
        matches[0].ended_at.is_some(),
        "ended_at written before drain returned"
    );
    assert_eq!(
        state.mp_workers.load(std::sync::atomic::Ordering::SeqCst),
        0
    );
}

// Hit counts in wire order: 300, 100, 50, geki, katu, miss.
fn scrim_frame(counts: [u16; 6], combo: u16) -> ParsedScoreFrame {
    let mut raw = [0; 29];
    for (chunk, value) in raw[5..17].as_chunks_mut::<2>().0.iter_mut().zip(counts) {
        chunk.copy_from_slice(&value.to_le_bytes());
    }
    raw[21..23].copy_from_slice(&combo.to_le_bytes());
    raw[26] = 200;
    parse_score_frame(&raw).unwrap()
}

fn scrim_room(mode: u8, teams: bool, hits: [[u16; 6]; 2]) -> MultiplayerMatch {
    let mut room = MultiplayerMatch::new(room_data("scrim"));
    room.data.mode = mode;
    room.data.team_type = if teams { 2 } else { 0 };
    room.data.win_condition = 1;
    room.scrim = Some(ScrimState {
        active: true,
        winning_pts: 2,
        ..Default::default()
    });
    for (slot, counts) in hits.into_iter().enumerate() {
        room.round_participants.push(RoundParticipant {
            slot,
            user_id: slot as i32 + 2,
            team: slot as u8 + 1,
            mods: 0,
            failed: false,
            frame: Some(scrim_frame(counts, 10 + slot as u16)),
        });
    }
    room
}

#[tokio::test]
async fn scrim_accuracy_uses_the_room_ruleset() {
    let state = test_state("accuracy").await;
    // First participant wins each pair. A standard-only formula reverses 1..=3.
    for (mode, hits) in [
        (0, [[1, 0, 0, 0, 0, 0], [0, 1, 0, 0, 0, 0]]),
        (1, [[0, 1, 0, 0, 0, 0], [2, 0, 0, 0, 0, 3]]),
        (2, [[0, 0, 1, 0, 0, 0], [1, 0, 0, 0, 1, 0]]),
        (3, [[0, 0, 0, 1, 1, 0], [1, 0, 0, 0, 0, 1]]),
    ] {
        for teams in [false, true] {
            let mut room = scrim_room(mode, teams, hits);
            state.record_scrim_round(&mut room).unwrap();
            let result = room.scrim.unwrap();
            let points = if teams {
                result.team_points[1]
            } else {
                result.player_points.get(&2).copied().unwrap_or_default()
            };
            assert_eq!(points, 1, "mode={mode} teams={teams}");
        }
    }
}

#[tokio::test]
async fn scrim_ties_failures_combo_and_rematch() {
    let state = test_state("rounds").await;
    state.mp_create(2, room_data("room"));
    let mut room = state.matches.get_mut(&1).unwrap();
    let setup = scrim_room(0, false, [[1, 0, 0, 0, 0, 0]; 2]);
    room.scrim = setup.scrim;
    room.round_participants = setup.round_participants;
    room.data.win_condition = 1;
    assert!(state
        .record_scrim_round(&mut room)
        .unwrap()
        .contains("tied"));
    room.data.win_condition = 2;
    for player in &mut room.round_participants {
        player.failed = true;
    }
    assert!(state
        .record_scrim_round(&mut room)
        .unwrap()
        .contains("tied"));
    for player in &mut room.round_participants {
        player.failed = false;
    }
    for _ in 0..2 {
        state.record_scrim_round(&mut room).unwrap();
    }
    let result = room.scrim.as_ref().unwrap();
    assert!(!result.active);
    assert_eq!(result.player_points[&3], 2);
    drop(room);
    state.mp_scrim_rematch(2, false, "host").unwrap();
    let room = state.matches.get(&1).unwrap();
    let result = room.scrim.as_ref().unwrap();
    assert!(result.active && result.player_points.is_empty() && result.winners.is_empty());
}

#[tokio::test]
async fn stale_countdown_cannot_restart_aborted_round() {
    let state = test_state("countdown").await;
    state.mp_create(2, room_data("timer"));
    assert!(state.mp_timer(2, false, 1, true));
    state.mp_start_cmd(2, false, true).unwrap();
    assert!(state.mp_abort(2, false));
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    assert!(!only_room(&state).in_progress);
}

#[tokio::test]
async fn countdown_checks_host_room_lifetime_and_cancellation() {
    let state = test_state("timer_identity").await;
    state.mp_create(2, room_data("one"));
    state.mp_join(3, 1, "");
    assert!(state.mp_timer(2, false, 60, true));
    let key = || {
        let room = state.matches.get(&1).unwrap();
        (room.generation, room.countdown_generation)
    };
    let original = key();
    assert!(!state.mp_cancel_start(3, false));
    assert!(state.mp_timer(2, false, 60, false));
    assert!(state.mp_abort_timer(2, false));
    assert_eq!(key(), original);
    assert!(state.mp_cancel_start(2, false));
    state.start_round(1, 2, Some(original));
    assert!(!only_room(&state).in_progress);

    assert!(state.mp_timer(2, false, 60, true));
    let before_transfer = key();
    state.mp_transfer_host(2, 1);
    assert_eq!(only_room(&state).host_id, 3);
    state.mp_transfer_host(3, 0);
    state.start_round(1, 2, Some(before_transfer));
    assert!(!only_room(&state).in_progress);
    state.mp_leave(3);
    state.mp_leave(2);
    state.next_match_id.store(1, Ordering::SeqCst);
    state.mp_create(4, room_data("two"));
    assert!(state.mp_timer(4, false, 60, true));
    assert_eq!(original.1, key().1);
    assert_ne!(original.0, key().0);
    state.start_round(1, 4, Some(original));
    assert!(!only_room(&state).in_progress);
    state.start_round(1, 4, Some(key()));
    assert!(only_room(&state).in_progress);
}

#[tokio::test]
async fn last_disconnect_scores_completed_player_once() {
    let state = test_state("disconnect").await;
    state.mp_create(2, room_data("scrim"));
    state.mp_join(3, 1, "");
    state.mp_scrim_start(2, false, "host", 3).unwrap();
    state.mp_start_cmd(2, false, true).unwrap();
    for (id, score) in [(2, 50i32), (3, 100)] {
        let mut frame = [0; 29];
        frame[17..21].copy_from_slice(&score.to_le_bytes());
        frame[26] = 200;
        state.mp_score_update(id, &frame);
    }
    state.mp_complete(2);
    state.mp_leave(3);
    state.mp_complete(2);
    let room = state.matches.get(&1).unwrap();
    let result = room.scrim.as_ref().unwrap();
    assert_eq!(result.winners.len(), 1);
    assert_eq!(result.player_points[&2], 1);
}
