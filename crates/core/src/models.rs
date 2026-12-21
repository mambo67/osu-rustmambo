use serde::{Deserialize, Serialize};
use sqlx::FromRow;

/// Bancho + Web role privilege bitflags stored in `users.privileges`.
/// Bits 0..=4 match osu!stable Bancho `LoginPermissions` / `UserPresence`.
pub const PRIV_PLAYER: i64 = 1;
pub const PRIV_BAT: i64 = 1 << 1;
pub const PRIV_SUPPORTER: i64 = 1 << 2;
pub const PRIV_MOD: i64 = 1 << 3;
pub const PRIV_DEVELOPER: i64 = 1 << 4;
pub const PRIV_ADMIN: i64 = 1 << 5;
pub const PRIV_OWNER: i64 = 1 << 6;
pub const PRIV_FULL_OWNER: i64 =
    PRIV_PLAYER | PRIV_BAT | PRIV_SUPPORTER | PRIV_MOD | PRIV_DEVELOPER | PRIV_ADMIN | PRIV_OWNER;

/// Returns the highest role label corresponding to a user's `privileges` bitmask.
pub fn role_from_privileges(privileges: i64) -> &'static str {
    if (privileges & PRIV_OWNER) != 0 {
        "owner"
    } else if (privileges & (PRIV_ADMIN | PRIV_DEVELOPER)) != 0 {
        "admin"
    } else if (privileges & PRIV_MOD) != 0 {
        "mod"
    } else if (privileges & PRIV_BAT) != 0 {
        "bat"
    } else if (privileges & PRIV_SUPPORTER) != 0 {
        "supporter"
    } else {
        "player"
    }
}

/// Relax mod bitflag (`1 << 7 = 128`).
pub const MOD_RELAX: i64 = 1 << 7;

/// Bitmask of osu! mods disqualified from competitive Vanilla PP and Vanilla ranked leaderboards:
/// Relax (1<<7) | Autoplay (1<<11) | Autopilot (1<<13) | Cinema (1<<22) | Target (1<<23) | ScoreV2 (1<<29).
pub const UNRANKED_MODS_MASK: i64 =
    MOD_RELAX | (1 << 11) | (1 << 13) | (1 << 22) | (1 << 23) | (1 << 29);

/// Bitmask of osu! mods disqualified even from the separate Relax (RX) leaderboard:
/// Autoplay | Autopilot | Cinema | Target | ScoreV2.
pub const UNRANKED_RX_MODS_MASK: i64 = UNRANKED_MODS_MASK & !MOD_RELAX;

/// Returns true if the submitted mod bitmask includes Relax (`1 << 7`).
pub fn is_relax_mod(mods: i64) -> bool {
    (mods & MOD_RELAX) != 0
}

/// Explicit server-wide ranking eligibility policy for a score row (Vanilla ruleset).
///
/// - Personal best status must be ranked (`status == 2`)
/// - Unranked mods (`UNRANKED_MODS_MASK`) are never ranking-eligible
/// - `osu!standard` (`mode == 0`) requires full `.osu` replay simulation (`"simulated_verified"`)
/// - Subsidiary modes are unranked: `"structural_only"` is never ranking-eligible
/// - Legacy `"unverified"` and Relax `"cursor_simulated"` scores are NEVER ranking-eligible
pub fn is_score_ranking_eligible(
    _mode: i64,
    status: i64,
    mods: i64,
    verification_status: &str,
) -> bool {
    if status != 2 || (mods & UNRANKED_MODS_MASK) != 0 {
        return false;
    }
    match verification_status {
        "simulated_verified" => true,
        "structural_only" => false,
        _ => false,
    }
}

