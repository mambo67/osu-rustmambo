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
    pub(super) fn mp_send(&self, user_id: i32, build: impl FnOnce(&mut PacketWriter)) {
        let mut w = PacketWriter::new();
        build(&mut w);
        self.enqueue_for_user(user_id, &w.finish());
    }

    pub(super) fn mp_set_channel(&self, user_id: i32, joined: bool) {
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
    pub(super) fn mp_broadcast_update(&self, data: &MatchData) {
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

    pub(super) fn mp_broadcast_new(&self, data: &MatchData) {
        let mut w = PacketWriter::new();
        w.write_match_new(data);
        let bytes = w.finish();
        for user in self.lobby_users.iter() {
            self.enqueue_for_user(*user.key(), &bytes);
        }
    }

    pub(super) fn mp_broadcast_disband(&self, match_id: i32) {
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
    pub(super) fn allocate_match_id(&self) -> Option<i32> {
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
        let mut scrim_announcement = None;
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
            room.referees.remove(&user_id);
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
                    room.change_host(members[0]);
                    new_host = Some(members[0]);
                }
                if room.data.in_progress {
                    // A disconnect before completion cannot win on a partial score.
                    if was_playing && room.scrim.as_ref().is_some_and(|s| s.active) {
                        if let Some(player) = room
                            .round_participants
                            .iter_mut()
                            .find(|p| p.user_id == user_id)
                        {
                            player.failed = true;
                        }
                    }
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
                        scrim_announcement = self.record_scrim_round(&mut room);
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
                if let Some(message) = scrim_announcement {
                    self.mp_announce(match_id, &message);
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

    pub(super) fn mp_room_of(&self, user_id: i32) -> Option<i32> {
        self.user_match.get(&user_id).map(|m| *m)
    }

    pub fn mp_members(&self, user_id: i32) -> Option<Vec<i32>> {
        let match_id = self.mp_room_of(user_id)?;
        self.matches.get(&match_id).map(|room| room.members())
    }

    /// Generic slot/status mutation with broadcast. `f` returns false to
    /// reject silently.
    pub(super) fn mp_mutate(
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
            room.change_host(occupant);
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
        if let Some(match_id) = self.mp_room_of(user_id) {
            self.start_round(match_id, user_id, None);
        }
    }

    pub(super) fn start_round(&self, match_id: i32, user_id: i32, countdown: Option<(u64, u64)>) {
        let snapshot = {
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return;
            };
            if room.data.host_id != user_id || room.data.in_progress {
                return;
            }
            // Check and consume the countdown while holding the same room lock.
            if countdown.is_some_and(|key| key != (room.generation, room.countdown_generation)) {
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
            room.countdown_generation += 1;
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
        if countdown.is_some() {
            w.write_send_message(
                &self.config.bot_name,
                "Timer finished. Starting match!",
                "#multiplayer",
                self.config.bot_id,
            );
        }
        w.write_match_start(&snapshot);
        let bytes = w.finish();
        for member in members {
            self.enqueue_for_user(member, &bytes);
        }
        self.mp_broadcast_update(&snapshot);
    }

    pub(super) fn mp_playing_slots(room: &MultiplayerMatch) -> Vec<usize> {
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
                let scrim_announcement = Self::record_scrim_round(self, &mut room);
                for status in &mut room.data.slots_status {
                    if matches!(*status, SLOT_COMPLETE | SLOT_PLAYING) {
                        *status = SLOT_NOT_READY;
                    }
                }
                room.loaded = [false; 16];
                room.skipped = [false; 16];
                room.failed = [false; 16];
                let rotated = Self::rotate_host(&mut room);
                Some((room.data.clone(), history, rotated, scrim_announcement))
            } else {
                None
            }
        })();
        if let Some((data, history, rotated, scrim_announcement)) = finished {
            let members = members_of(&data);
            let mut w = PacketWriter::new();
            w.write_match_complete();
            let bytes = w.finish();
            for member in members {
                self.enqueue_for_user(member, &bytes);
            }
            if let Some(msg) = scrim_announcement {
                self.mp_announce(match_id, &msg);
            }
            if let Some(host) = rotated {
                self.mp_send(host, |w| w.write_match_transfer_host());
                self.mp_announce(match_id, "Host rotated to the next player.");
            }
            self.mp_broadcast_update(&data);
            self.persist_match_history(match_id, history);
        }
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
