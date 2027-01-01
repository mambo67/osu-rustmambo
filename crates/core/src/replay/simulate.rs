#[allow(unused_imports)]
use std::borrow::Cow;
use std::path::Path;

use rosu_map::section::hit_objects::hit_samples::HitSoundType;
use rosu_map::section::hit_objects::{
    Curve, CurveBuffers, PathControlPoint, SliderEvent, SliderEventType, SliderEventsIter,
};
use rosu_map::util::Pos;
use rosu_pp::model::control_point::{DifficultyPoint, TimingPoint};
use rosu_pp::model::hit_object::{HitObject, HitObjectKind, Slider};
use rosu_pp::model::mode::GameMode;
use rosu_pp::Beatmap;

use super::{
    ExpectedReplayMeta, ReplayError, ReplayFrame, ReplaySimulationResult, ReplayVerificationTier,
    VerifiedReplay, CLICK_KEY_MASK, MOD_AUTOPILOT, MOD_DT, MOD_EZ, MOD_FL, MOD_HD, MOD_HR, MOD_HT,
    MOD_NC, MOD_NF, MOD_RELAX, MOD_SO,
};

fn interp_cursor(sorted_frames: &[ReplayFrame], target_ms: f64) -> (f32, f32) {
    let idx = sorted_frames.partition_point(|f| (f.time_ms as f64) < target_ms);
    if idx == 0 {
        return (sorted_frames[0].x, sorted_frames[0].y);
    }
    if idx >= sorted_frames.len() {
        let last = sorted_frames[sorted_frames.len() - 1];
        return (last.x, last.y);
    }
    let a = sorted_frames[idx - 1];
    let b = sorted_frames[idx];
    let dt = (b.time_ms - a.time_ms) as f64;
    if dt <= 0.0 {
        return (b.x, b.y);
    }
    let t = ((target_ms - a.time_ms as f64) / dt).clamp(0.0, 1.0) as f32;
    (a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}

fn is_key_held_near(sorted_frames: &[ReplayFrame], target_ms: f64, window_ms: f64) -> bool {
    let lo = sorted_frames.partition_point(|f| (f.time_ms as f64) < target_ms - window_ms);
    let hi = sorted_frames.partition_point(|f| (f.time_ms as f64) <= target_ms + window_ms);
    if sorted_frames[lo..hi]
        .iter()
        .any(|f| (f.keys & CLICK_KEY_MASK) != 0)
    {
        return true;
    }
    if lo > 0 && (sorted_frames[lo - 1].keys & CLICK_KEY_MASK) != 0 {
        return true;
    }
    false
}

fn find_beat_len(points: &[TimingPoint], time_ms: f64) -> f64 {
    let idx = points.partition_point(|p| p.time <= time_ms);
    if idx == 0 {
        points
            .first()
            .map_or(TimingPoint::DEFAULT_BEAT_LEN, |p| p.beat_len)
    } else {
        points[idx - 1].beat_len
    }
}

fn find_slider_difficulty(points: &[DifficultyPoint], time_ms: f64) -> (f64, bool) {
    let idx = points.partition_point(|p| p.time <= time_ms);
    if idx == 0 {
        (
            DifficultyPoint::DEFAULT_SLIDER_VELOCITY,
            DifficultyPoint::DEFAULT_GENERATE_TICKS,
        )
    } else {
        let p = &points[idx - 1];
        (p.slider_velocity, p.generate_ticks)
    }
}

fn precision_adjusted_beat_len(slider_velocity: f64, beat_len: f64) -> f64 {
    let sv_as_beat_len = -100.0 / slider_velocity;
    let bpm_multiplier = if sv_as_beat_len < 0.0 {
        f64::from((-sv_as_beat_len) as f32).clamp(10.0, 10_000.0) / 100.0
    } else {
        1.0
    };
    beat_len * bpm_multiplier
}

fn mod_score_multiplier(mods: u32) -> f64 {
    if (mods & (MOD_RELAX | MOD_AUTOPILOT)) != 0 {
        return 0.0;
    }
    let mut mult = 1.0_f64;
    if (mods & MOD_NF) != 0 {
        mult *= 0.50;
    }
    if (mods & MOD_EZ) != 0 {
        mult *= 0.50;
    }
    if (mods & MOD_HT) != 0 {
        mult *= 0.30;
    }
    if (mods & MOD_HD) != 0 {
        mult *= 1.06;
    }
    if (mods & MOD_HR) != 0 {
        mult *= 1.06;
    }
    if (mods & (MOD_DT | MOD_NC)) != 0 {
        mult *= 1.12;
    }
    if (mods & MOD_FL) != 0 {
        mult *= 1.12;
    }
    if (mods & MOD_SO) != 0 {
        mult *= 0.90;
    }
    mult
}

fn map_difficulty_multiplier(map: &Beatmap) -> f64 {
    let drain_secs = if map.hit_objects.len() >= 2 {
        let first = map.hit_objects.first().map_or(0.0, |h| h.start_time);
        let last = map.hit_objects.last().map_or(0.0, |h| h.start_time);
        ((last - first) / 1000.0).max(1.0)
    } else {
        1.0
    };
    let obj_rate = ((map.hit_objects.len() as f64 / drain_secs) * 8.0).clamp(0.0, 16.0);
    let raw = (f64::from(map.hp) + f64::from(map.cs) + f64::from(map.od) + obj_rate) / 38.0 * 5.0;
    raw.round().clamp(1.0, 6.0)
}

#[derive(Clone, Copy)]
struct ClickEvent {
    time_ms: f64,
    x: f32,
    y: f32,
    used: bool,
}

fn eval_spinner(
    sorted_frames: &[ReplayFrame],
    start_ms: f64,
    duration_ms: f64,
    od: f64,
    is_relax: bool,
    is_spun_out: bool,
) -> (bool, usize) {
    if is_spun_out {
        return (true, ((duration_ms / 1000.0) * 5.0).floor() as usize);
    }
    let end_ms = start_ms + duration_ms;
    let lo = sorted_frames.partition_point(|f| (f.time_ms as f64) < start_ms);
    let hi = sorted_frames.partition_point(|f| (f.time_ms as f64) <= end_ms);
    let slice = &sorted_frames[lo..hi];
    if slice.len() < 2 {
        return (false, 0);
    }

    let mut angle_sum = 0.0_f64;
    let mut prev_angle: Option<f64> = None;
    for f in slice {
        let held = is_relax || (f.keys & CLICK_KEY_MASK) != 0;
        let dx = f64::from(f.x) - 256.0;
        let dy = f64::from(f.y) - 192.0;
        if !held || dx.hypot(dy) < 2.0 {
            prev_angle = None;
            continue;
        }
        let ang = dy.atan2(dx);
        if let Some(pa) = prev_angle {
            let mut delta = ang - pa;
            while delta > std::f64::consts::PI {
                delta -= 2.0 * std::f64::consts::PI;
            }
            while delta < -std::f64::consts::PI {
                delta += 2.0 * std::f64::consts::PI;
            }
            angle_sum += delta.abs();
        }
        prev_angle = Some(ang);
    }

    let rotations = angle_sum / (2.0 * std::f64::consts::PI);
    let rps_req = if od < 5.0 {
        3.0 + 2.0 * od / 5.0
    } else {
        5.0 + 2.5 * (od - 5.0) / 5.0
    };
    let needed = (duration_ms / 1000.0) * rps_req * 0.5;
    let cleared = duration_ms < 250.0 || rotations >= (needed * 0.6).max(0.5);
    let bonus_spins = rotations.saturating_sub_floor(needed);
    (cleared, bonus_spins)
}

trait SaturatingSubFloor {
    fn saturating_sub_floor(self, other: f64) -> usize;
}

impl SaturatingSubFloor for f64 {
    fn saturating_sub_floor(self, other: f64) -> usize {
        if self > other {
            (self - other).floor() as usize
        } else {
            0
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn eval_slider(
    map: &Beatmap,
    obj_start_time: f64,
    obj_origin: Pos,
    slider: &Slider,
    is_hr: bool,
    is_relax: bool,
    effective_radius: f64,
    w50: f64,
    frames: &[ReplayFrame],
    clicks: &mut [ClickEvent],
    search_from: &mut usize,
    curve_bufs: &mut CurveBuffers,
    ticks_buf: &mut Vec<SliderEvent>,
) -> SliderSimOutcome {
    let mut points: Cow<'_, [PathControlPoint]> = Cow::Borrowed(slider.control_points.as_ref());
    if is_hr {
        points
            .to_mut()
            .iter_mut()
            .for_each(|pt| pt.pos = Pos::new(pt.pos.x, -pt.pos.y));
    }

    let curve = Curve::new(
        GameMode::Osu,
        points.as_ref(),
        slider.expected_dist,
        curve_bufs,
    );
    let beat_len = find_beat_len(&map.timing_points, obj_start_time);
    let (slider_velocity, generate_ticks) =
        find_slider_difficulty(&map.difficulty_points, obj_start_time);

    let span_count = slider.span_count() as f64;
    let velocity =
        100.0 * map.slider_multiplier / precision_adjusted_beat_len(slider_velocity, beat_len);
    let scoring_dist = velocity * beat_len;
    let span_duration = curve.dist() / velocity.max(0.001);
    let tick_dist_mult = if map.version < 8 {
        slider_velocity.recip()
    } else {
        1.0
    };
    let tick_dist = if generate_ticks {
        scoring_dist / map.slider_tick_rate.max(0.01) * tick_dist_mult
    } else {
        f64::INFINITY
    };

    ticks_buf.clear();
    let events: Vec<SliderEvent> = SliderEventsIter::new(
        obj_start_time,
        span_duration,
        velocity,
        tick_dist,
        curve.dist(),
        slider.span_count() as i32,
        ticks_buf,
    )
    .collect();

    let follow_radius = (effective_radius * 2.4).max(effective_radius + 16.0);
    let mut head_hit = false;
    let mut ticks_total = 0usize;
    let mut ticks_hit = 0usize;
    let mut repeats_total = 0usize;
    let mut repeats_hit = 0usize;
    let mut tail_hit = false;
    let mut parts_total = 0usize;
    let mut parts_hit = 0usize;
    let mut combo_breaks = 0usize;
    let mut combo_run = 0u32;
    let mut max_combo_inside = 0u32;
    let mut raw_slider_pts = 0i64;

    // 1. Slider Head
    let head_x = f64::from(obj_origin.x);
    let head_y = f64::from(obj_origin.y);
    parts_total += 1;
    if !is_relax {
        let min_t = obj_start_time - w50;
        let max_t = obj_start_time + w50;
        while *search_from < clicks.len() && clicks[*search_from].time_ms < min_t {
            *search_from += 1;
        }
        for c in clicks.iter_mut().skip(*search_from) {
            if c.time_ms > max_t {
                break;
            }
            if c.used {
                continue;
            }
            if (f64::from(c.x) - head_x).hypot(f64::from(c.y) - head_y) <= effective_radius {
                c.used = true;
                head_hit = true;
                break;
            }
        }
    } else {
        let (ix, iy) = interp_cursor(frames, obj_start_time);
        if (f64::from(ix) - head_x).hypot(f64::from(iy) - head_y) <= effective_radius {
            head_hit = true;
        } else {
            let lo = frames.partition_point(|f| (f.time_ms as f64) < obj_start_time - w50);
            let hi = frames.partition_point(|f| (f.time_ms as f64) <= obj_start_time + w50);
            head_hit = frames[lo..hi].iter().any(|f| {
                (f64::from(f.x) - head_x).hypot(f64::from(f.y) - head_y) <= effective_radius
            });
        }
    }

    if head_hit {
        parts_hit += 1;
        combo_run += 1;
        max_combo_inside = max_combo_inside.max(combo_run);
        raw_slider_pts += 30;
    } else {
        combo_breaks += 1;
        combo_run = 0;
    }

    // 2. Ticks, Repeats, and LastTick (slider tail check at end_time - 36ms)
    for ev in &events {
        match ev.kind {
            SliderEventType::Tick | SliderEventType::Repeat | SliderEventType::LastTick => {
                let rel = curve.position_at(ev.path_progress);
                let wx = f64::from(obj_origin.x + rel.x);
                let wy = f64::from(obj_origin.y + rel.y);
                let (cx, cy) = interp_cursor(frames, ev.time);
                let in_follow = (f64::from(cx) - wx).hypot(f64::from(cy) - wy) <= follow_radius;
                let key_ok = is_relax || is_key_held_near(frames, ev.time, 36.0);
                let hit = in_follow && key_ok;

                parts_total += 1;
                match ev.kind {
                    SliderEventType::Tick => ticks_total += 1,
                    SliderEventType::Repeat => repeats_total += 1,
                    SliderEventType::LastTick => {}
                    _ => {}
                }
                if hit {
                    parts_hit += 1;
                    combo_run += 1;
                    max_combo_inside = max_combo_inside.max(combo_run);
                    match ev.kind {
                        SliderEventType::Tick => {
                            ticks_hit += 1;
                            raw_slider_pts += 10;
                        }
                        SliderEventType::Repeat => {
                            repeats_hit += 1;
                            raw_slider_pts += 30;
                        }
                        SliderEventType::LastTick => {
                            tail_hit = true;
                            raw_slider_pts += 30;
                        }
                        _ => {}
                    }
                } else {
                    combo_breaks += 1;
                    combo_run = 0;
                }
            }
            SliderEventType::Head | SliderEventType::Tail => {}
        }
    }

    let judgment_value = if parts_hit == parts_total {
        300
    } else if parts_hit * 2 >= parts_total {
        100
    } else if parts_hit > 0 {
        50
    } else {
        0
    };

    let _ = (span_count, tail_hit);
    SliderSimOutcome {
        judgment_value,
        ticks_hit,
        ticks_total,
        repeats_hit,
        repeats_total,
        combo_added_end: combo_run,
        combo_breaks,
        max_combo_inside,
        parts_total,
        raw_slider_pts,
    }
}

struct SliderSimOutcome {
    judgment_value: i64,
    ticks_hit: usize,
    ticks_total: usize,
    repeats_hit: usize,
    repeats_total: usize,
    combo_added_end: u32,
    combo_breaks: usize,
    max_combo_inside: u32,
    parts_total: usize,
    raw_slider_pts: i64,
}

fn simulate_mania(
    map: &Beatmap,
    verified: &VerifiedReplay,
    expected: &ExpectedReplayMeta<'_>,
    beatmap_max_combo: u32,
) -> Result<ReplaySimulationResult, ReplayError> {
    let key_count = (map.cs.round() as i64).clamp(1, 18) as usize;
    let mirror = (expected.mods & (1 << 30)) != 0;
    let clock = if expected.mods & (MOD_DT | MOD_NC) != 0 {
        1.5
    } else if expected.mods & MOD_HT != 0 {
        0.75
    } else {
        1.0
    };
    let od_scale = if expected.mods & MOD_HR != 0 {
        1.4
    } else if expected.mods & MOD_EZ != 0 {
        0.5
    } else {
        1.0
    };
    let od = (f64::from(map.od) * od_scale).clamp(0.0, 10.0);
    let w300 = (64.0 - 3.0 * od) * clock;
    let w100 = (97.0 - 3.0 * od) * clock;
    let w50 = (127.0 - 3.0 * od) * clock;
    let mut frames = verified.frames.clone();
    frames.sort_by_key(|f| f.time_ms);
    // Rising edges and held-key timestamps per column: frame.x is column bitmask.
    let mut edges: Vec<Vec<f64>> = vec![Vec::new(); key_count];
    let mut held_times: Vec<Vec<f64>> = vec![Vec::new(); key_count];
    let mut prev = 0u32;
    for f in &frames {
        let cur = if f.x.is_finite() && f.x >= 0.0 {
            f.x.round() as u32
        } else {
            0
        };
        let rising = cur & !prev;
        let t = f.time_ms as f64;
        for c in 0..key_count.min(32) {
            let bit = 1u32 << c;
            if rising & bit != 0 {
                edges[c].push(t);
            }
            if cur & bit != 0 {
                held_times[c].push(t);
            }
        }
        prev = cur;
    }
    let mut used: Vec<Vec<bool>> = edges.iter().map(|c| vec![false; c.len()]).collect();
    let (mut s300, mut s100, mut s50, mut miss, mut combo, mut max_combo) =
        (0usize, 0usize, 0usize, 0usize, 0u32, 0u32);
    for obj in &map.hit_objects {
        let mut col = ((f64::from(obj.pos.x) * key_count as f64 / 512.0).floor() as i64)
            .clamp(0, key_count as i64 - 1) as usize;
        if mirror {
            col = key_count - 1 - col;
        }
        let mut best = f64::INFINITY;
        let mut best_idx = None;
        let col_edges = &edges[col];
        let start_idx = col_edges.partition_point(|&t| t < obj.start_time - w50);
        for (idx, &t) in col_edges.iter().enumerate().skip(start_idx) {
            if t > obj.start_time + w50 {
                break;
            }
            if used[col][idx] {
                continue;
            }
            let diff = (t - obj.start_time).abs();
            if diff < best {
                best = diff;
                best_idx = Some(idx);
            }
        }
        let head_hit = if best <= w300 {
            if let Some(idx) = best_idx {
                used[col][idx] = true;
            }
            s300 += 1;
            combo += 1;
            true
        } else if best <= w100 {
            if let Some(idx) = best_idx {
                used[col][idx] = true;
            }
            s100 += 1;
            combo += 1;
            true
        } else if best <= w50 {
            if let Some(idx) = best_idx {
                used[col][idx] = true;
            }
            s50 += 1;
            combo += 1;
            true
        } else {
            miss += 1;
            combo = 0;
            false
        };
        if head_hit {
            if let HitObjectKind::Hold(h) = &obj.kind {
                let end = obj.start_time + h.duration;
                let col_held = &held_times[col];
                let idx = col_held.partition_point(|&t| t < obj.start_time);
                let held = col_held.get(idx).is_some_and(|&t| t <= end);
                if !held {
                    miss += 1;
                    combo = 0;
                }
            }
        }
        max_combo = max_combo.max(combo);
    }
    let total = map.hit_objects.len();
    if expected.passed && total >= 10 && s300 + s100 + s50 == 0 {
        return Err(ReplayError::SimulationMismatch(
            "mania replay has no matching key inputs",
        ));
    }
    // claimed counts sanity: include MAX (geki) and 200 (katu) without u16 overflow
    let claimed = usize::from(expected.count_geki)
        + usize::from(expected.count_300)
        + usize::from(expected.count_katu)
        + usize::from(expected.count_100)
        + usize::from(expected.count_50);
    if expected.passed && claimed > 0 && (s300 + s100 + s50) * 2 < claimed {
        return Err(ReplayError::SimulationMismatch(
            "mania simulated hits far below claimed",
        ));
    }
    Ok(ReplaySimulationResult {
        tier: ReplayVerificationTier::SimulatedVerified,
        simulated_300: s300,
        simulated_100: s100,
        simulated_50: s50,
        simulated_miss: miss,
        simulated_combo: max_combo,
        achievable_combo_upper: beatmap_max_combo.max(total as u32),
        simulated_accuracy: if total > 0 {
            (s300 as f64 * 300.0 + s100 as f64 * 100.0 + s50 as f64 * 50.0) / (total as f64 * 300.0)
                * 100.0
        } else {
            100.0
        },
        simulated_score: (s300 * 300 + s100 * 100 + s50 * 50) as i64,
        score_upper_bound: 1_000_000,
        circles_simulated: total,
        sliders_simulated: 0,
        slider_ticks_hit: 0,
        slider_ticks_total: 0,
        slider_repeats_hit: 0,
        slider_repeats_total: 0,
        spinners_simulated: 0,
        total_objects: total,
        note: "mania column key simulation verified against .osu",
        object_time_span_ms: beatmap_object_time_span(map),
    })
}

fn simulate_taiko(
    map: &Beatmap,
    verified: &VerifiedReplay,
    expected: &ExpectedReplayMeta<'_>,
    beatmap_max_combo: u32,
) -> Result<ReplaySimulationResult, ReplayError> {
    let attrs = map.attributes().mods(expected.mods).build();
    let clock_rate = attrs.clock_rate().max(0.1);
    let hw = attrs.hit_windows();
    let w_great = hw.od_great.unwrap_or(50.0) * clock_rate + 4.0;
    let w_ok = hw.od_ok.unwrap_or(120.0) * clock_rate + 4.0;

    let mut frames = verified.frames.clone();
    frames.sort_by_key(|f| f.time_ms);

    // Official osu! legacy TaikoReplayFrame button bits:
    // Don (Centre) = Left1 (1) | Left2 (4), Kat (Rim) = Right1 (2) | Right2 (8).
    let mut don_edges: Vec<f64> = Vec::new();
    let mut kat_edges: Vec<f64> = Vec::new();
    let mut prev = 0u32;
    for f in &frames {
        let cur = f.keys;
        let t = f.time_ms as f64;
        if (cur & 1) != 0 && (prev & 1) == 0 {
            don_edges.push(t);
        }
        if (cur & 4) != 0 && (prev & 4) == 0 {
            don_edges.push(t);
        }
        if (cur & 2) != 0 && (prev & 2) == 0 {
            kat_edges.push(t);
        }
        if (cur & 8) != 0 && (prev & 8) == 0 {
            kat_edges.push(t);
        }
        prev = cur;
    }

    let mut don_used = vec![false; don_edges.len()];
    let mut kat_used = vec![false; kat_edges.len()];

    let mut sim_300 = 0usize;
    let mut sim_100 = 0usize;
    let mut sim_miss = 0usize;
    let mut combo = 0u32;
    let mut max_combo = 0u32;
    let mut circles_simulated = 0usize;
    let mut sliders_simulated = 0usize;
    let mut spinners_simulated = 0usize;

    for (idx, obj) in map.hit_objects.iter().enumerate() {
        match &obj.kind {
            HitObjectKind::Circle => {
                circles_simulated += 1;
                let is_rim = map
                    .hit_sounds
                    .get(idx)
                    .copied()
                    .unwrap_or_default()
                    .has_flag(HitSoundType::WHISTLE | HitSoundType::CLAP);
                let (edges, used) = if is_rim {
                    (&kat_edges, &mut kat_used)
                } else {
                    (&don_edges, &mut don_used)
                };

                let start_idx = edges.partition_point(|&t| t < obj.start_time - w_ok);
                let mut best = f64::INFINITY;
                let mut best_idx = None;
                for (edge_idx, &t) in edges.iter().enumerate().skip(start_idx) {
                    if t > obj.start_time + w_ok {
                        break;
                    }
                    if used[edge_idx] {
                        continue;
                    }
                    let diff = (t - obj.start_time).abs();
                    if diff < best {
                        best = diff;
                        best_idx = Some(edge_idx);
                    }
                }

                if best <= w_great {
                    if let Some(edge_idx) = best_idx {
                        used[edge_idx] = true;
                    }
                    sim_300 += 1;
                    combo += 1;
                } else if best <= w_ok {
                    if let Some(edge_idx) = best_idx {
                        used[edge_idx] = true;
                    }
                    sim_100 += 1;
                    combo += 1;
                } else {
                    sim_miss += 1;
                    combo = 0;
                }
                max_combo = max_combo.max(combo);
            }
            HitObjectKind::Slider(_) => {
                // Drumrolls do not produce 300/100/miss or combo in Taiko.
                sliders_simulated += 1;
            }
            HitObjectKind::Spinner(_) | HitObjectKind::Hold(_) => {
                // Swells do not produce 300/100/miss or combo in Taiko.
                spinners_simulated += 1;
            }
        }
    }

    let hit_slack = (circles_simulated / 25).max(1);
    let combo_slack = ((beatmap_max_combo as usize) / 25).max(2) as u32;
    let achievable_combo_upper = max_combo.saturating_add(combo_slack);

    if expected.passed {
        if circles_simulated >= 10 && don_edges.is_empty() && kat_edges.is_empty() {
            return Err(ReplayError::SimulationMismatch(
                "no key press edges recorded in taiko replay",
            ));
        }
        let claimed_hits = usize::from(expected.count_300) + usize::from(expected.count_100);
        if claimed_hits > sim_300 + sim_100 + hit_slack {
            return Err(ReplayError::SimulationMismatch(
                "claimed hits exceed simulated taiko hits",
            ));
        }
        if u32::from(expected.max_combo) > achievable_combo_upper {
            return Err(ReplayError::SimulationMismatch(
                "claimed max_combo exceeds simulated achievable combo",
            ));
        }
        let claimed_total = claimed_hits + usize::from(expected.count_miss);
        if claimed_total > 0 && circles_simulated > 0 {
            let claimed_acc = (f64::from(expected.count_300) + 0.5 * f64::from(expected.count_100))
                / (claimed_total as f64)
                * 100.0;
            let upper_300 = (sim_300 + hit_slack).min(circles_simulated);
            let upper_100 = sim_100.min(circles_simulated.saturating_sub(upper_300));
            let upper_acc =
                (upper_300 as f64 + 0.5 * upper_100 as f64) / (circles_simulated as f64) * 100.0;
            if claimed_acc > upper_acc + 8.0 {
                return Err(ReplayError::SimulationMismatch(
                    "claimed accuracy exceeds simulated taiko hit windows",
                ));
            }
        }
    }

    let simulated_accuracy = if circles_simulated > 0 {
        (sim_300 as f64 + 0.5 * sim_100 as f64) / (circles_simulated as f64) * 100.0
    } else {
        100.0
    };

    Ok(ReplaySimulationResult {
        tier: ReplayVerificationTier::SimulatedVerified,
        simulated_300: sim_300,
        simulated_100: sim_100,
        simulated_50: 0,
        simulated_miss: sim_miss,
        simulated_combo: max_combo,
        achievable_combo_upper,
        simulated_accuracy,
        simulated_score: (sim_300 * 300 + sim_100 * 150) as i64,
        score_upper_bound: i64::MAX,
        circles_simulated,
        sliders_simulated,
        slider_ticks_hit: 0,
        slider_ticks_total: 0,
        slider_repeats_hit: 0,
        slider_repeats_total: 0,
        spinners_simulated,
        total_objects: map.hit_objects.len(),
        note: "taiko don/kat key and OD hit window simulation verified against .osu",
        object_time_span_ms: beatmap_object_time_span(map),
    })
}

fn catcher_reaches(
    sorted_frames: &[ReplayFrame],
    target_ms: f64,
    target_x: f64,
    half_width: f64,
    time_window: f64,
) -> bool {
    let (ix, _) = interp_cursor(sorted_frames, target_ms);
    if (f64::from(ix) - target_x).abs() <= half_width {
        return true;
    }
    let lo = sorted_frames.partition_point(|f| (f.time_ms as f64) < target_ms - time_window);
    let hi = sorted_frames.partition_point(|f| (f.time_ms as f64) <= target_ms + time_window);
    sorted_frames[lo..hi]
        .iter()
        .any(|f| (f64::from(f.x) - target_x).abs() <= half_width)
}

fn simulate_catch(
    map: &Beatmap,
    verified: &VerifiedReplay,
    expected: &ExpectedReplayMeta<'_>,
    beatmap_max_combo: u32,
) -> Result<ReplaySimulationResult, ReplayError> {
    let attrs = map.attributes().mods(expected.mods).build();
    let cs = attrs.cs();
    let is_hr = (expected.mods & MOD_HR) != 0;
    let clock_rate = attrs.clock_rate().max(0.1);

    // Catcher catch width matching rosu-pp Catcher + replay sampling slack (+HR jitter allowance).
    let scale = ((1.0_f64 - 0.7_f64 * ((f64::from(cs) - 5.0) / 5.0)) as f32).abs();
    let half_width =
        f64::from(106.75_f32 * scale * 0.8_f32) * 0.5 + 12.0 + if is_hr { 36.0 } else { 0.0 };
    let time_window = 24.0 * clock_rate;

    let mut frames = verified.frames.clone();
    frames.sort_by_key(|f| f.time_ms);

    let mut targets: Vec<(f64, f64, bool)> = Vec::new();
    let mut circles_simulated = 0usize;
    let mut sliders_simulated = 0usize;
    let mut slider_ticks_total = 0usize;
    let mut slider_repeats_total = 0usize;
    let mut spinners_simulated = 0usize;

    let mut curve_bufs = CurveBuffers::default();
    let mut ticks_buf = Vec::new();

    for obj in &map.hit_objects {
        match &obj.kind {
            HitObjectKind::Circle => {
                circles_simulated += 1;
                targets.push((obj.start_time, f64::from(obj.pos.x).clamp(0.0, 512.0), true));
            }
            HitObjectKind::Slider(slider) => {
                sliders_simulated += 1;
                let curve = Curve::new(
                    GameMode::Catch,
                    slider.control_points.as_ref(),
                    slider.expected_dist,
                    &mut curve_bufs,
                );
                let beat_len = find_beat_len(&map.timing_points, obj.start_time);
                let (slider_velocity, generate_ticks) =
                    find_slider_difficulty(&map.difficulty_points, obj.start_time);
                let velocity = 100.0 * map.slider_multiplier
                    / precision_adjusted_beat_len(slider_velocity, beat_len);
                let scoring_dist = velocity * beat_len;
                let span_duration = curve.dist() / velocity.max(0.001);
                let tick_dist_mult = if map.version < 8 {
                    slider_velocity.recip()
                } else {
                    1.0
                };
                let tick_dist = if generate_ticks {
                    scoring_dist / map.slider_tick_rate.max(0.01) * tick_dist_mult
                } else {
                    f64::INFINITY
                };

                ticks_buf.clear();
                for ev in SliderEventsIter::new(
                    obj.start_time,
                    span_duration,
                    velocity,
                    tick_dist,
                    curve.dist(),
                    slider.span_count() as i32,
                    &mut ticks_buf,
                ) {
                    let x = f64::from(obj.pos.x + curve.position_at(ev.path_progress).x)
                        .clamp(0.0, 512.0);
                    match ev.kind {
                        SliderEventType::Head | SliderEventType::Tail => {
                            targets.push((ev.time, x, true));
                        }
                        SliderEventType::Repeat => {
                            slider_repeats_total += 1;
                            targets.push((ev.time, x, true));
                        }
                        SliderEventType::Tick => {
                            slider_ticks_total += 1;
                            targets.push((ev.time, x, false));
                        }
                        SliderEventType::LastTick => {}
                    }
                }
            }
            HitObjectKind::Spinner(_) | HitObjectKind::Hold(_) => {
                // Banana showers do not affect combo or misses in osu!catch.
                spinners_simulated += 1;
            }
        }
    }

    targets.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut sim_300 = 0usize;
    let mut sim_100 = 0usize;
    let mut sim_miss = 0usize;
    let mut slider_ticks_hit = 0usize;
    let mut combo = 0u32;
    let mut max_combo = 0u32;

    for &(t, x, is_fruit) in &targets {
        if catcher_reaches(&frames, t, x, half_width, time_window) {
            if is_fruit {
                sim_300 += 1;
            } else {
                sim_100 += 1;
                slider_ticks_hit += 1;
            }
            combo += 1;
            max_combo = max_combo.max(combo);
        } else {
            sim_miss += 1;
            combo = 0;
        }
    }

    let catchable = targets.len();
    let hit_slack = (catchable / 25).max(1);
    let combo_slack = ((beatmap_max_combo as usize) / 25).max(2) as u32;
    let achievable_combo_upper = max_combo.saturating_add(combo_slack);

    if expected.passed {
        // count_300 = fruits caught, count_100 = droplets caught (count_50 = tiny droplets, not simulated).
        let claimed_caught = usize::from(expected.count_300) + usize::from(expected.count_100);
        if claimed_caught > sim_300 + sim_100 + hit_slack {
            return Err(ReplayError::SimulationMismatch(
                "claimed caught fruits/droplets exceed simulated catcher positions",
            ));
        }
        if u32::from(expected.max_combo) > achievable_combo_upper {
            return Err(ReplayError::SimulationMismatch(
                "claimed max_combo exceeds simulated achievable combo",
            ));
        }
    }

    let simulated_accuracy = if catchable > 0 {
        ((sim_300 + sim_100) as f64 / (catchable as f64)) * 100.0
    } else {
        100.0
    };

    Ok(ReplaySimulationResult {
        tier: ReplayVerificationTier::SimulatedVerified,
        simulated_300: sim_300,
        simulated_100: sim_100,
        simulated_50: 0,
        simulated_miss: sim_miss,
        simulated_combo: max_combo,
        achievable_combo_upper,
        simulated_accuracy,
        simulated_score: (sim_300 * 300 + sim_100 * 100) as i64,
        score_upper_bound: i64::MAX,
        circles_simulated,
        sliders_simulated,
        slider_ticks_hit,
        slider_ticks_total,
        slider_repeats_hit: 0,
        slider_repeats_total,
        spinners_simulated,
        total_objects: map.hit_objects.len(),
        note: "catch catcher position and fruit/droplet simulation verified against .osu",
        object_time_span_ms: beatmap_object_time_span(map),
    })
}

fn object_end_time_ms(map: &Beatmap, obj: &HitObject, curve_bufs: &mut CurveBuffers) -> f64 {
    let start = obj.start_time;
    match &obj.kind {
        HitObjectKind::Circle => start,
        HitObjectKind::Hold(h) => start + h.duration.clamp(0.0, 600_000.0),
        HitObjectKind::Spinner(s) => {
            if map.mode == GameMode::Taiko {
                // Taiko swells can be cleared early, so conservatively use start time.
                start
            } else {
                start + s.duration.clamp(0.0, 600_000.0)
            }
        }
        HitObjectKind::Slider(slider) => {
            let beat_len = find_beat_len(&map.timing_points, start);
            let (slider_velocity, _) = find_slider_difficulty(&map.difficulty_points, start);
            let dist = slider.expected_dist.unwrap_or_else(|| {
                Curve::new(
                    map.mode,
                    slider.control_points.as_ref(),
                    slider.expected_dist,
                    curve_bufs,
                )
                .dist()
            });
            let velocity = 100.0 * map.slider_multiplier
                / precision_adjusted_beat_len(slider_velocity, beat_len);
            if velocity.is_finite() && velocity > 0.001 && dist.is_finite() && dist > 0.0 {
                let span_duration = dist / velocity;
                let total = (span_duration * slider.span_count() as f64).clamp(0.0, 600_000.0);
                start + total
            } else {
                start
            }
        }
    }
}

fn beatmap_object_time_span(map: &Beatmap) -> Option<(i64, i64)> {
    let first = map.hit_objects.first()?;
    let mut curve_bufs = CurveBuffers::default();
    let mut max_end = first.start_time as i64;
    for obj in &map.hit_objects {
        let end = object_end_time_ms(map, obj, &mut curve_bufs) as i64;
        if end > max_end {
            max_end = end;
        }
    }
    Some((first.start_time as i64, max_end))
}

/// Evaluates decoded replay frames against the original `.osu` beatmap for all four native modes
/// (`osu!standard`, `osu!taiko`, `osu!catch`, and `osu!mania`).
///
/// Limitations (explicitly tracked via [`ReplayVerificationTier`]):
/// - Stack offsets (`stack_leniency`), ScoreV1 notelock overlaps, and sub-frame spinner RPM precision
///   are approximated with conservative tolerances (`hit_slack`, `+8.0px` stack allowance).
/// - Converted `osu!standard` beatmaps played in another mode, `Autopilot`, and empty inputs return `StructuralOnly`.
///   A non-standard beatmap diff submitted under a different mode is rejected here
///   (raw LZMA frames carry no mode byte); osu!standard diffs may convert to any mode.
/// - `Relax` omits player click edges (`keys == 0`), so it verifies cursor & slider-follow reachability only (`CursorSimulated`).
pub fn simulate_replay_against_beatmap(
    verified: &VerifiedReplay,
    beatmap_path: &Path,
    expected: &ExpectedReplayMeta<'_>,
    beatmap_max_combo: u32,
) -> Result<ReplaySimulationResult, ReplayError> {
    let map = Beatmap::from_path(beatmap_path)
        .map_err(|_| ReplayError::MalformedOsr("unreadable .osu beatmap"))?;
    simulate_replay_against_parsed_beatmap(verified, &map, expected, beatmap_max_combo)
}

/// Simulates a replay against a pre-loaded, MD5-verified [`crate::pp::CheckedBeatmap`] snapshot.
pub fn simulate_replay_against_checked_beatmap(
    verified: &VerifiedReplay,
    beatmap: &crate::pp::CheckedBeatmap,
    expected: &ExpectedReplayMeta<'_>,
    beatmap_max_combo: u32,
) -> Result<ReplaySimulationResult, ReplayError> {
    if !beatmap
        .md5()
        .eq_ignore_ascii_case(expected.beatmap_md5.trim())
    {
        return Err(ReplayError::HeaderMismatch("beatmap_md5"));
    }
    simulate_replay_against_parsed_beatmap(
        verified,
        beatmap.rosu_map(),
        expected,
        beatmap_max_combo,
    )
}

fn simulate_replay_against_parsed_beatmap(
    verified: &VerifiedReplay,
    map: &Beatmap,
    expected: &ExpectedReplayMeta<'_>,
    beatmap_max_combo: u32,
) -> Result<ReplaySimulationResult, ReplayError> {
    let total_objects = map.hit_objects.len();

    if (expected.mods & (MOD_RELAX | MOD_AUTOPILOT)) == 0
        && total_objects > 0
        && !verified.frames.is_empty()
    {
        match (map.mode, expected.mode) {
            (GameMode::Taiko, 1) => {
                return simulate_taiko(map, verified, expected, beatmap_max_combo);
            }
            (GameMode::Catch, 2) => {
                return simulate_catch(map, verified, expected, beatmap_max_combo);
            }
            (GameMode::Mania, 3) => {
                return simulate_mania(map, verified, expected, beatmap_max_combo);
            }
            _ => {}
        }
    }
    if map.mode != GameMode::Osu
        || expected.mode != 0
        || (expected.mods & MOD_AUTOPILOT) != 0
        || total_objects == 0
        || verified.frames.is_empty()
    {
        // A non-standard-mode beatmap diff can only legitimately be played in
        // its own mode. osu!standard diffs are the exception: they convert to
        // every other mode. Anything else is a cross-mode submission (raw
        // LZMA frames carry no mode byte to cross-check) and must not be
        // accepted even as structural_only history.
        let map_mode: u8 = match map.mode {
            GameMode::Osu => 0,
            GameMode::Taiko => 1,
            GameMode::Catch => 2,
            GameMode::Mania => 3,
        };
        if map_mode != 0 && map_mode != expected.mode {
            return Err(ReplayError::SimulationMismatch(
                "submitted mode does not match beatmap mode",
            ));
        }
        return Ok(ReplaySimulationResult {
            tier: ReplayVerificationTier::StructuralOnly,
            simulated_300: 0,
            simulated_100: 0,
            simulated_50: 0,
            simulated_miss: 0,
            simulated_combo: 0,
            achievable_combo_upper: beatmap_max_combo,
            simulated_accuracy: 0.0,
            simulated_score: 0,
            score_upper_bound: i64::MAX,
            circles_simulated: 0,
            sliders_simulated: 0,
            slider_ticks_hit: 0,
            slider_ticks_total: 0,
            slider_repeats_hit: 0,
            slider_repeats_total: 0,
            spinners_simulated: 0,
            total_objects,
            note: "simulation skipped for converted beatmap, autopilot, or empty object list",
            object_time_span_ms: None,
        });
    }

    let attrs = map.attributes().mods(expected.mods).build();
    let cs = f64::from(attrs.cs());
    // Unstacked base circle radius plus modest stack-offset tolerance (stack leniency shifts stacked notes).
    let effective_radius = (54.4 - 4.48 * cs).max(8.0) + 8.0;
    let clock_rate = attrs.clock_rate().max(0.1);
    let hw = attrs.hit_windows();
    let w300 = hw.od_great.unwrap_or(50.0) * clock_rate;
    let w100 = hw.od_ok.unwrap_or(100.0) * clock_rate;
    let w50 = hw.od_meh.unwrap_or(150.0) * clock_rate;

    let is_hr = (expected.mods & MOD_HR) != 0;
    let is_relax = (expected.mods & MOD_RELAX) != 0;
    let is_spun_out = (expected.mods & MOD_SO) != 0;

    let mut frames = verified.frames.clone();
    frames.sort_by_key(|f| f.time_ms);

    let mut clicks: Vec<ClickEvent> = Vec::new();
    if !is_relax {
        let mut prev_mask = 0u32;
        for f in &frames {
            let cur_mask = f.keys & CLICK_KEY_MASK;
            if (!prev_mask & cur_mask) != 0 {
                clicks.push(ClickEvent {
                    time_ms: f.time_ms as f64,
                    x: f.x,
                    y: f.y,
                    used: false,
                });
            }
            prev_mask = cur_mask;
        }
        if expected.passed && total_objects >= 10 && clicks.is_empty() {
            return Err(ReplayError::SimulationMismatch(
                "no key press edges recorded in non-relax replay",
            ));
        }
    }

    let diff_mult = map_difficulty_multiplier(map);
    let mod_mult = mod_score_multiplier(expected.mods);

    let mut sim_300 = 0usize;
    let mut sim_100 = 0usize;
    let mut sim_50 = 0usize;
    let mut sim_miss = 0usize;
    let mut cur_combo = 0u32;
    let mut max_combo = 0u32;
    let mut sim_score: i64 = 0;

    let mut circles_simulated = 0usize;
    let mut sliders_simulated = 0usize;
    let mut slider_ticks_hit = 0usize;
    let mut slider_ticks_total = 0usize;
    let mut slider_repeats_hit = 0usize;
    let mut slider_repeats_total = 0usize;
    let mut spinners_simulated = 0usize;

    let mut search_from = 0usize;
    let mut curve_bufs = CurveBuffers::default();
    let mut ticks_buf = Vec::new();

    for obj in &map.hit_objects {
        let obj_origin = Pos::new(obj.pos.x, if is_hr { 384.0 - obj.pos.y } else { obj.pos.y });

        match &obj.kind {
            HitObjectKind::Circle => {
                circles_simulated += 1;
                let obj_x = f64::from(obj_origin.x);
                let obj_y = f64::from(obj_origin.y);
                let hit_dt: Option<f64> = if !is_relax {
                    let min_t = obj.start_time - w50;
                    let max_t = obj.start_time + w50;
                    while search_from < clicks.len() && clicks[search_from].time_ms < min_t {
                        search_from += 1;
                    }
                    let mut matched_idx = None;
                    for (idx, c) in clicks.iter().enumerate().skip(search_from) {
                        if c.time_ms > max_t {
                            break;
                        }
                        if c.used {
                            continue;
                        }
                        if (f64::from(c.x) - obj_x).hypot(f64::from(c.y) - obj_y)
                            <= effective_radius
                        {
                            matched_idx = Some(idx);
                            break;
                        }
                    }
                    matched_idx.map(|idx| {
                        clicks[idx].used = true;
                        (clicks[idx].time_ms - obj.start_time).abs()
                    })
                } else {
                    let (ix, iy) = interp_cursor(&frames, obj.start_time);
                    if (f64::from(ix) - obj_x).hypot(f64::from(iy) - obj_y) <= effective_radius {
                        Some(0.0)
                    } else {
                        let lo =
                            frames.partition_point(|f| (f.time_ms as f64) < obj.start_time - w50);
                        let hi =
                            frames.partition_point(|f| (f.time_ms as f64) <= obj.start_time + w50);
                        let mut best: Option<f64> = None;
                        for f in &frames[lo..hi] {
                            if (f64::from(f.x) - obj_x).hypot(f64::from(f.y) - obj_y)
                                <= effective_radius
                            {
                                let adt = (f.time_ms as f64 - obj.start_time).abs();
                                best = Some(best.map_or(adt, |c| c.min(adt)));
                            }
                        }
                        best
                    }
                };

                if let Some(adt) = hit_dt {
                    let val: i64 = if adt <= w300 {
                        sim_300 += 1;
                        300
                    } else if adt <= w100 {
                        sim_100 += 1;
                        100
                    } else {
                        sim_50 += 1;
                        50
                    };
                    let combo_mult = cur_combo as f64;
                    sim_score += val
                        + ((val as f64 * combo_mult * diff_mult * mod_mult) / 25.0).round() as i64;
                    cur_combo += 1;
                    max_combo = max_combo.max(cur_combo);
                } else {
                    sim_miss += 1;
                    cur_combo = 0;
                }
            }
            HitObjectKind::Slider(slider) => {
                sliders_simulated += 1;
                let s_out = eval_slider(
                    map,
                    obj.start_time,
                    obj_origin,
                    slider,
                    is_hr,
                    is_relax,
                    effective_radius,
                    w50,
                    &frames,
                    &mut clicks,
                    &mut search_from,
                    &mut curve_bufs,
                    &mut ticks_buf,
                );
                slider_ticks_total += s_out.ticks_total;
                slider_ticks_hit += s_out.ticks_hit;
                slider_repeats_total += s_out.repeats_total;
                slider_repeats_hit += s_out.repeats_hit;

                sim_score += s_out.raw_slider_pts;
                if s_out.combo_breaks == 0 {
                    cur_combo += s_out.parts_total as u32;
                    max_combo = max_combo.max(cur_combo);
                } else {
                    max_combo = max_combo.max(cur_combo.max(s_out.max_combo_inside));
                    cur_combo = s_out.combo_added_end;
                }

                match s_out.judgment_value {
                    300 => sim_300 += 1,
                    100 => sim_100 += 1,
                    50 => sim_50 += 1,
                    _ => sim_miss += 1,
                }
                if s_out.judgment_value > 0 {
                    let combo_mult = cur_combo.saturating_sub(1) as f64;
                    sim_score += s_out.judgment_value
                        + ((s_out.judgment_value as f64 * combo_mult * diff_mult * mod_mult) / 25.0)
                            .round() as i64;
                }
            }
            HitObjectKind::Spinner(rosu_pp::model::hit_object::Spinner { duration })
            | HitObjectKind::Hold(rosu_pp::model::hit_object::HoldNote { duration }) => {
                spinners_simulated += 1;
                let (cleared, bonus_spins) = eval_spinner(
                    &frames,
                    obj.start_time,
                    *duration,
                    f64::from(attrs.od()),
                    is_relax,
                    is_spun_out,
                );
                if cleared {
                    sim_300 += 1;
                    let combo_mult = cur_combo as f64;
                    sim_score += 300
                        + ((300.0 * combo_mult * diff_mult * mod_mult) / 25.0).round() as i64
                        + (bonus_spins as i64 * 1100);
                    cur_combo += 1;
                    max_combo = max_combo.max(cur_combo);
                } else {
                    sim_miss += 1;
                    cur_combo = 0;
                }
            }
        }
    }

    let hit_slack = (total_objects / 25).max(1);
    let combo_slack = ((beatmap_max_combo as usize) / 25).max(2) as u32;
    let achievable_combo_upper = max_combo.saturating_add(combo_slack);

    let sim_hits_upper = sim_300 + sim_100 + sim_50 + hit_slack;
    let max_possible_300 = (sim_300 + hit_slack).min(total_objects);
    let upper_100 = sim_100.min(total_objects.saturating_sub(max_possible_300));
    let upper_50 = sim_50.min(total_objects.saturating_sub(max_possible_300 + upper_100));
    let simulated_accuracy = if total_objects > 0 {
        ((300 * max_possible_300 + 100 * upper_100 + 50 * upper_50) as f64
            / (300.0 * total_objects as f64))
            * 100.0
    } else {
        100.0
    };

    let exact_acc = if total_objects > 0 {
        ((300 * sim_300 + 100 * sim_100 + 50 * sim_50) as f64 / (300.0 * total_objects as f64))
            * 100.0
    } else {
        100.0
    };

    // Conservative ScoreV1 upper bound allowing difficulty/spinner/slider-tail slack.
    let score_upper_bound =
        ((sim_score as f64) * 1.65 + (spinners_simulated as f64 * 250_000.0) + 10_000.0) as i64;

    if expected.passed {
        let claimed_hits =
            expected.count_300 as usize + expected.count_100 as usize + expected.count_50 as usize;
        if claimed_hits > sim_hits_upper {
            return Err(ReplayError::SimulationMismatch(
                "claimed hits exceed simulated beatmap hits",
            ));
        }

        if (expected.max_combo as u32) > achievable_combo_upper {
            return Err(ReplayError::SimulationMismatch(
                "claimed max_combo exceeds simulated achievable combo",
            ));
        }

        let claimed_total = claimed_hits + expected.count_miss as usize;
        if claimed_total > 0 {
            let claimed_acc = ((300 * expected.count_300 as usize
                + 100 * expected.count_100 as usize
                + 50 * expected.count_50 as usize) as f64
                / (300.0 * claimed_total as f64))
                * 100.0;
            if claimed_acc > simulated_accuracy + 8.0 {
                return Err(ReplayError::SimulationMismatch(
                    "claimed accuracy exceeds simulated hit windows",
                ));
            }
        }

        if i64::from(expected.score) > score_upper_bound {
            return Err(ReplayError::SimulationMismatch(
                "claimed score exceeds theoretical ScoreV1 upper bound",
            ));
        }
    }

    let tier = if is_relax {
        ReplayVerificationTier::CursorSimulated
    } else {
        ReplayVerificationTier::SimulatedVerified
    };

    Ok(ReplaySimulationResult {
        tier,
        simulated_300: sim_300,
        simulated_100: sim_100,
        simulated_50: sim_50,
        simulated_miss: sim_miss,
        simulated_combo: max_combo,
        achievable_combo_upper,
        simulated_accuracy: exact_acc,
        simulated_score: sim_score,
        score_upper_bound,
        circles_simulated,
        sliders_simulated,
        slider_ticks_hit,
        slider_ticks_total,
        slider_repeats_hit,
        slider_repeats_total,
        spinners_simulated,
        total_objects,
        object_time_span_ms: beatmap_object_time_span(map),
        note: if is_relax {
            "relax cursor reachability and slider follow verified against .osu"
        } else {
            "circles, slider ticks/repeats, spinners, OD hit windows, combo, and ScoreV1 verified against .osu"
        },
    })
}