/// Explicit ranking eligibility policy for the separate `osu!standard (RX)` ruleset.
///
/// - Mode must be `osu!standard` (`mode == 0`) with `MOD_RELAX` active
/// - Personal best status must be ranked (`status == 2`)
/// - No other unranked/prohibited mods (`UNRANKED_RX_MODS_MASK`)
/// - Must pass `.osu` cursor & slider reachability simulation (`"cursor_simulated"`)
pub fn is_score_rx_ranking_eligible(
    mode: i64,
    status: i64,
    mods: i64,
    verification_status: &str,
) -> bool {
    mode == 0
        && status == 2
        && (mods & MOD_RELAX) != 0
        && (mods & UNRANKED_RX_MODS_MASK) == 0
        && verification_status == "cursor_simulated"
}

/// Maps a role name to its corresponding `privileges` bitmask.
pub fn privileges_for_role(role: &str) -> Option<i64> {
    match role.trim().to_ascii_lowercase().as_str() {
        "owner" => Some(PRIV_FULL_OWNER),
        "admin" => {
            Some(PRIV_PLAYER | PRIV_BAT | PRIV_SUPPORTER | PRIV_MOD | PRIV_DEVELOPER | PRIV_ADMIN)
        }
        "mod" | "moderator" => Some(PRIV_PLAYER | PRIV_BAT | PRIV_SUPPORTER | PRIV_MOD),
        "bat" => Some(PRIV_PLAYER | PRIV_BAT | PRIV_SUPPORTER),
        "supporter" => Some(PRIV_PLAYER | PRIV_SUPPORTER),
        "player" | "normal" => Some(PRIV_PLAYER),
        _ => None,
    }
}

/// Returns true if the user has Admin or Owner privileges.
pub fn is_admin_or_owner(privileges: i64) -> bool {
    (privileges & (PRIV_ADMIN | PRIV_OWNER)) != 0
}

/// Returns true if the user has Owner privileges.
pub fn is_owner(privileges: i64) -> bool {
    (privileges & PRIV_OWNER) != 0
}

/// Persistent user account record.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct UserRecord {
    pub id: i64,
    pub username: String,
    pub safe_name: String,
    pub email: String,
    #[serde(skip_serializing)]
    pub password_hash: String,
    pub privileges: i64,
    pub country: String,
    #[sqlx(default)]
    pub bio: String,
    #[sqlx(default)]
    pub restricted: i64,
    pub created_at: String,
}

/// One friend row for the web friends list (never carries `email`).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct FriendEntry {
    pub id: i64,
    pub username: String,
    pub country: String,
    pub privileges: i64,
    pub mutual: bool,
}

/// One daily rank/PP snapshot point for the profile history graph.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct RankHistoryPoint {
    pub day: String,
    pub global_rank: Option<i64>,
    pub pp: f64,
    pub accuracy: f64,
}

/// Full public detail for one score (`GET /api/scores/{id}`; never `email`).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ScoreDetail {
    pub id: i64,
    pub user_id: i64,
    pub username: String,
    pub country: String,
    pub beatmap_md5: String,
    pub beatmap_set_id: Option<i64>,
    pub beatmap_title: String,
    pub beatmap_artist: Option<String>,
    pub beatmap_version: String,
    pub beatmap_stars: Option<f64>,
    pub beatmap_max_combo: Option<i64>,
    pub beatmap_status: Option<i64>,
    pub mode: i64,
    pub score: i64,
    pub max_combo: i64,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_miss: i64,
    pub mods: i64,
    pub grade: String,
    pub accuracy: f64,
    pub pp: f64,
    pub status: i64,
    pub verification_status: String,
    pub created_at: String,
}

/// Mode-specific player statistics stored in SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct UserStatsRecord {
    pub user_id: i64,
    pub mode: i64,
    pub total_score: i64,
    pub ranked_score: i64,
    pub playcount: i64,
    pub accuracy: f64,
    pub pp: f64,
}

/// Public leaderboard row combining user identity and stats.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct LeaderboardEntry {
    pub rank: Option<i64>,
    pub ranking_eligible: bool,
    pub user_id: i64,
    pub username: String,
    pub country: String,
    pub privileges: i64,
    pub mode: i64,
    pub pp: f64,
    pub accuracy: f64,
    pub playcount: i64,
    pub ranked_score: i64,
    pub total_score: i64,
    #[sqlx(default)]
    pub clan_tag: Option<String>,
}

