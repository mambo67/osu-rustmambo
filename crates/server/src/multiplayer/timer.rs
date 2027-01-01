use crate::state::AppState;

impl AppState {
    pub fn mp_abort_timer(&self, user_id: i32, is_admin: bool) -> bool {
        let Some(mut room) = self.referee_room(user_id, is_admin) else {
            return false;
        };
        room.timer_generation += 1;
        true
    }

    pub fn mp_cancel_start(&self, user_id: i32, is_admin: bool) -> bool {
        let Some(mut room) = self.referee_room(user_id, is_admin) else {
            return false;
        };
        room.countdown_generation += 1;
        true
    }

    pub fn mp_timer(&self, user_id: i32, is_admin: bool, seconds: u64, start_after: bool) -> bool {
        let (match_id, host, key) = {
            let Some(mut room) = self.referee_room(user_id, is_admin) else {
                return false;
            };
            if start_after && room.data.in_progress {
                return false;
            }
            let generation = if start_after {
                room.countdown_generation += 1;
                room.countdown_generation
            } else {
                room.timer_generation += 1;
                room.timer_generation
            };
            (
                *room.key(),
                room.data.host_id,
                (room.generation, generation),
            )
        };
        let state = self.clone();
        tokio::spawn(async move {
            for remaining in (0..=seconds).rev() {
                let valid = state.matches.get(&match_id).is_some_and(|room| {
                    let generation = if start_after {
                        room.countdown_generation
                    } else {
                        room.timer_generation
                    };
                    (room.generation, generation) == key
                });
                if !valid {
                    return;
                }
                if remaining == 0 {
                    if start_after {
                        state.start_round(match_id, host, Some(key));
                    } else {
                        state.mp_announce(match_id, "Timer finished.");
                    }
                    return;
                }
                if remaining == seconds || remaining <= 5 || remaining == 10 {
                    state.mp_announce(
                        match_id,
                        &format!("Timer: {remaining} second(s) remaining."),
                    );
                }
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        });
        true
    }
}
