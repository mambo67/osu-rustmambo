use super::osr::write_osu_string;
use super::*;
use std::io::BufReader;

fn compress_frames(frames: &str) -> Vec<u8> {
    let mut out = Vec::new();
    lzma_rs::lzma_compress(&mut BufReader::new(frames.as_bytes()), &mut out).unwrap();
    out
}

fn build_osr(md5: &str, player: &str, mods: u32, score: i32, combo: u16, lzma: &[u8]) -> Vec<u8> {
    let mut b = Vec::new();
    b.push(0); // mode 0
    b.extend_from_slice(&20250101_i32.to_le_bytes());
    write_osu_string(&mut b, md5);
    write_osu_string(&mut b, player);
    write_osu_string(&mut b, "0123456789abcdef0123456789abcdef");
    b.extend_from_slice(&150_u16.to_le_bytes()); // 300
    b.extend_from_slice(&10_u16.to_le_bytes()); // 100
    b.extend_from_slice(&0_u16.to_le_bytes()); // 50
    b.extend_from_slice(&20_u16.to_le_bytes()); // geki
    b.extend_from_slice(&5_u16.to_le_bytes()); // katu
    b.extend_from_slice(&1_u16.to_le_bytes()); // miss
    b.extend_from_slice(&score.to_le_bytes());
    b.extend_from_slice(&combo.to_le_bytes());
    b.push(0); // perfect
    b.extend_from_slice(&mods.to_le_bytes());
    write_osu_string(&mut b, ""); // life_bar
    b.extend_from_slice(&0_i64.to_le_bytes()); // timestamp
    b.extend_from_slice(&(lzma.len() as i32).to_le_bytes());
    b.extend_from_slice(lzma);
    b.extend_from_slice(&0_i64.to_le_bytes());
    b
}

fn sample_meta() -> ExpectedReplayMeta<'static> {
    ExpectedReplayMeta {
        beatmap_md5: "233f55099932d0696a3ef192041bc30d",
        username: "SamplePlayer",
        mode: 0,
        score: 500_000,
        max_combo: 200,
        count_300: 150,
        count_100: 10,
        count_50: 0,
        count_geki: 20,
        count_katu: 5,
        count_miss: 1,
        mods: 24,
        passed: true,
    }
}

#[test]
fn accepts_valid_raw_lzma_frames() {
    let frames = "100|256|192|0,16|260|195|1,16|265|200|0,16|270|205|2,16|275|210|0,-12345|0|0|999";
    let lzma = compress_frames(frames);
    let res = verify_replay_payload(&lzma, &sample_meta()).unwrap();
    assert!(!res.had_osr_header);
    assert_eq!(res.frame_count, 5);
    assert_eq!(res.duration_ms, 164);
}

#[test]
fn accepts_and_cross_checks_full_osr() {
    let frames = "100|256|192|0,16|260|195|1,16|265|200|0,16|270|205|2,16|275|210|0,-12345|0|0|999";
    let lzma = compress_frames(frames);
    let osr = build_osr(
        "233f55099932d0696a3ef192041bc30d",
        "SamplePlayer",
        24,
        500_000,
        200,
        &lzma,
    );
    let res = verify_replay_payload(&osr, &sample_meta()).unwrap();
    assert!(res.had_osr_header);
    assert_eq!(res.raw_lzma_bytes, lzma);

    // Mismatched beatmap MD5, player, or mods must be rejected
    let bad_md5 = build_osr(
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        "SamplePlayer",
        24,
        500_000,
        200,
        &lzma,
    );
    assert!(matches!(
        verify_replay_payload(&bad_md5, &sample_meta()),
        Err(ReplayError::HeaderMismatch("beatmap_md5"))
    ));

    let bad_player = build_osr(
        "233f55099932d0696a3ef192041bc30d",
        "Impostor",
        24,
        500_000,
        200,
        &lzma,
    );
    assert!(matches!(
        verify_replay_payload(&bad_player, &sample_meta()),
        Err(ReplayError::HeaderMismatch("player_name"))
    ));

    let bad_mods = build_osr(
        "233f55099932d0696a3ef192041bc30d",
        "SamplePlayer",
        0,
        500_000,
        200,
        &lzma,
    );
    assert!(matches!(
        verify_replay_payload(&bad_mods, &sample_meta()),
        Err(ReplayError::HeaderMismatch("mods"))
    ));
}

#[test]
fn rejects_fake_or_malformed_replay() {
    assert!(matches!(
        verify_replay_payload(b"this is fake 20-byte junk", &sample_meta()),
        Err(ReplayError::InvalidLzma)
    ));

    let bad_frames = compress_frames("not_a_valid_frame_format");
    assert!(matches!(
        verify_replay_payload(&bad_frames, &sample_meta()),
        Err(ReplayError::MalformedFrames)
    ));
}

fn write_sample_osu_map(path: &std::path::Path) {
    let osu = "osu file format v14\n\n\
[General]\nMode: 0\n\n\
[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n\
[TimingPoints]\n0,500,4,1,0,100,1,0\n\n\
[HitObjects]\n\
100,100,1000,1,0,0:0:0:0:\n\
200,100,1500,1,0,0:0:0:0:\n\
300,100,2000,1,0,0:0:0:0:\n\
400,100,2500,1,0,0:0:0:0:\n\
100,200,3000,1,0,0:0:0:0:\n\
200,200,3500,1,0,0:0:0:0:\n\
300,200,4000,1,0,0:0:0:0:\n\
400,200,4500,1,0,0:0:0:0:\n\
100,300,5000,1,0,0:0:0:0:\n\
200,300,5500,1,0,0:0:0:0:\n";
    std::fs::write(path, osu).unwrap();
}

fn build_valid_10_circle_frames() -> String {
    // Intro negative skip frame followed by exact cursor + click edges on all 10 circles.
    "0|256|192|0,-100|256|192|0,\
         1100|100|100|1,50|100|100|0,\
         450|200|100|2,50|200|100|0,\
         450|300|100|1,50|300|100|0,\
         450|400|100|2,50|400|100|0,\
         450|100|200|1,50|100|200|0,\
         450|200|200|2,50|200|200|0,\
         450|300|200|1,50|300|200|0,\
         450|400|200|2,50|400|200|0,\
         450|100|300|1,50|100|300|0,\
         450|200|300|2,50|200|300|0,\
         -12345|0|0|123"
        .to_string()
}