/// Cached beatmap metadata stored in SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct BeatmapRecord {
    pub id: i64,
    pub set_id: i64,
    pub md5: String,
    pub title: String,
    pub artist: String,
    pub version: String,
    pub creator: String,
    pub mode: i64,
    pub status: i64,
    pub stars: f64,
    pub bpm: f64,
    pub max_combo: i64,
}

/// Public beatmap browser/search row. Contains cached map metadata only,
/// plus the number of scores stored on this server for the map.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct BeatmapSearchRow {
    pub id: i64,
    pub set_id: i64,
    pub md5: String,
    pub title: String,
    pub artist: String,
    pub version: String,
    pub creator: String,
    pub mode: i64,
    pub status: i64,
    pub stars: f64,
    pub bpm: f64,
    pub max_combo: i64,
    pub score_count: i64,
}

/// Public difficulty entry for the beatmap difficulty switcher: every cached
/// difficulty of one beatmapset, public metadata only.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct BeatmapDifficulty {
    pub id: i64,
    pub set_id: i64,
    pub md5: String,
    pub version: String,
    pub mode: i64,
    pub status: i64,
    pub stars: f64,
    pub bpm: f64,
    pub max_combo: i64,
}

/// Counts of a player's best ranking-eligible grades (osu! profile style):
/// `XH -> ssh`, `X -> ss`, `SH -> sh`, `S -> s`, `A -> a`.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
pub struct GradeCounts {
    pub ssh: i64,
    pub ss: i64,
    pub sh: i64,
    pub s: i64,
    pub a: i64,
}

/// Beatmap leaderboard row joined with player username.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct BeatmapScoreEntry {
    pub map_rank: i64,
    pub country: String,
    pub accuracy: f64,
    pub grade: String,
    pub id: i64,
    pub user_id: i64,
    pub username: String,
    pub score: i64,
    pub max_combo: i64,
    pub count_50: i64,
    pub count_100: i64,
    pub count_300: i64,
    pub count_miss: i64,
    pub count_katu: i64,
    pub count_geki: i64,
    pub perfect: i64,
    pub mods: i64,
    pub pp: f64,
    pub verification_status: String,
    pub created_at: String,
}

/// Score entry displayed on a user's Web UI profile.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct UserScoreEntry {
    pub id: i64,
    pub beatmap_md5: String,
    pub beatmap_set_id: Option<i64>,
    pub beatmap_title: String,
    pub beatmap_version: String,
    pub mode: i64,
    pub score: i64,
    pub max_combo: i64,
    pub mods: i64,
    pub grade: String,
    pub accuracy: f64,
    pub pp: f64,
    pub status: i64,
    pub verification_status: String,
    pub ranking_eligible: bool,
    pub created_at: String,
}

/// Public recent ranking-eligible score activity shown on the community homepage.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct RecentScoreActivity {
    pub id: i64,
    pub user_id: i64,
    pub username: String,
    pub country: String,
    pub beatmap_md5: String,
    pub beatmap_set_id: Option<i64>,
    pub beatmap_title: String,
    pub beatmap_version: String,
    pub mode: i64,
    pub score: i64,
    pub max_combo: i64,
    pub mods: i64,
    pub grade: String,
    pub accuracy: f64,
    pub pp: f64,
    pub verification_status: String,
    pub ranking_eligible: bool,
    pub created_at: String,
    #[sqlx(default)]
    pub clan_tag: Option<String>,
}

/// Public clan summary shown in clan leaderboards and on profiles.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ClanSummary {
    pub id: i64,
    pub name: String,
    pub tag: String,
    pub description: String,
    pub owner_id: i64,
    pub owner_username: String,
    pub member_count: i64,
    pub total_pp: f64,
    pub created_at: String,
}

