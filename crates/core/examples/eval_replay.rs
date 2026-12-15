use std::path::Path;

use osu_aio_core::{
    calculate_pp_from_file, simulate_replay_against_beatmap, verify_replay_payload,
    ExpectedReplayMeta,
};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 12 {
        eprintln!(
            "Usage: eval_replay <osr_path> <osu_path> <md5> <score> <combo> <c300> <c100> <c50> <cgeki> <ckatu> <cmiss> <mods>"
        );
        std::process::exit(2);
    }

    let osr_bytes = std::fs::read(&args[1]).expect("read replay");
    let osu_path = Path::new(&args[2]);
    let expected = ExpectedReplayMeta {
        beatmap_md5: &args[3],
        username: "EvalPlayer",
        mode: 0,
        score: args[4].parse().expect("score"),
        max_combo: args[5].parse().expect("combo"),
        count_300: args[6].parse().expect("c300"),
        count_100: args[7].parse().expect("c100"),
        count_50: args[8].parse().expect("c50"),
        count_geki: args[9].parse().expect("geki"),
        count_katu: args[10].parse().expect("katu"),
        count_miss: args[11].parse().expect("miss"),
        mods: args.get(12).and_then(|s| s.parse().ok()).unwrap_or(0),
        passed: true,
    };

    let verified = verify_replay_payload(&osr_bytes, &expected).expect("replay verify");
    let total = f64::from(
        expected.count_300 + expected.count_100 + expected.count_50 + expected.count_miss,
    );
    let acc = ((300.0 * f64::from(expected.count_300)
        + 100.0 * f64::from(expected.count_100)
        + 50.0 * f64::from(expected.count_50))
        / (300.0 * total))
        * 100.0;
    let pp_summary = calculate_pp_from_file(
        osu_path,
        expected.mods,
        u32::from(expected.max_combo),
        acc,
        u32::from(expected.count_miss),
    )
    .expect("pp calculation");

    let sim = simulate_replay_against_beatmap(&verified, osu_path, &expected, pp_summary.max_combo)
        .expect("replay simulation");

    println!(
        "frames={} duration_ms={} had_osr_header={} stars={:.2} pp={:.2} tier={} circles={} sliders={} (ticks={}/{}, repeats={}/{}) spinners={} sim_hits={}/{}/{}/{} sim_combo={} achievable_combo_upper={} sim_acc={:.2}% sim_score={} upper={}",
        verified.frame_count,
        verified.duration_ms,
        verified.had_osr_header,
        pp_summary.stars,
        pp_summary.pp,
        sim.tier.as_str(),
        sim.circles_simulated,
        sim.sliders_simulated,
        sim.slider_ticks_hit,
        sim.slider_ticks_total,
        sim.slider_repeats_hit,
        sim.slider_repeats_total,
        sim.spinners_simulated,
        sim.simulated_300,
        sim.simulated_100,
        sim.simulated_50,
        sim.simulated_miss,
        sim.simulated_combo,
        sim.achievable_combo_upper,
        sim.simulated_accuracy,
        sim.simulated_score,
        sim.score_upper_bound,
    );
}
