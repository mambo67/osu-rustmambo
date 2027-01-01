use super::{MultiplayerMatch, RoundParticipant, ScrimState, ScrimWinner};
use crate::state::AppState;

impl AppState {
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
        let participants = &room.round_participants;
        let scrim = room.scrim.as_mut().filter(|s| s.active)?;

        let metric = |p: &RoundParticipant| -> i64 {
            if p.failed {
                return 0;
            }
            let Some(f) = p.frame else {
                return 0;
            };
            match win_cond {
                1 => osu_aio_core::accuracy::hit_ratio(
                    room.data.mode.into(),
                    f.count_300,
                    f.count_100,
                    f.count_50,
                    f.count_miss,
                    f.count_katu,
                    f.count_geki,
                )
                .map_or(0, |(earned, possible)| earned * 10_000 / possible),
                2 => f.max_combo,
                _ => f.score,
            }
        };

        if is_team {
            let mut blue: i64 = 0;
            let mut red: i64 = 0;
            for p in participants {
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
}
