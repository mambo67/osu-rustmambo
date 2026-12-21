use std::path::Path;

use rosu_pp::{Beatmap, Difficulty, Performance};

use crate::CoreError;

/// Calculated star rating, PP, and beatmap invariants for a score.
#[derive(Debug, Clone, Copy)]
pub struct PpSummary {
    pub stars: f64,
    pub pp: f64,
    pub max_combo: u32,
    pub hit_object_count: usize,
}

/// Multi-accuracy PP preview returned by `/np` and `!np` commands.
#[derive(Debug, Clone, Copy)]
pub struct PpBreakdown {
    pub stars: f64,
    pub pp_100: f64,
    pub pp_99: f64,
    pub pp_98: f64,
    pub pp_95: f64,
}

/// Explicit hit counts passed to `rosu-pp` for classic osu!stable PP calculation.
#[derive(Debug, Clone, Copy, Default)]
pub struct PpHitResults {
    pub n300: u32,
    pub n100: u32,
    pub n50: u32,
    pub n_geki: u32,
    pub n_katu: u32,
    pub misses: u32,
}

/// Calculates star rating and classic osu!stable PP from a local `.osu` beatmap file
/// using exact hit counts (`rosu-pp` with `.lazer(false)`).
pub fn calculate_pp_from_file_with_hits(
    beatmap_path: impl AsRef<Path>,
    mods: u32,
    combo: u32,
    hits: PpHitResults,
) -> Result<PpSummary, CoreError> {
    let map = Beatmap::from_path(beatmap_path).map_err(|e| CoreError::Pp(e.to_string()))?;
    map.check_suspicion()
        .map_err(|s| CoreError::Pp(format!("suspicious beatmap: {s:?}")))?;

    let hit_object_count = map.hit_objects.len();
    let diff_attrs = Difficulty::new().lazer(false).mods(mods).calculate(&map);
    let stars = diff_attrs.stars();
    let max_combo = diff_attrs.max_combo();

    let perf_attrs = Performance::new(diff_attrs)
        .lazer(false)
        .mods(mods)
        .combo(combo)
        .n300(hits.n300)
        .n100(hits.n100)
        .n50(hits.n50)
        .n_geki(hits.n_geki)
        .n_katu(hits.n_katu)
        .misses(hits.misses)
        .calculate();

    Ok(PpSummary {
        stars,
        pp: perf_attrs.pp(),
        max_combo,
        hit_object_count,
    })
}

/// Calculates star rating and classic osu!stable PP from a local `.osu` beatmap file using `rosu-pp`.
pub fn calculate_pp_from_file(
    beatmap_path: impl AsRef<Path>,
    mods: u32,
    combo: u32,
    accuracy: f64,
    misses: u32,
) -> Result<PpSummary, CoreError> {
    let map = Beatmap::from_path(beatmap_path).map_err(|e| CoreError::Pp(e.to_string()))?;
    map.check_suspicion()
        .map_err(|s| CoreError::Pp(format!("suspicious beatmap: {s:?}")))?;

    let hit_object_count = map.hit_objects.len();
    let diff_attrs = Difficulty::new().lazer(false).mods(mods).calculate(&map);
    let stars = diff_attrs.stars();
    let max_combo = diff_attrs.max_combo();

    let perf_attrs = Performance::new(diff_attrs)
        .lazer(false)
        .mods(mods)
        .combo(combo)
        .accuracy(accuracy)
        .misses(misses)
        .calculate();

    Ok(PpSummary {
        stars,
        pp: perf_attrs.pp(),
        max_combo,
        hit_object_count,
    })
}

/// Calculates Star Rating and FC PP values for 100%, 99%, 98%, and 95% accuracy (classic osu!stable).
pub fn calculate_pp_breakdown(
    beatmap_path: impl AsRef<Path>,
    mods: u32,
) -> Result<PpBreakdown, CoreError> {
    let map = Beatmap::from_path(beatmap_path).map_err(|e| CoreError::Pp(e.to_string()))?;
    map.check_suspicion()
        .map_err(|s| CoreError::Pp(format!("suspicious beatmap: {s:?}")))?;

    let diff_attrs = Difficulty::new().lazer(false).mods(mods).calculate(&map);
    let stars = diff_attrs.stars();

    let p100 = Performance::new(diff_attrs)
        .lazer(false)
        .mods(mods)
        .accuracy(100.0)
        .calculate();
    let pp_100 = p100.pp();
    let p99 = p100
        .performance()
        .lazer(false)
        .mods(mods)
        .accuracy(99.0)
        .calculate();
    let pp_99 = p99.pp();
    let p98 = p99
        .performance()
        .lazer(false)
        .mods(mods)
        .accuracy(98.0)
        .calculate();
    let pp_98 = p98.pp();
    let pp_95 = p98
        .performance()
        .lazer(false)
        .mods(mods)
        .accuracy(95.0)
        .calculate()
        .pp();

    Ok(PpBreakdown {
        stars,
        pp_100,
        pp_99,
        pp_98,
        pp_95,
    })
}

