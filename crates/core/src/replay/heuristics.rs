use super::{HeuristicFlag, VerifiedReplay};

pub fn evaluate_replay_heuristics(
    verified: &VerifiedReplay,
    mods: u32,
    mode: u8,
    passed: bool,
    span: Option<(i64, i64)>,
) -> Vec<HeuristicFlag> {
    let mut flags = Vec::new();
    let frames = &verified.frames;
    if frames.len() >= 80 {
        let rate = if mods & (64 | 512) != 0 {
            1.5
        } else if mods & 256 != 0 {
            0.75
        } else {
            1.0
        };
        let mut dts: Vec<f64> = frames
            .iter()
            .enumerate()
            .skip(2)
            .filter_map(|(i, f)| {
                let prev = frames[i - 1].time_ms;
                if f.time_ms == -12345 || prev == -12345 {
                    None
                } else {
                    let dt = f.time_ms - prev;
                    if dt > 0 {
                        Some(dt as f64 / rate)
                    } else {
                        None
                    }
                }
            })
            .collect();
        if dts.len() >= 60 {
            let mid = dts.len() / 2;
            let (_, med_ref, _) = dts.select_nth_unstable_by(mid, f64::total_cmp);
            let med = *med_ref;
            if med < 2.0 {
                flags.push(HeuristicFlag {
                    flag_type: "timewarp_cadence",
                    severity: "high",
                    details: format!("median frame dt {med:.2}ms over {} frames", dts.len()),
                });
            }
        }
    }
    if passed && mode == 0 {
        if let Some((first, last)) = span {
            if last > first + 3000 {
                if let Some(maxf) = frames
                    .iter()
                    .map(|f| f.time_ms)
                    .filter(|t| *t != -12345)
                    .max()
                {
                    if maxf + 1500 < last {
                        flags.push(HeuristicFlag {
                            flag_type: "duration_shortfall",
                            severity: "high",
                            details: format!("last frame {maxf}ms, last object {last}ms"),
                        });
                    }
                }
            }
        }
    }
    if mode == 0 && frames.len() >= 30 {
        let mut n = 0;
        for i in 3..frames.len() {
            let (a, b) = (frames[i - 1], frames[i]);
            if a.time_ms == -12345 || b.time_ms == -12345 {
                continue;
            }
            let dt = b.time_ms - a.time_ms;
            let dx = f64::from(b.x - a.x);
            let dy = f64::from(b.y - a.y);
            if dt > 0 && dt <= 4 && (dx * dx + dy * dy).sqrt() >= 240.0 {
                n += 1;
            }
        }
        if n >= 3 {
            flags.push(HeuristicFlag {
                flag_type: "cursor_teleport",
                severity: "medium",
                details: format!("{n} cursor teleports >=240px within 4ms"),
            });
        }
    }
    flags
}
