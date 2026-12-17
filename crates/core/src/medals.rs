//! Deterministic medal catalog and evaluation (no external dependencies).

use serde::{Deserialize, Serialize};

/// One medal definition in the static catalog.
#[derive(Debug, Clone, Copy)]
pub struct MedalDef {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub category: &'static str,
}

/// The full medal catalog, in display order.
pub const MEDAL_CATALOG: &[MedalDef] = &[
    MedalDef {
        id: "first_pass",
        name: "First Steps",
        description: "Pass a beatmap for the first time",
        category: "General",
    },
    MedalDef {
        id: "full_combo",
        name: "Perfectionist",
        description: "Full combo a passed score with 0 misses",
        category: "Skill",
    },
    MedalDef {
        id: "ss_rank",
        name: "Flawless",
        description: "Earn an SS or SSH grade",
        category: "Skill",
    },
    MedalDef {
        id: "pp_100",
        name: "100pp Club",
        description: "Set a ranking-eligible score worth at least 100pp",
        category: "Performance",
    },
    MedalDef {
        id: "pp_200",
        name: "200pp Club",
        description: "Set a ranking-eligible score worth at least 200pp",
        category: "Performance",
    },
    MedalDef {
        id: "pp_300",
        name: "300pp Club",
        description: "Set a ranking-eligible score worth at least 300pp",
        category: "Performance",
    },
    MedalDef {
        id: "star_4",
        name: "4\u{2605} Clear",
        description: "Pass a beatmap rated at least 4 stars",
        category: "Difficulty",
    },
    MedalDef {
        id: "star_5",
        name: "5\u{2605} Clear",
        description: "Pass a beatmap rated at least 5 stars",
        category: "Difficulty",
    },
    MedalDef {
        id: "star_6",
        name: "6\u{2605} Clear",
        description: "Pass a beatmap rated at least 6 stars",
        category: "Difficulty",
    },
    MedalDef {
        id: "rx_starter",
        name: "Relaxed",
        description: "Pass a Relax score verified by cursor simulation",
        category: "Relax",
    },
    MedalDef {
        id: "mod_master",
        name: "Modded",
        description: "Pass a beatmap with HD, HR, DT, NC or FL",
        category: "Mods",
    },
];

/// Looks up a medal definition by id.
pub fn medal_by_id(id: &str) -> Option<&'static MedalDef> {
    MEDAL_CATALOG.iter().find(|m| m.id == id)
}

/// Facts about one submitted score used for medal evaluation.
#[derive(Debug, Clone)]
pub struct MedalScoreInput {
    pub passed: bool,
    pub count_miss: i64,
    pub grade: String,
    pub pp: f64,
    pub stars: Option<f64>,
    pub mods: i64,
    pub ranking_eligible: bool,
    pub verification_status: String,
}

const MOD_HD: i64 = 1 << 3;
const MOD_HR: i64 = 1 << 4;
const MOD_DT: i64 = 1 << 6;
const MOD_NC: i64 = 1 << 9;
const MOD_FL: i64 = 1 << 10;

/// Returns the medal ids this score earns. Failed, unverified and
/// prohibited-mod scores earn nothing.
pub fn evaluate_medals(input: &MedalScoreInput) -> Vec<&'static str> {
    if !input.passed {
        return Vec::new();
    }
    match input.verification_status.as_str() {
        "simulated_verified" | "cursor_simulated" | "structural_only" => {}
        _ => return Vec::new(),
    }
    // Prohibited (autoplay-class) mods never earn medals.
    const PROHIBITED: i64 = (1 << 11) | (1 << 13) | (1 << 22) | (1 << 23) | (1 << 29);
    if input.mods & PROHIBITED != 0 {
        return Vec::new();
    }
    let mut earned = vec!["first_pass"];
    if input.count_miss == 0 {
        earned.push("full_combo");
    }
    let grade = input.grade.trim().to_ascii_uppercase();
    if grade == "X" || grade == "XH" || grade == "SS" || grade == "SSH" {
        earned.push("ss_rank");
    }
    if input.ranking_eligible {
        if input.pp >= 100.0 {
            earned.push("pp_100");
        }
        if input.pp >= 200.0 {
            earned.push("pp_200");
        }
        if input.pp >= 300.0 {
            earned.push("pp_300");
        }
    }
    if let Some(stars) = input.stars {
        if stars >= 4.0 {
            earned.push("star_4");
        }
        if stars >= 5.0 {
            earned.push("star_5");
        }
        if stars >= 6.0 {
            earned.push("star_6");
        }
    }
    if input.verification_status == "cursor_simulated" {
        earned.push("rx_starter");
    }
    if input.mods & (MOD_HD | MOD_HR | MOD_DT | MOD_NC | MOD_FL) != 0 {
        earned.push("mod_master");
    }
    earned
}

/// An unlocked medal as shown on a public profile.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MedalEntry {
    pub id: String,
    pub name: String,
    pub description: String,
    pub category: String,
    pub unlocked_at: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> MedalScoreInput {
        MedalScoreInput {
            passed: true,
            count_miss: 0,
            grade: "S".to_string(),
            pp: 0.0,
            stars: None,
            mods: 0,
            ranking_eligible: false,
            verification_status: "simulated_verified".to_string(),
        }
    }

    #[test]
    fn catalog_has_at_least_ten_medals() {
        assert!(MEDAL_CATALOG.len() >= 10);
        for id in [
            "first_pass",
            "full_combo",
            "ss_rank",
            "pp_100",
            "pp_200",
            "pp_300",
            "star_4",
            "star_5",
            "star_6",
            "rx_starter",
            "mod_master",
        ] {
            assert!(medal_by_id(id).is_some(), "{id}");
        }
    }

    #[test]
    fn evaluate_rules() {
        assert_eq!(evaluate_medals(&base()), vec!["first_pass", "full_combo"]);
        let mut rich = base();
        rich.grade = "XH".to_string();
        rich.pp = 250.0;
        rich.stars = Some(5.5);
        rich.mods = MOD_HD | MOD_DT;
        rich.ranking_eligible = true;
        rich.count_miss = 1;
        let earned = evaluate_medals(&rich);
        for id in [
            "first_pass",
            "ss_rank",
            "pp_100",
            "pp_200",
            "star_4",
            "star_5",
            "mod_master",
        ] {
            assert!(earned.contains(&id), "{id} in {earned:?}");
        }
        assert!(!earned.contains(&"pp_300"));
        assert!(!earned.contains(&"star_6"));
        assert!(!earned.contains(&"full_combo"));

        let mut rx = base();
        rx.verification_status = "cursor_simulated".to_string();
        assert!(evaluate_medals(&rx).contains(&"rx_starter"));

        let mut fail = base();
        fail.passed = false;
        assert!(evaluate_medals(&fail).is_empty());
        let mut unverified = base();
        unverified.verification_status = "unverified".to_string();
        assert!(evaluate_medals(&unverified).is_empty());
        let mut prohibited = base();
        prohibited.mods = 1 << 11;
        assert!(evaluate_medals(&prohibited).is_empty());
    }
}