#[test]
fn simulates_genuine_and_rejects_spoofed_replays_against_osu() {
    let tmp_osu = std::env::temp_dir().join("osu_sim_test_10obj.osu");
    write_sample_osu_map(&tmp_osu);

    let lzma = compress_frames(&build_valid_10_circle_frames());
    let expected_fc = ExpectedReplayMeta {
        beatmap_md5: "00112233445566778899aabbccddeeff",
        username: "SamplePlayer",
        mode: 0,
        score: 12_000,
        max_combo: 10,
        count_300: 10,
        count_100: 0,
        count_50: 0,
        count_geki: 2,
        count_katu: 0,
        count_miss: 0,
        mods: 0,
        passed: true,
    };
    let verified = verify_replay_payload(&lzma, &expected_fc).unwrap();
    let sim = simulate_replay_against_beatmap(&verified, &tmp_osu, &expected_fc, 10).unwrap();
    assert_eq!(sim.tier, ReplayVerificationTier::SimulatedVerified);
    assert_eq!(sim.simulated_300, 10);
    assert_eq!(sim.simulated_miss, 0);

    // Relax mode classifies as CursorSimulated (not full SimulatedVerified).
    let relax_frames = build_valid_10_circle_frames()
        .replace("|1,", "|0,")
        .replace("|2,", "|0,");
    let relax_lzma = compress_frames(&relax_frames);
    let mut relax_meta = expected_fc.clone();
    relax_meta.mods = MOD_RELAX;
    relax_meta.score = 3_000;
    let v_relax = verify_replay_payload(&relax_lzma, &relax_meta).unwrap();
    let sim_relax = simulate_replay_against_beatmap(&v_relax, &tmp_osu, &relax_meta, 10).unwrap();
    assert_eq!(sim_relax.tier, ReplayVerificationTier::CursorSimulated);
    assert!(crate::models::is_score_rx_ranking_eligible(
        0,
        2,
        MOD_RELAX.into(),
        sim_relax.tier.as_str()
    ));
    assert!(!crate::models::is_score_ranking_eligible(
        0,
        2,
        MOD_RELAX.into(),
        sim_relax.tier.as_str()
    ));

    // Normal play with zero click edges must be rejected!
    let err_noclick = simulate_replay_against_beatmap(&v_relax, &tmp_osu, &expected_fc, 10);
    assert!(matches!(
        err_noclick,
        Err(ReplayError::SimulationMismatch(_))
    ));

    // Replay whose cursor stays far away from circles must reject claimed FC!
    let wrong_cursor = compress_frames(
        "1000|10|10|1,50|10|10|0,450|10|10|1,50|10|10|0,450|10|10|1,50|10|10|0,-12345|0|0|1",
    );
    let v_wrong = verify_replay_payload(&wrong_cursor, &expected_fc).unwrap();
    let err_wrong = simulate_replay_against_beatmap(&v_wrong, &tmp_osu, &expected_fc, 10);
    assert!(matches!(err_wrong, Err(ReplayError::SimulationMismatch(_))));

    let _ = std::fs::remove_file(&tmp_osu);
}

fn write_mixed_nomod_osu_map(path: &std::path::Path) {
    // 2 circles + 1 linear slider with ticks + 1 repeat slider + 1 spinner.
    // beat_len=500ms, SliderMultiplier=1.4, SliderTickRate=2 -> 140 px/500ms, ticks every 250ms.
    let osu = "osu file format v14\n\n\
[General]\nMode: 0\n\n\
[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:2\n\n\
[TimingPoints]\n0,500,4,1,0,100,1,0\n\n\
[HitObjects]\n\
100,100,1000,1,0,0:0:0:0:\n\
200,100,1500,1,0,0:0:0:0:\n\
100,200,2000,2,0,L|380:200,1,280\n\
100,300,3500,2,0,L|240:300,2,140\n\
256,192,5000,8,0,6200,0:0:0:0:\n";
    std::fs::write(path, osu).unwrap();
}

fn build_mixed_nomod_frames(miss_repeat_slider: bool) -> String {
    let mut pts: Vec<(i64, f32, f32, u32)> = vec![
        (0, 256.0, 192.0, 0),
        (950, 100.0, 100.0, 0),
        (1000, 100.0, 100.0, 1),
        (1040, 100.0, 100.0, 0),
        (1450, 200.0, 100.0, 0),
        (1500, 200.0, 100.0, 2),
        (1540, 200.0, 100.0, 0),
        // Slider 1: t=2000..3000 from (100,200) -> (380,200)
        (1960, 100.0, 200.0, 0),
        (2000, 100.0, 200.0, 1),
        (2250, 170.0, 200.0, 1),
        (2500, 240.0, 200.0, 1),
        (2750, 310.0, 200.0, 1),
        (2964, 370.0, 200.0, 1),
        (3010, 380.0, 200.0, 0),
    ];

    // Slider 2: t=3500..4500, (100,300) -> (240,300) -> (100,300)
    if !miss_repeat_slider {
        pts.extend_from_slice(&[
            (3460, 100.0, 300.0, 0),
            (3500, 100.0, 300.0, 1),
            (3750, 170.0, 300.0, 1),
            (4000, 240.0, 300.0, 1), // Repeat turnaround
            (4250, 170.0, 300.0, 1),
            (4464, 110.0, 300.0, 1), // LastTick
            (4510, 100.0, 300.0, 0),
        ]);
    } else {
        // Hits head only, then moves cursor far outside follow circle & drops key
        pts.extend_from_slice(&[
            (3460, 100.0, 300.0, 0),
            (3500, 100.0, 300.0, 1),
            (3600, 480.0, 50.0, 0),
            (4464, 480.0, 50.0, 0),
        ]);
    }

    // Spinner: t=5000..6200, 6 rotations at ~5 RPS (step 20ms)
    let mut t = 5000;
    let mut step = 0usize;
    while t <= 6200 {
        let angle = (step as f64) * 0.6;
        let sx = 256.0 + 60.0 * angle.cos() as f32;
        let sy = 192.0 + 60.0 * angle.sin() as f32;
        pts.push((t, sx, sy, 1));
        t += 20;
        step += 1;
    }
    pts.push((6220, 256.0, 192.0, 0));

    encode_frame_sequence(&pts, 555)
}

fn encode_frame_sequence(pts: &[(i64, f32, f32, u32)], seed: i64) -> String {
    let mut out = String::new();
    let mut prev_t = 0i64;
    for (abs_t, x, y, k) in pts {
        let dt = abs_t - prev_t;
        prev_t = *abs_t;
        out.push_str(&format!("{dt}|{x:.2}|{y:.2}|{k},"));
    }
    out.push_str(&format!("-12345|0|0|{seed}"));
    out
}

#[test]
fn simulates_nomod_circles_sliders_ticks_repeats_and_spinners() {
    let tmp_osu = std::env::temp_dir().join("osu_sim_mixed_nomod.osu");
    write_mixed_nomod_osu_map(&tmp_osu);

    let pp_check = crate::pp::calculate_pp_from_file(&tmp_osu, 0, 13, 100.0, 0).unwrap();
    assert_eq!(pp_check.max_combo, 13);

    // First verify genuine No-Mod FC across all object types
    let raw_lzma = compress_frames(&build_mixed_nomod_frames(false));
    let meta_fc = ExpectedReplayMeta {
        beatmap_md5: "11223344556677889900aabbccddeeff",
        username: "NomodTester",
        mode: 0,
        score: 14_000,
        max_combo: 13,
        count_300: 5,
        count_100: 0,
        count_50: 0,
        count_geki: 2,
        count_katu: 0,
        count_miss: 0,
        mods: 0,
        passed: true,
    };
    let verified = verify_replay_payload(&raw_lzma, &meta_fc).unwrap();
    let sim =
        simulate_replay_against_beatmap(&verified, &tmp_osu, &meta_fc, pp_check.max_combo).unwrap();
    assert_eq!(sim.tier, ReplayVerificationTier::SimulatedVerified);
    assert_eq!(sim.circles_simulated, 2);
    assert_eq!(sim.sliders_simulated, 2);
    assert_eq!(sim.spinners_simulated, 1);
    assert_eq!(sim.slider_ticks_total, 5);
    assert_eq!(sim.slider_ticks_hit, 5);
    assert_eq!(sim.slider_repeats_total, 1);
    assert_eq!(sim.slider_repeats_hit, 1);
    assert_eq!(sim.simulated_300, 5);
    assert_eq!(sim.simulated_miss, 0);
    assert_eq!(sim.simulated_combo, 13);
    assert!((sim.simulated_accuracy - 100.0).abs() < 0.01);
    assert!(sim.simulated_score > 0 && sim.simulated_score <= sim.score_upper_bound);

    // Missing slider repeat + ticks breaks combo: claiming FC combo 13 must fail!
    let dropped_lzma = compress_frames(&build_mixed_nomod_frames(true));
    let v_dropped = verify_replay_payload(&dropped_lzma, &meta_fc).unwrap();
    let err_combo =
        simulate_replay_against_beatmap(&v_dropped, &tmp_osu, &meta_fc, pp_check.max_combo);
    assert!(matches!(
        err_combo,
        Err(ReplayError::SimulationMismatch(
            "claimed max_combo exceeds simulated achievable combo"
        ))
    ));

    // Inflated ScoreV1 value must be rejected!
    let mut inflated_meta = meta_fc.clone();
    inflated_meta.score = 9_999_999;
    let err_score =
        simulate_replay_against_beatmap(&verified, &tmp_osu, &inflated_meta, pp_check.max_combo);
    assert!(matches!(
        err_score,
        Err(ReplayError::SimulationMismatch(
            "claimed score exceeds theoretical ScoreV1 upper bound"
        ))
    ));

    // Unsupported mode (Taiko = 1) must fall back to StructuralOnly, never SimulatedVerified
    let mut taiko_meta = meta_fc.clone();
    taiko_meta.mode = 1;
    let sim_taiko =
        simulate_replay_against_beatmap(&verified, &tmp_osu, &taiko_meta, pp_check.max_combo)
            .unwrap();
    assert_eq!(sim_taiko.tier, ReplayVerificationTier::StructuralOnly);

    let _ = std::fs::remove_file(&tmp_osu);
}

