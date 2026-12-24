use super::*;
use crate::models::{
    is_owner, BeatmapRecord, NewScoreInput, UserScoreEntry, PRIV_FULL_OWNER, PRIV_PLAYER,
};

#[tokio::test]
async fn perf_index_used_for_user_scores_query() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_rustmambo_perf_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();
    let user = db
        .create_user("PerfQA", "perf@example.com", "password123", "TH", false)
        .await
        .unwrap();
    // Seed enough rows that the planner prefers the index.
    for i in 0..200 {
        sqlx::query(
                "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
                 VALUES(?1,?2,0,1000,100,90,5,5,0,0,'S',99.0,10.0,2,'simulated_verified')",
            )
            .bind(user.id)
            .bind(format!("{i:032x}"))
            .execute(&db.pool)
            .await
            .unwrap();
    }
    sqlx::query("ANALYZE").execute(&db.pool).await.unwrap();
    let plan: Vec<(i64, i64, i64, String)> = sqlx::query_as(
        "EXPLAIN QUERY PLAN SELECT s.pp, s.accuracy FROM scores s
             WHERE s.user_id = ?1 AND s.mode = ?2 AND s.status = 2
             ORDER BY s.pp DESC LIMIT 100",
    )
    .bind(user.id)
    .bind(0_i64)
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let text = plan
        .iter()
        .map(|row| row.3.clone())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("idx_scores_user_mode_status"),
        "plan should use perf index:\n{text}"
    );
    assert!(!text.contains("SCAN scores"), "full scan:\n{text}");
    // server_meta recorded after first connect; reconnect skips rebuild.
    let recorded: Option<(String,)> =
        sqlx::query_as("SELECT value FROM server_meta WHERE key = 'stats_schema_version'")
            .fetch_optional(&db.pool)
            .await
            .unwrap();
    assert_eq!(recorded.unwrap().0, Database::STATS_SCHEMA_VERSION);
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
}

#[tokio::test]
async fn password_minimum_length_is_eight() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_rustmambo_pw_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();
    let short = db
        .create_user("ShortPw", "short@example.com", "1234567", "TH", false)
        .await;
    assert!(short.is_err(), "7-char password must be rejected");
    let ok = db
        .create_user("EightPw", "eight@example.com", "12345678", "TH", false)
        .await;
    assert!(ok.is_ok(), "8-char password must be accepted");
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
}

