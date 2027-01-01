//! In-memory osu!stable multiplayer lobby/rooms (Bancho v19).
//! Rooms live only on `AppState`; nothing is persisted to SQLite and room
//! passwords are never logged or exposed outside the room.

mod history;
mod referee;
mod room;
mod scrim;
#[cfg(test)]
mod tests;
mod timer;
use bancho_protocol::{MatchData, SLOT_HAS_USER_MASK};

/// Maximum simultaneous multiplayer rooms.
pub const MAX_MULTIPLAYER_MATCHES: usize = 200;

/// Parsed legacy ScoreFrame fields kept for match history.
#[derive(Debug, Clone, Copy, Default)]
pub struct ParsedScoreFrame {
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_geki: i64,
    pub count_katu: i64,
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
        count_geki: u16_at(11),
        count_katu: u16_at(13),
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

/// Recorded winner of a single scrimmage round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScrimWinner {
    Team(u8),
    Player(i32, String),
}

/// In-memory best-of-N scrimmage tracker attached to a live multiplayer room.
#[derive(Debug, Clone, Default)]
pub struct ScrimState {
    pub active: bool,
    pub winning_pts: u32,
    pub use_pp_scoring: bool,
    /// Team points indexed by osu!stable team id (`1` = Blue, `2` = Red).
    pub team_points: [u32; 3],
    pub player_points: std::collections::HashMap<i32, u32>,
    pub winners: Vec<Option<ScrimWinner>>,
}

impl ScrimState {
    pub fn reset_scores(&mut self) {
        self.team_points = [0; 3];
        self.player_points.clear();
        self.winners.clear();
    }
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
    pub countdown_generation: u64,
    pub round_participants: Vec<RoundParticipant>,
    pub round_id: u64,
    pub persisted_round: u64,
    /// Unique per room lifetime; distinguishes reused match ids.
    pub generation: u64,
    /// Extra room referees granted `!mp` permissions alongside the host and admins.
    pub referees: std::collections::HashSet<i32>,
    /// Optional scrimmage score state (`!mp scrim`).
    pub scrim: Option<ScrimState>,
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
            countdown_generation: 0,
            round_participants: Vec::new(),
            round_id: 0,
            persisted_round: 0,
            generation: 0,
            referees: std::collections::HashSet::new(),
            scrim: None,
        }
    }

    fn change_host(&mut self, host: i32) {
        if self.data.host_id != host {
            self.countdown_generation += 1;
            self.data.host_id = host;
        }
    }

    pub fn is_referee(&self, user_id: i32, is_admin: bool) -> bool {
        self.data.host_id == user_id || self.referees.contains(&user_id) || is_admin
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