/// Public clan member row (never includes email).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ClanMemberEntry {
    pub user_id: i64,
    pub username: String,
    pub country: String,
    pub privileges: i64,
    pub clan_role: String,
    pub pp: f64,
    pub joined_at: String,
}

/// Public score metadata used to package raw LZMA replay frames as a `.osr` file download.
#[derive(Debug, Clone, FromRow)]
pub struct ReplayScoreMetadata {
    pub id: i64,
    pub mode: i64,
    pub beatmap_md5: String,
    pub username: String,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_geki: i64,
    pub count_katu: i64,
    pub count_miss: i64,
    pub score: i64,
    pub max_combo: i64,
    pub perfect: i64,
    pub mods: i64,
}

/// Parameters for persisting a newly submitted play.
#[derive(Debug, Clone)]
pub struct NewScoreInput {
    pub user_id: i64,
    pub beatmap_md5: String,
    pub mode: i64,
    pub score: i64,
    pub max_combo: i64,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_miss: i64,
    pub count_katu: i64,
    pub count_geki: i64,
    pub perfect: bool,
    pub mods: i64,
    pub grade: String,
    pub accuracy: f64,
    pub pp: f64,
    pub passed: bool,
    pub beatmap_ranked: bool,
    pub verification_status: String,
    pub replay_hash: Option<String>,
}

/// Updated player summary returned after saving a submitted score.
#[derive(Debug, Clone)]
pub struct ScoreSubmissionOutcome {
    pub score_id: i64,
    pub is_new_best: bool,
    pub old_rank: i32,
    pub new_rank: i32,
    pub old_pp: f64,
    pub new_pp: f64,
    pub old_ranked_score: i64,
    pub new_ranked_score: i64,
    pub old_accuracy: f64,
    pub new_accuracy: f64,
    pub stats: UserStatsRecord,
}

/// Public chat channel stored in SQLite.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ChannelRecord {
    pub name: String,
    pub topic: String,
    pub auto_join: i64,
}

/// Server-wide summary counts displayed on the dashboard.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerOverviewStats {
    pub registered_users: i64,
    pub total_scores: i64,
    pub total_beatmaps: i64,
}