#[tokio::test]
async fn concurrent_demotion_preserves_last_owner() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_rustmambo_conc_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();

    let owner_a = db
        .create_user("OwnerA", "a@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let owner_b = db
        .create_user("OwnerB", "b@example.com", "password123", "TH", false)
        .await
        .unwrap();
    db.update_user_privileges(owner_a.id, PRIV_FULL_OWNER)
        .await
        .unwrap();
    db.update_user_privileges(owner_b.id, PRIV_FULL_OWNER)
        .await
        .unwrap();

    // Both Owners concurrently attempt to demote the other to Player.
    let (res_a, res_b) = tokio::join!(
        db.update_user_role_atomic(owner_a.id, owner_b.id, PRIV_PLAYER),
        db.update_user_role_atomic(owner_b.id, owner_a.id, PRIV_PLAYER),
    );

    let ok_count = [res_a.is_ok(), res_b.is_ok()]
        .into_iter()
        .filter(|&x| x)
        .count();
    assert_eq!(ok_count, 1, "exactly one demotion should succeed");
    assert_eq!(
        db.count_owners().await.unwrap(),
        1,
        "last owner must remain"
    );

    let a_after = db.get_user_by_id(owner_a.id).await.unwrap().unwrap();
    let b_after = db.get_user_by_id(owner_b.id).await.unwrap().unwrap();
    assert!(is_owner(a_after.privileges) || is_owner(b_after.privileges));

    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[tokio::test]
async fn ranking_eligibility_excludes_unverified_structural_and_relax_in_std() {
    use crate::models::{is_score_ranking_eligible, UNRANKED_MODS_MASK};

    assert_eq!(UNRANKED_MODS_MASK, 549_464_192);
    assert!(is_score_ranking_eligible(0, 2, 0, "simulated_verified"));
    assert!(!is_score_ranking_eligible(0, 2, 0, "unverified"));
    assert!(!is_score_ranking_eligible(0, 2, 0, "structural_only"));
    assert!(!is_score_ranking_eligible(0, 2, 128, "cursor_simulated"));
    assert!(!is_score_ranking_eligible(0, 2, 128, "simulated_verified"));
    assert!(!is_score_ranking_eligible(0, 1, 0, "simulated_verified"));
    assert!(!is_score_ranking_eligible(1, 2, 0, "structural_only"));
    assert!(!is_score_ranking_eligible(1, 2, 0, "unverified"));

    let tmp_db = std::env::temp_dir().join(format!(
        "osu_rustmambo_elig_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();

    let verified_user = db
        .create_user("VerifiedStd", "v@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let legacy_user = db
        .create_user("LegacyOnly", "l@example.com", "password123", "TH", false)
        .await
        .unwrap();

    // Simulate a legacy pre-hardening `unverified` 250pp score (status=2) that inflated stats
    sqlx::query(
            "INSERT INTO scores (
                user_id, beatmap_md5, mode, score, max_combo,
                count_300, count_100, count_50, count_miss, count_katu, count_geki,
                perfect, mods, grade, accuracy, pp, status, verification_status
             ) VALUES (?1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 0, 500000, 300, 200, 0, 0, 0, 0, 0, 1, 0, 'X', 100.0, 250.0, 2, 'unverified')",
        )
        .bind(verified_user.id)
        .execute(&db.pool)
        .await
        .unwrap();

    // Standard `structural_only` score (missing .osu simulation) must also be excluded
    sqlx::query(
            "INSERT INTO scores (
                user_id, beatmap_md5, mode, score, max_combo,
                count_300, count_100, count_50, count_miss, count_katu, count_geki,
                perfect, mods, grade, accuracy, pp, status, verification_status
             ) VALUES (?1, 'bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb', 0, 150000, 120, 100, 0, 0, 0, 0, 0, 1, 0, 'X', 100.0, 120.0, 2, 'structural_only')",
        )
        .bind(verified_user.id)
        .execute(&db.pool)
        .await
        .unwrap();

    // Relax `cursor_simulated` score submitted through normal flow
    db.save_score_and_update_stats(&NewScoreInput {
        user_id: verified_user.id,
        beatmap_md5: "cccccccccccccccccccccccccccccccc".to_string(),
        mode: 0,
        score: 200_000,
        max_combo: 150,
        count_300: 140,
        count_100: 0,
        count_50: 0,
        count_miss: 0,
        count_katu: 0,
        count_geki: 10,
        perfect: true,
        mods: 128,
        grade: "X".to_string(),
        accuracy: 100.0,
        pp: 0.0,
        passed: true,
        beatmap_ranked: true,
        verification_status: "cursor_simulated".to_string(),
        replay_hash: None,
    })
    .await
    .unwrap();

    // Genuine `simulated_verified` No-Mod play (42.5pp, 80_000 ranked score)
    db.save_score_and_update_stats(&NewScoreInput {
        user_id: verified_user.id,
        beatmap_md5: "dddddddddddddddddddddddddddddddd".to_string(),
        mode: 0,
        score: 80_000,
        max_combo: 100,
        count_300: 95,
        count_100: 5,
        count_50: 0,
        count_miss: 0,
        count_katu: 2,
        count_geki: 10,
        perfect: true,
        mods: 0,
        grade: "S".to_string(),
        accuracy: 98.5,
        pp: 42.5,
        passed: true,
        beatmap_ranked: true,
        verification_status: "simulated_verified".to_string(),
        replay_hash: None,
    })
    .await
    .unwrap();

    // Another user holds a massive `unverified` 500pp legacy score ONLY
    sqlx::query(
            "INSERT INTO scores (
                user_id, beatmap_md5, mode, score, max_combo,
                count_300, count_100, count_50, count_miss, count_katu, count_geki,
                perfect, mods, grade, accuracy, pp, status, verification_status
             ) VALUES (?1, 'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa', 0, 999999, 500, 400, 0, 0, 0, 0, 0, 1, 0, 'X', 100.0, 500.0, 2, 'unverified')",
        )
        .bind(legacy_user.id)
        .execute(&db.pool)
        .await
        .unwrap();

    // A third user has a genuine `simulated_verified` score with 0.0 PP (rank must use
    // eligible score existence, not `pp > 0` alone).
    let zero_pp_user = db
        .create_user("ZeroPpValid", "z@example.com", "password123", "TH", false)
        .await
        .unwrap();
    db.save_score_and_update_stats(&NewScoreInput {
        user_id: zero_pp_user.id,
        beatmap_md5: "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee".to_string(),
        mode: 0,
        score: 12_000,
        max_combo: 20,
        count_300: 15,
        count_100: 5,
        count_50: 0,
        count_miss: 0,
        count_katu: 0,
        count_geki: 3,
        perfect: false,
        mods: 0,
        grade: "B".to_string(),
        accuracy: 83.33,
        pp: 0.0,
        passed: true,
        beatmap_ranked: true,
        verification_status: "simulated_verified".to_string(),
        replay_hash: None,
    })
    .await
    .unwrap();

    db.recalculate_all_ranking_stats().await.unwrap();

    let v_stats = db
        .get_user_stats(verified_user.id, 0)
        .await
        .unwrap()
        .unwrap();
    assert!((v_stats.pp - 42.5).abs() < 1e-6, "got pp={}", v_stats.pp);
    assert_eq!(v_stats.ranked_score, 80_000);
    assert!((v_stats.accuracy - 98.5).abs() < 1e-6);

    let l_stats = db.get_user_stats(legacy_user.id, 0).await.unwrap().unwrap();
    assert!((l_stats.pp - 0.0).abs() < 1e-6);
    assert_eq!(l_stats.ranked_score, 0);

    // Global rank & leaderboard must put VerifiedStd #1, ZeroPpValid #2, and LegacyOnly Unranked (None)
    assert_eq!(
        db.get_global_rank(verified_user.id, 0).await.unwrap(),
        Some(1)
    );
    assert_eq!(
        db.get_global_rank(zero_pp_user.id, 0).await.unwrap(),
        Some(2)
    );
    assert_eq!(db.get_global_rank(legacy_user.id, 0).await.unwrap(), None);
    let lb = db.get_leaderboard(0, 10, None).await.unwrap();
    assert_eq!(lb.len(), 2);
    assert_eq!(lb[0].username, "VerifiedStd");
    assert_eq!(lb[0].rank, Some(1));
    assert!(lb[0].ranking_eligible);
    assert_eq!(lb[0].ranked_score, 80_000);
    assert_eq!(lb[1].username, "ZeroPpValid");
    assert_eq!(lb[1].rank, Some(2));
    assert!(lb[1].ranking_eligible);
    assert!(!lb.iter().any(|row| row.user_id == legacy_user.id));

    // top_scores must exclude unverified, structural_only (std), and cursor_simulated scores
    let top = db
        .get_user_top_scores(verified_user.id, 0, 20)
        .await
        .unwrap();
    assert_eq!(top.len(), 1);
    assert_eq!(top[0].verification_status, "simulated_verified");
    assert!(top[0].ranking_eligible);

    // recent_scores MUST preserve all 4 historical scores without deleting/reclassifying
    let recent = db
        .get_user_recent_scores(verified_user.id, 0, 20)
        .await
        .unwrap();
    assert_eq!(recent.len(), 4);
    assert_eq!(recent.iter().filter(|s| s.ranking_eligible).count(), 1);
    assert_eq!(recent.iter().filter(|s| !s.ranking_eligible).count(), 3);
    for status in ["unverified", "cursor_simulated", "structural_only"] {
        let row = recent
            .iter()
            .find(|s| s.verification_status == status)
            .unwrap_or_else(|| panic!("recent history must retain a {status} score"));
        assert!(
            !row.ranking_eligible,
            "{status} must remain visible but non-competitive"
        );
    }
    let recent_verified = recent
        .iter()
        .find(|s| s.verification_status == "simulated_verified")
        .expect("recent history must retain the verified score");
    assert!(recent_verified.ranking_eligible);

    // No historical rows were deleted or reclassified by the stats recalculation.
    let (raw_score_count,): (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM scores WHERE user_id = ?1")
            .bind(verified_user.id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(raw_score_count, 4);

    // Bancho beatmap leaderboard must exclude unverified scores on `aaaa...` and include verified on `dddd...`
    assert!(db
        .get_beatmap_scores("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", 0, 50)
        .await
        .unwrap()
        .is_empty());
    assert!(db
        .get_beatmap_scores("cccccccccccccccccccccccccccccccc", 0, 50)
        .await
        .unwrap()
        .is_empty());
    let d_scores = db
        .get_beatmap_scores("dddddddddddddddddddddddddddddddd", 0, 50)
        .await
        .unwrap();
    assert_eq!(d_scores.len(), 1);
    assert_eq!(d_scores[0].score, 80_000);

    // Stale non-zero stats in `user_stats` (without recalculating) must not grant
    // a competitive rank or leaderboard presence without an eligible score.
    sqlx::query(
        "UPDATE user_stats SET pp = 500.0, ranked_score = 9999999 WHERE user_id = ?1 AND mode = 0",
    )
    .bind(legacy_user.id)
    .execute(&db.pool)
    .await
    .unwrap();
    assert_eq!(db.get_global_rank(legacy_user.id, 0).await.unwrap(), None);
    let stale_lb = db.get_leaderboard(0, 10, None).await.unwrap();
    assert!(!stale_lb.iter().any(|row| row.user_id == legacy_user.id));
    assert_eq!(
        db.get_global_rank(verified_user.id, 0).await.unwrap(),
        Some(1)
    );

    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[test]
fn ranking_eligible_predicate_matches_constant() {
    assert_eq!(competitive_predicate(LOCAL_PB, "s"), VANILLA_SQL.as_str());
    assert_eq!(competitive_predicate(LOCAL_RX_PB, "s"), RELAX_SQL.as_str());
}

#[tokio::test]
async fn relax_leaderboard_and_stats_stay_isolated_from_vanilla() {
    use crate::models::is_score_rx_ranking_eligible;

    assert!(is_score_rx_ranking_eligible(0, 2, 128, "cursor_simulated"));
    assert!(!is_score_rx_ranking_eligible(0, 2, 128, "unverified"));
    assert!(!is_score_rx_ranking_eligible(0, 2, 0, "simulated_verified"));
    assert!(!is_score_rx_ranking_eligible(
        0,
        2,
        128 | (1 << 29),
        "cursor_simulated"
    ));
    assert!(!is_score_rx_ranking_eligible(1, 2, 128, "cursor_simulated"));

    let tmp_db = std::env::temp_dir().join(format!(
        "osu_rustmambo_rx_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();

    let rx_player = db
        .create_user("RxStar", "rx@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let vanilla_player = db
        .create_user("VnStar", "vn@example.com", "password123", "TH", false)
        .await
        .unwrap();

    // Legacy unverified RX play must stay in RX history without inflating RX PP.
    sqlx::query(
            "INSERT INTO scores (
                user_id, beatmap_md5, mode, score, max_combo,
                count_300, count_100, count_50, count_miss, count_katu, count_geki,
                perfect, mods, grade, accuracy, pp, status, verification_status
             ) VALUES (?1, '11111111111111111111111111111111', 0, 999999, 300, 200, 0, 0, 0, 0, 0, 1, 128, 'X', 100.0, 888.0, 2, 'unverified')",
        )
        .bind(rx_player.id)
        .execute(&db.pool)
        .await
        .unwrap();

    // Genuine cursor_simulated RX score awards RX PP without polluting Vanilla.
    db.save_score_and_update_stats(&NewScoreInput {
        user_id: rx_player.id,
        beatmap_md5: "22222222222222222222222222222222".to_string(),
        mode: 0,
        score: 120_000,
        max_combo: 120,
        count_300: 118,
        count_100: 2,
        count_50: 0,
        count_miss: 0,
        count_katu: 1,
        count_geki: 15,
        perfect: true,
        mods: 128,
        grade: "S".to_string(),
        accuracy: 98.89,
        pp: 64.5,
        passed: true,
        beatmap_ranked: true,
        verification_status: "cursor_simulated".to_string(),
        replay_hash: None,
    })
    .await
    .unwrap();

    // Genuine Vanilla play on the same beatmap stays completely separate.
    db.save_score_and_update_stats(&NewScoreInput {
        user_id: vanilla_player.id,
        beatmap_md5: "22222222222222222222222222222222".to_string(),
        mode: 0,
        score: 90_000,
        max_combo: 100,
        count_300: 95,
        count_100: 5,
        count_50: 0,
        count_miss: 0,
        count_katu: 2,
        count_geki: 12,
        perfect: true,
        mods: 0,
        grade: "S".to_string(),
        accuracy: 96.67,
        pp: 55.0,
        passed: true,
        beatmap_ranked: true,
        verification_status: "simulated_verified".to_string(),
        replay_hash: None,
    })
    .await
    .unwrap();

    db.recalculate_all_ranking_stats().await.unwrap();

    // RxStar: RX ranked #1 (64.5pp, 120k), Vanilla Unranked (None, 0pp, 0)
    assert_eq!(db.get_global_rank_rx(rx_player.id).await.unwrap(), Some(1));
    assert_eq!(db.get_global_rank(rx_player.id, 0).await.unwrap(), None);
    let rx_stats = db.get_user_stats_rx(rx_player.id).await.unwrap().unwrap();
    assert!((rx_stats.pp - 64.5).abs() < 1e-6);
    assert_eq!(rx_stats.ranked_score, 120_000);
    let rx_as_vanilla = db.get_user_stats(rx_player.id, 0).await.unwrap().unwrap();
    assert!((rx_as_vanilla.pp - 0.0).abs() < 1e-6);
    assert_eq!(rx_as_vanilla.ranked_score, 0);

    // VnStar: Vanilla ranked #1 (55.0pp, 90k), RX Unranked (None, 0pp, 0)
    assert_eq!(
        db.get_global_rank(vanilla_player.id, 0).await.unwrap(),
        Some(1)
    );
    assert_eq!(
        db.get_global_rank_rx(vanilla_player.id).await.unwrap(),
        None
    );

    // Separate leaderboards match respective ranks and exclude the other ruleset
    let lb_rx = db.get_leaderboard_rx(10, None).await.unwrap();
    assert_eq!(lb_rx.len(), 1);
    assert_eq!(lb_rx[0].username, "RxStar");
    assert_eq!(lb_rx[0].rank, Some(1));

    let lb_vn = db.get_leaderboard(0, 10, None).await.unwrap();
    assert_eq!(lb_vn.len(), 1);
    assert_eq!(lb_vn[0].username, "VnStar");
    assert_eq!(lb_vn[0].rank, Some(1));

    // RxStar's RX recent history keeps both unverified legacy RX and verified RX
    let rx_recent = db
        .get_user_recent_scores_for_ruleset(rx_player.id, 0, true, 10)
        .await
        .unwrap();
    assert_eq!(rx_recent.len(), 2);
    assert_eq!(rx_recent.iter().filter(|s| s.ranking_eligible).count(), 1);

    let md5 = "22222222222222222222222222222222";
    sqlx::query(
        "INSERT INTO beatmaps(id,set_id,md5,title,artist,version,creator,status)
            VALUES (1,1,?,'T','A','V','C',2)",
    )
    .bind(md5)
    .execute(&db.pool)
    .await
    .unwrap();
    for status in [4, 5] {
        db.update_beatmap_status(md5, status).await.unwrap();
        assert_eq!(db.get_global_rank_rx(rx_player.id).await.unwrap(), None);
        assert_eq!(
            db.get_global_rank(vanilla_player.id, 0).await.unwrap(),
            None
        );
        assert_eq!(
            db.get_user_stats_rx(rx_player.id)
                .await
                .unwrap()
                .unwrap()
                .ranked_score,
            0
        );
        assert_eq!(
            db.get_user_stats(vanilla_player.id, 0)
                .await
                .unwrap()
                .unwrap()
                .ranked_score,
            0
        );
        assert_eq!(db.get_beatmap_scores(md5, 0, 10).await.unwrap().len(), 1);
        db.update_beatmap_status(md5, 3).await.unwrap();
        assert_eq!(db.get_global_rank_rx(rx_player.id).await.unwrap(), Some(1));
        assert_eq!(
            db.get_global_rank(vanilla_player.id, 0).await.unwrap(),
            Some(1)
        );
    }
    db.pool.close().await;
    for _ in 0..2 {
        let reopened = Database::connect(&url).await.unwrap();
        // Boot skips rebuild when server_meta matches; --rebuild-stats
        // (rebuild_stats_now) restores totals on demand.
        reopened.rebuild_stats_now().await.unwrap();
        let stats = reopened
            .get_user_stats_rx(rx_player.id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            (stats.total_score, stats.playcount, stats.ranked_score),
            (1_119_999, 2, 120_000)
        );
        reopened.pool.close().await;
    }

    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[tokio::test]
async fn rx_pb_and_beatmap_standings_rank_by_pp_over_score() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_rustmambo_rx_pp_pb_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();

    let p1 = db
        .create_user("RxDtHero", "rxdt@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let p2 = db
        .create_user("RxNmAcc", "rxnm@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let stale_user = db
        .create_user("StaleZero", "stale@example.com", "password123", "TH", false)
        .await
        .unwrap();

    let md5 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    db.upsert_beatmap(&BeatmapRecord {
        id: 700_001,
        set_id: 700_000,
        md5: md5.to_string(),
        title: "RX PP Map".to_string(),
        artist: "Mambo".to_string(),
        version: "Insane".to_string(),
        creator: "Tester".to_string(),
        mode: 0,
        status: 2,
        stars: 4.5,
        bpm: 180.0,
        max_combo: 100,
    })
    .await
    .unwrap();

    // 1. p1 sets NM+RX 29,800 (200pp), then HDDT+RX 29,600 (450pp): lower score but higher PP must replace PB.
    db.save_score_and_update_stats(&NewScoreInput {
        user_id: p1.id,
        beatmap_md5: md5.to_string(),
        mode: 0,
        score: 29_800,
        max_combo: 100,
        count_300: 99,
        count_100: 1,
        count_50: 0,
        count_miss: 0,
        count_katu: 1,
        count_geki: 20,
        perfect: true,
        mods: 128,
        grade: "S".to_string(),
        accuracy: 99.33,
        pp: 200.0,
        passed: true,
        beatmap_ranked: true,
        verification_status: "cursor_simulated".to_string(),
        replay_hash: None,
    })
    .await
    .unwrap();

    let dt_outcome = db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: p1.id,
            beatmap_md5: md5.to_string(),
            mode: 0,
            score: 29_600,
            max_combo: 100,
            count_300: 98,
            count_100: 2,
            count_50: 0,
            count_miss: 0,
            count_katu: 2,
            count_geki: 20,
            perfect: true,
            mods: 128 | 64 | 8,
            grade: "SH".to_string(),
            accuracy: 98.67,
            pp: 450.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "cursor_simulated".to_string(),
            replay_hash: None,
        })
        .await
        .unwrap();
    assert!(dt_outcome.is_new_best);
    let p1_stats = db.get_user_stats_rx(p1.id).await.unwrap().unwrap();
    assert!((p1_stats.pp - 450.0).abs() < 1e-6);

    // 2. p2 sets higher score (29,900) but lower PP (180pp): beatmap RX standings must still rank p1 #1.
    db.save_score_and_update_stats(&NewScoreInput {
        user_id: p2.id,
        beatmap_md5: md5.to_string(),
        mode: 0,
        score: 29_900,
        max_combo: 100,
        count_300: 99,
        count_100: 1,
        count_50: 0,
        count_miss: 0,
        count_katu: 1,
        count_geki: 20,
        perfect: true,
        mods: 128,
        grade: "S".to_string(),
        accuracy: 99.33,
        pp: 180.0,
        passed: true,
        beatmap_ranked: true,
        verification_status: "cursor_simulated".to_string(),
        replay_hash: None,
    })
    .await
    .unwrap();

    // 3. Even if BanchoBot (user_id=1) has a row, get_beatmap_standings must exclude it.
    sqlx::query(
            "INSERT INTO scores (
                user_id, beatmap_md5, mode, score, max_combo,
                count_300, count_100, count_50, count_miss, mods, grade, accuracy, pp, status, verification_status
             ) VALUES (1, ?1, 0, 999999, 100, 100, 0, 0, 0, 128, 'X', 100.0, 999.0, 2, 'cursor_simulated')",
        )
        .bind(md5)
        .execute(&db.pool)
        .await
        .unwrap();

    let standings = db
        .get_beatmap_standings(md5, 0, true, None, Some(p2.id), 50, &StandingsScope::Global)
        .await
        .unwrap();
    assert_eq!(standings.len(), 2);
    assert_eq!(standings[0].user_id, p1.id);
    assert_eq!(standings[0].map_rank, 1);
    assert_eq!(standings[1].user_id, p2.id);
    assert_eq!(standings[1].map_rank, 2);

    // 4. Explicit rebuild (boot skips when server_meta matches) resets
    // stale mode=0 totals for users with zero mode=0 scores.
    sqlx::query(
        "UPDATE user_stats SET total_score = 12345, playcount = 7 WHERE user_id = ?1 AND mode = 0",
    )
    .bind(stale_user.id)
    .execute(&db.pool)
    .await
    .unwrap();
    sqlx::query("UPDATE user_stats_rx SET total_score = 54321, playcount = 9 WHERE user_id = ?1")
        .bind(stale_user.id)
        .execute(&db.pool)
        .await
        .unwrap();

    db.pool.close().await;
    let reopened = Database::connect(&url).await.unwrap();
    reopened.rebuild_stats_now().await.unwrap();
    let stale_vn = reopened
        .get_user_stats(stale_user.id, 0)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((stale_vn.total_score, stale_vn.playcount), (0, 0));
    let stale_rx = reopened
        .get_user_stats_rx(stale_user.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((stale_rx.total_score, stale_rx.playcount), (0, 0));
    reopened.pool.close().await;

    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[tokio::test]
async fn structural_only_subsidiary_beta_matrix_in_db() {
    // Beta policy regression matrix at the persistence layer:
    // - clean Taiko `structural_only` counts (recent/top/standings/stats/rank)
    // - Taiko `structural_only` + Relax never counts
    // - Catch `unverified` (no replay) never counts
    // - osu!standard `structural_only` never counts under Vanilla or RX
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_rustmambo_structbeta_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();
    let user = db
        .create_user("BetaModes", "beta@example.com", "password123", "TH", false)
        .await
        .unwrap();

    let clean_md5 = "11111111111111111111111111111111";
    let relax_md5 = "22222222222222222222222222222222";
    let unverified_md5 = "33333333333333333333333333333333";
    let std_struct_md5 = "44444444444444444444444444444444";
    let rx_struct_md5 = "55555555555555555555555555555555";
    for (id, md5, mode) in [
        (910_001_i64, clean_md5, 1_i64),
        (910_002, relax_md5, 1),
        (910_003, unverified_md5, 2),
        (910_004, std_struct_md5, 0),
        (910_005, rx_struct_md5, 0),
    ] {
        db.upsert_beatmap(&BeatmapRecord {
            id,
            set_id: 910_000,
            md5: md5.to_string(),
            title: "Beta Matrix".to_string(),
            artist: "QA".to_string(),
            version: "Insane".to_string(),
            creator: "Tester".to_string(),
            mode,
            status: 2,
            stars: 4.0,
            bpm: 180.0,
            max_combo: 100,
        })
        .await
        .unwrap();
    }

    let make_input = |md5: &str, mode: i64, mods: i64, verification: &str, pp: f64| NewScoreInput {
        user_id: user.id,
        beatmap_md5: md5.to_string(),
        mode,
        score: 100_000,
        max_combo: 100,
        count_300: 90,
        count_100: 5,
        count_50: 0,
        count_miss: 0,
        count_katu: 0,
        count_geki: 5,
        perfect: false,
        mods,
        grade: "S".to_string(),
        accuracy: 97.0,
        pp,
        passed: true,
        beatmap_ranked: true,
        verification_status: verification.to_string(),
        replay_hash: None,
    };

    db.save_score_and_update_stats(&make_input(clean_md5, 1, 0, "structural_only", 12.0))
        .await
        .unwrap();
    db.save_score_and_update_stats(&make_input(relax_md5, 1, 128, "structural_only", 12.0))
        .await
        .unwrap();
    db.save_score_and_update_stats(&make_input(unverified_md5, 2, 0, "unverified", 12.0))
        .await
        .unwrap();
    db.save_score_and_update_stats(&make_input(std_struct_md5, 0, 0, "structural_only", 12.0))
        .await
        .unwrap();
    db.save_score_and_update_stats(&make_input(rx_struct_md5, 0, 128, "structural_only", 12.0))
        .await
        .unwrap();
    db.recalculate_all_ranking_stats().await.unwrap();

    let eligible = |rows: &[UserScoreEntry], md5: &str| {
        rows.iter()
            .find(|s| s.beatmap_md5 == md5)
            .unwrap_or_else(|| panic!("recent history must retain {md5}"))
            .ranking_eligible
    };

    // Taiko (mode 1): clean structural_only is Beta-eligible everywhere.
    let taiko_recent = db
        .get_user_recent_scores_for_ruleset(user.id, 1, false, 20)
        .await
        .unwrap();
    assert!(!eligible(&taiko_recent, clean_md5));
    assert!(!eligible(&taiko_recent, relax_md5));
    let taiko_top = db.get_user_top_scores(user.id, 1, 20).await.unwrap();
    assert!(!taiko_top.iter().any(|s| s.beatmap_md5 == clean_md5));
    assert!(!taiko_top.iter().any(|s| s.beatmap_md5 == relax_md5));
    assert!(db
        .get_beatmap_scores(clean_md5, 1, 10)
        .await
        .unwrap()
        .is_empty());
    assert!(db
        .get_beatmap_scores(relax_md5, 1, 10)
        .await
        .unwrap()
        .is_empty());
    let taiko_stats = db.get_user_stats(user.id, 1).await.unwrap().unwrap();
    assert_eq!(taiko_stats.ranked_score, 0);
    assert_eq!(db.get_global_rank(user.id, 1).await.unwrap(), None);

    // Catch (mode 2): unverified (no replay) never counts.
    let catch_recent = db
        .get_user_recent_scores_for_ruleset(user.id, 2, false, 20)
        .await
        .unwrap();
    assert!(!eligible(&catch_recent, unverified_md5));
    assert!(db
        .get_user_top_scores(user.id, 2, 20)
        .await
        .unwrap()
        .is_empty());
    assert!(db
        .get_beatmap_scores(unverified_md5, 2, 10)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(db.get_global_rank(user.id, 2).await.unwrap(), None);

    // osu!standard (mode 0): structural_only never counts, Vanilla or RX.
    let std_recent = db
        .get_user_recent_scores_for_ruleset(user.id, 0, false, 20)
        .await
        .unwrap();
    assert!(!eligible(&std_recent, std_struct_md5));
    assert!(!eligible(&std_recent, rx_struct_md5));
    let rx_recent = db
        .get_user_recent_scores_for_ruleset(user.id, 0, true, 20)
        .await
        .unwrap();
    assert!(!eligible(&rx_recent, rx_struct_md5));
    assert!(db
        .get_user_top_scores(user.id, 0, 20)
        .await
        .unwrap()
        .is_empty());
    assert!(db
        .get_user_top_scores_for_ruleset(user.id, 0, true, 20)
        .await
        .unwrap()
        .is_empty());
    assert!(db
        .get_beatmap_scores(std_struct_md5, 0, 10)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(db.get_global_rank(user.id, 0).await.unwrap(), None);
    assert_eq!(db.get_global_rank_rx(user.id).await.unwrap(), None);

    db.pool.close().await;
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[tokio::test]
async fn pp_recalc_reselects_rx_pb_and_audit_is_atomic() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_aio_recalc_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let db = Database::connect(&format!("sqlite://{}", tmp_db.display()))
        .await
        .unwrap();
    let user = db
        .create_user("RecalcQA", "recalc@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let admin = db
        .create_user(
            "RecalcAdmin",
            "recalc-admin@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO beatmaps (id,set_id,md5,title,artist,version,creator,mode,status)
             VALUES (9101,9100,'recalc-md5','Song','Artist','Insane','Mapper',0,4)",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    // RX: A higher score, B higher PP after recalc. Vanilla: raw score wins.
    // Unverified C must never become PB.
    for (score, mods, status, verification) in [
        (900_000_i64, 128_i64, 2_i64, "cursor_simulated"),
        (800_000, 128, 1, "cursor_simulated"),
        (950_000, 0, 1, "simulated_verified"),
        (940_000, 0, 2, "simulated_verified"),
        (999_999, 128, 1, "unverified"),
    ] {
        sqlx::query(
            "INSERT INTO scores (user_id,beatmap_md5,mode,score,max_combo,count_300,
                 count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
                 VALUES (?1,'recalc-md5',0,?2,100,100,0,0,0,?3,'X',100,0,?4,?5)",
        )
        .bind(user.id)
        .bind(score)
        .bind(mods)
        .bind(status)
        .bind(verification)
        .execute(&db.pool)
        .await
        .unwrap();
    }
    db.update_beatmap_status("recalc-md5", 2).await.unwrap();
    let ids: Vec<(i64, i64)> = sqlx::query_as("SELECT id, score FROM scores ORDER BY id")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    let updates = vec![
        (ids[0].0, 150.0),
        (ids[1].0, 230.0),
        (ids[2].0, 100.0),
        (ids[3].0, 300.0),
    ];
    assert!(db.apply_pp_recalc("recalc-md5", &updates).await.unwrap());
    // Idempotent re-apply.
    assert!(db.apply_pp_recalc("recalc-md5", &updates).await.unwrap());
    let statuses: Vec<(i64,)> = sqlx::query_as("SELECT status FROM scores ORDER BY id")
        .fetch_all(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        statuses,
        vec![(1,), (2,), (2,), (1,), (1,)],
        "RX PB by PP, Vanilla PB by score, unverified never promoted"
    );
    // Status changed away from ranked: recalc writes nothing.
    db.update_beatmap_status("recalc-md5", 5).await.unwrap();
    assert!(!db.apply_pp_recalc("recalc-md5", &updates).await.unwrap());

    // Audit failure rolls back restrict.
    sqlx::query(
        "CREATE TRIGGER fail_audit BEFORE INSERT ON admin_audit_logs
             BEGIN SELECT RAISE(ABORT, 'audit blocked'); END",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(db
        .set_user_restricted_atomic(admin.id, user.id, true, "qa")
        .await
        .is_err());
    let after = db.get_user_by_id(user.id).await.unwrap().unwrap();
    assert_eq!(after.restricted, 0, "restrict rolled back with audit");
    sqlx::query("DROP TRIGGER fail_audit")
        .execute(&db.pool)
        .await
        .unwrap();
    db.set_user_restricted_atomic(admin.id, user.id, true, "qa")
        .await
        .unwrap();
    assert_eq!(
        db.get_user_by_id(user.id)
            .await
            .unwrap()
            .unwrap()
            .restricted,
        1
    );
    db.pool.close().await;
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[tokio::test]
async fn concurrent_recalc_and_submissions_keep_pb_invariants() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_aio_conc_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let db = Database::connect(&format!("sqlite://{}", tmp_db.display()))
        .await
        .unwrap();
    let mut users = Vec::new();
    for i in 0..4 {
        users.push(
            db.create_user(
                &format!("ConcQA{i}"),
                &format!("conc{i}@example.com"),
                "password123",
                "TH",
                false,
            )
            .await
            .unwrap(),
        );
    }
    sqlx::query(
        "INSERT INTO beatmaps (id,set_id,md5,title,artist,version,creator,mode,status)
             VALUES (9201,9200,'conc-md5','Song','Artist','Insane','Mapper',0,2)",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    // Concurrent submissions (Vanilla + RX, several users) racing
    // repeated PP recalcs of the same map.
    let mut handles = Vec::new();
    for (index, user) in users.iter().enumerate() {
        for round in 0..3 {
            let db = db.clone();
            let user_id = user.id;
            let rx = (index + round) % 2 == 0;
            handles.push(tokio::spawn(async move {
                let input = crate::models::NewScoreInput {
                    user_id,
                    beatmap_md5: "conc-md5".to_string(),
                    mode: 0,
                    score: 500_000 + (round as i64) * 10_000,
                    max_combo: 100,
                    count_300: 100,
                    count_100: 0,
                    count_50: 0,
                    count_miss: 0,
                    count_katu: 0,
                    count_geki: 0,
                    perfect: false,
                    mods: if rx { 128 } else { 0 },
                    grade: "X".to_string(),
                    accuracy: 100.0,
                    pp: 100.0 + (round as f64) * 50.0,
                    passed: true,
                    beatmap_ranked: true,
                    verification_status: if rx {
                        "cursor_simulated".to_string()
                    } else {
                        "simulated_verified".to_string()
                    },
                    replay_hash: None,
                };
                db.save_score_and_update_stats(&input).await.unwrap();
            }));
        }
    }
    for _ in 0..3 {
        let db = db.clone();
        handles.push(tokio::spawn(async move {
            let scores = db.scores_for_pp_recalc("conc-md5").await.unwrap();
            let updates: Vec<(i64, f64)> = scores.iter().map(|s| (s.id, 200.0)).collect();
            db.apply_pp_recalc("conc-md5", &updates).await.unwrap();
        }));
    }
    for handle in handles {
        handle.await.unwrap();
    }
    // Invariant: at most one eligible PB per user+ruleset on the map.
    let dupes: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT user_id, COUNT(*) FROM scores
             WHERE beatmap_md5='conc-md5' AND status=2
               AND ((mods & 128) != 0)
             GROUP BY user_id HAVING COUNT(*) > 1",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert!(dupes.is_empty(), "duplicate RX PBs: {dupes:?}");
    let dupes_vanilla: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT user_id, COUNT(*) FROM scores
             WHERE beatmap_md5='conc-md5' AND status=2
               AND ((mods & 128) = 0)
             GROUP BY user_id HAVING COUNT(*) > 1",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert!(dupes_vanilla.is_empty(), "duplicate Vanilla PBs");
    let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores WHERE beatmap_md5='conc-md5'")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(total, 12, "no submission lost");
    db.pool.close().await;
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[test]
fn email_validation_cases() {
    for ok in ["docker@example.org", "user+tag@example.com", "a@b.co"] {
        assert!(is_valid_email(ok), "{ok}");
    }
    for bad in [
        "no-at.example.com",
        "a@@example.com",
        "@example.com",
        "a@",
        "a@example",
        "a@.example.com",
        "a@example..com",
        "a b@example.com",
        "a@example.com ",
    ] {
        assert!(!is_valid_email(bad), "{bad}");
    }
    let long = format!("{}@example.com", "a".repeat(250));
    assert!(!is_valid_email(&long));
}

#[test]
fn username_unicode_length() {
    assert_eq!("เหมียว".chars().count(), 6);
    assert!((2..=15).contains(&"เหมียว".chars().count()));
}

#[tokio::test]
async fn username_charset_validation() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_uname_charset_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let db = Database::connect(&format!("sqlite://{}", tmp_db.display()))
        .await
        .unwrap();
    db.create_user("เหมียว", "thai@example.com", "password123", "TH", false)
        .await
        .expect("valid unicode username should be accepted");
    for (i, bad) in [
        "bad|name",
        "bad\nname",
        " leadspace",
        "trailspace ",
        "null\0byte",
    ]
    .iter()
    .enumerate()
    {
        let res = db
            .create_user(
                bad,
                &format!("bad{i}@example.com"),
                "password123",
                "TH",
                false,
            )
            .await;
        assert!(res.is_err(), "expected rejection for username {bad:?}");
    }
    let _ = std::fs::remove_file(&tmp_db);
}

#[tokio::test]
async fn round_a_concurrent_identical_scores_insert_once() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_rounda_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let db = Database::connect(&format!("sqlite://{}", tmp_db.display()))
        .await
        .unwrap();
    let user = db
        .create_user("RoundA", "rounda@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let input = NewScoreInput {
        user_id: user.id,
        beatmap_md5: "a".repeat(32),
        mode: 0,
        score: 12000,
        max_combo: 10,
        count_300: 10,
        count_100: 0,
        count_50: 0,
        count_miss: 0,
        count_katu: 0,
        count_geki: 0,
        perfect: false,
        mods: 0,
        grade: "X".into(),
        accuracy: 100.0,
        pp: 10.0,
        passed: true,
        beatmap_ranked: true,
        verification_status: "simulated_verified".into(),
        replay_hash: Some("hash-round-a".into()),
    };
    let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let (db2, inp, b) = (db.clone(), input.clone(), barrier.clone());
        handles.push(tokio::spawn(async move {
            b.wait().await;
            db2.save_score_and_update_stats(&inp).await
        }));
    }
    for h in handles {
        let _ = h.await.unwrap();
    }
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores WHERE user_id=?1")
        .bind(user.id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        count, 1,
        "concurrent identical submissions must insert once"
    );
    let playcount: i64 =
        sqlx::query_scalar("SELECT playcount FROM user_stats WHERE user_id=?1 AND mode=0")
            .bind(user.id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(playcount, 1);
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
}

#[tokio::test]
async fn round_a_legit_same_score_different_hash_and_rx_duplicate() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_rounda2_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let db = Database::connect(&format!("sqlite://{}", tmp_db.display()))
        .await
        .unwrap();
    let user = db
        .create_user("RoundA2", "rounda2@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let base = NewScoreInput {
        user_id: user.id,
        beatmap_md5: "b".repeat(32),
        mode: 0,
        score: 12000,
        max_combo: 10,
        count_300: 10,
        count_100: 0,
        count_50: 0,
        count_miss: 0,
        count_katu: 0,
        count_geki: 0,
        perfect: false,
        mods: 0,
        grade: "X".into(),
        accuracy: 100.0,
        pp: 10.0,
        passed: true,
        beatmap_ranked: true,
        verification_status: "simulated_verified".into(),
        replay_hash: Some("h1".into()),
    };
    assert!(
        !db.save_score_and_update_stats(&base)
            .await
            .unwrap()
            .duplicate
    );
    let mut legit = base.clone();
    legit.replay_hash = Some("h2".into());
    assert!(
        !db.save_score_and_update_stats(&legit)
            .await
            .unwrap()
            .duplicate,
        "same score different replay is legit"
    );
    let mut rx = base.clone();
    rx.mods = 128;
    rx.replay_hash = Some("h3".into());
    rx.verification_status = "cursor_simulated".into();
    assert!(!db.save_score_and_update_stats(&rx).await.unwrap().duplicate);
    assert!(
        db.save_score_and_update_stats(&rx).await.unwrap().duplicate,
        "RX retry duplicate"
    );
    let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores WHERE user_id=?1")
        .bind(user.id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(count, 3);
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(integrity, "ok");
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
}
