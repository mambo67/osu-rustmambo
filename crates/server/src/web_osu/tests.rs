use super::scores::*;

#[test]
fn anti_cheat_rejects_prohibited_and_invalid_scores() {
    let md5 = "233f55099932d0696a3ef192041bc30d";
    assert!(
        validate_score_sanity(md5, 500_000, 200, 150, 10, 0, 1, 5, 20, 8 | 16, "S", true).is_ok()
    );
    assert!(validate_score_sanity(
        md5,
        500_000,
        200,
        150,
        10,
        0,
        1,
        5,
        20,
        MOD_AUTOPLAY,
        "X",
        true
    )
    .is_err());
    assert!(validate_score_sanity(
        md5,
        500_000,
        200,
        150,
        10,
        0,
        1,
        5,
        20,
        MOD_EZ | MOD_HR,
        "S",
        true
    )
    .is_err());
    assert!(validate_score_sanity(md5, -1, 200, 150, 10, 0, 1, 5, 20, 0, "S", true).is_err());
    assert!(validate_score_sanity(md5, 500_000, 200, 0, 0, 0, 0, 0, 0, 0, "S", true).is_err());
    assert!(has_unranked_mods(MOD_RELAX));
    assert!(has_unranked_mods(MOD_SCOREV2));
    assert!(!has_unranked_mods(8 | 16));
}

#[test]
fn score_feed_payload_has_embed_without_secrets() {
    let event = ScoreFeedEvent {
        user_id: 2,
        username: "Player".to_string(),
        country: "TH".to_string(),
        beatmap_md5: "0123456789abcdef0123456789abcdef".to_string(),
        beatmap_display: "Artist - Title [Insane]".to_string(),
        set_id: 123,
        stars: 5.25,
        grade: "S".to_string(),
        mods: 8 | 128,
        pp: 210.4,
        accuracy: 98.76,
        max_combo: 1234,
        mode: 0,
        rx: true,
    };
    let payload = build_score_feed_payload(&event, Some("ALP"), 1, "https://example.invalid");
    let text = payload.to_string();
    assert!(text.contains("[ALP] Player (TH)"), "{text}");
    assert!(text.contains("new #1"), "{text}");
    assert!(text.contains("Artist - Title [Insane]"), "{text}");
    assert!(text.contains("210pp") && text.contains("98.76%"), "{text}");
    assert!(text.contains("RX"), "{text}");
    assert!(
        text.contains("assets.ppy.sh/beatmaps/123/covers/list.jpg"),
        "{text}"
    );
    assert!(
        text.contains("https://example.invalid/?beatmap=0123456789abcdef0123456789abcdef"),
        "{text}"
    );
    assert!(!text.contains("webhooks"), "{text}");
}

#[test]
fn submitted_mode_must_match_beatmap_difficulty_mode_except_std_converts() {
    // osu!standard difficulties (mode 0) convert to every mode.
    for submitted in 0..=3 {
        assert!(beatmap_mode_permits_submission(0, submitted));
    }
    // Subsidiary difficulties only permit their own mode.
    for beatmap_mode in 1..=3_i64 {
        for submitted in 0..=3_i64 {
            assert_eq!(
                beatmap_mode_permits_submission(beatmap_mode, submitted),
                beatmap_mode == submitted,
                "beatmap_mode={beatmap_mode} submitted={submitted}"
            );
        }
    }
}
