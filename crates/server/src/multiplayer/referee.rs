use bancho_protocol::{
    PacketWriter, SLOT_COMPLETE, SLOT_HAS_USER_MASK, SLOT_LOCKED, SLOT_NOT_READY, SLOT_NO_MAP,
    SLOT_OPEN, SLOT_PLAYING, SLOT_READY,
};
use uuid::Uuid;

use crate::state::AppState;

use super::{members_of, MultiplayerMatch};

const SPEED_MODS_MASK: u32 = (1 << 6) | (1 << 9) | (1 << 8); // DT | NC | HT

impl AppState {
    /// `!mp abort`: host, room referee, or admin ends a stuck game, everyone back to NotReady.
    pub fn mp_abort(&self, user_id: i32, is_admin: bool) -> bool {
        let snapshot = {
            let Some(match_id) = self.mp_room_of(user_id) else {
                return false;
            };
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return false;
            };
            if !room.is_referee(user_id, is_admin) || !room.data.in_progress {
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
        let mut w = PacketWriter::new();
        w.write_match_abort();
        let bytes = w.finish();
        for member in members_of(&snapshot) {
            self.enqueue_for_user(member, &bytes);
        }
        self.mp_broadcast_update(&snapshot);
        true
    }

    /// `!mp host <username>`: host, room referee, or admin transfers host by name.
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
            if !room.is_referee(user_id, is_admin) {
                return false;
            }
            if room.slot_of(target_id).is_none() {
                return false;
            }
            room.change_host(target_id);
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

    /// Current room beatmap `(beatmap_id, beatmap_md5)` if the player is in a match with a map.
    pub fn mp_current_map(&self, user_id: i32) -> Option<(i32, String)> {
        let match_id = self.mp_room_of(user_id)?;
        let room = self.matches.get(&match_id)?;
        if room.data.beatmap_id > 0 || !room.data.beatmap_md5.is_empty() {
            Some((room.data.beatmap_id, room.data.beatmap_md5.clone()))
        } else {
            None
        }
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
                room.change_host(room.data.slots_user_id[slot]);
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
        if !room.is_referee(user_id, is_admin) {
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
                Some(mods) => {
                    if room.data.freemods {
                        if room.data.host_id == user_id {
                            room.data.mods = mods & SPEED_MODS_MASK;
                        }
                        if let Some(slot) = room.slot_of(user_id) {
                            room.data.slot_mods[slot] = mods & !SPEED_MODS_MASK;
                        }
                    } else {
                        room.data.mods = mods;
                    }
                }
                None => {
                    Self::apply_freemod_toggle(&mut room, true);
                }
            }
            room.data.clone()
        };
        self.mp_broadcast_update(&snapshot);
        true
    }

    fn apply_freemod_toggle(room: &mut MultiplayerMatch, on: bool) {
        if on {
            room.data.freemods = true;
            let non_speed = room.data.mods & !SPEED_MODS_MASK;
            for s in 0..16 {
                if room.data.slots_status[s] & SLOT_HAS_USER_MASK != 0 {
                    room.data.slot_mods[s] = non_speed;
                }
            }
            room.data.mods &= SPEED_MODS_MASK;
        } else {
            room.data.freemods = false;
            let host_slot_mods = room
                .slot_of(room.data.host_id)
                .map(|s| room.data.slot_mods[s])
                .unwrap_or(0);
            room.data.mods = (room.data.mods & SPEED_MODS_MASK) | host_slot_mods;
            room.data.slot_mods = [0; 16];
        }
    }