/// Maps an ISO 3166-1 alpha-2 country code to osu! Bancho's numeric country index.
pub fn country_code_to_id(code: &str) -> u8 {
    match code.trim().to_ascii_lowercase().as_str() {
        "oc" => 1,
        "eu" => 2,
        "ad" => 3,
        "ae" => 4,
        "af" => 5,
        "ag" => 6,
        "ai" => 7,
        "al" => 8,
        "am" => 9,
        "an" => 10,
        "ao" => 11,
        "aq" => 12,
        "ar" => 13,
        "as" => 14,
        "at" => 15,
        "au" => 16,
        "aw" => 17,
        "az" => 18,
        "ba" => 19,
        "bb" => 20,
        "bd" => 21,
        "be" => 22,
        "bf" => 23,
        "bg" => 24,
        "bh" => 25,
        "bi" => 26,
        "bj" => 27,
        "bm" => 28,
        "bn" => 29,
        "bo" => 30,
        "br" => 31,
        "bs" => 32,
        "bt" => 33,
        "bv" => 34,
        "bw" => 35,
        "by" => 36,
        "bz" => 37,
        "ca" => 38,
        "cc" => 39,
        "cd" => 40,
        "cf" => 41,
        "cg" => 42,
        "ch" => 43,
        "ci" => 44,
        "ck" => 45,
        "cl" => 46,
        "cm" => 47,
        "cn" => 48,
        "co" => 49,
        "cr" => 50,
        "cu" => 51,
        "cv" => 52,
        "cx" => 53,
        "cy" => 54,
        "cz" => 55,
        "de" => 56,
        "dj" => 57,
        "dk" => 58,
        "dm" => 59,
        "do" => 60,
        "dz" => 61,
        "ec" => 62,
        "ee" => 63,
        "eg" => 64,
        "eh" => 65,
        "er" => 66,
        "es" => 67,
        "et" => 68,
        "fi" => 69,
        "fj" => 70,
        "fk" => 71,
        "fm" => 72,
        "fo" => 73,
        "fr" => 74,
        "fx" => 75,
        "ga" => 76,
        "gb" => 77,
        "gd" => 78,
        "ge" => 79,
        "gf" => 80,
        "gh" => 81,
        "gi" => 82,
        "gl" => 83,
        "gm" => 84,
        "gn" => 85,
        "gp" => 86,
        "gq" => 87,
        "gr" => 88,
        "gs" => 89,
        "gt" => 90,
        "gu" => 91,
        "gw" => 92,
        "gy" => 93,
        "hk" => 94,
        "hm" => 95,
        "hn" => 96,
        "hr" => 97,
        "ht" => 98,
        "hu" => 99,
        "id" => 100,
        "ie" => 101,
        "il" => 102,
        "in" => 103,
        "io" => 104,
        "iq" => 105,
        "ir" => 106,
        "is" => 107,
        "it" => 108,
        "jm" => 109,
        "jo" => 110,
        "jp" => 111,
        "ke" => 112,
        "kg" => 113,
        "kh" => 114,
        "ki" => 115,
        "km" => 116,
        "kn" => 117,
        "kp" => 118,
        "kr" => 119,
        "kw" => 120,
        "ky" => 121,
        "kz" => 122,
        "la" => 123,
        "lb" => 124,
        "lc" => 125,
        "li" => 126,
        "lk" => 127,
        "lr" => 128,
        "ls" => 129,
        "lt" => 130,
        "lu" => 131,
        "lv" => 132,
        "ly" => 133,
        "ma" => 134,
        "mc" => 135,
        "md" => 136,
        "mg" => 137,
        "mh" => 138,
        "mk" => 139,
        "ml" => 140,
        "mm" => 141,
        "mn" => 142,
        "mo" => 143,
        "mp" => 144,
        "mq" => 145,
        "mr" => 146,
        "ms" => 147,
        "mt" => 148,
        "mu" => 149,
        "mv" => 150,
        "mw" => 151,
        "mx" => 152,
        "my" => 153,
        "mz" => 154,
        "na" => 155,
        "nc" => 156,
        "ne" => 157,
        "nf" => 158,
        "ng" => 159,
        "ni" => 160,
        "nl" => 161,
        "no" => 162,
        "np" => 163,
        "nr" => 164,
        "nu" => 165,
        "nz" => 166,
        "om" => 167,
        "pa" => 168,
        "pe" => 169,
        "pf" => 170,
        "pg" => 171,
        "ph" => 172,
        "pk" => 173,
        "pl" => 174,
        "pm" => 175,
        "pn" => 176,
        "pr" => 177,
        "ps" => 178,
        "pt" => 179,
        "pw" => 180,
        "py" => 181,
        "qa" => 182,
        "re" => 183,
        "ro" => 184,
        "ru" => 185,
        "rw" => 186,
        "sa" => 187,
        "sb" => 188,
        "sc" => 189,
        "sd" => 190,
        "se" => 191,
        "sg" => 192,
        "sh" => 193,
        "si" => 194,
        "sj" => 195,
        "sk" => 196,
        "sl" => 197,
        "sm" => 198,
        "sn" => 199,
        "so" => 200,
        "sr" => 201,
        "st" => 202,
        "sv" => 203,
        "sy" => 204,
        "sz" => 205,
        "tc" => 206,
        "td" => 207,
        "tf" => 208,
        "tg" => 209,
        "th" => 210,
        "tj" => 211,
        "tk" => 212,
        "tm" => 213,
        "tn" => 214,
        "to" => 215,
        "tl" => 216,
        "tr" => 217,
        "tt" => 218,
        "tv" => 219,
        "tw" => 220,
        "tz" => 221,
        "ua" => 222,
        "ug" => 223,
        "um" => 224,
        "us" => 225,
        "uy" => 226,
        "uz" => 227,
        "va" => 228,
        "vc" => 229,
        "ve" => 230,
        "vg" => 231,
        "vi" => 232,
        "vn" => 233,
        "vu" => 234,
        "wf" => 235,
        "ws" => 236,
        "ye" => 237,
        "yt" => 238,
        "rs" => 239,
        "za" => 240,
        "zm" => 241,
        "me" => 242,
        "zw" => 243,
        "xx" => 244,
        "a2" => 245,
        "o1" => 246,
        "ax" => 247,
        "gg" => 248,
        "im" => 249,
        "je" => 250,
        "bl" => 251,
        "mf" => 252,
        _ => 0,
    }
}