#[test]
fn simulates_high_score_relax_replay_without_false_score_bound_rejection() {
    // Generate a 70-circle map where real ScoreV1 combo scaling pushes total score > 100k.
    let mut osu = String::from(
            "osu file format v14\n\n[General]\nMode: 0\n\n[Metadata]\nTitle:RxHighScore\nArtist:QA\nVersion:Insane\n\n[Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n[TimingPoints]\n0,500,4,2,0,100,1,0\n\n[HitObjects]\n",
        );
    let mut pts = Vec::new();
    for i in 0..70_i64 {
        let t = 1000 + i * 250;
        osu.push_str(&format!("256,192,{t},1,0,0:0:0:0:\n"));
        pts.push((t, 256.0_f32, 192.0_f32, 0_u32));
    }
    let tmp_osu = std::env::temp_dir().join("osu_sim_rx_highscore.osu");
    std::fs::write(&tmp_osu, osu).unwrap();

    let pp_check = crate::pp::calculate_pp_from_file(&tmp_osu, MOD_RELAX, 70, 100.0, 0).unwrap();
    assert!(pp_check.pp > 0.0, "rosu-pp must calculate Relax PP > 0");

    let raw_lzma = compress_frames(&encode_frame_sequence(&pts, 777));
    let meta_rx = ExpectedReplayMeta {
        beatmap_md5: "11223344556677889900aabbccddeeff",
        username: "RxTester",
        mode: 0,
        score: 21_000,
        max_combo: 70,
        count_300: 70,
        count_100: 0,
        count_50: 0,
        count_geki: 14,
        count_katu: 0,
        count_miss: 0,
        mods: MOD_RELAX,
        passed: true,
    };
    let verified = verify_replay_payload(&raw_lzma, &meta_rx).unwrap();
    let sim =
        simulate_replay_against_beatmap(&verified, &tmp_osu, &meta_rx, pp_check.max_combo).unwrap();
    assert_eq!(sim.tier, ReplayVerificationTier::CursorSimulated);
    assert_eq!(sim.simulated_score, 21_000);
    assert!(
            sim.score_upper_bound >= 21_000 && sim.score_upper_bound < 60_000,
            "Relax ScoreV1 simulation must keep real client 0.0 mod multiplier (sim_score={}, upper={})",
            sim.simulated_score,
            sim.score_upper_bound
        );

    let mut spoofed = meta_rx.clone();
    spoofed.score = 120_000;
    let err_spoof =
        simulate_replay_against_beatmap(&verified, &tmp_osu, &spoofed, pp_check.max_combo);
    assert!(matches!(
        err_spoof,
        Err(ReplayError::SimulationMismatch(
            "claimed score exceeds theoretical ScoreV1 upper bound"
        ))
    ));

    let _ = std::fs::remove_file(&tmp_osu);
}

#[test]
fn osr_header_mode_byte_is_checked_for_subsidiary_modes() {
    let frames = "100|256|192|0,16|260|195|1,16|265|200|0,16|270|205|2,16|275|210|0,-12345|0|0|999";
    let lzma = compress_frames(frames);
    let osr_std_byte = build_osr(
        "233f55099932d0696a3ef192041bc30d",
        "SamplePlayer",
        24,
        500_000,
        200,
        &lzma,
    );

    // A Taiko (mode 1) submission carrying a standard-mode (0) `.osr`
    // header must be rejected on the mode byte alone.
    let mut taiko_meta = sample_meta();
    taiko_meta.mode = 1;
    assert!(matches!(
        verify_replay_payload(&osr_std_byte, &taiko_meta),
        Err(ReplayError::HeaderMismatch("mode"))
    ));

    // The same payload with the mode byte corrected to Taiko verifies.
    let mut taiko_osr = osr_std_byte.clone();
    taiko_osr[0] = 1;
    let verified = verify_replay_payload(&taiko_osr, &taiko_meta).unwrap();
    assert!(verified.had_osr_header);

    // ...but a Catch (mode 2) header submitted as Taiko must not pass,
    // and neither must a Mania (3) header submitted as standard (0).
    let mut catch_osr = osr_std_byte.clone();
    catch_osr[0] = 2;
    assert!(matches!(
        verify_replay_payload(&catch_osr, &taiko_meta),
        Err(ReplayError::HeaderMismatch("mode"))
    ));
    let mut mania_osr = osr_std_byte;
    mania_osr[0] = 3;
    assert!(matches!(
        verify_replay_payload(&mania_osr, &sample_meta()),
        Err(ReplayError::HeaderMismatch("mode"))
    ));
}

#[test]
fn simulate_rejects_nonstandard_map_submitted_under_wrong_mode() {
    // Raw LZMA frames carry no mode byte, so the `.osu` difficulty mode is
    // the remaining binding: a Taiko diff submitted as Catch/standard
    // must be rejected instead of passing as structural_only.
    let taiko_osu_path = std::env::temp_dir().join("osu_sim_taiko_crossmode.osu");
    std::fs::write(
            &taiko_osu_path,
            "osu file format v14\n\n\
             [General]\nMode: 1\n\n\
             [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\n\
             [TimingPoints]\n0,500,4,1,0,100,1,0\n\n\
             [HitObjects]\n\
             256,192,1000,1,0,0:0:0:0:\n\
             256,192,1500,1,0,0:0:0:0:\n\
             256,192,2000,1,0,0:0:0:0:\n",
        )
        .unwrap();

    let frames = "0|0|0|0,1000|0|0|1,50|0|0|0,450|0|0|4,50|0|0|0,450|0|0|1,50|0|0|0,-12345|0|0|999";
    let raw_lzma = compress_frames(frames);
    let base_meta = ExpectedReplayMeta {
        beatmap_md5: "00112233445566778899aabbccddeeff",
        username: "SamplePlayer",
        mode: 1,
        score: 30_000,
        max_combo: 3,
        count_300: 3,
        count_100: 0,
        count_50: 0,
        count_geki: 0,
        count_katu: 0,
        count_miss: 0,
        mods: 0,
        passed: true,
    };
    let verified = verify_replay_payload(&raw_lzma, &base_meta).unwrap();

    // Correct mode: native Taiko diff with matching Don clicks verifies as SimulatedVerified.
    let sim = simulate_replay_against_beatmap(&verified, &taiko_osu_path, &base_meta, 3).unwrap();
    assert_eq!(sim.tier, ReplayVerificationTier::SimulatedVerified);

    // Wrong modes (Catch, then standard) are rejected outright.
    for wrong_mode in [2_u8, 0_u8] {
        let mut wrong_meta = base_meta.clone();
        wrong_meta.mode = wrong_mode;
        let v_wrong = verify_replay_payload(&raw_lzma, &wrong_meta).unwrap();
        assert!(
            matches!(
                simulate_replay_against_beatmap(&v_wrong, &taiko_osu_path, &wrong_meta, 3),
                Err(ReplayError::SimulationMismatch(
                    "submitted mode does not match beatmap mode"
                ))
            ),
            "mode={wrong_mode} on a Taiko diff must be rejected"
        );
    }

    // osu!standard diffs convert to subsidiary modes and stay structural.
    let std_osu_path = std::env::temp_dir().join("osu_sim_std_convert.osu");
    write_sample_osu_map(&std_osu_path);
    for mode in 1..=3 {
        let mut meta = base_meta.clone();
        meta.mode = mode;
        let converted = verify_replay_payload(&raw_lzma, &meta).unwrap();
        let sim = simulate_replay_against_beatmap(&converted, &std_osu_path, &meta, 10).unwrap();
        assert_eq!(sim.tier, ReplayVerificationTier::StructuralOnly);
        assert!(!crate::models::is_score_ranking_eligible(
            mode.into(),
            2,
            0,
            sim.tier.as_str()
        ));
        assert!(sim.object_time_span_ms.is_none());
        assert!(
            evaluate_replay_heuristics(&converted, 0, mode, true, sim.object_time_span_ms)
                .is_empty()
        );
    }

    let _ = std::fs::remove_file(&taiko_osu_path);
    let _ = std::fs::remove_file(&std_osu_path);
}