    pub fn mp_set_freemod(&self, user_id: i32, is_admin: bool, on: bool) -> bool {
        let snapshot = {
            let Some(mut room) = self.referee_room(user_id, is_admin) else {
                return false;
            };
            if room.data.in_progress {
                return false;
            }
            Self::apply_freemod_toggle(&mut room, on);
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
            if !room.is_referee(user_id, is_admin) {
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

    /// `!mp start` / `!mp start force`: checks non-host readiness unless `force` is true.
    pub fn mp_start_cmd(
        &self,
        user_id: i32,
        is_admin: bool,
        force: bool,
    ) -> Result<(), &'static str> {
        let Some(match_id) = self.mp_room_of(user_id) else {
            return Err("Host or admin only (and not while a game is in progress).");
        };
        let host_id = {
            let Some(mut room) = self.matches.get_mut(&match_id) else {
                return Err("Host or admin only (and not while a game is in progress).");
            };
            if room.data.in_progress || !room.is_referee(user_id, is_admin) {
                return Err("Host or admin only (and not while a game is in progress).");
            }
            if !force {
                let host_id = room.data.host_id;
                let any_not_ready = (0..16).any(|s| {
                    let status = room.data.slots_status[s];
                    let occupant = room.data.slots_user_id[s];
                    status & SLOT_HAS_USER_MASK != 0
                        && occupant != host_id
                        && status == SLOT_NOT_READY
                });
                if any_not_ready {
                    return Err("Not all players are ready (`!mp start force` to override).");
                }
            } else {
                for status in &mut room.data.slots_status {
                    if *status & SLOT_HAS_USER_MASK != 0 && *status != SLOT_NO_MAP {
                        *status = SLOT_READY;
                    }
                }
            }
            room.data.host_id
        };
        self.start_round(match_id, host_id, None);
        if self
            .matches
            .get(&match_id)
            .is_some_and(|room| room.data.in_progress)
        {
            Ok(())
        } else {
            Err("Host or admin only (and not while a game is in progress).")
        }
    }

    /// Start as host, room referee, or admin referee (admin need not be host).
    pub fn mp_start_referee(&self, user_id: i32, is_admin: bool) -> bool {
        self.mp_start_cmd(user_id, is_admin, true).is_ok()
    }

    pub fn mp_randpw(&self, user_id: i32, is_admin: bool) -> bool {
        let snapshot = {
            let Some(mut room) = self.referee_room(user_id, is_admin) else {
                return false;
            };
            let hex = Uuid::new_v4().simple().to_string();
            room.data.password = hex[..16].to_string();
            room.data.clone()
        };
        self.mp_broadcast_update(&snapshot);
        true
    }

    pub fn mp_invite_by_name(
        &self,
        user_id: i32,
        is_admin: bool,
        inviter_name: &str,
        target_name: &str,
    ) -> Result<String, &'static str> {
        let Some(match_id) = self.mp_room_of(user_id) else {
            return Err("Host or admin only (and not while a game is in progress).");
        };
        if target_name.eq_ignore_ascii_case(&self.config.bot_name) {
            return Err("I'm too busy!");
        }
        let Some(target_id) = self.find_online_user_id(target_name) else {
            return Err("Could not find a user by that name.");
        };
        if target_id == user_id {
            return Err("You can't invite yourself!");
        }
        if target_id <= 1 {
            return Err("I'm too busy!");
        }
        if !self.allow_mp_action("invite", user_id, 5, std::time::Duration::from_secs(30)) {
            return Err("Please wait before sending more invites.");
        }
        let data = {
            let Some(room) = self.matches.get(&match_id) else {
                return Err("Host or admin only (and not while a game is in progress).");
            };
            if !room.is_referee(user_id, is_admin) {
                return Err("Host or admin only (and not while a game is in progress).");
            }
            room.data.clone()
        };
        let resolved_name = self
            .user_tokens
            .get(&target_id)
            .and_then(|t| self.sessions.get(t.value()).map(|s| s.username.clone()))
            .unwrap_or_else(|| target_name.to_string());
        self.mp_send(target_id, |w| {
            w.write_match_invite(inviter_name, user_id, &data)
        });
        Ok(resolved_name)
    }

    pub fn mp_addref(
        &self,
        user_id: i32,
        is_admin: bool,
        target_name: &str,
    ) -> Result<String, String> {
        let Some(target_id) = self.find_online_user_id(target_name) else {
            return Err("Could not find a user by that name.".to_string());
        };
        let resolved = self
            .user_tokens
            .get(&target_id)
            .and_then(|t| self.sessions.get(t.value()).map(|s| s.username.clone()))
            .unwrap_or_else(|| target_name.to_string());
        let Some(mut room) = self.referee_room(user_id, is_admin) else {
            return Err("Host or admin only (and not while a game is in progress).".to_string());
        };
        if room.slot_of(target_id).is_none() {
            return Err("User must be in the current match!".to_string());
        }
        if room.data.host_id == target_id || !room.referees.insert(target_id) {
            return Err(format!("{resolved} is already a match referee!"));
        }
        Ok(format!("{resolved} added to match referees."))
    }

    pub fn mp_rmref(
        &self,
        user_id: i32,
        is_admin: bool,
        target_name: &str,
    ) -> Result<String, String> {
        let Some(target_id) = self.find_online_user_id(target_name) else {
            return Err("Could not find a user by that name.".to_string());
        };
        let resolved = self
            .user_tokens
            .get(&target_id)
            .and_then(|t| self.sessions.get(t.value()).map(|s| s.username.clone()))
            .unwrap_or_else(|| target_name.to_string());
        let Some(mut room) = self.referee_room(user_id, is_admin) else {
            return Err("Host or admin only (and not while a game is in progress).".to_string());
        };
        if target_id == room.data.host_id {
            return Err("The host is always a referee!".to_string());
        }
        if !room.referees.remove(&target_id) {
            return Err(format!("{resolved} is not a match referee!"));
        }
        Ok(format!("{resolved} removed from match referees."))
    }

    pub fn mp_listref(&self, user_id: i32) -> Option<Vec<String>> {
        let match_id = self.mp_room_of(user_id)?;
        let room = self.matches.get(&match_id)?;
        let mut ids = vec![room.data.host_id];
        for &rid in &room.referees {
            if !ids.contains(&rid) {
                ids.push(rid);
            }
        }
        drop(room);
        let names = ids
            .into_iter()
            .filter_map(|id| {
                self.user_tokens
                    .get(&id)
                    .and_then(|t| self.sessions.get(t.value()).map(|s| s.username.clone()))
            })
            .collect();
        Some(names)
    }

    pub fn mp_lock_all(&self, user_id: i32, is_admin: bool) -> bool {
        let snapshot = {
            let Some(mut room) = self.referee_room(user_id, is_admin) else {
                return false;
            };
            if room.data.in_progress {
                return false;
            }
            for status in &mut room.data.slots_status {
                if *status == SLOT_OPEN {
                    *status = SLOT_LOCKED;
                }
            }
            room.data.clone()
        };
        self.mp_broadcast_update(&snapshot);
        true
    }

    pub fn mp_unlock_all(&self, user_id: i32, is_admin: bool) -> bool {
        let snapshot = {
            let Some(mut room) = self.referee_room(user_id, is_admin) else {
                return false;
            };
            if room.data.in_progress {
                return false;
            }
            for status in &mut room.data.slots_status {
                if *status == SLOT_LOCKED {
                    *status = SLOT_OPEN;
                }
            }
            room.data.clone()
        };
        self.mp_broadcast_update(&snapshot);
        true
    }

    pub fn mp_set_teams(&self, user_id: i32, is_admin: bool, team_type: u8) -> bool {
        let snapshot = {
            let Some(mut room) = self.referee_room(user_id, is_admin) else {
                return false;
            };
            if room.data.in_progress || team_type > 3 {
                return false;
            }
            room.data.team_type = team_type;
            let default_team = if team_type == 2 || team_type == 3 {
                2
            } else {
                0
            };
            for s in 0..16 {
                if room.data.slots_status[s] & SLOT_HAS_USER_MASK != 0 {
                    room.data.slots_team[s] = default_team;
                }
            }
            if let Some(ref mut scrim) = room.scrim {
                if scrim.active {
                    scrim.reset_scores();
                }
            }
            room.data.clone()
        };
        self.mp_broadcast_update(&snapshot);
        true
    }

    pub fn mp_set_condition(
        &self,
        user_id: i32,
        is_admin: bool,
        cond: Option<u8>,
        pp_mode: bool,
    ) -> Result<(), &'static str> {
        let snapshot = {
            let Some(mut room) = self.referee_room(user_id, is_admin) else {
                return Err("Host or admin only (and not while a game is in progress).");
            };
            if room.data.in_progress {
                return Err("Host or admin only (and not while a game is in progress).");
            }
            if pp_mode {
                let Some(ref mut scrim) = room.scrim else {
                    return Err("PP is only useful as a win condition during scrims.");
                };
                if !scrim.active {
                    return Err("PP is only useful as a win condition during scrims.");
                }
                if scrim.use_pp_scoring {
                    return Err("PP scoring already enabled.");
                }
                scrim.use_pp_scoring = true;
            } else {
                if let Some(ref mut scrim) = room.scrim {
                    scrim.use_pp_scoring = false;
                }
                let Some(c) = cond.filter(|&v| v <= 3) else {
                    return Err("Invalid win condition. (score, acc, combo, scorev2, *pp)");
                };
                room.data.win_condition = c;
            }
            room.data.clone()
        };
        self.mp_broadcast_update(&snapshot);
        Ok(())
    }

    /// `!mp force <name>` (active Admin/Owner only): forces an online player into the room.
    pub fn mp_force_join(
        &self,
        user_id: i32,
        is_admin: bool,
        target_name: &str,
    ) -> Result<String, &'static str> {
        if !is_admin {
            return Err("Permission denied: admin or owner required.");
        }
        let Some(match_id) = self.mp_room_of(user_id) else {
            return Err("You are not currently in a multiplayer match.");
        };
        let Some(target_id) = self.find_online_user_id(target_name) else {
            return Err("Could not find a user by that name.");
        };
        if target_id <= 1 {
            return Err("Could not find a user by that name.");
        }
        let Some(password) = self.matches.get(&match_id).map(|r| r.data.password.clone()) else {
            return Err("Match not found.");
        };
        self.mp_join(target_id, match_id, &password);
        Ok("Welcome.".to_string())
    }
}
