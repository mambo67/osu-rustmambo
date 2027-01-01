use super::{HeuristicFlag, VerifiedReplay, MOD_DT, MOD_HT, MOD_NC, MOD_TD};

fn mod_clock_rate(mods: u32) -> f64 {
    if mods & (MOD_DT | MOD_NC) != 0 {
        1.5
    } else if mods & MOD_HT != 0 {
        0.75
    } else {
        1.0
    }
}

pub fn evaluate_replay_heuristics(
    verified: &VerifiedReplay,
    mods: u32,
    mode: u8,
    passed: bool,
    span: Option<(i64, i64)>,
) -> Vec<HeuristicFlag> {
    let mut flags = Vec::new();
    let frames = &verified.frames;
    let rate = mod_clock_rate(mods);
    if frames.len() >= 80 {
        let mut steady_dts: Vec<f64> = Vec::with_capacity(frames.len());
        let mut all_pos_dts: Vec<f64> = if mode == 0 {
            Vec::with_capacity(frames.len())
        } else {
            Vec::new()
        };
        for (i, f) in frames.iter().enumerate().skip(2) {
            let prev = &frames[i - 1];
            if f.time_ms == -12345 || prev.time_ms == -12345 {
                continue;
            }
            let dt = f.time_ms - prev.time_ms;
            if dt <= 0 {
                continue;
            }
            let scaled = dt as f64 / rate;
            if f.keys == prev.keys {
                steady_dts.push(scaled);
            }
            if mode == 0 {
                all_pos_dts.push(scaled);
            }
        }
        if steady_dts.len() >= 60 {
            let mid = steady_dts.len() / 2;
            let (_, med_ref, _) = steady_dts.select_nth_unstable_by(mid, f64::total_cmp);
            let med = *med_ref;
            if med < 2.0 {
                flags.push(HeuristicFlag {
                    flag_type: "timewarp_cadence",
                    severity: "high",
                    details: format!(
                        "median steady-state frame dt {med:.2}ms over {} frames (rate {rate:.2}x)",
                        steady_dts.len()
                    ),
                });
            } else if mode == 0 && steady_dts.len() >= 120 && med < 13.5 {
                flags.push(HeuristicFlag {
                    flag_type: "timewarp_cadence",
                    severity: "medium",
                    details: format!(
                        "median steady-state frame dt {med:.2}ms (<13.5ms) over {} frames (rate {rate:.2}x)",
                        steady_dts.len()
                    ),
                });
            }
        } else if mode == 0 && all_pos_dts.len() >= 80 {
            let mid = all_pos_dts.len() / 2;
            let (_, med_ref, _) = all_pos_dts.select_nth_unstable_by(mid, f64::total_cmp);
            let med = *med_ref;
            if med < 2.0 {
                flags.push(HeuristicFlag {
                    flag_type: "timewarp_cadence",
                    severity: "high",
                    details: format!(
                        "median frame dt {med:.2}ms over {} frames (rate {rate:.2}x)",
                        all_pos_dts.len()
                    ),
                });
            }
        }
    }
    if passed && mode <= 3 {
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
                            details: format!("last frame {maxf}ms, last object end {last}ms"),
                        });
                    }
                }
            }
        }
    }
    if mode == 0 && (mods & MOD_TD) == 0 && frames.len() >= 30 {
        let mut n = 0;
        for i in 3..frames.len() {
            let (a, b) = (frames[i - 1], frames[i]);
            if a.time_ms == -12345 || b.time_ms == -12345 {
                continue;
            }
            let dt = b.time_ms - a.time_ms;
            let dx = f64::from(b.x - a.x);
            let dy = f64::from(b.y - a.y);
            if dt >= 0 && (dt as f64 / rate) <= 4.0 && dx * dx + dy * dy >= 240.0 * 240.0 {
                n += 1;
            }
        }
        if n >= 3 {
            flags.push(HeuristicFlag {
                flag_type: "cursor_teleport",
                severity: "medium",
                details: format!("{n} cursor teleports >=240px within 4ms wall-clock"),
            });
        }
    }
    flags
}