#[test]
fn heuristics_flag_and_clean() {
    let mk = |frames: Vec<ReplayFrame>| VerifiedReplay {
        raw_lzma_bytes: vec![],
        frame_count: frames.len(),
        duration_ms: 0,
        had_osr_header: false,
        frames,
    };
    let clean: Vec<_> = (0..100)
        .map(|i| ReplayFrame {
            time_ms: i * 16,
            x: 256.0,
            y: 192.0,
            keys: 0,
        })
        .collect();
    assert!(evaluate_replay_heuristics(&mk(clean), 0, 0, true, Some((0, 1500))).is_empty());
    let fast: Vec<_> = (0..100)
        .map(|i| ReplayFrame {
            time_ms: i,
            x: 256.0,
            y: 192.0,
            keys: 0,
        })
        .collect();
    assert!(evaluate_replay_heuristics(&mk(fast), 0, 0, false, None)
        .iter()
        .any(|f| f.flag_type == "timewarp_cadence"));
    let short: Vec<_> = (0..40)
        .map(|i| ReplayFrame {
            time_ms: i * 16,
            x: 256.0,
            y: 192.0,
            keys: 0,
        })
        .collect();
    assert!(
        evaluate_replay_heuristics(&mk(short), 0, 0, true, Some((0, 20000)))
            .iter()
            .any(|f| f.flag_type == "duration_shortfall")
    );
    let tele: Vec<_> = (0..40)
        .map(|i| ReplayFrame {
            time_ms: i * 2,
            x: if i % 2 == 0 { 0.0 } else { 500.0 },
            y: 192.0,
            keys: 0,
        })
        .collect();
    assert!(evaluate_replay_heuristics(&mk(tele), 0, 0, false, None)
        .iter()
        .any(|f| f.flag_type == "cursor_teleport"));
}

fn write_temp_mania_osu(tag: &str, objects: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "osu_aio_mania_{tag}_{}_{}.osu",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let body = format!(
        "osu file format v14\n\
         [General]\nMode: 3\n\
         [Metadata]\nTitle: Mania Test\nArtist: Test\nCreator: QA\nVersion: 4K\n\
         [Difficulty]\nHPDrainRate: 5\nCircleSize: 4\nOverallDifficulty: 8\nApproachRate: 5\n\
         [HitObjects]\n{objects}\n"
    );
    std::fs::write(&path, body).unwrap();
    path
}