/// Returns approximate `(latitude, longitude)` coordinates for common countries when GeoIP headers are absent.
pub fn default_coords_for_country(code: &str) -> (f32, f32) {
    match code.trim().to_ascii_uppercase().as_str() {
        "TH" => (13.7563, 100.5018),
        "JP" => (35.6762, 139.6503),
        "SG" => (1.3521, 103.8198),
        "KR" => (37.5665, 126.978),
        "TW" => (25.0330, 121.5654),
        "US" => (37.0902, -95.7129),
        "GB" => (51.5074, -0.1278),
        "DE" => (52.5200, 13.4050),
        _ => (0.0, 0.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bancho_country_codes_match() {
        assert_eq!(country_code_to_id("TH"), 210);
        assert_eq!(country_code_to_id("TL"), 216);
        assert_eq!(country_code_to_id("JP"), 111);
        assert_eq!(country_code_to_id("US"), 225);
        assert_eq!(country_code_to_id("XX"), 244);
    }

    #[test]
    fn structural_only_never_counts_for_std_or_rx_but_counts_for_clean_subsidiary_beta() {
        // `structural_only` must never be ranking-eligible in osu!standard
        // (mode 0) under Vanilla, nor under the RX ruleset.
        assert!(!is_score_ranking_eligible(0, 2, 0, "structural_only"));
        assert!(!is_score_rx_ranking_eligible(0, 2, 0, "structural_only"));
        assert!(!is_score_rx_ranking_eligible(
            0,
            2,
            MOD_RELAX,
            "structural_only"
        ));
        // RX still requires its own cursor simulation with Relax enabled.
        assert!(is_score_rx_ranking_eligible(
            0,
            2,
            MOD_RELAX,
            "cursor_simulated"
        ));
        assert!(!is_score_ranking_eligible(
            0,
            2,
            MOD_RELAX,
            "cursor_simulated"
        ));

        for mode in 1..=3_i64 {
            // Current Beta policy: a clean structural_only play in a
            // subsidiary mode (Taiko/Catch/Mania) remains eligible.
            assert!(
                !is_score_ranking_eligible(mode, 2, 0, "structural_only"),
                "mode={mode} structural_only must be unranked"
            );
            // No replay at all (`unverified`) or a non-structural tier that is
            // not a full simulation for Vanilla must never count.
            assert!(!is_score_ranking_eligible(mode, 2, 0, "unverified"));
            assert!(!is_score_ranking_eligible(mode, 2, 0, "cursor_simulated"));
            // Relax and every other unranked mod disqualify subsidiary modes.
            assert!(!is_score_ranking_eligible(
                mode,
                2,
                MOD_RELAX,
                "structural_only"
            ));
            for bit in [1_i64 << 11, 1 << 13, 1 << 22, 1 << 23, 1 << 29] {
                assert_ne!(UNRANKED_MODS_MASK & bit, 0, "bit {bit} must be unranked");
                assert!(
                    !is_score_ranking_eligible(mode, 2, bit, "structural_only"),
                    "mode={mode} mods={bit} structural_only must be ineligible"
                );
            }
            // Non-ranked map status never counts, regardless of tier.
            assert!(!is_score_ranking_eligible(mode, 1, 0, "structural_only"));
            // RX is osu!standard-only; subsidiary scores can never enter it.
            assert!(!is_score_rx_ranking_eligible(
                mode,
                2,
                MOD_RELAX,
                "cursor_simulated"
            ));
            assert!(!is_score_rx_ranking_eligible(
                mode,
                2,
                MOD_RELAX,
                "structural_only"
            ));
        }
    }
}

/// One admin audit log row (actor username joined for display).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct AdminAuditEntry {
    pub id: i64,
    pub actor_id: i64,
    pub actor_username: String,
    pub action: String,
    pub target_type: String,
    pub target_id: String,
    pub details: String,
    pub created_at: String,
}

/// Match history list row.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct MatchHistoryEntry {
    pub id: i64,
    pub room_id: i64,
    pub name: String,
    pub mode: i64,
    pub team_type: i64,
    pub win_condition: i64,
    pub game_count: i64,
    pub started_at: String,
    pub ended_at: Option<String>,
}

