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

    pub(super) fn rotate_host(room: &mut MultiplayerMatch) -> Option<i32> {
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

    pub(super) fn referee_room(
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

    pub(super) fn bump_timer(&self, match_id: i32) -> Option<u64> {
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
}