#[test]
fn mania_4k_simulation_verifies_valid_replay_and_rejects_tampered() {
    // 4K columns: col 0 (x=64), col 1 (x=192), col 2 (x=320), col 3 (x=448), plus LN in col 0
    let path = write_temp_mania_osu(
        "valid",
        "64,192,1000,1,0,0:0:0:0:\n\
         192,192,1500,1,0,0:0:0:0:\n\
         320,192,2000,1,0,0:0:0:0:\n\
         448,192,2500,1,0,0:0:0:0:\n\
         64,192,3000,128,0,3500:0:0:0:0:",
    );
    let make_replay = |frames: Vec<ReplayFrame>| VerifiedReplay {
        raw_lzma_bytes: vec![],
        frame_count: frames.len(),
        duration_ms: 4000,
        had_osr_header: true,
        frames,
    };
    let meta = ExpectedReplayMeta {
        beatmap_md5: "0123456789abcdef0123456789abcdef",
        username: "ManiaQA",
        mode: 3,
        score: 900_000,
        max_combo: 5,
        count_300: 2,
        count_100: 0,
        count_50: 0,
        count_geki: 3,
        count_katu: 0,
        count_miss: 0,
        mods: 0,
        passed: true,
    };

    // Valid rising edges in cols 0..3 + held LN on col 0
    let valid_frames = vec![
        ReplayFrame {
            time_ms: 900,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1000,
            x: 1.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1100,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1500,
            x: 2.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1600,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2000,
            x: 4.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2100,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2500,
            x: 8.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2600,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 3000,
            x: 1.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 3400,
            x: 1.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 3600,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
    ];
    let sim = simulate_replay_against_beatmap(&make_replay(valid_frames), &path, &meta, 5)
        .expect("valid 4K replay must pass");
    assert_eq!(sim.tier, ReplayVerificationTier::SimulatedVerified);
    assert_eq!(sim.simulated_300, 5);
    assert_eq!(sim.simulated_miss, 0);

    // Tampered: only presses col 0 once while claiming count_geki=3 + count_300=2
    let bad_frames = vec![
        ReplayFrame {
            time_ms: 900,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1000,
            x: 1.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1100,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
    ];
    assert!(matches!(
        simulate_replay_against_beatmap(&make_replay(bad_frames), &path, &meta, 5),
        Err(ReplayError::SimulationMismatch(_))
    ));

    // Mirror mod flips col 0 -> col 3 (bit 8)
    let mut mirror_meta = meta.clone();
    mirror_meta.mods = 1 << 30;
    let mirror_frames = vec![
        ReplayFrame {
            time_ms: 900,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1000,
            x: 8.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1100,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1500,
            x: 4.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1600,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2000,
            x: 2.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2100,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2500,
            x: 1.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2600,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 3000,
            x: 8.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 3400,
            x: 8.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 3600,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
    ];
    let mirrored =
        simulate_replay_against_beatmap(&make_replay(mirror_frames), &path, &mirror_meta, 5)
            .expect("mirrored 4K replay must pass");
    assert_eq!(mirrored.tier, ReplayVerificationTier::SimulatedVerified);
    assert_eq!(mirrored.simulated_300, 5);

    // Relax/Autopilot Mania must NOT be marked SimulatedVerified
    let mut rx_meta = meta;
    rx_meta.mods = MOD_RELAX;
    let rx_res = simulate_replay_against_beatmap(
        &make_replay(vec![ReplayFrame {
            time_ms: 1000,
            x: 1.0,
            y: 0.0,
            keys: 0,
        }]),
        &path,
        &rx_meta,
        5,
    )
    .expect("relax mania falls back to structural_only");
    assert_eq!(rx_res.tier, ReplayVerificationTier::StructuralOnly);

    let _ = std::fs::remove_file(&path);
}

#[test]
fn parse_and_validate_frames_caps_frame_count() {
    let mut text = String::with_capacity(500_005 * 10);
    for _ in 0..=super::MAX_REPLAY_FRAMES {
        text.push_str("1|0|0|0,");
    }
    let err = super::osr::parse_and_validate_frames(&text).unwrap_err();
    assert!(matches!(err, ReplayError::TooManyFrames));
}

#[test]
fn mania_hold_note_check_handles_many_frames() {
    let path = std::env::temp_dir().join(format!(
        "osu_mania_hold_perf_{}.osu",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut osu = String::from(
        "osu file format v14\n\
         [General]\nMode: 3\n\
         [Difficulty]\nCircleSize:4\nOverallDifficulty:8\n\
         [HitObjects]\n",
    );
    for i in 0..10 {
        let t = 1000 + i * 500;
        let end = t + 200;
        osu.push_str(&format!("64,192,{t},128,0,{end}:0:0:0:0:\n"));
    }
    std::fs::write(&path, osu).unwrap();

    let mut frames = Vec::new();
    for i in 0..10 {
        let t = 1000 + i * 500;
        frames.push(ReplayFrame {
            time_ms: t,
            x: 1.0,
            y: 0.0,
            keys: 0,
        });
        frames.push(ReplayFrame {
            time_ms: t + 100,
            x: 1.0,
            y: 0.0,
            keys: 0,
        });
        frames.push(ReplayFrame {
            time_ms: t + 250,
            x: 0.0,
            y: 0.0,
            keys: 0,
        });
    }
    // Add 5,000 idle padding frames between holds to exercise binary search path.
    for k in 0..5_000 {
        frames.push(ReplayFrame {
            time_ms: 10_000 + k,
            x: 0.0,
            y: 0.0,
            keys: 0,
        });
    }
    let meta = ExpectedReplayMeta {
        beatmap_md5: "00000000000000000000000000000000",
        username: "ManiaHold",
        mode: 3,
        score: 1_000_000,
        max_combo: 10,
        count_300: 10,
        count_100: 0,
        count_50: 0,
        count_geki: 0,
        count_katu: 0,
        count_miss: 0,
        mods: 0,
        passed: true,
    };
    let replay = VerifiedReplay {
        raw_lzma_bytes: Vec::new(),
        frame_count: frames.len(),
        duration_ms: frames.last().map(|f| f.time_ms).unwrap_or(0),
        had_osr_header: false,
        frames,
    };
    let res = simulate_replay_against_beatmap(&replay, &path, &meta, 10)
        .expect("mania hold simulation should succeed");
    assert_eq!(res.tier, ReplayVerificationTier::SimulatedVerified);
    assert_eq!(res.simulated_300, 10);
    assert_eq!(res.simulated_miss, 0);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn taiko_simulation_verifies_don_kat_and_rejects_wrong_color_or_tampered() {
    let path = std::env::temp_dir().join(format!(
        "osu_aio_taiko_sim_{}_{}.osu",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    // 2 Don (hitsound 0), 2 Kat (hitsound 2 whistle + 8 clap), 1 drumroll slider, 1 swell spinner
    let osu = "osu file format v14\n\
        [General]\nMode: 1\n\
        [Metadata]\nTitle: Taiko Sim\nArtist: QA\nCreator: QA\nVersion: Oni\n\
        [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:5\nApproachRate:5\nSliderMultiplier:1.4\nSliderTickRate:1\n\
        [TimingPoints]\n0,500,4,1,0,100,1,0\n\
        [HitObjects]\n\
        256,192,1000,1,0,0:0:0:0:\n\
        256,192,1500,1,2,0:0:0:0:\n\
        256,192,2000,1,0,0:0:0:0:\n\
        256,192,2500,1,8,0:0:0:0:\n\
        256,192,3000,2,0,L|400:192,1,140\n\
        256,192,4000,8,0,4600,0:0:0:0:\n";
    std::fs::write(&path, osu).unwrap();

    let make_replay = |frames: Vec<ReplayFrame>| VerifiedReplay {
        raw_lzma_bytes: vec![],
        frame_count: frames.len(),
        duration_ms: 4800,
        had_osr_header: false,
        frames,
    };
    let meta = ExpectedReplayMeta {
        beatmap_md5: "0123456789abcdef0123456789abcdef",
        username: "TaikoQA",
        mode: 1,
        score: 50_000,
        max_combo: 4,
        count_300: 4,
        count_100: 0,
        count_50: 0,
        count_geki: 0,
        count_katu: 0,
        count_miss: 0,
        mods: 0,
        passed: true,
    };

    // Valid: Don (1), Kat (2), Don (4), Kat (8)
    let valid_frames = vec![
        ReplayFrame {
            time_ms: 0,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1000,
            x: 0.0,
            y: 0.0,
            keys: 1,
        },
        ReplayFrame {
            time_ms: 1050,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1500,
            x: 0.0,
            y: 0.0,
            keys: 2,
        },
        ReplayFrame {
            time_ms: 1550,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2000,
            x: 0.0,
            y: 0.0,
            keys: 4,
        },
        ReplayFrame {
            time_ms: 2050,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2500,
            x: 0.0,
            y: 0.0,
            keys: 8,
        },
        ReplayFrame {
            time_ms: 2550,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
    ];
    let sim = simulate_replay_against_beatmap(&make_replay(valid_frames), &path, &meta, 4)
        .expect("valid taiko replay must pass");
    assert_eq!(sim.tier, ReplayVerificationTier::SimulatedVerified);
    assert_eq!(sim.circles_simulated, 4);
    assert_eq!(sim.sliders_simulated, 1);
    assert_eq!(sim.spinners_simulated, 1);
    assert_eq!(sim.simulated_300, 4);
    assert_eq!(sim.simulated_miss, 0);
    assert_eq!(sim.simulated_combo, 4);

    // Wrong color: pressing only Don (bit 1) on Kat notes causes 2 misses -> rejected for claimed 4/4 FC
    let wrong_color = vec![
        ReplayFrame {
            time_ms: 0,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1000,
            x: 0.0,
            y: 0.0,
            keys: 1,
        },
        ReplayFrame {
            time_ms: 1050,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1500,
            x: 0.0,
            y: 0.0,
            keys: 1,
        },
        ReplayFrame {
            time_ms: 1550,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2000,
            x: 0.0,
            y: 0.0,
            keys: 1,
        },
        ReplayFrame {
            time_ms: 2050,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2500,
            x: 0.0,
            y: 0.0,
            keys: 1,
        },
        ReplayFrame {
            time_ms: 2550,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
    ];
    assert!(matches!(
        simulate_replay_against_beatmap(&make_replay(wrong_color), &path, &meta, 4),
        Err(ReplayError::SimulationMismatch(_))
    ));

    // Idle replay with zero clicks claiming FC -> rejected
    let idle_frames = vec![
        ReplayFrame {
            time_ms: 0,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 3000,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
    ];
    assert!(matches!(
        simulate_replay_against_beatmap(&make_replay(idle_frames), &path, &meta, 4),
        Err(ReplayError::SimulationMismatch(_))
    ));

    let _ = std::fs::remove_file(&path);
}

#[test]
fn catch_simulation_verifies_fruits_juice_stream_and_rejects_idle_catcher() {
    let path = std::env::temp_dir().join(format!(
        "osu_aio_catch_sim_{}_{}.osu",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    // 2 fruits + 1 linear juice stream (head@2000 x=100, tick@2250 x=170, tick@2500 x=240, tick@2750 x=310, tail@3000 x=380) + 1 banana shower
    let osu = "osu file format v14\n\
        [General]\nMode: 2\n\
        [Metadata]\nTitle: Catch Sim\nArtist: QA\nCreator: QA\nVersion: Rain\n\
        [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:8\nApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:2\n\
        [TimingPoints]\n0,500,4,1,0,100,1,0\n\
        [HitObjects]\n\
        100,192,1000,1,0,0:0:0:0:\n\
        400,192,1500,1,0,0:0:0:0:\n\
        100,192,2000,2,0,L|380:192,1,280\n\
        256,192,4000,8,0,4800,0:0:0:0:\n";
    std::fs::write(&path, osu).unwrap();

    let make_replay = |frames: Vec<ReplayFrame>| VerifiedReplay {
        raw_lzma_bytes: vec![],
        frame_count: frames.len(),
        duration_ms: 4800,
        had_osr_header: false,
        frames,
    };
    let meta = ExpectedReplayMeta {
        beatmap_md5: "fedcba9876543210fedcba9876543210",
        username: "CatchQA",
        mode: 2,
        score: 80_000,
        max_combo: 7,
        count_300: 4, // 2 circle fruits + juice stream head & tail
        count_100: 3, // 3 juice stream droplets
        count_50: 0,
        count_geki: 0,
        count_katu: 0,
        count_miss: 0,
        mods: 0,
        passed: true,
    };

    let valid_frames = vec![
        ReplayFrame {
            time_ms: 0,
            x: 256.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1000,
            x: 100.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1500,
            x: 400.0,
            y: 0.0,
            keys: 1,
        },
        ReplayFrame {
            time_ms: 2000,
            x: 100.0,
            y: 0.0,
            keys: 1,
        },
        ReplayFrame {
            time_ms: 2250,
            x: 170.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2500,
            x: 240.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 2750,
            x: 310.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 3000,
            x: 380.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 4500,
            x: 256.0,
            y: 0.0,
            keys: 0,
        },
    ];
    let sim = simulate_replay_against_beatmap(&make_replay(valid_frames.clone()), &path, &meta, 7)
        .expect("valid catch replay must pass");
    assert_eq!(sim.tier, ReplayVerificationTier::SimulatedVerified);
    assert_eq!(sim.simulated_300, 4);
    assert_eq!(sim.simulated_100, 3);
    assert_eq!(sim.simulated_miss, 0);
    assert_eq!(sim.simulated_combo, 7);

    // HR mod also passes with HR horizontal jitter allowance
    let mut hr_meta = meta.clone();
    hr_meta.mods = MOD_HR;
    let sim_hr = simulate_replay_against_beatmap(&make_replay(valid_frames), &path, &hr_meta, 7)
        .expect("valid catch HR replay must pass");
    assert_eq!(sim_hr.tier, ReplayVerificationTier::SimulatedVerified);

    // Stationary catcher far at x=10 claiming FC must be rejected
    let idle_frames = vec![
        ReplayFrame {
            time_ms: 0,
            x: 10.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 4500,
            x: 10.0,
            y: 0.0,
            keys: 0,
        },
    ];
    assert!(matches!(
        simulate_replay_against_beatmap(&make_replay(idle_frames), &path, &meta, 7),
        Err(ReplayError::SimulationMismatch(_))
    ));

    let _ = std::fs::remove_file(&path);
}

fn mk_heur_replay(frames: Vec<ReplayFrame>) -> VerifiedReplay {
    VerifiedReplay {
        raw_lzma_bytes: vec![],
        frame_count: frames.len(),
        duration_ms: frames.last().map_or(0, |f| f.time_ms),
        had_osr_header: false,
        frames,
    }
}

#[test]
fn heuristics_legit_std_280bpm_dt_stream_clean() {
    let mut frames = Vec::with_capacity(240);
    let mut t = 0i64;
    let mut keys = 0u32;
    for i in 0..80 {
        t += 25;
        frames.push(ReplayFrame {
            time_ms: t,
            x: 256.0 + (i % 5) as f32,
            y: 192.0,
            keys,
        });
        t += 25;
        frames.push(ReplayFrame {
            time_ms: t,
            x: 260.0 + (i % 5) as f32,
            y: 192.0,
            keys,
        });
        t += 30;
        keys = if i % 2 == 0 { 1 } else { 2 };
        frames.push(ReplayFrame {
            time_ms: t,
            x: 264.0 + (i % 5) as f32,
            y: 192.0,
            keys,
        });
    }
    assert!(
        evaluate_replay_heuristics(&mk_heur_replay(frames), MOD_DT, 0, true, Some((0, t)))
            .is_empty()
    );
}

#[test]
fn heuristics_legit_std_spinner_and_rx_clean() {
    let spinner: Vec<_> = (0..150)
        .map(|i| {
            let angle = (i as f64) * (400.0 / 60.0) * std::f64::consts::TAU * 0.016;
            ReplayFrame {
                time_ms: i * 16,
                x: 256.0 + (80.0 * angle.cos()) as f32,
                y: 192.0 + (80.0 * angle.sin()) as f32,
                keys: 1,
            }
        })
        .collect();
    assert!(
        evaluate_replay_heuristics(&mk_heur_replay(spinner), 0, 0, true, Some((0, 149 * 16)))
            .is_empty()
    );

    let rx: Vec<_> = (0..150)
        .map(|i| ReplayFrame {
            time_ms: i * 16,
            x: 200.0 + ((i * 11) % 120) as f32,
            y: 150.0 + ((i * 7) % 100) as f32,
            keys: 0,
        })
        .collect();
    assert!(evaluate_replay_heuristics(
        &mk_heur_replay(rx),
        MOD_RELAX,
        0,
        true,
        Some((0, 149 * 16))
    )
    .is_empty());
}

#[test]
fn heuristics_legit_std_touchdevice_and_ht_flicks_clean() {
    const MOD_TD: u32 = 1 << 2;
    let mut td_frames = Vec::with_capacity(40);
    let mut t = 0i64;
    for i in 0..40 {
        t += if i % 4 == 0 { 0 } else { 2 };
        td_frames.push(ReplayFrame {
            time_ms: t,
            x: if i % 2 == 0 { 50.0 } else { 460.0 },
            y: 192.0,
            keys: if i % 2 == 0 { 1 } else { 2 },
        });
    }
    assert!(
        evaluate_replay_heuristics(&mk_heur_replay(td_frames), MOD_TD, 0, false, None).is_empty(),
        "TouchDevice rapid alternating jumps must not trigger cursor_teleport"
    );

    let mut ht_frames = Vec::with_capacity(40);
    let mut ht_t = 0i64;
    for i in 0..40 {
        let is_flick = (10..20).contains(&i) && i % 2 == 1;
        ht_t += if is_flick { 4 } else { 16 };
        ht_frames.push(ReplayFrame {
            time_ms: ht_t,
            x: if is_flick { 420.0 } else { 120.0 },
            y: 192.0,
            keys: 0,
        });
    }
    assert!(
        evaluate_replay_heuristics(&mk_heur_replay(ht_frames), MOD_HT, 0, false, None).is_empty(),
        "HT dt=4ms beatmap (5.33ms wall-clock) flicks must not trigger cursor_teleport"
    );
}

#[test]
fn heuristics_cheat_cursor_teleport_zero_dt_and_clock_scaled() {
    // Literal dt == 0 instant 400px teleports (>= 4) on Nomod must flag cursor_teleport.
    let mut zero_dt = Vec::with_capacity(40);
    let mut t = 0i64;
    for i in 0..40 {
        let is_jump = (10..20).contains(&i) && i % 2 == 1;
        t += if is_jump { 0 } else { 16 };
        zero_dt.push(ReplayFrame {
            time_ms: t,
            x: if is_jump { 450.0 } else { 50.0 },
            y: 192.0,
            keys: 0,
        });
    }
    assert!(
        evaluate_replay_heuristics(&mk_heur_replay(zero_dt), 0, 0, false, None)
            .iter()
            .any(|f| f.flag_type == "cursor_teleport"),
        "dt == 0 instant teleports must be flagged"
    );

    // DT: dt=6ms beatmap == 4.0ms wall-clock -> must flag cursor_teleport.
    let mut dt_tele = Vec::with_capacity(40);
    let mut dt_t = 0i64;
    for i in 0..40 {
        let is_jump = (10..20).contains(&i) && i % 2 == 1;
        dt_t += if is_jump { 6 } else { 24 };
        dt_tele.push(ReplayFrame {
            time_ms: dt_t,
            x: if is_jump { 420.0 } else { 120.0 },
            y: 192.0,
            keys: 0,
        });
    }
    assert!(
        evaluate_replay_heuristics(&mk_heur_replay(dt_tele), MOD_DT, 0, false, None)
            .iter()
            .any(|f| f.flag_type == "cursor_teleport"),
        "DT dt=6ms (4.0ms wall-clock) teleports must be flagged"
    );

    // HT: dt=3ms beatmap == 4.0ms wall-clock -> must flag cursor_teleport.
    let mut ht_tele = Vec::with_capacity(40);
    let mut ht_t = 0i64;
    for i in 0..40 {
        let is_jump = (10..20).contains(&i) && i % 2 == 1;
        ht_t += if is_jump { 3 } else { 16 };
        ht_tele.push(ReplayFrame {
            time_ms: ht_t,
            x: if is_jump { 420.0 } else { 120.0 },
            y: 192.0,
            keys: 0,
        });
    }
    assert!(
        evaluate_replay_heuristics(&mk_heur_replay(ht_tele), MOD_HT, 0, false, None)
            .iter()
            .any(|f| f.flag_type == "cursor_teleport"),
        "HT dt=3ms (4.0ms wall-clock) teleports must be flagged"
    );

    // Negative dt jumps must be ignored.
    let mut neg_dt = Vec::with_capacity(40);
    let mut neg_t = 500i64;
    for i in 0..40 {
        let is_jump = (10..20).contains(&i) && i % 2 == 1;
        neg_t += if is_jump { -2 } else { 16 };
        neg_dt.push(ReplayFrame {
            time_ms: neg_t,
            x: if is_jump { 450.0 } else { 50.0 },
            y: 192.0,
            keys: 0,
        });
    }
    assert!(evaluate_replay_heuristics(&mk_heur_replay(neg_dt), 0, 0, false, None).is_empty());
}

#[test]
fn heuristics_legit_mania_and_taiko_dt_dense_chords_clean() {
    for mode in [3u8, 1u8] {
        let mut frames = Vec::with_capacity(200);
        let mut t = 0i64;
        let mut keys = 0u32;
        for i in 0..200 {
            if i % 10 < 7 {
                t += if i % 2 == 0 { 1 } else { 2 };
                keys = if keys == 1 { 2 } else { 1 };
            } else {
                t += 25;
            }
            frames.push(ReplayFrame {
                time_ms: t,
                x: 0.0,
                y: 0.0,
                keys,
            });
        }
        let flags = evaluate_replay_heuristics(&mk_heur_replay(frames), MOD_DT, mode, false, None);
        assert!(
            flags.is_empty(),
            "mode={mode} DT dense chords must not trigger timewarp_cadence: {flags:?}"
        );
    }

    // Pure key-change chord burst (< 60 steady frames, 120 key-change frames at dt=1ms)
    let mut burst = Vec::with_capacity(120);
    for i in 0..120 {
        burst.push(ReplayFrame {
            time_ms: i,
            x: 0.0,
            y: 0.0,
            keys: if i % 2 == 0 { 1 } else { 2 },
        });
    }
    assert!(
        evaluate_replay_heuristics(&mk_heur_replay(burst), MOD_DT, 3, false, None).is_empty(),
        "Mania DT key-change chord burst must not trigger timewarp_cadence"
    );
}

#[test]
fn heuristics_cheat_realistic_timewarp_and_boundaries() {
    // DT played at 1.0x speed (dt=16ms -> wall_dt=10.67ms, 150 steady frames) -> medium
    let dt_1x: Vec<_> = (0..150)
        .map(|i| ReplayFrame {
            time_ms: i * 16,
            x: 256.0,
            y: 192.0,
            keys: 0,
        })
        .collect();
    let f_dt = evaluate_replay_heuristics(&mk_heur_replay(dt_1x), MOD_DT, 0, false, None);
    assert!(
        f_dt.iter()
            .any(|f| f.flag_type == "timewarp_cadence" && f.severity == "medium"),
        "expected medium timewarp_cadence for DT 1.0x: {f_dt:?}"
    );

    // Nomod 1.25x timewarp (dt=13ms, 150 steady frames) -> medium
    let nm_tw: Vec<_> = (0..150)
        .map(|i| ReplayFrame {
            time_ms: i * 13,
            x: 256.0,
            y: 192.0,
            keys: 0,
        })
        .collect();
    let f_nm = evaluate_replay_heuristics(&mk_heur_replay(nm_tw), 0, 0, false, None);
    assert!(
        f_nm.iter()
            .any(|f| f.flag_type == "timewarp_cadence" && f.severity == "medium"),
        "expected medium timewarp_cadence for Nomod dt=13ms: {f_nm:?}"
    );

    // HT worst-case tick rounding (dt=11ms -> wall_dt=14.67ms, 150 steady frames) -> clean
    let ht_ok: Vec<_> = (0..150)
        .map(|i| ReplayFrame {
            time_ms: i * 11,
            x: 256.0,
            y: 192.0,
            keys: 0,
        })
        .collect();
    assert!(evaluate_replay_heuristics(&mk_heur_replay(ht_ok), MOD_HT, 0, false, None).is_empty());

    // Key-toggle spam evasion on std (dt=1ms, alternating keys=1/2, 100 frames) -> high
    let spam: Vec<_> = (0..100)
        .map(|i| ReplayFrame {
            time_ms: i,
            x: 256.0,
            y: 192.0,
            keys: if i % 2 == 0 { 1 } else { 2 },
        })
        .collect();
    let f_spam = evaluate_replay_heuristics(&mk_heur_replay(spam), 0, 0, false, None);
    assert!(
        f_spam
            .iter()
            .any(|f| f.flag_type == "timewarp_cadence" && f.severity == "high"),
        "expected high timewarp_cadence for std key-toggle spam: {f_spam:?}"
    );
}

#[test]
fn heuristics_duration_shortfall_native_modes_and_end_times() {
    let short: Vec<_> = (0..40)
        .map(|i| ReplayFrame {
            time_ms: i * 125,
            x: 256.0,
            y: 192.0,
            keys: 0,
        })
        .collect();
    for mode in [1u8, 2u8, 3u8] {
        let flags = evaluate_replay_heuristics(
            &mk_heur_replay(short.clone()),
            0,
            mode,
            true,
            Some((0, 20000)),
        );
        assert!(
            flags
                .iter()
                .any(|f| f.flag_type == "duration_shortfall" && f.severity == "high"),
            "mode={mode} truncated replay must flag high duration_shortfall: {flags:?}"
        );
        assert!(
            evaluate_replay_heuristics(&mk_heur_replay(short.clone()), 0, mode, true, None)
                .is_empty(),
            "mode={mode} converted beatmap (span=None) must stay clean"
        );
    }

    let tmp_dir = std::env::temp_dir();
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();

    // 1. Native osu!std ending with spinner (4000..10000) -> span (1000, 10000)
    let std_path = tmp_dir.join(format!(
        "osu_re_std_spin_{}_{nonce}.osu",
        std::process::id()
    ));
    std::fs::write(
        &std_path,
        "osu file format v14\n\
         [General]\nMode: 0\n\
         [Metadata]\nTitle: Spin End\nArtist: QA\nCreator: QA\nVersion: Norm\n\
         [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:5\nApproachRate:5\nSliderMultiplier:1.4\nSliderTickRate:1\n\
         [TimingPoints]\n0,500,4,1,0,100,1,0\n\
         [HitObjects]\n\
         256,192,1000,1,0,0:0:0:0:\n\
         256,192,4000,8,0,10000,0:0:0:0:\n",
    )
    .unwrap();
    let mut std_frames = vec![
        ReplayFrame {
            time_ms: 0,
            x: 256.0,
            y: 192.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1000,
            x: 256.0,
            y: 192.0,
            keys: 1,
        },
        ReplayFrame {
            time_ms: 1050,
            x: 256.0,
            y: 192.0,
            keys: 0,
        },
    ];
    // Fast spinner rotations from 4000..5000ms (12 full revolutions -> clears 6s OD5 spinner)
    for step in 0..=62 {
        let angle = (step as f64) * (12.0 / 62.0) * std::f64::consts::TAU;
        std_frames.push(ReplayFrame {
            time_ms: 4000 + step * 16,
            x: 256.0 + (60.0 * angle.cos()) as f32,
            y: 192.0 + (60.0 * angle.sin()) as f32,
            keys: 1,
        });
    }
    let std_meta = ExpectedReplayMeta {
        beatmap_md5: "0123456789abcdef0123456789abcdef",
        username: "SpinQA",
        mode: 0,
        score: 20_000,
        max_combo: 2,
        count_300: 2,
        count_100: 0,
        count_50: 0,
        count_geki: 0,
        count_katu: 0,
        count_miss: 0,
        mods: 0,
        passed: true,
    };
    let std_rep = mk_heur_replay(std_frames);
    let std_sim = simulate_replay_against_beatmap(&std_rep, &std_path, &std_meta, 2)
        .expect("std spinner replay must simulate");
    assert_eq!(std_sim.object_time_span_ms, Some((1000, 10000)));
    assert!(
        evaluate_replay_heuristics(&std_rep, 0, 0, true, std_sim.object_time_span_ms)
            .iter()
            .any(|f| f.flag_type == "duration_shortfall")
    );
    let _ = std::fs::remove_file(&std_path);

    // 2. Native osu!mania ending with Hold Note (4000..10000) -> span (1000, 10000)
    let mania_path = write_temp_mania_osu(
        "re_hold_span",
        "64,192,1000,1,0,0:0:0:0:\n\
         192,192,4000,128,0,10000:0:0:0:0:",
    );
    let mania_frames = vec![
        ReplayFrame {
            time_ms: 900,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1000,
            x: 1.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1100,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 4000,
            x: 2.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 5000,
            x: 2.0,
            y: 0.0,
            keys: 0,
        },
    ];
    let mania_meta = ExpectedReplayMeta {
        beatmap_md5: "0123456789abcdef0123456789abcdef",
        username: "ManiaSpanQA",
        mode: 3,
        score: 500_000,
        max_combo: 2,
        count_300: 1,
        count_100: 0,
        count_50: 0,
        count_geki: 1,
        count_katu: 0,
        count_miss: 0,
        mods: 0,
        passed: true,
    };
    let mania_sim =
        simulate_replay_against_beatmap(&mk_heur_replay(mania_frames), &mania_path, &mania_meta, 2)
            .expect("mania hold span replay must simulate");
    assert_eq!(mania_sim.object_time_span_ms, Some((1000, 10000)));
    let _ = std::fs::remove_file(&mania_path);

    // 3. Native osu!taiko ending with swell (4000..10000) -> span (1000, 4000)
    let taiko_path = tmp_dir.join(format!(
        "osu_re_taiko_swell_{}_{nonce}.osu",
        std::process::id()
    ));
    std::fs::write(
        &taiko_path,
        "osu file format v14\n\
         [General]\nMode: 1\n\
         [Metadata]\nTitle: Swell End\nArtist: QA\nCreator: QA\nVersion: Oni\n\
         [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:5\nApproachRate:5\nSliderMultiplier:1.4\nSliderTickRate:1\n\
         [TimingPoints]\n0,500,4,1,0,100,1,0\n\
         [HitObjects]\n\
         256,192,1000,1,0,0:0:0:0:\n\
         256,192,4000,8,0,10000,0:0:0:0:\n",
    )
    .unwrap();
    let taiko_frames = vec![
        ReplayFrame {
            time_ms: 900,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
        ReplayFrame {
            time_ms: 1000,
            x: 0.0,
            y: 0.0,
            keys: 1,
        },
        ReplayFrame {
            time_ms: 1100,
            x: 0.0,
            y: 0.0,
            keys: 0,
        },
    ];
    let taiko_meta = ExpectedReplayMeta {
        beatmap_md5: "0123456789abcdef0123456789abcdef",
        username: "TaikoSpanQA",
        mode: 1,
        score: 10_000,
        max_combo: 1,
        count_300: 1,
        count_100: 0,
        count_50: 0,
        count_geki: 0,
        count_katu: 0,
        count_miss: 0,
        mods: 0,
        passed: true,
    };
    let taiko_sim =
        simulate_replay_against_beatmap(&mk_heur_replay(taiko_frames), &taiko_path, &taiko_meta, 1)
            .expect("taiko swell span replay must simulate");
    assert_eq!(taiko_sim.object_time_span_ms, Some((1000, 4000)));
    let _ = std::fs::remove_file(&taiko_path);
}

// Native rulesets share duration and steady cadence checks. Only standard uses cursor jumps.
#[test]
fn round_e_labelled_evidence_by_ruleset() {
    for (mode, mods) in [(0, 0), (0, MOD_RELAX), (1, 0), (2, 0), (3, 0)] {
        let meta = ExpectedReplayMeta {
            mode,
            mods,
            ..sample_meta()
        };
        let check = |dt: i64, jump: bool, passed: bool, end: i64, expected: &[(&str, &str)]| {
            let points: Vec<_> = (0..101)
                .map(|i| {
                    let x = if jump && i % 2 == 1 { 400.0 } else { 100.0 };
                    let keys = if mode == 0 && mods == 0 {
                        (i % 2) as u32
                    } else {
                        0
                    };
                    (i * dt, x, 192.0, keys)
                })
                .collect();
            let bytes = compress_frames(&encode_frame_sequence(&points, 42));
            let replay = verify_replay_payload(
                &bytes,
                &ExpectedReplayMeta {
                    passed,
                    ..meta.clone()
                },
            )
            .unwrap();
            let flags = evaluate_replay_heuristics(&replay, mods, mode, passed, Some((0, end)));
            let actual: Vec<_> = flags.iter().map(|f| (f.flag_type, f.severity)).collect();
            assert_eq!(
                actual, expected,
                "mode={mode} mods={mods} dt={dt} jump={jump} end={end}"
            );
        };
        check(16, false, true, 1600, &[]);
        check(2, false, true, 200, &[]);
        check(1, false, true, 100, &[("timewarp_cadence", "high")]);
        check(16, false, false, 5000, &[]);
        check(16, false, true, 3100, &[]);
        check(16, false, true, 3101, &[("duration_shortfall", "high")]);
        if mode == 0 {
            check(4, true, true, 400, &[("cursor_teleport", "medium")]);
        } else {
            check(4, true, true, 400, &[]);
        }
    }
}

#[test]
fn round_e_clock_rate_and_replay_seed_do_not_create_evidence() {
    for (mods, dt) in [
        (MOD_DT, 3),
        (MOD_NC, 3),
        (MOD_HT, 2),
        (MOD_RELAX | MOD_DT, 3),
    ] {
        let meta = ExpectedReplayMeta {
            mods,
            ..sample_meta()
        };
        let pts: Vec<_> = (0..100).map(|i| (i * dt, 200.0, 180.0, 0)).collect();
        for seed in [1, 999] {
            let raw = compress_frames(&encode_frame_sequence(&pts, seed));
            let replay = verify_replay_payload(&raw, &meta).unwrap();
            assert!(evaluate_replay_heuristics(&replay, mods, 0, true, None).is_empty());
        }
    }
}
