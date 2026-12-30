#[allow(unused_imports)]
use std::sync::atomic::Ordering;

#[allow(unused_imports)]
use bancho_protocol::{
    MatchData, PacketWriter, SLOT_COMPLETE, SLOT_HAS_USER_MASK, SLOT_LOCKED, SLOT_NOT_READY,
    SLOT_NO_MAP, SLOT_OPEN, SLOT_PLAYING, SLOT_READY,
};
use uuid::Uuid;

use crate::state::AppState;

#[allow(unused_imports)]
use super::{
    constant_time_eq, members_of, parse_score_frame, sanitize_name, MpDrainOutcome, MpWorkerGuard,
    MultiplayerMatch, PendingMatchGame, RoundParticipant, ScrimState, ScrimWinner,
    MAX_MULTIPLAYER_MATCHES,
};

const SPEED_MODS_MASK: u32 = (1 << 6) | (1 << 9) | (1 << 8); // DT | NC | HT

impl AppState {
    /// `!mp abort`: host, room referee, or admin ends a stuck game, everyone back to NotReady.
    pub fn mp_abort(&self, user_id: i32, is_admin: bool) -> bool {
        let (match_id, snapshot) = {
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
            (match_id, room.data.clone())
        };
        let mut w = PacketWriter::new();
        w.write_match_abort();
        let bytes = w.finish();
        for member in members_of(&snapshot) {
            self.enqueue_for_user(member, &bytes);
        }
        let _ = match_id;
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
        self.mp_start(host_id);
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

    pub fn mp_scrim_start(
        &self,
        user_id: i32,
        is_admin: bool,
        caller_name: &str,
        best_of: u32,
    ) -> Result<String, &'static str> {
        if best_of > 15 {
            return Err("Best of must be in range 0-15.");
        }
        let Some(mut room) = self.referee_room(user_id, is_admin) else {
            return Err("Host or admin only (and not while a game is in progress).");
        };
        if best_of == 0 {
            match room.scrim.as_mut() {
                Some(scrim) if scrim.active => {
                    scrim.active = false;
                    scrim.reset_scores();
                    return Ok("Scrimming cancelled.".to_string());
                }
                _ => return Err("Not currently scrimming!"),
            }
        }
        if best_of.is_multiple_of(2) {
            return Err("Best of must be an odd number!");
        }
        if room.scrim.as_ref().is_some_and(|s| s.active) {
            return Err("Already scrimming!");
        }
        let winning_pts = (best_of / 2) + 1;
        room.scrim = Some(ScrimState {
            active: true,
            winning_pts,
            use_pp_scoring: false,
            team_points: [0; 3],
            player_points: std::collections::HashMap::new(),
            winners: Vec::new(),
        });
        Ok(format!(
            "A scrimmage has been started by {caller_name}; first to {winning_pts} points wins. Best of luck!"
        ))
    }

