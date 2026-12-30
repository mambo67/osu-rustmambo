mod community;
mod countries;
mod scores;
mod users;

pub use community::*;
pub use countries::*;
pub use scores::*;
pub use users::*;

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

/// Autopilot mod bitflag (`1 << 13 = 8192`).
pub const MOD_AUTOPILOT: i64 = 1 << 13;

/// Bitmask of osu! mods disqualified from competitive Vanilla PP and Vanilla ranked leaderboards:
/// Relax (1<<7) | Autoplay (1<<11) | Autopilot (1<<13) | Cinema (1<<22) | Target (1<<23) | ScoreV2 (1<<29).
pub const UNRANKED_MODS_MASK: i64 =
    MOD_RELAX | (1 << 11) | MOD_AUTOPILOT | (1 << 22) | (1 << 23) | (1 << 29);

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
/// - All four native modes (`osu!standard`, `osu!taiko`, `osu!catch`, `osu!mania`) require full `.osu` replay simulation (`"simulated_verified"`)
/// - Converted/unsimulated replays (`"structural_only"`) are never ranking-eligible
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

/// Returns true if the user has Supporter or any higher privilege bit.
pub fn is_supporter_or_higher(privileges: i64) -> bool {
    (privileges & (PRIV_SUPPORTER | PRIV_BAT | PRIV_MOD | PRIV_DEVELOPER | PRIV_ADMIN | PRIV_OWNER))
        != 0
}

/// Returns true if the user has Nominator (BAT) or any staff privilege bit.
pub fn is_nominator_or_staff(privileges: i64) -> bool {
    (privileges & (PRIV_BAT | PRIV_MOD | PRIV_DEVELOPER | PRIV_ADMIN | PRIV_OWNER)) != 0
}

/// Returns true if the user holds any staff privilege bit (BAT/Mod/Developer/Admin/Owner).
pub fn is_any_staff(privileges: i64) -> bool {
    (privileges & (PRIV_BAT | PRIV_MOD | PRIV_DEVELOPER | PRIV_ADMIN | PRIV_OWNER)) != 0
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
            // Converts / unsimulated structural_only plays are never ranking-eligible.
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
