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

const _: () = assert!(MEDAL_CATALOG.len() <= 32);

/// Returns the bit index (0..32) for a medal id in `MEDAL_CATALOG`.
pub fn medal_bit(id: &str) -> Option<u32> {
    MEDAL_CATALOG
        .iter()
        .position(|m| m.id == id)
        .map(|i| i as u32)
}

const MOD_HD: i64 = 1 << 3;
const MOD_HR: i64 = 1 << 4;
const MOD_DT: i64 = 1 << 6;
const MOD_NC: i64 = 1 << 9;
const MOD_FL: i64 = 1 << 10;

/// Bit positions matching `MEDAL_CATALOG` order (verified by unit test).
const BIT_FIRST_PASS: u32 = 1 << 0;
const BIT_FULL_COMBO: u32 = 1 << 1;
const BIT_SS_RANK: u32 = 1 << 2;
const BIT_PP_100: u32 = 1 << 3;
const BIT_PP_200: u32 = 1 << 4;
const BIT_PP_300: u32 = 1 << 5;
const BIT_STAR_4: u32 = 1 << 6;
const BIT_STAR_5: u32 = 1 << 7;
const BIT_STAR_6: u32 = 1 << 8;
const BIT_RX_STARTER: u32 = 1 << 9;
const BIT_MOD_MASTER: u32 = 1 << 10;

/// Zero-allocation medal evaluator returning a bitmask over `MEDAL_CATALOG`.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_medals_mask_raw(
    passed: bool,
    count_miss: i64,
    is_ss_grade: bool,
    pp: f64,
    stars: Option<f64>,
    mods: i64,
    ranking_eligible: bool,
    verification_status: &str,
) -> u32 {
    if !passed {
        return 0;
    }
    match verification_status {
        "simulated_verified" | "cursor_simulated" | "structural_only" => {}
        _ => return 0,
    }
    // Prohibited (autoplay-class) mods never earn medals.
    const PROHIBITED: i64 = (1 << 11) | (1 << 13) | (1 << 22) | (1 << 23) | (1 << 29);
    if mods & PROHIBITED != 0 {
        return 0;
    }
    let mut mask = BIT_FIRST_PASS;
    if count_miss == 0 {
        mask |= BIT_FULL_COMBO;
    }
    if is_ss_grade {
        mask |= BIT_SS_RANK;
    }
    if ranking_eligible {
        if pp >= 100.0 {
            mask |= BIT_PP_100;
        }
        if pp >= 200.0 {
            mask |= BIT_PP_200;
        }
        if pp >= 300.0 {
            mask |= BIT_PP_300;
        }
    }
    if let Some(stars) = stars {
        if stars >= 4.0 {
            mask |= BIT_STAR_4;
        }
        if stars >= 5.0 {
            mask |= BIT_STAR_5;
        }
        if stars >= 6.0 {
            mask |= BIT_STAR_6;
        }
    }
    if verification_status == "cursor_simulated" {
        mask |= BIT_RX_STARTER;
    }
    if mods & (MOD_HD | MOD_HR | MOD_DT | MOD_NC | MOD_FL) != 0 {
        mask |= BIT_MOD_MASTER;
    }
    mask
}

/// Returns whether a grade string represents an SS / SSH rank.
pub fn is_ss_grade(grade: &str) -> bool {
    let g = grade.trim();
    g.eq_ignore_ascii_case("X")
        || g.eq_ignore_ascii_case("XH")
        || g.eq_ignore_ascii_case("SS")
        || g.eq_ignore_ascii_case("SSH")
}

/// Returns the medal ids this score earns. Failed, unverified and
/// prohibited-mod scores earn nothing.
pub fn evaluate_medals(input: &MedalScoreInput) -> Vec<&'static str> {
    let mask = evaluate_medals_mask_raw(
        input.passed,
        input.count_miss,
        is_ss_grade(&input.grade),
        input.pp,
        input.stars,
        input.mods,
        input.ranking_eligible,
        &input.verification_status,
    );
    if mask == 0 {
        return Vec::new();
    }
    MEDAL_CATALOG
        .iter()
        .enumerate()
        .filter_map(|(i, def)| (mask & (1u32 << i) != 0).then_some(def.id))
        .collect()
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

    #[test]
    fn medal_bits_match_catalog_and_mask_matches_vec() {
        let expected = [
            ("first_pass", BIT_FIRST_PASS),
            ("full_combo", BIT_FULL_COMBO),
            ("ss_rank", BIT_SS_RANK),
            ("pp_100", BIT_PP_100),
            ("pp_200", BIT_PP_200),
            ("pp_300", BIT_PP_300),
            ("star_4", BIT_STAR_4),
            ("star_5", BIT_STAR_5),
            ("star_6", BIT_STAR_6),
            ("rx_starter", BIT_RX_STARTER),
            ("mod_master", BIT_MOD_MASTER),
        ];
        assert_eq!(expected.len(), MEDAL_CATALOG.len());
        for (id, bit) in expected {
            assert_eq!(1u32 << medal_bit(id).unwrap(), bit, "{id}");
        }
        for passed in [false, true] {
            for count_miss in [0, 1] {
                for grade in ["X", "xh", " ss ", "A"] {
                    for pp in [0.0, 100.0, 250.0, 300.0] {
                        for stars in [None, Some(3.9), Some(4.0), Some(5.0), Some(6.0)] {
                            for mods in [0, MOD_HD, MOD_FL, 1 << 11] {
                                for ranking_eligible in [false, true] {
                                    for ver in [
                                        "simulated_verified",
                                        "cursor_simulated",
                                        "structural_only",
                                        "unverified",
                                    ] {
                                        let input = MedalScoreInput {
                                            passed,
                                            count_miss,
                                            grade: grade.to_string(),
                                            pp,
                                            stars,
                                            mods,
                                            ranking_eligible,
                                            verification_status: ver.to_string(),
                                        };
                                        let mask = evaluate_medals_mask_raw(
                                            passed,
                                            count_miss,
                                            is_ss_grade(grade),
                                            pp,
                                            stars,
                                            mods,
                                            ranking_eligible,
                                            ver,
                                        );
                                        let from_mask: Vec<&str> = MEDAL_CATALOG
                                            .iter()
                                            .enumerate()
                                            .filter_map(|(i, d)| {
                                                (mask & (1u32 << i) != 0).then_some(d.id)
                                            })
                                            .collect();
                                        assert_eq!(evaluate_medals(&input), from_mask);
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