    pub fn mp_scrim_end(&self, user_id: i32, is_admin: bool) -> Result<String, &'static str> {
        let Some(mut room) = self.referee_room(user_id, is_admin) else {
            return Err("Host or admin only (and not while a game is in progress).");
        };
        let is_team = room.data.team_type == 2 || room.data.team_type == 3;
        let Some(scrim) = room.scrim.as_mut().filter(|s| s.active) else {
            return Err("Not currently scrimming!");
        };
        let summary = if is_team {
            format!(
                "Scrimmage ended. Final score: Red {} - {} Blue.",
                scrim.team_points[2], scrim.team_points[1]
            )
        } else {
            "Scrimmage ended.".to_string()
        };
        scrim.active = false;
        scrim.reset_scores();
        Ok(summary)
    }

    pub fn mp_scrim_rematch(
        &self,
        user_id: i32,
        is_admin: bool,
        caller_name: &str,
    ) -> Result<String, String> {
        let Some(mut room) = self.referee_room(user_id, is_admin) else {
            return Err("Host or admin only (and not while a game is in progress).".to_string());
        };
        let Some(scrim) = room.scrim.as_mut() else {
            return Ok("No scrim to rematch; to start one, use !mp scrim.".to_string());
        };
        if !scrim.active {
            if scrim.winning_pts == 0 {
                return Ok("No scrim to rematch; to start one, use !mp scrim.".to_string());
            }
            scrim.active = true;
            scrim.reset_scores();
            return Ok(format!(
                "A rematch has been started by {caller_name}; first to {} points wins. Best of luck!",
                scrim.winning_pts
            ));
        }
        let Some(last) = scrim.winners.pop() else {
            return Err("No match points have yet been awarded!".to_string());
        };
        match last {
            None => Err("The last point was a tie!".to_string()),
            Some(ScrimWinner::Team(team)) => {
                if let Some(pts) = scrim.team_points.get_mut(team as usize) {
                    *pts = pts.saturating_sub(1);
                }
                let label = if team == 2 { "Red Team" } else { "Blue Team" };
                Ok(format!("A point has been deducted from {label}."))
            }
            Some(ScrimWinner::Player(pid, name)) => {
                if let Some(pts) = scrim.player_points.get_mut(&pid) {
                    *pts = pts.saturating_sub(1);
                }
                Ok(format!("A point has been deducted from {name}."))
            }
        }
    }

    /// Evaluates a finished round for an active scrimmage and returns an announcement string.
    pub(super) fn record_scrim_round(&self, room: &mut MultiplayerMatch) -> Option<String> {
        let is_team = room.data.team_type == 2 || room.data.team_type == 3;
        let win_cond = room.data.win_condition;
        let participants = room.round_participants.clone();
        let scrim = room.scrim.as_mut().filter(|s| s.active)?;

        let metric = |p: &RoundParticipant| -> i64 {
            if p.failed {
                return 0;
            }
            let Some(f) = p.frame else {
                return 0;
            };
            match win_cond {
                1 => {
                    let total = f.count_300 + f.count_100 + f.count_50 + f.count_miss;
                    if total <= 0 {
                        0
                    } else {
                        ((300 * f.count_300 + 100 * f.count_100 + 50 * f.count_50) * 10000)
                            / (300 * total)
                    }
                }
                2 => f.max_combo,
                _ => f.score,
            }
        };

        if is_team {
            let mut blue: i64 = 0;
            let mut red: i64 = 0;
            for p in &participants {
                match p.team {
                    1 => blue += metric(p),
                    2 => red += metric(p),
                    _ => {}
                }
            }
            if red == blue {
                scrim.winners.push(None);
                return Some(format!(
                    "Round tied! Score: Red {} - {} Blue.",
                    scrim.team_points[2], scrim.team_points[1]
                ));
            }
            let (win_team, label) = if red > blue {
                (2u8, "Red Team")
            } else {
                (1u8, "Blue Team")
            };
            scrim.team_points[win_team as usize] += 1;
            scrim.winners.push(Some(ScrimWinner::Team(win_team)));
            let red_pts = scrim.team_points[2];
            let blue_pts = scrim.team_points[1];
            if scrim.team_points[win_team as usize] >= scrim.winning_pts {
                scrim.active = false;
                Some(format!(
                    "{label} wins the round and wins the scrimmage! Final score: Red {red_pts} - {blue_pts} Blue."
                ))
            } else {
                Some(format!(
                    "{label} wins the round! Score: Red {red_pts} - {blue_pts} Blue."
                ))
            }
        } else {
            let best = participants
                .iter()
                .map(|p| (p.user_id, metric(p)))
                .max_by_key(|&(_, m)| m);
            let (best_id, best_score) = best?;
            let tie_count = participants
                .iter()
                .filter(|p| metric(p) == best_score)
                .count();
            if tie_count > 1 || best_score == 0 {
                scrim.winners.push(None);
                return Some("Round tied!".to_string());
            }
            let name = self
                .user_tokens
                .get(&best_id)
                .and_then(|t| self.sessions.get(t.value()).map(|s| s.username.clone()))
                .unwrap_or_else(|| format!("User {best_id}"));
            let pts = scrim.player_points.entry(best_id).or_insert(0);
            *pts += 1;
            let total_pts = *pts;
            scrim
                .winners
                .push(Some(ScrimWinner::Player(best_id, name.clone())));
            if total_pts >= scrim.winning_pts {
                scrim.active = false;
                Some(format!(
                    "{name} wins the round ({total_pts}/{}) and wins the scrimmage!",
                    scrim.winning_pts
                ))
            } else {
                Some(format!(
                    "{name} wins the round! Score: {total_pts}/{}.",
                    scrim.winning_pts
                ))
            }
        }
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
            if !room.is_referee(user_id, is_admin) {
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
            if !room.is_referee(user_id, is_admin) {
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
