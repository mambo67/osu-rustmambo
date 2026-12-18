//! In-memory osu!stable multiplayer lobby/rooms (Bancho v19).
//! Rooms live only on `AppState`; nothing is persisted to SQLite and room
//! passwords are never logged or exposed outside the room.

use std::sync::atomic::Ordering;

use bancho_protocol::{
    MatchData, PacketWriter, SLOT_COMPLETE, SLOT_HAS_USER_MASK, SLOT_LOCKED, SLOT_NOT_READY,
    SLOT_NO_MAP, SLOT_OPEN, SLOT_PLAYING, SLOT_READY,
};

use crate::state::AppState;

/// Maximum simultaneous multiplayer rooms.
pub const MAX_MULTIPLAYER_MATCHES: usize = 200;

/// Parsed legacy ScoreFrame fields kept for match history.
#[derive(Debug, Clone, Copy, Default)]
pub struct ParsedScoreFrame {
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_miss: i64,
    pub score: i64,
    pub max_combo: i64,
    pub passed: bool,
}

pub fn parse_score_frame(raw: &[u8]) -> Option<ParsedScoreFrame> {
    if raw.len() < 29 {
        return None;
    }
    let u16_at = |i: usize| i64::from(u16::from_le_bytes([raw[i], raw[i + 1]]));
    Some(ParsedScoreFrame {
        count_300: u16_at(5),
        count_100: u16_at(7),
        count_50: u16_at(9),
        count_miss: u16_at(15),
        score: i64::from(i32::from_le_bytes([raw[17], raw[18], raw[19], raw[20]])),
        max_combo: u16_at(21),
        // current HP byte at offset 26; zero means failed out.
        passed: raw[26] > 0,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MpDrainOutcome {
    Success,
    PersistenceFailed,
    Timeout,
}

/// RAII worker registration: counter decremented exactly once on drop
/// (success, error, panic, cancellation).
pub struct MpWorkerGuard {
    state: crate::state::AppState,
    completed: bool,
}

impl MpWorkerGuard {
    pub fn register(state: &crate::state::AppState) -> Self {
        state
            .mp_workers
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self {
            state: state.clone(),
            completed: false,
        }
    }
    pub fn complete(&mut self) {
        self.completed = true;
    }
}

impl Drop for MpWorkerGuard {
    fn drop(&mut self) {
        if !self.completed {
            self.state
                .mp_persist_failed
                .store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if self
            .state
            .mp_workers
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst)
            == 1
        {
            self.state.mp_workers_done.notify_waiters();
        }
    }
}

#[derive(Debug, Clone)]
pub struct PendingMatchGame {
    pub round_id: u64,
    pub data: MatchData,
    pub scores: Vec<osu_aio_core::NewMatchScore>,
}

/// Round participant state captured at start and updated during play,
/// independent of the live slot (disconnect/slot reuse cannot corrupt it).
#[derive(Debug, Clone)]
pub struct RoundParticipant {
    pub slot: usize,
    pub user_id: i32,
    pub team: u8,
    pub mods: u32,
    pub failed: bool,
    pub frame: Option<ParsedScoreFrame>,
}

/// One live multiplayer room plus per-slot gameplay flags.
#[derive(Debug, Clone)]
pub struct MultiplayerMatch {
    pub data: MatchData,
    pub loaded: [bool; 16],
    pub skipped: [bool; 16],
    pub failed: [bool; 16],
    pub auto_host_rotate: bool,
    pub db_match_id: Option<i64>,
    /// Frames tagged with the sender so a slot change cannot inherit them.
    pub last_frames: [Option<(i32, ParsedScoreFrame)>; 16],
    pub timer_generation: u64,
    pub round_participants: Vec<RoundParticipant>,
    pub round_id: u64,
    pub persisted_round: u64,
    /// Unique per room lifetime; distinguishes reused match ids.
    pub generation: u64,
}

impl MultiplayerMatch {
    fn new(data: MatchData) -> Self {
        Self {
            data,
            loaded: [false; 16],
            skipped: [false; 16],
            failed: [false; 16],
            auto_host_rotate: false,
            db_match_id: None,
            last_frames: [None; 16],
            timer_generation: 0,
            round_participants: Vec::new(),
            round_id: 0,
            persisted_round: 0,
            generation: 0,
        }
    }

    pub fn members(&self) -> Vec<i32> {
        members_of(&self.data)
    }

    pub fn slot_of(&self, user_id: i32) -> Option<usize> {
        (0..16).find(|&slot| {
            self.data.slots_status[slot] & SLOT_HAS_USER_MASK != 0
                && self.data.slots_user_id[slot] == user_id
        })
    }
}

pub fn members_of(data: &MatchData) -> Vec<i32> {
    (0..16)
        .filter(|&slot| {
            data.slots_status[slot] & SLOT_HAS_USER_MASK != 0 && data.slots_user_id[slot] > 0
        })
        .map(|slot| data.slots_user_id[slot])
        .collect()
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    let mut diff = a.len() ^ b.len();
    for i in 0..a.len().max(b.len()) {
        diff |= usize::from(a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0));
    }
    diff == 0
}

fn sanitize_name(raw: &str) -> String {
    let name: String = raw
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(50)
        .collect();
    if name.is_empty() {
        "Multiplayer Room".to_string()
    } else {
        name
    }
}

impl AppState {
    fn mp_send(&self, user_id: i32, build: impl FnOnce(&mut PacketWriter)) {
        let mut w = PacketWriter::new();
        build(&mut w);
        self.enqueue_for_user(user_id, &w.finish());
    }

    fn mp_set_channel(&self, user_id: i32, joined: bool) {
        if let Some(token_ref) = self.user_tokens.get(&user_id) {
            if let Some(mut session) = self.sessions.get_mut(token_ref.value()) {
                if joined {
                    session.channels.insert("#multiplayer".to_string());
                } else {
                    session.channels.remove("#multiplayer");
                }
            }
        }
    }

    /// Broadcasts `MatchUpdate` to room members (real password) and lobby
    /// users outside the room (masked password).
    fn mp_broadcast_update(&self, data: &MatchData) {
        let members = members_of(data);
        let mut member_writer = PacketWriter::new();
        member_writer.write_match_update(data, true);
        let member_bytes = member_writer.finish();
        for member in &members {
            self.enqueue_for_user(*member, &member_bytes);
        }
        let mut lobby_writer = PacketWriter::new();
        lobby_writer.write_match_update(data, false);
        let lobby_bytes = lobby_writer.finish();
        for user in self.lobby_users.iter() {
            if !members.contains(user.key()) {
                self.enqueue_for_user(*user.key(), &lobby_bytes);
            }
        }
    }

    fn mp_broadcast_new(&self, data: &MatchData) {
        let mut w = PacketWriter::new();
        w.write_match_new(data);
        let bytes = w.finish();
        for user in self.lobby_users.iter() {
            self.enqueue_for_user(*user.key(), &bytes);
        }
    }

    fn mp_broadcast_disband(&self, match_id: i32) {
        let mut w = PacketWriter::new();
        w.write_match_disband(match_id);
        let bytes = w.finish();
        for user in self.lobby_users.iter() {
            self.enqueue_for_user(*user.key(), &bytes);
        }
    }

    pub fn mp_lobby_join(&self, user_id: i32) {
        self.lobby_users.insert(user_id);
        let rooms: Vec<MatchData> = self
            .matches
            .iter()
            .map(|entry| entry.value().data.clone())
            .collect();
        for data in rooms {
            self.mp_send(user_id, |w| w.write_match_new(&data));
        }
    }

    pub fn mp_lobby_part(&self, user_id: i32) {
        self.lobby_users.remove(&user_id);
    }

    /// Allocates a match id in `1..=i16::MAX`, skipping ids in use.
    fn allocate_match_id(&self) -> Option<i32> {
        for _ in 0..i32::from(i16::MAX) {
            let candidate = self.next_match_id.fetch_add(1, Ordering::SeqCst);
            let wrapped = (candidate - 1).rem_euclid(i32::from(i16::MAX)) + 1;
            if !self.matches.contains_key(&wrapped) {
                return Some(wrapped);
            }
        }
        None
    }

    pub fn mp_create(&self, user_id: i32, requested: MatchData) {
        if !self.allow_mp_action("create", user_id, 1, std::time::Duration::from_secs(5)) {
            self.mp_send(user_id, |w| {
                w.write_match_join_fail();
                w.write_notification("Please wait a few seconds before creating another room.");
            });
            return;
        }
        if self.matches.len() >= MAX_MULTIPLAYER_MATCHES {
            self.mp_send(user_id, |w| w.write_match_join_fail());
            return;
        }
        // Leaving any previous room first (disbands it if we were alone).
        self.mp_leave(user_id);
        let Some(match_id) = self.allocate_match_id() else {
            self.mp_send(user_id, |w| w.write_match_join_fail());
            return;
        };
        let mut data = requested;
        data.match_id = match_id as i16;
        data.in_progress = false;
        data.name = sanitize_name(&data.name);
        data.password = data.password.chars().take(64).collect();
        data.beatmap_name = data.beatmap_name.chars().take(200).collect();
        data.beatmap_md5 = data.beatmap_md5.chars().take(64).collect();
        data.mode = data.mode.min(3);
        data.win_condition = data.win_condition.min(3);
        data.team_type = data.team_type.min(3);
        data.slots_status = [SLOT_OPEN; 16];
        data.slots_team = [0; 16];
        data.slots_user_id = [0; 16];
        data.slot_mods = [0; 16];
        data.slots_status[0] = SLOT_NOT_READY;
        data.slots_user_id[0] = user_id;
        if data.team_type == 2 || data.team_type == 3 {
            data.slots_team[0] = 2;
        }
        data.host_id = user_id;
        if data.seed == 0 {
            data.seed = match_id.wrapping_mul(2654435761_u32 as i32);
        }
        let mut room = MultiplayerMatch::new(data.clone());
        room.generation = self.mp_room_generation.fetch_add(1, Ordering::SeqCst);
        self.matches.insert(match_id, room);
        self.user_match.insert(user_id, match_id);
        self.mp_set_channel(user_id, true);
        self.mp_send(user_id, |w| {
            w.write_match_join_success(&data);
            w.write_channel_join_success("#multiplayer");
        });
        self.mp_broadcast_new(&data);
    }

    pub fn mp_join(&self, user_id: i32, match_id: i32, password: &str) {
        if self.user_match.get(&user_id).map(|m| *m) == Some(match_id) {
            return;
        }
        self.mp_leave(user_id);
        let joined = {
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                self.mp_send(user_id, |w| w.write_match_join_fail());
                return;
            };
            let data = &mut room.data;
            if !data.password.is_empty() && !constant_time_eq(&data.password, password) {
                None
            } else if let Some(slot) = (0..16).find(|&s| data.slots_status[s] == SLOT_OPEN) {
                data.slots_status[slot] = SLOT_NOT_READY;
                data.slots_user_id[slot] = user_id;
                data.slot_mods[slot] = 0;
                if data.team_type == 2 || data.team_type == 3 {
                    // Balance teams: join the smaller side (Red on tie).
                    let red = (0..16)
                        .filter(|&s| {
                            data.slots_status[s] & SLOT_HAS_USER_MASK != 0
                                && data.slots_team[s] == 2
                        })
                        .count();
                    let blue = (0..16)
                        .filter(|&s| {
                            data.slots_status[s] & SLOT_HAS_USER_MASK != 0
                                && data.slots_team[s] == 1
                        })
                        .count();
                    data.slots_team[slot] = if blue < red { 1 } else { 2 };
                }
                Some(data.clone())
            } else {
                None
            }
        };
        let Some(data) = joined else {
            self.mp_send(user_id, |w| w.write_match_join_fail());
            return;
        };
        self.user_match.insert(user_id, match_id);
        // Race guard: the room may have been disbanded between releasing
        // the room lock and recording membership.
        let still_member = self
            .matches
            .get(&match_id)
            .is_some_and(|room| room.slot_of(user_id).is_some());
        if !still_member {
            self.user_match.remove(&user_id);
            self.mp_send(user_id, |w| w.write_match_join_fail());
            return;
        }
        self.mp_set_channel(user_id, true);
        self.mp_send(user_id, |w| {
            w.write_match_join_success(&data);
            w.write_channel_join_success("#multiplayer");
        });
        self.mp_broadcast_update(&data);
    }

    /// Removes a user from their room (MatchPart / disconnect / switching).
    /// Disbands empty rooms and transfers host when the host leaves.
    pub fn mp_leave(&self, user_id: i32) {
        let Some((_, match_id)) = self.user_match.remove(&user_id) else {
            return;
        };
        let mut disband = false;
        let mut new_host: Option<i32> = None;
        let mut match_finished = false;
        let mut rotated_host: Option<i32> = None;
        let db_match_id: Option<i64>;
        let room_generation: u64;
        let mut all_loaded_now = false;
        let mut all_skipped_now = false;
        let mut leave_history = None;
        let snapshot = {
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return;
            };
            let was_host = room.data.host_id == user_id;
            let mut was_playing = false;
            let mut was_loaded = false;
            let mut was_skipped = false;
            if let Some(slot) = room.slot_of(user_id) {
                was_playing = room.data.slots_status[slot] == SLOT_PLAYING;
                was_loaded = room.loaded[slot];
                was_skipped = room.skipped[slot];
                room.data.slots_status[slot] = SLOT_OPEN;
                room.data.slots_user_id[slot] = 0;
                room.data.slots_team[slot] = 0;
                room.data.slot_mods[slot] = 0;
                room.loaded[slot] = false;
                room.skipped[slot] = false;
                room.failed[slot] = false;
            }
            db_match_id = room.db_match_id;
            room_generation = room.generation;
            let members = room.members();
            if members.is_empty() {
                disband = true;
                if room.data.in_progress && !room.round_participants.is_empty() {
                    leave_history = Some(Self::history_snapshot(&room));
                }
                None
            } else {
                if was_host {
                    room.data.host_id = members[0];
                    new_host = Some(members[0]);
                }
                if room.data.in_progress {
                    let remaining_playing = Self::mp_playing_slots(&room);
                    if remaining_playing.is_empty()
                        || remaining_playing
                            .iter()
                            .all(|&s| room.data.slots_status[s] == SLOT_COMPLETE)
                    {
                        room.data.in_progress = false;
                        for status in &mut room.data.slots_status {
                            if matches!(*status, SLOT_COMPLETE | SLOT_PLAYING) {
                                *status = SLOT_NOT_READY;
                            }
                        }
                        room.loaded = [false; 16];
                        room.skipped = [false; 16];
                        room.failed = [false; 16];
                        match_finished = true;
                        leave_history = Some(Self::history_snapshot(&room));
                        rotated_host = Self::rotate_host(&mut room);
                    } else if was_playing {
                        if !was_loaded && remaining_playing.iter().all(|&s| room.loaded[s]) {
                            all_loaded_now = true;
                        }
                        if !was_skipped && remaining_playing.iter().all(|&s| room.skipped[s]) {
                            all_skipped_now = true;
                        }
                    }
                }
                Some(room.data.clone())
            }
        };
        self.mp_set_channel(user_id, false);
        self.mp_send(user_id, |w| w.write_channel_kick("#multiplayer"));
        if disband {
            // Only disband if still empty: someone may have joined between
            // releasing the room lock and now.
            if self
                .matches
                .remove_if(&match_id, |_, room| room.members().is_empty())
                .is_some()
            {
                self.mp_broadcast_disband(match_id);
                if let Some(history) = leave_history.take() {
                    self.persist_match_history(match_id, history);
                }
                // Close persistence after pending writes drain.
                self.mp_persist_close(match_id, room_generation, db_match_id);
            }
            return;
        }
        if let Some(host) = new_host.or(rotated_host) {
            self.mp_send(host, |w| w.write_match_transfer_host());
            if rotated_host.is_some() {
                self.mp_announce(match_id, "Host rotated to the next player.");
            }
        }
        if let Some(history) = leave_history.take() {
            self.persist_match_history(match_id, history);
        }
        if let Some(data) = snapshot {
            let members = members_of(&data);
            if match_finished {
                let mut w = PacketWriter::new();
                w.write_match_complete();
                let bytes = w.finish();
                for member in members {
                    self.enqueue_for_user(member, &bytes);
                }
            } else if all_loaded_now || all_skipped_now {
                let mut w = PacketWriter::new();
                if all_loaded_now {
                    w.write_match_all_players_loaded();
                }
                if all_skipped_now {
                    w.write_match_skip();
                }
                let bytes = w.finish();
                for member in members {
                    self.enqueue_for_user(member, &bytes);
                }
            }
            self.mp_broadcast_update(&data);
        }
    }

    fn mp_room_of(&self, user_id: i32) -> Option<i32> {
        self.user_match.get(&user_id).map(|m| *m)
    }

    pub fn mp_members(&self, user_id: i32) -> Option<Vec<i32>> {
        let match_id = self.mp_room_of(user_id)?;
        self.matches.get(&match_id).map(|room| room.members())
    }

    /// Generic slot/status mutation with broadcast. `f` returns false to
    /// reject silently.
    fn mp_mutate(
        &self,
        user_id: i32,
        f: impl FnOnce(&mut MultiplayerMatch, usize) -> bool,
    ) -> Option<MatchData> {
        let match_id = self.mp_room_of(user_id)?;
        let snapshot = {
            let mut room = self.matches.get_mut(&match_id)?;
            let slot = room.slot_of(user_id)?;
            if !f(&mut room, slot) {
                return None;
            }
            room.data.clone()
        };
        self.mp_broadcast_update(&snapshot);
        Some(snapshot)
    }

    pub fn mp_change_slot(&self, user_id: i32, target: i32) {
        if !(0..16).contains(&target) {
            return;
        }
        let target = target as usize;
        self.mp_mutate(user_id, |room, slot| {
            if room.data.in_progress || room.data.slots_status[target] != SLOT_OPEN {
                return false;
            }
            room.data.slots_status[target] = room.data.slots_status[slot];
            room.data.slots_team[target] = room.data.slots_team[slot];
            room.data.slots_user_id[target] = user_id;
            room.data.slot_mods[target] = room.data.slot_mods[slot];
            room.data.slots_status[slot] = SLOT_OPEN;
            room.data.slots_team[slot] = 0;
            room.data.slots_user_id[slot] = 0;
            room.data.slot_mods[slot] = 0;
            true
        });
    }

    pub fn mp_lock(&self, user_id: i32, target: i32) {
        if !(0..16).contains(&target) {
            return;
        }
        let target = target as usize;
        let mut kicked: Option<i32> = None;
        let snapshot = {
            let Some(match_id) = self.mp_room_of(user_id) else {
                return;
            };
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return;
            };
            if room.data.host_id != user_id || room.data.in_progress {
                return;
            }
            match room.data.slots_status[target] {
                SLOT_OPEN => room.data.slots_status[target] = SLOT_LOCKED,
                SLOT_LOCKED => room.data.slots_status[target] = SLOT_OPEN,
                _ => {
                    // Occupied slot: kick the player and lock it (host slot
                    // itself cannot be locked away).
                    let occupant = room.data.slots_user_id[target];
                    if occupant == user_id || occupant <= 0 {
                        return;
                    }
                    kicked = Some(occupant);
                    room.data.slots_status[target] = SLOT_LOCKED;
                    room.data.slots_user_id[target] = 0;
                    room.data.slots_team[target] = 0;
                    room.data.slot_mods[target] = 0;
                }
            }
            room.data.clone()
        };
        if let Some(occupant) = kicked {
            self.user_match.remove(&occupant);
            self.mp_set_channel(occupant, false);
            self.mp_send(occupant, |w| w.write_channel_kick("#multiplayer"));
        }
        self.mp_broadcast_update(&snapshot);
    }

    pub fn mp_set_status(&self, user_id: i32, status: u8) {
        self.mp_mutate(user_id, |room, slot| {
            if room.data.slots_status[slot] == SLOT_PLAYING {
                return false;
            }
            room.data.slots_status[slot] = status;
            true
        });
    }

    pub fn mp_change_team(&self, user_id: i32) {
        self.mp_mutate(user_id, |room, slot| {
            if room.data.team_type != 2 && room.data.team_type != 3 {
                return false;
            }
            room.data.slots_team[slot] = if room.data.slots_team[slot] == 1 {
                2
            } else {
                1
            };
            true
        });
    }

    pub fn mp_change_settings(&self, user_id: i32, settings: MatchData, password_only: bool) {
        self.mp_mutate(user_id, |room, _slot| {
            if room.data.host_id != user_id || room.data.in_progress {
                return false;
            }
            let data = &mut room.data;
            if password_only {
                data.password = settings.password.chars().take(64).collect();
            } else {
                data.name = sanitize_name(&settings.name);
                data.password = settings.password.chars().take(64).collect();
                data.beatmap_name = settings.beatmap_name.chars().take(200).collect();
                data.beatmap_id = settings.beatmap_id;
                data.beatmap_md5 = settings.beatmap_md5.chars().take(64).collect();
                data.mode = settings.mode.min(3);
                data.win_condition = settings.win_condition.min(3);
                data.team_type = settings.team_type.min(3);
                if data.freemods && !settings.freemods {
                    data.slot_mods = [0; 16];
                }
                data.freemods = settings.freemods;
                data.mods = settings.mods;
                if data.team_type == 2 || data.team_type == 3 {
                    for slot in 0..16 {
                        if data.slots_status[slot] & SLOT_HAS_USER_MASK != 0
                            && data.slots_team[slot] == 0
                        {
                            data.slots_team[slot] = 2;
                        }
                    }
                }
            }
            // osu!stable resets other players' Ready on settings change.
            for slot in 0..16 {
                if data.slots_status[slot] == SLOT_READY && data.slots_user_id[slot] != user_id {
                    data.slots_status[slot] = SLOT_NOT_READY;
                }
            }
            true
        });
    }

    pub fn mp_change_mods(&self, user_id: i32, mods: u32) {
        self.mp_mutate(user_id, |room, slot| {
            if room.data.freemods {
                // Speed mods (DT/NC/HT) stay on the match (host) in stable.
                const SPEED_MASK: u32 = (1 << 6) | (1 << 9) | (1 << 8);
                if room.data.host_id == user_id {
                    room.data.mods = (room.data.mods & !SPEED_MASK) | (mods & SPEED_MASK);
                }
                room.data.slot_mods[slot] = mods & !SPEED_MASK;
            } else {
                if room.data.host_id != user_id {
                    return false;
                }
                room.data.mods = mods;
            }
            true
        });
    }

    pub fn mp_transfer_host(&self, user_id: i32, target_slot: i32) {
        if !(0..16).contains(&target_slot) {
            return;
        }
        let target_slot = target_slot as usize;
        let new_host: Option<i32>;
        let snapshot = {
            let Some(match_id) = self.mp_room_of(user_id) else {
                return;
            };
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return;
            };
            if room.data.host_id != user_id {
                return;
            }
            let occupant = room.data.slots_user_id[target_slot];
            if room.data.slots_status[target_slot] & SLOT_HAS_USER_MASK == 0 || occupant <= 0 {
                return;
            }
            room.data.host_id = occupant;
            new_host = Some(occupant);
            room.data.clone()
        };
        if let Some(host) = new_host {
            self.mp_send(host, |w| w.write_match_transfer_host());
        }
        self.mp_broadcast_update(&snapshot);
    }

    pub fn mp_invite(&self, user_id: i32, username: &str, target_id: i32) {
        if target_id <= 1 || target_id == user_id {
            return;
        }
        if !self.user_tokens.contains_key(&target_id) {
            return;
        }
        if !self.allow_mp_action("invite", user_id, 5, std::time::Duration::from_secs(30)) {
            return;
        }
        let Some(match_id) = self.mp_room_of(user_id) else {
            return;
        };
        let Some(room) = self.matches.get(&match_id) else {
            return;
        };
        if room.data.host_id != user_id {
            return;
        }
        let data = room.data.clone();
        drop(room);
        self.mp_send(target_id, |w| {
            w.write_match_invite(username, user_id, &data)
        });
    }

    pub fn mp_start(&self, user_id: i32) {
        let snapshot = {
            let Some(match_id) = self.mp_room_of(user_id) else {
                return;
            };
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return;
            };
            if room.data.host_id != user_id || room.data.in_progress {
                return;
            }
            let any_ready = (0..16).any(|slot| {
                room.data.slots_status[slot] == SLOT_READY
                    || (room.data.slots_user_id[slot] == user_id
                        && room.data.slots_status[slot] & SLOT_HAS_USER_MASK != 0
                        && room.data.slots_status[slot] != SLOT_NO_MAP)
            });
            if !any_ready {
                return;
            }
            room.loaded = [false; 16];
            room.skipped = [false; 16];
            room.failed = [false; 16];
            room.last_frames = [None; 16];
            room.round_id += 1;
            room.round_participants.clear();
            for slot in 0..16 {
                let status = room.data.slots_status[slot];
                let is_host = room.data.slots_user_id[slot] == user_id;
                if (status == SLOT_READY || (is_host && status != SLOT_NO_MAP))
                    && status & SLOT_HAS_USER_MASK != 0
                {
                    room.data.slots_status[slot] = SLOT_PLAYING;
                    let participant = RoundParticipant {
                        slot,
                        user_id: room.data.slots_user_id[slot],
                        team: room.data.slots_team[slot],
                        mods: if room.data.freemods {
                            room.data.slot_mods[slot]
                        } else {
                            room.data.mods
                        },
                        failed: false,
                        frame: None,
                    };
                    room.round_participants.push(participant);
                }
            }
            room.data.in_progress = true;
            room.data.clone()
        };
        let members = members_of(&snapshot);
        let mut w = PacketWriter::new();
        w.write_match_start(&snapshot);
        let bytes = w.finish();
        for member in members {
            self.enqueue_for_user(member, &bytes);
        }
        self.mp_broadcast_update(&snapshot);
    }

    fn mp_playing_slots(room: &MultiplayerMatch) -> Vec<usize> {
        (0..16)
            .filter(|&slot| {
                room.data.slots_status[slot] == SLOT_PLAYING
                    || room.data.slots_status[slot] == SLOT_COMPLETE
            })
            .collect()
    }

    pub fn mp_load_complete(&self, user_id: i32) {
        let Some(match_id) = self.mp_room_of(user_id) else {
            return;
        };
        let (members, all_loaded) = {
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return;
            };
            let Some(slot) = room.slot_of(user_id) else {
                return;
            };
            if room.data.slots_status[slot] != SLOT_PLAYING {
                return;
            }
            room.loaded[slot] = true;
            let playing = Self::mp_playing_slots(&room);
            let all = !playing.is_empty() && playing.iter().all(|&s| room.loaded[s]);
            (room.members(), all)
        };
        if all_loaded {
            let mut w = PacketWriter::new();
            w.write_match_all_players_loaded();
            let bytes = w.finish();
            for member in members {
                self.enqueue_for_user(member, &bytes);
            }
        }
    }

    pub fn mp_skip_request(&self, user_id: i32) {
        let Some(match_id) = self.mp_room_of(user_id) else {
            return;
        };
        let (members, slot, all_skipped) = {
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return;
            };
            let Some(slot) = room.slot_of(user_id) else {
                return;
            };
            if room.data.slots_status[slot] != SLOT_PLAYING {
                return;
            }
            room.skipped[slot] = true;
            let playing = Self::mp_playing_slots(&room);
            let all = !playing.is_empty() && playing.iter().all(|&s| room.skipped[s]);
            (room.members(), slot, all)
        };
        let mut w = PacketWriter::new();
        w.write_match_player_skipped(slot as i32);
        if all_skipped {
            w.write_match_skip();
        }
        let bytes = w.finish();
        for member in members {
            self.enqueue_for_user(member, &bytes);
        }
    }

    pub fn mp_score_update(&self, user_id: i32, raw: &[u8]) {
        if !(29..=256).contains(&raw.len()) {
            return;
        }
        let Some(match_id) = self.mp_room_of(user_id) else {
            return;
        };
        let (members, slot) = {
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return;
            };
            let Some(slot) = room.slot_of(user_id) else {
                return;
            };
            if room.data.slots_status[slot] != SLOT_PLAYING {
                return;
            }
            if let Some(parsed) = parse_score_frame(raw) {
                room.last_frames[slot] = Some((user_id, parsed));
                if let Some(participant) = room
                    .round_participants
                    .iter_mut()
                    .find(|p| p.user_id == user_id)
                {
                    participant.frame = Some(parsed);
                }
            }
            (room.members(), slot)
        };
        // Legacy score frame: slot id byte at offset 4. Force it to the
        // sender's real slot so players cannot spoof another slot.
        let mut frame = raw.to_vec();
        frame[4] = slot as u8;
        let mut w = PacketWriter::new();
        w.write_match_score_update(&frame);
        let bytes = w.finish();
        for member in members {
            if member != user_id {
                self.enqueue_for_user(member, &bytes);
            }
        }
    }

    pub fn mp_failed(&self, user_id: i32) {
        let Some(match_id) = self.mp_room_of(user_id) else {
            return;
        };
        let (members, slot) = {
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return;
            };
            let Some(slot) = room.slot_of(user_id) else {
                return;
            };
            if room.data.slots_status[slot] != SLOT_PLAYING {
                return;
            }
            room.failed[slot] = true;
            if let Some(participant) = room
                .round_participants
                .iter_mut()
                .find(|p| p.user_id == user_id)
            {
                participant.failed = true;
            }
            (room.members(), slot)
        };
        let mut w = PacketWriter::new();
        w.write_match_player_failed(slot as i32);
        let bytes = w.finish();
        for member in members {
            self.enqueue_for_user(member, &bytes);
        }
    }

    pub fn mp_complete(&self, user_id: i32) {
        let Some(match_id) = self.mp_room_of(user_id) else {
            return;
        };
        let finished = (|| {
            let mut room = self.matches.get_mut(&match_id)?;
            let slot = room.slot_of(user_id)?;
            if room.data.slots_status[slot] != SLOT_PLAYING {
                return None;
            }
            room.data.slots_status[slot] = SLOT_COMPLETE;
            let playing = Self::mp_playing_slots(&room);
            let all_done = !playing.is_empty()
                && playing
                    .iter()
                    .all(|&s| room.data.slots_status[s] == SLOT_COMPLETE);
            if all_done {
                room.data.in_progress = false;
                // Capture history before resetting slot statuses.
                let history = Self::history_snapshot(&room);
                for status in &mut room.data.slots_status {
                    if matches!(*status, SLOT_COMPLETE | SLOT_PLAYING) {
                        *status = SLOT_NOT_READY;
                    }
                }
                room.loaded = [false; 16];
                room.skipped = [false; 16];
                room.failed = [false; 16];
                let rotated = Self::rotate_host(&mut room);
                Some((room.data.clone(), history, rotated))
            } else {
                None
            }
        })();
        if let Some((data, history, rotated)) = finished {
            let members = members_of(&data);
            let mut w = PacketWriter::new();
            w.write_match_complete();
            let bytes = w.finish();
            for member in members {
                self.enqueue_for_user(member, &bytes);
            }
            if let Some(host) = rotated {
                self.mp_send(host, |w| w.write_match_transfer_host());
                self.mp_announce(match_id, "Host rotated to the next player.");
            }
            self.mp_broadcast_update(&data);
            self.persist_match_history(match_id, history);
        }
    }

    /// `!mp abort`: host ends a stuck game, everyone back to NotReady.
    pub fn mp_abort(&self, user_id: i32) -> bool {
        let snapshot = {
            let Some(match_id) = self.mp_room_of(user_id) else {
                return false;
            };
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return false;
            };
            if room.data.host_id != user_id || !room.data.in_progress {
                return false;
            }
            room.data.in_progress = false;
            for status in &mut room.data.slots_status {
                if matches!(*status, SLOT_COMPLETE | SLOT_PLAYING) {
                    *status = SLOT_NOT_READY;
                }
            }
            room.loaded = [false; 16];
            room.skipped = [false; 16];
            room.failed = [false; 16];
            room.last_frames = [None; 16];
            room.round_participants.clear();
            room.data.clone()
        };
        self.mp_broadcast_update(&snapshot);
        true
    }

    /// `!mp host <username>`: host (or admin) transfers host by name.
    pub fn mp_host_by_name(&self, user_id: i32, is_admin: bool, target_name: &str) -> bool {
        let Some(target_id) = self.find_online_user_id(target_name) else {
            return false;
        };
        let snapshot = {
            let Some(match_id) = self.mp_room_of(user_id) else {
                return false;
            };
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return false;
            };
            if room.data.host_id != user_id && !is_admin {
                return false;
            }
            if room.slot_of(target_id).is_none() {
                return false;
            }
            room.data.host_id = target_id;
            room.data.clone()
        };
        self.mp_send(target_id, |w| w.write_match_transfer_host());
        self.mp_broadcast_update(&snapshot);
        true
    }

    pub fn mp_settings_text(&self, user_id: i32) -> Option<String> {
        let match_id = self.mp_room_of(user_id)?;
        let room = self.matches.get(&match_id)?;
        let data = &room.data;
        Some(format!(
            "Room #{} \"{}\" | Beatmap: {} ({}) | Mode: {} | Win: {} | Team: {} | Freemods: {} | Players: {}/16 | Host ID: {}",
            data.match_id,
            data.name,
            if data.beatmap_name.is_empty() {
                "none"
            } else {
                &data.beatmap_name
            },
            data.beatmap_id,
            data.mode,
            data.win_condition,
            data.team_type,
            data.freemods,
            room.members().len(),
            data.host_id,
        ))
    }

    // ---- Referee (!mp) helpers ----

    pub fn mp_announce(&self, match_id: i32, text: &str) {
        let Some(room) = self.matches.get(&match_id) else {
            return;
        };
        let members = room.members();
        drop(room);
        let mut w = PacketWriter::new();
        w.write_send_message(
            &self.config.bot_name,
            text,
            "#multiplayer",
            self.config.bot_id,
        );
        let bytes = w.finish();
        for member in members {
            self.enqueue_for_user(member, &bytes);
        }
    }

    fn rotate_host(room: &mut MultiplayerMatch) -> Option<i32> {
        if !room.auto_host_rotate {
            return None;
        }
        let members = room.members();
        if members.len() < 2 {
            return None;
        }
        let current_slot = room.slot_of(room.data.host_id).unwrap_or(0);
        for step in 1..=16 {
            let slot = (current_slot + step) % 16;
            if room.data.slots_status[slot] & SLOT_HAS_USER_MASK != 0
                && room.data.slots_user_id[slot] > 0
            {
                room.data.host_id = room.data.slots_user_id[slot];
                return Some(room.data.host_id);
            }
        }
        None
    }

    fn history_snapshot(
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

    fn persist_match_history(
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

    fn spawn_tracked_close(&self, db_id: i64) {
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
    fn referee_room(
        &self,
        user_id: i32,
        is_admin: bool,
    ) -> Option<dashmap::mapref::one::RefMut<'_, i32, MultiplayerMatch>> {
        let match_id = self.mp_room_of(user_id)?;
        let room = self.matches.get_mut(&match_id)?;
        if room.data.host_id != user_id && !is_admin {
            return None;
        }
        Some(room)
    }

    pub fn mp_set_map(
        &self,
        user_id: i32,
        is_admin: bool,
        beatmap_id: i64,
        beatmap_name: String,
        beatmap_md5: String,
        mode: i64,
    ) -> bool {
        let snapshot = {
            let Some(mut room) = self.referee_room(user_id, is_admin) else {
                return false;
            };
            if room.data.in_progress {
                return false;
            }
            room.data.beatmap_id = beatmap_id as i32;
            room.data.beatmap_name = beatmap_name;
            room.data.beatmap_md5 = beatmap_md5;
            room.data.mode = mode.clamp(0, 3) as u8;
            for status in &mut room.data.slots_status {
                if *status == SLOT_READY {
                    *status = SLOT_NOT_READY;
                }
            }
            room.data.clone()
        };
        self.mp_broadcast_update(&snapshot);
        true
    }

    pub fn mp_set_mods_cmd(&self, user_id: i32, is_admin: bool, mods: Option<u32>) -> bool {
        let snapshot = {
            let Some(mut room) = self.referee_room(user_id, is_admin) else {
                return false;
            };
            if room.data.in_progress {
                return false;
            }
            match mods {
                Some(mods) => room.data.mods = mods,
                None => {
                    room.data.freemods = true;
                }
            }
            room.data.clone()
        };
        self.mp_broadcast_update(&snapshot);
        true
    }

    pub fn mp_set_freemod(&self, user_id: i32, is_admin: bool, on: bool) -> bool {
        let snapshot = {
            let Some(mut room) = self.referee_room(user_id, is_admin) else {
                return false;
            };
            if room.data.in_progress {
                return false;
            }
            room.data.freemods = on;
            if !on {
                room.data.slot_mods = [0; 16];
            }
            room.data.clone()
        };
        self.mp_broadcast_update(&snapshot);
        true
    }

    pub fn mp_kick_by_name(
        &self,
        user_id: i32,
        is_admin: bool,
        target_name: &str,
    ) -> Option<String> {
        let match_id = self.mp_room_of(user_id)?;
        let target_id = self.find_online_user_id(target_name)?;
        if target_id == user_id {
            return None;
        }
        {
            let room = self.matches.get(&match_id)?;
            if room.data.host_id != user_id && !is_admin {
                return None;
            }
            room.slot_of(target_id)?;
        }
        self.mp_leave(target_id);
        Some(target_name.to_string())
    }

    pub fn mp_set_hostrotate(&self, user_id: i32, is_admin: bool, on: bool) -> bool {
        let Some(mut room) = self.referee_room(user_id, is_admin) else {
            return false;
        };
        room.auto_host_rotate = on;
        true
    }

    /// Start as host or admin referee (admin need not be host).
    pub fn mp_start_referee(&self, user_id: i32, is_admin: bool) -> bool {
        let Some(match_id) = self.mp_room_of(user_id) else {
            return false;
        };
        let host_id = {
            let Some(room) = self.matches.get(&match_id) else {
                return false;
            };
            if room.data.in_progress || (room.data.host_id != user_id && !is_admin) {
                return false;
            }
            room.data.host_id
        };
        self.mp_start(host_id);
        self.matches
            .get(&match_id)
            .is_some_and(|room| room.data.in_progress)
    }

    fn bump_timer(&self, match_id: i32) -> Option<u64> {
        let mut room = self.matches.get_mut(&match_id)?;
        room.timer_generation += 1;
        Some(room.timer_generation)
    }

    pub fn mp_abort_timer(&self, user_id: i32, is_admin: bool) -> bool {
        let Some(match_id) = self.mp_room_of(user_id) else {
            return false;
        };
        {
            let Some(room) = self.matches.get(&match_id) else {
                return false;
            };
            if room.data.host_id != user_id && !is_admin {
                return false;
            }
        }
        self.bump_timer(match_id).is_some()
    }

    /// Countdown timer; when `start_after` is true the match starts at zero.
    pub fn mp_timer(&self, user_id: i32, is_admin: bool, seconds: u64, start_after: bool) -> bool {
        let Some(match_id) = self.mp_room_of(user_id) else {
            return false;
        };
        {
            let Some(room) = self.matches.get(&match_id) else {
                return false;
            };
            if room.data.host_id != user_id && !is_admin {
                return false;
            }
            if start_after && room.data.in_progress {
                return false;
            }
        }
        let Some(generation) = self.bump_timer(match_id) else {
            return false;
        };
        let state = self.clone();
        tokio::spawn(async move {
            let mut remaining = seconds;
            loop {
                if remaining == 0 {
                    break;
                }
                if remaining == seconds || remaining <= 5 || remaining == 10 {
                    state.mp_announce(
                        match_id,
                        &format!("Timer: {remaining} second(s) remaining."),
                    );
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                remaining -= 1;
                let valid = state
                    .matches
                    .get(&match_id)
                    .is_some_and(|room| room.timer_generation == generation);
                if !valid {
                    return;
                }
            }
            if start_after {
                let host_id = {
                    let Some(room) = state.matches.get(&match_id) else {
                        return;
                    };
                    if room.data.in_progress || room.timer_generation != generation {
                        return;
                    }
                    room.data.host_id
                };
                state.mp_announce(match_id, "Timer finished. Starting match!");
                state.mp_start(host_id);
            } else {
                state.mp_announce(match_id, "Timer finished.");
            }
        });
        true
    }

    /// Snapshot of all rooms for the web API (passwords never included by
    /// callers; `has_password` only).
    pub fn mp_list(&self) -> Vec<MatchData> {
        let mut rooms: Vec<MatchData> = self
            .matches
            .iter()
            .map(|entry| entry.value().data.clone())
            .collect();
        rooms.sort_by_key(|data| data.match_id);
        rooms
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use osu_aio_core::{Database, ServerConfig};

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
            if matches.len() == 1
                && matches[0].ended_at.is_some()
                && state.mp_persist_locks.is_empty()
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
}