/// Parses osu! mod short names (e.g. `"+HDHR"`, `"HDDT"`, `"EZ"`) into a bitwise mod mask.
pub fn parse_mods_str(input: &str) -> u32 {
    let cleaned = input.trim().trim_start_matches('+').to_ascii_uppercase();
    if cleaned == "NM" || cleaned == "NOMOD" {
        return 0;
    }

    let mut mods: u32 = 0;
    let bytes = cleaned.as_bytes();
    for pair in bytes.as_chunks::<2>().0 {
        let bit = match pair {
            b"NF" => 1,
            b"EZ" => 2,
            b"HD" => 8,
            b"HR" => 16,
            b"SD" => 32,
            b"DT" => 64,
            b"RX" => 128,
            b"HT" => 256,
            b"NC" => 512 | 64,
            b"FL" => 1024,
            b"SO" => 4096,
            b"PF" => 16384 | 32,
            _ => 0,
        };
        mods |= bit;
    }
    mods
}

/// Formats a bitwise osu! mod mask into a compact label (e.g. `"+HDHR"` or `"NM"`).
pub fn format_mods(mods: u32) -> String {
    if mods == 0 {
        return "NM".to_string();
    }
    let mut out = String::from("+");
    if (mods & 1) != 0 {
        out.push_str("NF");
    }
    if (mods & 2) != 0 {
        out.push_str("EZ");
    }
    if (mods & 8) != 0 {
        out.push_str("HD");
    }
    if (mods & 16) != 0 {
        out.push_str("HR");
    }
    if (mods & 512) != 0 {
        out.push_str("NC");
    } else if (mods & 64) != 0 {
        out.push_str("DT");
    }
    if (mods & 256) != 0 {
        out.push_str("HT");
    }
    if (mods & 128) != 0 {
        out.push_str("RX");
    }
    // PF (Perfect) implies SD (Sudden Death); print PF instead of SD.
    if (mods & 16384) != 0 {
        out.push_str("PF");
    } else if (mods & 32) != 0 {
        out.push_str("SD");
    }
    if (mods & 1024) != 0 {
        out.push_str("FL");
    }
    if (mods & 4096) != 0 {
        out.push_str("SO");
    }
    if out.len() == 1 {
        return "NM".to_string();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_format_mods() {
        assert_eq!(parse_mods_str("+HDHR"), 8 | 16);
        assert_eq!(parse_mods_str("HDDT"), 8 | 64);
        assert_eq!(parse_mods_str("+HDNC"), 8 | 64 | 512);
        assert_eq!(format_mods(8 | 16), "+HDHR");
        assert_eq!(format_mods(0), "NM");
        assert_eq!(format_mods(128), "+RX");
        assert_eq!(format_mods(8 | 128), "+HDRX");
        assert_eq!(format_mods(32), "+SD");
        assert_eq!(format_mods(16384 | 32), "+PF");
        assert_eq!(format_mods(parse_mods_str("+HDPF")), "+HDPF");
        assert_eq!(format_mods(parse_mods_str("HRRX")), "+HRRX");
    }

    #[test]
    fn classic_pp_with_hits_distinguishes_ss_from_choke() {
        let path = std::env::temp_dir().join(format!(
            "osu_aio_pp_hits_{}_{}.osu",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let body = "osu file format v14\n\
            [General]\nMode: 0\n\
            [Metadata]\nTitle: PP Test\nArtist: QA\nCreator: QA\nVersion: Normal\n\
            [Difficulty]\nHPDrainRate: 5\nCircleSize: 4\nOverallDifficulty: 8\nApproachRate: 9\n\
            [HitObjects]\n\
            64,192,1000,1,0,0:0:0:0:\n\
            448,192,1250,1,0,0:0:0:0:\n\
            64,192,1500,1,0,0:0:0:0:\n\
            448,192,1750,1,0,0:0:0:0:\n";
        std::fs::write(&path, body).unwrap();

        let ss = calculate_pp_from_file_with_hits(
            &path,
            0,
            4,
            PpHitResults {
                n300: 4,
                ..Default::default()
            },
        )
        .unwrap();
        let choke = calculate_pp_from_file_with_hits(
            &path,
            0,
            2,
            PpHitResults {
                n300: 2,
                n100: 1,
                misses: 1,
                ..Default::default()
            },
        )
        .unwrap();

        let _ = std::fs::remove_file(&path);
        assert!(ss.pp > 0.0);
        assert!(
            ss.pp > choke.pp,
            "expected SS ({}) > choke ({})",
            ss.pp,
            choke.pp
        );
    }
}