/// One played game inside a match.
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct MatchGameEntry {
    pub id: i64,
    pub match_id: i64,
    pub beatmap_id: i64,
    pub beatmap_md5: String,
    pub beatmap_name: String,
    pub mode: i64,
    pub mods: i64,
    pub freemods: i64,
    pub played_at: String,
}

/// One player's score in a match game (never carries email).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct MatchScoreEntry {
    pub id: i64,
    pub game_id: i64,
    pub user_id: i64,
    pub username: String,
    pub country: String,
    pub slot: i64,
    pub team: i64,
    pub mods: i64,
    pub score: i64,
    pub max_combo: i64,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_miss: i64,
    pub passed: i64,
}

/// Score row input for persisting a finished multiplayer game.
#[derive(Debug, Clone)]
pub struct NewMatchScore {
    pub user_id: i64,
    pub slot: i64,
    pub team: i64,
    pub mods: i64,
    pub score: i64,
    pub max_combo: i64,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_miss: i64,
    pub passed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct RankRequestEntry {
    pub id: i64,
    pub beatmap_md5: String,
    pub beatmap_id: i64,
    pub beatmap_set_id: i64,
    pub artist: String,
    pub title: String,
    pub version: String,
    pub stars: f64,
    pub mode: i64,
    pub current_status: i64,
    pub target_status: i64,
    pub note: String,
    pub requested_by: i64,
    pub requester_username: String,
    pub status: String,
    pub created_at: String,
    pub reviewed_by: Option<i64>,
    pub reviewed_at: Option<String>,
}
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct ScoreFlagEntry {
    pub id: i64,
    pub score_id: i64,
    pub user_id: i64,
    pub username: String,
    pub country: String,
    pub user_restricted: bool,
    pub user_role: String,
    pub beatmap_md5: String,
    pub artist: String,
    pub title: String,
    pub version: String,
    pub mode: i64,
    pub mods: i64,
    pub pp: f64,
    pub accuracy: f64,
    pub max_combo: i64,
    pub grade: String,
    pub has_replay: bool,
    pub flag_type: String,
    pub severity: String,
    pub details: String,
    pub status: String,
    pub created_at: String,
    pub reviewed_by: Option<i64>,
    pub reviewed_at: Option<String>,
}

/// Multiplayer match score entry belonging to a specific user (for account export).
#[derive(Debug, Clone, Serialize, Deserialize, FromRow)]
pub struct UserMatchScoreRecord {
    pub id: i64,
    pub game_id: i64,
    pub match_id: i64,
    pub match_name: String,
    pub beatmap_md5: String,
    pub beatmap_name: String,
    pub slot: i64,
    pub team: i64,
    pub mods: i64,
    pub score: i64,
    pub max_combo: i64,
    pub count_300: i64,
    pub count_100: i64,
    pub count_50: i64,
    pub count_miss: i64,
    pub passed: i64,
    pub started_at: String,
}
