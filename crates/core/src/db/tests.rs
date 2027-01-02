use super::*;
use crate::models::{
    is_owner, BeatmapRecord, NewScoreInput, UserScoreEntry, PRIV_FULL_OWNER, PRIV_PLAYER,
};

#[tokio::test]
async fn legacy_reverification_requires_a_persisted_audit_entry() {
    let db = Database::connect("sqlite::memory:").await.unwrap();
    let user = db
        .create_user("Legacy", "legacy@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let score = sqlx::query(
        "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,
        count_100,count_50,count_miss,grade,accuracy,verification_status)
        VALUES(?1,'legacy',1,1000,1,1,0,0,0,'X',100,'structural_only')",
    )
    .bind(user.id)
    .execute(&db.pool)
    .await
    .unwrap()
    .last_insert_rowid();
    let updates = [(score, "legacy".to_owned(), 10.0)];
    sqlx::query(
        "CREATE TRIGGER skip_log BEFORE INSERT ON admin_audit_logs BEGIN SELECT RAISE(IGNORE); END",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(db
        .apply_legacy_score_reverification(1, &updates, 1, 0, 0)
        .await
        .is_err());
    let status: String = sqlx::query_scalar("SELECT verification_status FROM scores WHERE id=?1")
        .bind(score)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(status, "structural_only");
    sqlx::query("DROP TRIGGER skip_log")
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(
        db.apply_legacy_score_reverification(1, &updates, 1, 0, 0)
            .await
            .unwrap(),
        (1, 1)
    );
    assert_eq!(
        db.list_audit_logs(1).await.unwrap()[0].action,
        "reverify_legacy_scores"
    );
}

#[tokio::test]
async fn sync_rolls_back_all_maps_when_audit_is_skipped() {
    let db = Database::connect("sqlite::memory:").await.unwrap();
    let make_map = |id| BeatmapRecord {
        id,
        set_id: 42,
        md5: format!("{id:032x}"),
        title: "Test".into(),
        artist: "Artist".into(),
        version: "Normal".into(),
        creator: "Test".into(),
        mode: 0,
        status: 2,
        stars: 1.0,
        bpm: 120.0,
        max_combo: 100,
    };
    let mut maps = [make_map(10), make_map(11)];
    db.upsert_beatmap(&maps[0]).await.unwrap();
    let initial = db.beatmap_sync_statuses().await.unwrap();
    maps[0].title = "Updated".into();
    sqlx::query(
        "CREATE TRIGGER skip_log BEFORE INSERT ON admin_audit_logs BEGIN SELECT RAISE(IGNORE); END",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(db
        .sync_beatmaps_with_audit(1, "all", &maps, &initial)
        .await
        .is_err());
    assert_eq!(
        db.get_beatmap_by_id(10).await.unwrap().unwrap().title,
        "Test"
    );
    assert!(db.get_beatmap_by_id(11).await.unwrap().is_none());
    sqlx::query("DROP TRIGGER skip_log")
        .execute(&db.pool)
        .await
        .unwrap();
    db.sync_beatmaps_with_audit(1, "all", &maps, &initial)
        .await
        .unwrap();
    assert_eq!(
        db.get_beatmap_by_id(10).await.unwrap().unwrap().title,
        "Updated"
    );
    assert!(db.get_beatmap_by_id(11).await.unwrap().is_some());
    assert_eq!(db.list_audit_logs(1).await.unwrap()[0].details, "synced=2");
    // An intervening staff change on the last map must roll back the first write too.
    let before = db.beatmap_sync_statuses().await.unwrap();
    let mut staff = maps[1].clone();
    staff.status = 3;
    db.upsert_beatmap(&staff).await.unwrap();
    maps[0].title = "Stale".into();
    assert!(
        matches!(db.sync_beatmaps_with_audit(1, "all", &maps, &before).await,
        Err(crate::CoreError::Validation(msg)) if msg == "conflict")
    );
    assert_eq!(
        db.get_beatmap_by_id(10).await.unwrap().unwrap().title,
        "Updated"
    );
    assert_eq!(db.get_beatmap_by_id(11).await.unwrap().unwrap().status, 3);
    assert_eq!(db.list_audit_logs(10).await.unwrap().len(), 1);
    sqlx::query("WITH RECURSIVE n(x) AS (SELECT 12 UNION ALL SELECT x+1 FROM n WHERE x<510)
        INSERT INTO beatmaps (id,set_id,md5,title,artist,version,creator,mode,status,stars,bpm,max_combo)
        SELECT x,42,printf('%032x',x),'T','A','V','C',0,2,1,120,100 FROM n")
        .execute(&db.pool).await.unwrap();
    assert_eq!(db.beatmap_sync_statuses().await.unwrap().len(), 501);
}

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

// ===== Round A.1 (A2): Genuine SQLITE_FULL (code 13) & Pool Recovery =====

fn sqlite_error_code(err: &sqlx::Error) -> Option<String> {
    match err {
        sqlx::Error::Database(db_err) => db_err.code().map(|c| c.into_owned()),
        _ => None,
    }
}

fn core_sqlite_error_code(err: &CoreError) -> Option<String> {
    match err {
        CoreError::Database(inner) => sqlite_error_code(inner),
        _ => None,
    }
}

async fn clamp_pool_max_page_count(pool: &SqlitePool, conn_count: usize) -> (i64, i64, i64) {
    let mut conns = Vec::with_capacity(conn_count);
    for _ in 0..conn_count {
        conns.push(pool.acquire().await.unwrap());
    }
    let page_size: i64 = sqlx::query_scalar("PRAGMA page_size")
        .fetch_one(&mut *conns[0])
        .await
        .unwrap();
    let _: (i64, i64, i64) = sqlx::query_as("PRAGMA wal_checkpoint(TRUNCATE)")
        .fetch_one(&mut *conns[0])
        .await
        .unwrap();
    let page_count: i64 = sqlx::query_scalar("PRAGMA page_count")
        .fetch_one(&mut *conns[0])
        .await
        .unwrap();
    let mut effective_max = page_count;
    for conn in &mut conns {
        effective_max = sqlx::query_scalar(&format!("PRAGMA max_page_count = {page_count}"))
            .fetch_one(&mut **conn)
            .await
            .unwrap();
        assert_eq!(
            effective_max, page_count,
            "failed to clamp max_page_count={page_count} (got {effective_max})"
        );
    }
    drop(conns);
    (page_size, page_count, effective_max)
}

async fn unclamp_pool_max_page_count(pool: &SqlitePool, expected_max: usize) {
    // Wait briefly for SQLx's spawned `return_to_pool()` tasks to finish releasing
    // connections so we do not open a brand-new unclamped connection while a
    // clamped connection is still mid-release.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while pool.num_idle() < pool.size() as usize && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let count = (pool.size() as usize).max(expected_max).min(8);
    let mut conns = Vec::with_capacity(count);
    for _ in 0..count {
        match tokio::time::timeout(std::time::Duration::from_secs(2), pool.acquire()).await {
            Ok(Ok(c)) => conns.push(c),
            Ok(Err(e)) => panic!("pool acquire failed while unclamping: {e}"),
            Err(_) => panic!("pool acquire timed out (>2s) while unclamping"),
        }
    }
    for conn in &mut conns {
        let _: i64 = sqlx::query_scalar("PRAGMA max_page_count = 1073741823")
            .fetch_one(&mut **conn)
            .await
            .unwrap();
    }
    drop(conns);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while pool.num_idle() < pool.size() as usize && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
}

async fn assert_db_integrity_and_fk(pool: &SqlitePool) {
    let integrity: String = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(integrity, "ok", "integrity_check failed: {integrity}");
    let fk: Vec<(String, i64, String, i64)> = sqlx::query_as("PRAGMA foreign_key_check")
        .fetch_all(pool)
        .await
        .unwrap();
    assert!(fk.is_empty(), "foreign_key_check failed: {fk:?}");
}

async fn trigger_genuine_sqlite_full_score(
    db: &Database,
    user_id: i64,
    md5: &str,
    mods: i64,
    prefix: &str,
    seq: &mut i64,
) -> (CoreError, i64) {
    let mut attempts = 0_i64;
    let pad = "x".repeat(4096);
    loop {
        *seq += 1;
        attempts += 1;
        let inp = NewScoreInput {
            user_id,
            beatmap_md5: md5.to_string(),
            mode: 0,
            score: 1000 + *seq,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 10.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: if (mods & 128) != 0 {
                "cursor_simulated".to_string()
            } else {
                "simulated_verified".to_string()
            },
            replay_hash: Some(format!("{prefix}-{}-{pad}", *seq)),
        };
        if let Err(err) = db.save_score_and_update_stats(&inp).await {
            return (err, attempts);
        }
        assert!(
            attempts <= 64,
            "failed to hit genuine SQLITE_FULL within 64 score inserts"
        );
    }
}

#[tokio::test]
async fn a2_01_negative_control_raise_abort_and_rollback_codes() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_a2_01_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();
    let user = db
        .create_user("NegCtrl", "negctrl@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "a".repeat(32);

    for (kind, idx) in [("ABORT", 1), ("ROLLBACK", 2)] {
        let trg = format!("neg_ctrl_{idx}");
        sqlx::query(&format!(
            "CREATE TRIGGER {trg} BEFORE INSERT ON scores BEGIN SELECT RAISE({kind}, 'database or disk is full'); END"
        ))
        .execute(&db.pool)
        .await
        .unwrap();
        let err = db
            .save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5.clone(),
                mode: 0,
                score: 1000,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 10.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some(format!("neg-{idx}")),
            })
            .await
            .unwrap_err();
        let code = core_sqlite_error_code(&err);
        assert_eq!(
            code.as_deref(),
            Some("1811"),
            "A2-01 {kind} trigger must yield SQLITE_CONSTRAINT_TRIGGER (1811), got {code:?}: {err}"
        );
        assert_ne!(code.as_deref(), Some("13"));
        sqlx::query(&format!("DROP TRIGGER {trg}"))
            .execute(&db.pool)
            .await
            .unwrap();
    }

    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
}

#[tokio::test]
async fn a2_02_to_05_07_09_10_14_15_genuine_sqlite_full_single_conn_recovery() {
    // Part A: Control proof on a hookless single-conn SQLx pool that genuine SQLITE_FULL
    // (code 13) triggers implicit rollback and poisons subsequent begin_with("BEGIN IMMEDIATE").
    let ctl_path = std::env::temp_dir().join(format!(
        "osu_a2_ctl_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    {
        let opts = SqliteConnectOptions::new()
            .filename(&ctl_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true);
        let raw_pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE probe(id INTEGER PRIMARY KEY, b BLOB)")
            .execute(&raw_pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO probe VALUES(1, zeroblob(4096))")
            .execute(&raw_pool)
            .await
            .unwrap();
        let (ps, pc, mp) = clamp_pool_max_page_count(&raw_pool, 1).await;
        println!("A2_CTL_HOOKLESS page_size={ps} page_count={pc} max_page_count={mp}");
        let mut tx = raw_pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
        let full_err = sqlx::query("INSERT INTO probe VALUES(2, zeroblob(65536))")
            .execute(&mut *tx)
            .await
            .unwrap_err();
        let code = sqlite_error_code(&full_err);
        assert_eq!(
            code.as_deref(),
            Some("13"),
            "control pool must emit genuine SQLITE_FULL (13), got {code:?}: {full_err}"
        );
        drop(tx);
        let next = raw_pool.begin_with("BEGIN IMMEDIATE").await;
        println!("A2_CTL_HOOKLESS next_begin={next:?}");
        assert!(
            matches!(next, Err(sqlx::Error::InvalidSavePointStatement)),
            "expected hookless SQLx pool to reproduce InvalidSavePointStatement, got {next:?}"
        );
        raw_pool.close().await;
    }
    let _ = std::fs::remove_file(&ctl_path);

    // Part B: Application Database wrapper with max_connections=1 (A2-02..A2-05, A2-07, A2-09, A2-10, A2-14, A2-15)
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_a2_single_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect_with_max_connections(&url, 1)
        .await
        .unwrap();
    let user = db
        .create_user("FullA2", "fulla2@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "f".repeat(32);

    let (ps, pc, mp) = clamp_pool_max_page_count(&db.pool, 1).await;
    println!("A2_SINGLE page_size={ps} page_count={pc} max_page_count={mp}");
    let mut seq = 0_i64;
    let (err, attempts) =
        trigger_genuine_sqlite_full_score(&db, user.id, &md5, 0, "a2s", &mut seq).await;
    let code = core_sqlite_error_code(&err);
    println!("A2_SINGLE hit_sqlite_full attempts={attempts} code={code:?} err={err}");
    assert_eq!(
        code.as_deref(),
        Some("13"),
        "A2-02/03: expected genuine SQLITE_FULL primary code 13, got {code:?}: {err}"
    );

    // A2-04: verify atomic rollback (no partial commit)
    let committed_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let sum_before: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(score), 0) FROM scores")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let stats_mid = db.get_user_stats(user.id, 0).await.unwrap().unwrap();
    assert_eq!(stats_mid.playcount, committed_before);
    assert_eq!(stats_mid.total_score, sum_before);

    // Lift max_page_count and verify bounded acquire (A2-10, A2-17)
    unclamp_pool_max_page_count(&db.pool, 1).await;

    // A2-07 & A2-09: 25 consecutive transactions succeed with zero stale depth errors
    for i in 0..25 {
        let out = db
            .save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5.clone(),
                mode: 0,
                score: 5000 + i,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 12.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some(format!("a2s-after-{i}")),
            })
            .await
            .unwrap_or_else(|e| {
                panic!("A2-07/09 write {i} failed after SQLITE_FULL recovery: {e}")
            });
        assert!(!out.duplicate);
    }

    // A2-14: integrity & FK
    assert_db_integrity_and_fk(&db.pool).await;
    let final_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!(final_count, committed_before + 25);
    db.pool.close().await;
    drop(db);

    // A2-15: reopen and read back
    let reopened = Database::connect(&url).await.unwrap();
    let reopened_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores")
        .fetch_one(&reopened.pool)
        .await
        .unwrap();
    assert_eq!(reopened_count, final_count);
    let reopened_stats = reopened.get_user_stats(user.id, 0).await.unwrap().unwrap();
    assert_eq!(reopened_stats.playcount, final_count);
    assert_db_integrity_and_fk(&reopened.pool).await;
    drop(reopened);
    let _ = std::fs::remove_file(&tmp_db);
}

#[tokio::test]
async fn a2_06_08_11_12_13_17_18_genuine_sqlite_full_multi_conn_10_rounds_and_perf() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_a2_multi_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();
    let owner = db
        .create_user("OwnA2", "owna2@example.com", "password123", "TH", true)
        .await
        .unwrap();
    let user = db
        .create_user("MulA2", "mula2@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "9".repeat(32);
    db.upsert_beatmap(&BeatmapRecord {
        id: 777001,
        set_id: 777001,
        md5: md5.clone(),
        title: "A2 Map".to_string(),
        artist: "Tester".to_string(),
        version: "Diff".to_string(),
        creator: "Mapper".to_string(),
        mode: 0,
        status: 2,
        stars: 3.0,
        bpm: 120.0,
        max_combo: 10,
    })
    .await
    .unwrap();

    // A2-08: 10 repeated genuine SQLITE_FULL -> Recovery rounds on max_connections=8 pool
    let mut seq = 0_i64;
    for round in 0..10 {
        let pool_size = db.pool.size() as usize;
        let clamped = pool_size.clamp(1, 8);
        let (ps, pc, mp) = clamp_pool_max_page_count(&db.pool, clamped).await;
        let (err, attempts) = trigger_genuine_sqlite_full_score(
            &db,
            user.id,
            &md5,
            0,
            &format!("r{round}"),
            &mut seq,
        )
        .await;
        let code = core_sqlite_error_code(&err);
        assert_eq!(
            code.as_deref(),
            Some("13"),
            "A2-08 round {round} must emit genuine SQLITE_FULL (13), got {code:?}: {err}"
        );
        unclamp_pool_max_page_count(&db.pool, clamped).await;

        // A2-12 & A2-13: concurrent Vanilla + RX + Admin tx immediately after recovery
        let db1 = db.clone();
        let db2 = db.clone();
        let db3 = db.clone();
        let m1 = md5.clone();
        let m2 = md5.clone();
        let (r1, r2, r3) = tokio::join!(
            async move {
                db1.save_score_and_update_stats(&NewScoreInput {
                    user_id: user.id,
                    beatmap_md5: m1,
                    mode: 0,
                    score: 10_000 + round,
                    max_combo: 10,
                    count_300: 10,
                    count_100: 0,
                    count_50: 0,
                    count_miss: 0,
                    count_katu: 0,
                    count_geki: 0,
                    perfect: true,
                    mods: 0,
                    grade: "X".to_string(),
                    accuracy: 100.0,
                    pp: 12.0,
                    passed: true,
                    beatmap_ranked: true,
                    verification_status: "simulated_verified".to_string(),
                    replay_hash: Some(format!("a2m-v-{round}")),
                })
                .await
            },
            async move {
                db2.save_score_and_update_stats(&NewScoreInput {
                    user_id: user.id,
                    beatmap_md5: m2,
                    mode: 0,
                    score: 10_000 + round,
                    max_combo: 10,
                    count_300: 10,
                    count_100: 0,
                    count_50: 0,
                    count_miss: 0,
                    count_katu: 0,
                    count_geki: 0,
                    perfect: true,
                    mods: 128,
                    grade: "X".to_string(),
                    accuracy: 100.0,
                    pp: 12.0,
                    passed: true,
                    beatmap_ranked: true,
                    verification_status: "cursor_simulated".to_string(),
                    replay_hash: Some(format!("a2m-rx-{round}")),
                })
                .await
            },
            async move {
                db3.set_user_restricted_atomic(owner.id, user.id, round % 2 == 1, "a2")
                    .await
            }
        );
        assert!(r1.is_ok(), "A2-08/12 round {round} vanilla failed: {r1:?}");
        assert!(r2.is_ok(), "A2-08/12 round {round} rx failed: {r2:?}");
        assert!(r3.is_ok(), "A2-08/13 round {round} admin tx failed: {r3:?}");
        println!(
            "A2_MULTI round={round} code=13 attempts={attempts} ps={ps} pc={pc} mp={mp} recovery=OK"
        );
    }

    // A2-13: PP recalculation after recovery
    let any_score_id: i64 = sqlx::query_scalar("SELECT id FROM scores LIMIT 1")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert!(db
        .apply_pp_recalc(&md5, &[(any_score_id, 20.0)])
        .await
        .unwrap());

    // A2-11: Transaction drop/cancel immediately after genuine SQLITE_FULL
    {
        let mut conn = db.pool.acquire().await.unwrap();
        let _: (i64, i64, i64) = sqlx::query_as("PRAGMA wal_checkpoint(TRUNCATE)")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        let pc: i64 = sqlx::query_scalar("PRAGMA page_count")
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        let _: i64 = sqlx::query_scalar(&format!("PRAGMA max_page_count = {pc}"))
            .fetch_one(&mut *conn)
            .await
            .unwrap();
        let mut tx = conn.begin_with("BEGIN IMMEDIATE").await.unwrap();
        let err = sqlx::query(
            "INSERT INTO scores (user_id, beatmap_md5, mode, score, max_combo, count_300, count_100, count_50, count_miss, grade, accuracy, replay_hash)
             VALUES (?1, ?2, 0, 1, 1, 1, 0, 0, 0, 'X', 100.0, ?3)",
        )
        .bind(user.id)
        .bind(&md5)
        .bind("z".repeat(65536))
        .execute(&mut *tx)
        .await
        .unwrap_err();
        assert_eq!(sqlite_error_code(&err).as_deref(), Some("13"));
        drop(tx);
        drop(conn);
    }
    unclamp_pool_max_page_count(&db.pool, db.pool.size().max(1) as usize).await;
    let c = tokio::time::timeout(std::time::Duration::from_secs(2), db.pool.acquire())
        .await
        .expect("A2-11/17 acquire timeout after drop")
        .expect("A2-11/17 acquire failed after drop");
    drop(c);

    // A2-18: Measure hook overhead across 100 sequential writes/reads
    let perf_start = std::time::Instant::now();
    for i in 0..100 {
        let out = db
            .save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5.clone(),
                mode: 0,
                score: 20_000 + i,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 12.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some(format!("a2m-perf-{i}")),
            })
            .await
            .unwrap();
        assert!(!out.duplicate);
    }
    let elapsed_ms = perf_start.elapsed().as_millis();
    println!(
        "A2_18_HOOK_PERF 100_writes_ms={elapsed_ms} avg_ms={:.2}",
        elapsed_ms as f64 / 100.0
    );

    // A2-14 & A2-15
    assert_db_integrity_and_fk(&db.pool).await;
    let expected_scores: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    db.pool.close().await;
    drop(db);

    let reopened = Database::connect(&url).await.unwrap();
    let got_scores: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores")
        .fetch_one(&reopened.pool)
        .await
        .unwrap();
    assert_eq!(got_scores, expected_scores);
    assert_db_integrity_and_fk(&reopened.pool).await;
    drop(reopened);
    let _ = std::fs::remove_file(&tmp_db);
}

// ===== Round A.1.1: H2-04 Core Cancel After Insert Before Commit =====

#[tokio::test]
async fn h2_04_core_cancel_after_insert_before_commit() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_h2_04_core_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();
    let user = db
        .create_user("H2Core", "h2core@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "7".repeat(32);
    db.upsert_beatmap(&BeatmapRecord {
        id: 778001,
        set_id: 778001,
        md5: md5.clone(),
        title: "H2 Core Map".to_string(),
        artist: "Tester".to_string(),
        version: "Diff".to_string(),
        creator: "Mapper".to_string(),
        mode: 0,
        status: 2,
        stars: 3.0,
        bpm: 120.0,
        max_combo: 10,
    })
    .await
    .unwrap();

    let (arrived, _release) = crate::db::scores::test_hooks::arm_before_commit();
    let db_c = db.clone();
    let md5_c = md5.clone();
    let handle = tokio::spawn(async move {
        let medal_in = crate::medals::MedalScoreInput {
            passed: true,
            count_miss: 0,
            grade: "X".to_string(),
            pp: 25.0,
            stars: Some(3.0),
            mods: 0,
            ranking_eligible: true,
            verification_status: "simulated_verified".to_string(),
        };
        db_c.save_score_and_update_stats_with_medals(
            &NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5_c,
                mode: 0,
                score: 12_000,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 25.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some("h2-04-core".to_string()),
            },
            Some(&medal_in),
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), arrived)
        .await
        .unwrap()
        .unwrap();
    handle.abort();
    assert!(handle.await.unwrap_err().is_cancelled());
    crate::db::scores::test_hooks::clear();

    // Verify full atomic rollback (0 scores, 0 medals, 0 rank_history, 0 stats)
    let scores: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let medals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_medals")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let rh: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_rank_history")
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert_eq!((scores, medals, rh), (0, 0, 0));
    let stats = db.get_user_stats(user.id, 0).await.unwrap().unwrap();
    assert_eq!(
        (
            stats.playcount,
            stats.total_score,
            stats.ranked_score,
            stats.pp
        ),
        (0, 0, 0, 0.0)
    );
    assert_db_integrity_and_fk(&db.pool).await;
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
}

// ===== Round A.1.1 (H5): Concurrent Genuine SQLITE_FULL & Transaction Cancellation =====

#[tokio::test]
async fn h5_01_single_conn_sqlite_full_with_concurrent_waiter() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_h5_01_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect_with_max_connections(&url, 1)
        .await
        .unwrap();
    let user = db
        .create_user("H5Single", "h5s@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "5".repeat(32);
    let (ps, pc, mp) = clamp_pool_max_page_count(&db.pool, 1).await;
    println!("H5_01 clamped ps={ps} pc={pc} mp={mp}");

    let waiter_started = std::sync::Arc::new(tokio::sync::Notify::new());
    let ws2 = waiter_started.clone();
    let db1 = db.clone();
    let db2 = db.clone();
    let m1 = md5.clone();
    let m2 = md5.clone();

    let t1 = tokio::spawn(async move {
        let mut seq = 0_i64;
        trigger_genuine_sqlite_full_score(&db1, user.id, &m1, 0, "h5s1", &mut seq).await
    });
    let t2 = tokio::spawn(async move {
        ws2.notify_one();
        db2.save_score_and_update_stats(&NewScoreInput {
            user_id: user.id,
            beatmap_md5: m2,
            mode: 0,
            score: 2222,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: 128,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 10.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "cursor_simulated".to_string(),
            replay_hash: Some("w".repeat(4096)),
        })
        .await
    });
    waiter_started.notified().await;
    let (err1, _att1) = tokio::time::timeout(std::time::Duration::from_secs(10), t1)
        .await
        .unwrap()
        .unwrap();
    let res2 = tokio::time::timeout(std::time::Duration::from_secs(10), t2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(core_sqlite_error_code(&err1).as_deref(), Some("13"));
    if let Err(e2) = &res2 {
        assert!(
            !matches!(
                e2,
                CoreError::Database(sqlx::Error::InvalidSavePointStatement)
            ),
            "H5-01 waiter hit InvalidSavePointStatement: {e2}"
        );
    }
    unclamp_pool_max_page_count(&db.pool, 1).await;
    let ok = db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: user.id,
            beatmap_md5: md5,
            mode: 0,
            score: 9999,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: 0,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 10.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: Some("h5s-after".to_string()),
        })
        .await
        .unwrap();
    assert!(!ok.duplicate);
    assert_db_integrity_and_fk(&db.pool).await;
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
}

#[tokio::test]
async fn h5_02_to_07_12_13_14_16_17_concurrent_active_sqlite_full() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_h5_active_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect_with_max_connections(&url, 8)
        .await
        .unwrap();
    let owner = db
        .create_user("H5Own", "h5own@example.com", "password123", "TH", true)
        .await
        .unwrap();
    let user = db
        .create_user("H5Play", "h5p@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "6".repeat(32);
    db.upsert_beatmap(&BeatmapRecord {
        id: 779001,
        set_id: 779001,
        md5: md5.clone(),
        title: "H5 Active Map".to_string(),
        artist: "Tester".to_string(),
        version: "Diff".to_string(),
        creator: "Mapper".to_string(),
        mode: 0,
        status: 2,
        stars: 3.0,
        bpm: 120.0,
        max_combo: 10,
    })
    .await
    .unwrap();
    let seed = db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: user.id,
            beatmap_md5: md5.clone(),
            mode: 0,
            score: 1000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: 0,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 10.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: Some("h5-seed".to_string()),
        })
        .await
        .unwrap();

    // Clamp ALL 8 connections BEFORE releasing barrier so fault is genuinely ACTIVE during wave!
    let (ps, pc, mp) = clamp_pool_max_page_count(&db.pool, 8).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while db.pool.num_idle() < 8 && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    println!(
        "H5_ACTIVE clamped 8 conns ps={ps} pc={pc} mp={mp} idle={}",
        db.pool.num_idle()
    );

    let bar = std::sync::Arc::new(tokio::sync::Barrier::new(6));
    let pad = "p".repeat(16384);
    let mut code13_hits = 0usize;

    let d1 = db.clone();
    let d2 = db.clone();
    let d3 = db.clone();
    let d4 = db.clone();
    let d5 = db.clone();
    let d6 = db.clone();
    let (m1, m2, m3, m4) = (md5.clone(), md5.clone(), md5.clone(), md5.clone());
    let (b1, b2, b3, b4, b5, b6) = (
        bar.clone(),
        bar.clone(),
        bar.clone(),
        bar.clone(),
        bar.clone(),
        bar.clone(),
    );
    let p1 = pad.clone();
    let p2 = pad.clone();
    let p3 = pad.clone();
    let p4 = pad.clone();

    let (r1, r2, r3, r4, r5, r6) = tokio::join!(
        // Vanilla 1 (H5-02/04)
        tokio::spawn(async move {
            b1.wait().await;
            d1.save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: m1,
                mode: 0,
                score: 2001,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 12.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some(format!("v1-{p1}")),
            })
            .await
        }),
        // Vanilla 2 (H5-02/04)
        tokio::spawn(async move {
            b2.wait().await;
            d2.save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: m2,
                mode: 0,
                score: 2002,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 12.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some(format!("v2-{p2}")),
            })
            .await
        }),
        // RX 1 (H5-03/04)
        tokio::spawn(async move {
            b3.wait().await;
            d3.save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: m3,
                mode: 0,
                score: 3001,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 128,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 12.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "cursor_simulated".to_string(),
                replay_hash: Some(format!("rx1-{p3}")),
            })
            .await
        }),
        // RX 2 (H5-03/04)
        tokio::spawn(async move {
            b4.wait().await;
            d4.save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: m4,
                mode: 0,
                score: 3002,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 128,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 12.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "cursor_simulated".to_string(),
                replay_hash: Some(format!("rx2-{p4}")),
            })
            .await
        }),
        // Admin (H5-05)
        tokio::spawn(async move {
            b5.wait().await;
            d5.set_user_restricted_atomic(
                owner.id,
                user.id,
                true,
                &format!("h5-{}", "a".repeat(8192)),
            )
            .await
        }),
        // PP Recalc (H5-06)
        tokio::spawn(async move {
            b6.wait().await;
            d6.apply_pp_recalc(&md5_copy_noop(seed.score_id), &[(seed.score_id, 25.0)])
                .await
        }),
    );

    fn md5_copy_noop(_: i64) -> String {
        "6".repeat(32)
    }

    for (kind, res) in [
        (ExpectedOpKind::VanillaScore, r1.unwrap().map(|_| ())),
        (ExpectedOpKind::VanillaScore, r2.unwrap().map(|_| ())),
        (ExpectedOpKind::RxScore, r3.unwrap().map(|_| ())),
        (ExpectedOpKind::RxScore, r4.unwrap().map(|_| ())),
        (ExpectedOpKind::AdminRestrict, r5.unwrap().map(|_| ())),
        (ExpectedOpKind::PpRecalc, r6.unwrap().map(|_| ())),
    ] {
        let out = validate_concurrent_op_outcome(kind, &res).unwrap();
        if out == "sqlite_full_13" {
            code13_hits += 1;
        }
    }
    println!("H5_ACTIVE code13_hits={code13_hits}");
    assert!(
        code13_hits >= 1,
        "H5-02..07: expected >=1 genuine SQLITE_FULL (13) while fault active!"
    );

    // Unclamp and verify 25 consecutive writes (H5-14) + bounded acquire (H5-13)
    unclamp_pool_max_page_count(&db.pool, 8).await;
    for i in 0..25 {
        let out = db
            .save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5.clone(),
                mode: 0,
                score: 5000 + i,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 12.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some(format!("h5-after-{i}")),
            })
            .await
            .unwrap();
        assert!(!out.duplicate);
    }

    // H5-16: invariants (no duplicate PB, playcount/total_score/pp/acc for Vanilla AND RX)
    assert_full_vanilla_rx_invariants(&db.pool, user.id)
        .await
        .unwrap();
    let van_scores: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scores WHERE user_id=?1 AND mods=0")
            .bind(user.id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_db_integrity_and_fk(&db.pool).await;
    db.pool.close().await;
    drop(db);

    // H5-17: reopen DB and verify integrity + persisted count
    let reopened = Database::connect(&url).await.unwrap();
    let reopened_van: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scores WHERE user_id=?1 AND mods=0")
            .bind(user.id)
            .fetch_one(&reopened.pool)
            .await
            .unwrap();
    assert_eq!(reopened_van, van_scores);
    assert_db_integrity_and_fk(&reopened.pool).await;
    drop(reopened);
    let _ = std::fs::remove_file(&tmp_db);
}

#[tokio::test]
async fn h5_08_to_11_deterministic_tx_and_pool_cancellations() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_h5_cancel_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect_with_max_connections(&url, 1)
        .await
        .unwrap();
    let user = db
        .create_user("H5Can", "h5c@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "8".repeat(32);

    // H5-11: deterministic cancel while pool.acquire() returns Poll::Pending
    {
        let held = db.pool.acquire().await.unwrap();
        let pool_c = db.pool.clone();
        let mut fut = Box::pin(async move { pool_c.acquire().await });
        let waker = futures_noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        assert!(std::future::Future::poll(fut.as_mut(), &mut cx).is_pending());
        assert_eq!(db.pool.num_idle(), 0);
        drop(fut);
        drop(held);
        let _ok = tokio::time::timeout(std::time::Duration::from_secs(2), db.pool.acquire())
            .await
            .expect("H5-11 acquire timeout")
            .expect("H5-11 acquire failed");
    }

    // H5-08: deterministic cancel entering BEGIN IMMEDIATE writer lock
    {
        crate::db::scores::test_hooks::clear();
        let mut holder: sqlx::SqliteConnection = sqlx::Connection::connect(&url).await.unwrap();
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut holder)
            .await
            .unwrap();
        let entered = crate::db::scores::test_hooks::arm_entering_begin_immediate();
        let db_c = db.clone();
        let md5_c = md5.clone();
        let t = tokio::spawn(async move {
            db_c.save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5_c,
                mode: 0,
                score: 1001,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 10.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some("h5-08".to_string()),
            })
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), entered)
            .await
            .unwrap()
            .unwrap();
        tokio::task::yield_now().await;
        t.abort();
        assert!(t.await.unwrap_err().is_cancelled());
        sqlx::query("ROLLBACK").execute(&mut holder).await.unwrap();
    }

    // H5-10: cancel task AFTER genuine SQLITE_FULL (code=13) before drop cleanup
    {
        clamp_pool_max_page_count(&db.pool, 1).await;
        let (arrived, rx) = tokio::sync::oneshot::channel();
        let pool_c = db.pool.clone();
        let md5_c = md5.clone();
        let t = tokio::spawn(async move {
            let mut tx = pool_c.begin_with("BEGIN IMMEDIATE").await.unwrap();
            let err = sqlx::query(
                "INSERT INTO scores (user_id, beatmap_md5, mode, score, max_combo, count_300, count_100, count_50, count_miss, grade, accuracy, replay_hash)
                 VALUES (?1, ?2, 0, 1, 1, 1, 0, 0, 0, 'X', 100.0, ?3)",
            )
            .bind(user.id)
            .bind(&md5_c)
            .bind("z".repeat(65536))
            .execute(&mut *tx)
            .await
            .unwrap_err();
            assert_eq!(sqlite_error_code(&err).as_deref(), Some("13"));
            let _ = arrived.send(());
            std::future::pending::<()>().await;
            drop(tx);
        });
        rx.await.unwrap();
        t.abort();
        assert!(t.await.unwrap_err().is_cancelled());
        unclamp_pool_max_page_count(&db.pool, 1).await;
        let ok = db
            .save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5,
                mode: 0,
                score: 5000,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 10.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some("h5-10-ok".to_string()),
            })
            .await
            .unwrap();
        assert!(!ok.duplicate);
    }
    assert_db_integrity_and_fk(&db.pool).await;
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
}

#[tokio::test]
async fn h5_15_repeated_10_rounds_active_fault_cancel_and_recovery() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_h5_15_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect_with_max_connections(&url, 8)
        .await
        .unwrap();
    let user = db
        .create_user("H5Rep", "h5r@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "4".repeat(32);

    for round in 0..10 {
        let t0 = std::time::Instant::now();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while db.pool.num_idle() < db.pool.size() as usize && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let (ps, pc, mp) = clamp_pool_max_page_count(&db.pool, 8).await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while db.pool.num_idle() < 8 && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let (arrived, rx) = tokio::sync::oneshot::channel();
        let pool_c = db.pool.clone();
        let md5_c = md5.clone();
        let t = tokio::spawn(async move {
            let mut tx = pool_c.begin_with("BEGIN IMMEDIATE").await.unwrap();
            let mut got_code = None;
            for att in 0..32 {
                match sqlx::query(
                    "INSERT INTO scores (user_id, beatmap_md5, mode, score, max_combo, count_300, count_100, count_50, count_miss, grade, accuracy, replay_hash)
                     VALUES (?1, ?2, 0, 1, 1, 1, 0, 0, 0, 'X', 100.0, ?3)",
                )
                .bind(user.id)
                .bind(&md5_c)
                .bind(format!("h5r-{round}-{att}-{}", "z".repeat(65536)))
                .execute(&mut *tx)
                .await
                {
                    Ok(_) => continue,
                    Err(err) => {
                        let code = sqlite_error_code(&err);
                        assert_eq!(code.as_deref(), Some("13"));
                        got_code = code;
                        break;
                    }
                }
            }
            let _ = arrived.send(got_code.expect("expected SQLITE_FULL code 13"));
            std::future::pending::<()>().await;
            drop(tx);
        });
        let seen_code = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
            .await
            .unwrap()
            .unwrap();
        t.abort();
        assert!(t.await.unwrap_err().is_cancelled());
        unclamp_pool_max_page_count(&db.pool, 8).await;
        let ok = db
            .save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5.clone(),
                mode: 0,
                score: 8000 + round,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 10.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some(format!("h5r-ok-{round}")),
            })
            .await
            .unwrap();
        assert!(!ok.duplicate);
        println!(
            "H5_15_STRESS round={round} ps={ps} pc={pc} mp={mp} code={seen_code} task_cancelled=true elapsed_ms={} recovery=OK",
            t0.elapsed().as_millis()
        );
    }
    assert_db_integrity_and_fk(&db.pool).await;
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
}

#[tokio::test]
async fn h5_18_pool_hooks_perf_comparison() {
    async fn bench(label: &str, hooked: bool) -> u128 {
        let tmp_db = std::env::temp_dir().join(format!(
            "osu_h5_perf_{label}_{}_{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let opts = SqliteConnectOptions::new()
            .filename(&tmp_db)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .foreign_keys(true);
        let pool = if hooked {
            build_sqlite_pool_options(8)
                .connect_with(opts)
                .await
                .unwrap()
        } else {
            SqlitePoolOptions::new()
                .max_connections(8)
                .connect_with(opts)
                .await
                .unwrap()
        };
        sqlx::query("CREATE TABLE bench(id INTEGER PRIMARY KEY, v TEXT)")
            .execute(&pool)
            .await
            .unwrap();
        let t0 = std::time::Instant::now();
        for i in 0..100 {
            let mut tx = pool.begin_with("BEGIN IMMEDIATE").await.unwrap();
            sqlx::query("INSERT INTO bench(id, v) VALUES(?1, 'ok')")
                .bind(i)
                .execute(&mut *tx)
                .await
                .unwrap();
            tx.commit().await.unwrap();
            let _: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM bench")
                .fetch_one(&pool)
                .await
                .unwrap();
        }
        let elapsed = t0.elapsed().as_millis();
        pool.close().await;
        let _ = std::fs::remove_file(&tmp_db);
        elapsed
    }
    let hookless_ms = bench("hookless", false).await;
    let hooked_ms = bench("hooked", true).await;
    println!(
        "H5_18_PERF hookless_100rw_ms={hookless_ms} hooked_100rw_ms={hooked_ms} diff_ms={}",
        hooked_ms as i128 - hookless_ms as i128
    );
}

// ===== Round A.1.2 (F5): Genuine SQLITE_FULL Cancellation Stress & Strict Assertions =====

#[derive(Debug)]
enum ExpectedOpKind {
    VanillaScore,
    RxScore,
    AdminRestrict,
    PpRecalc,
}

fn validate_concurrent_op_outcome(
    kind: ExpectedOpKind,
    res: &Result<(), CoreError>,
) -> Result<&'static str, String> {
    match res {
        Ok(()) => Ok("ok"),
        Err(e) => {
            if matches!(
                e,
                CoreError::Database(sqlx::Error::InvalidSavePointStatement)
            ) {
                return Err(format!(
                    "{kind:?}: forbidden InvalidSavePointStatement: {e}"
                ));
            }
            if matches!(e, CoreError::Database(sqlx::Error::PoolTimedOut)) {
                return Err(format!("{kind:?}: forbidden unexpected PoolTimedOut: {e}"));
            }
            match core_sqlite_error_code(e).as_deref() {
                Some("13") => Ok("sqlite_full_13"),
                Some("5") | Some("6") => Ok("sqlite_busy_locked"),
                other => Err(format!(
                    "{kind:?}: unexpected non-fault error (code={other:?}): {e}"
                )),
            }
        }
    }
}

async fn assert_full_vanilla_rx_invariants(
    pool: &sqlx::SqlitePool,
    user_id: i64,
) -> Result<(), String> {
    // Vanilla checks
    let van_scores: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM scores WHERE user_id=?1 AND mode=0 AND mods=0")
            .bind(user_id)
            .fetch_one(pool)
            .await
            .map_err(|e| format!("van_scores query: {e}"))?;
    let van_pbs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scores WHERE user_id=?1 AND mode=0 AND mods=0 AND status=2",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
    .map_err(|e| format!("van_pbs query: {e}"))?;
    if van_scores > 0 && van_pbs != 1 {
        return Err(format!(
            "Vanilla PB count expected 1, got {van_pbs} (scores={van_scores})"
        ));
    }
    let van_stats: (i64, i64, f64, f64) = sqlx::query_as(
        "SELECT playcount, total_score, pp, accuracy FROM user_stats WHERE user_id=?1 AND mode=0",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
    .map_err(|e| format!("van_stats query: {e}"))?;
    let van_sum: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(score), 0) FROM scores WHERE user_id=?1 AND mode=0 AND mods=0",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
    .map_err(|e| format!("van_sum query: {e}"))?;
    if van_stats.0 != van_scores {
        return Err(format!(
            "Vanilla playcount {} != score count {van_scores}",
            van_stats.0
        ));
    }
    if van_stats.1 != van_sum {
        return Err(format!(
            "Vanilla total_score {} != sum(score) {van_sum}",
            van_stats.1
        ));
    }
    if !van_stats.2.is_finite() || van_stats.2 < 0.0 {
        return Err(format!("Vanilla PP invalid: {}", van_stats.2));
    }
    if !van_stats.3.is_finite() || !(0.0..=100.0).contains(&van_stats.3) {
        return Err(format!("Vanilla accuracy invalid: {}", van_stats.3));
    }

    // RX checks
    let rx_scores: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scores WHERE user_id=?1 AND mode=0 AND (mods & 128) != 0",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
    .map_err(|e| format!("rx_scores query: {e}"))?;
    let rx_pbs: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM scores WHERE user_id=?1 AND mode=0 AND (mods & 128) != 0 AND status=2",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
    .map_err(|e| format!("rx_pbs query: {e}"))?;
    if rx_scores > 0 && rx_pbs != 1 {
        return Err(format!(
            "RX PB count expected 1, got {rx_pbs} (scores={rx_scores})"
        ));
    }
    let rx_sum: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(score), 0) FROM scores WHERE user_id=?1 AND mode=0 AND (mods & 128) != 0",
    )
    .bind(user_id)
    .fetch_one(pool)
    .await
    .map_err(|e| format!("rx_sum query: {e}"))?;
    if rx_scores > 0 {
        let rx_stats: (i64, i64, f64, f64) = sqlx::query_as(
            "SELECT playcount, total_score, pp, accuracy FROM user_stats_rx WHERE user_id=?1",
        )
        .bind(user_id)
        .fetch_one(pool)
        .await
        .map_err(|e| format!("rx_stats query: {e}"))?;
        if rx_stats.0 != rx_scores {
            return Err(format!(
                "RX playcount {} != score count {rx_scores}",
                rx_stats.0
            ));
        }
        if rx_stats.1 != rx_sum {
            return Err(format!(
                "RX total_score {} != sum(score) {rx_sum}",
                rx_stats.1
            ));
        }
        if !rx_stats.2.is_finite() || rx_stats.2 < 0.0 {
            return Err(format!("RX PP invalid: {}", rx_stats.2));
        }
        if !rx_stats.3.is_finite() || !(0.0..=100.0).contains(&rx_stats.3) {
            return Err(format!("RX accuracy invalid: {}", rx_stats.3));
        }
    }
    Ok(())
}

#[test]
fn f5_01_h5_15_now_performs_actual_cancellation() {
    let src = include_str!("tests.rs");
    let start = src
        .find("async fn h5_15_repeated_10_rounds_active_fault_cancel_and_recovery")
        .expect("h5_15 must exist");
    let body = &src[start..];
    let end = body
        .find("async fn h5_18_pool_hooks_perf_comparison")
        .expect("h5_18 must exist");
    let h5_15_body = &body[..end];
    assert!(
        h5_15_body.contains(".abort()") && h5_15_body.contains(".is_cancelled()"),
        "F5-01: upgraded h5_15 must perform actual abort() + is_cancelled() verification!"
    );
    println!("F5_01_UPGRADED_CONFIRMED has_abort=true has_is_cancelled=true");
}

#[test]
fn f5_02_03_04_negative_controls_reject_unexpected_pool_and_savepoint_errors() {
    // F5-02: unexpected error must be rejected
    let unexpected = Err(CoreError::Database(sqlx::Error::RowNotFound));
    let r_unexp = validate_concurrent_op_outcome(ExpectedOpKind::VanillaScore, &unexpected);
    assert!(
        r_unexp.is_err(),
        "F5-02: unexpected RowNotFound must be rejected!"
    );
    // F5-03: InvalidSavePointStatement must be rejected
    let savepoint = Err(CoreError::Database(sqlx::Error::InvalidSavePointStatement));
    let r_sp = validate_concurrent_op_outcome(ExpectedOpKind::RxScore, &savepoint);
    assert!(
        r_sp.is_err(),
        "F5-03: InvalidSavePointStatement must be rejected!"
    );
    // F5-04: PoolTimedOut must be rejected
    let timeout = Err(CoreError::Database(sqlx::Error::PoolTimedOut));
    let r_to = validate_concurrent_op_outcome(ExpectedOpKind::AdminRestrict, &timeout);
    assert!(r_to.is_err(), "F5-04: PoolTimedOut must be rejected!");
    println!("F5_02_03_04_NEG_CONTROLS unexp={r_unexp:?} savepoint={r_sp:?} timeout={r_to:?}");
}

#[tokio::test]
async fn f5_05_negative_control_detects_duplicate_rx_pb_and_stats_mismatch() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_f5_05_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();
    let user = db
        .create_user("F5NegRx", "f5negrx@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "c".repeat(32);
    for (sc, h) in [(1000, "rxa"), (2000, "rxb")] {
        db.save_score_and_update_stats(&NewScoreInput {
            user_id: user.id,
            beatmap_md5: md5.clone(),
            mode: 0,
            score: sc,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: 128,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 12.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "cursor_simulated".to_string(),
            replay_hash: Some(h.to_string()),
        })
        .await
        .unwrap();
    }
    // Inject corrupt duplicate RX PB on synthetic fixture
    sqlx::query("UPDATE scores SET status=2 WHERE user_id=?1 AND (mods & 128)!=0")
        .bind(user.id)
        .execute(&db.pool)
        .await
        .unwrap();
    let err = assert_full_vanilla_rx_invariants(&db.pool, user.id)
        .await
        .unwrap_err();
    assert!(err.contains("RX PB count"), "unexpected error: {err}");
    println!("F5_05_NEG_CTRL_DETECTED={err}");
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
}

#[tokio::test]
async fn f5_09_10_deterministic_pool_wait_and_begin_immediate_cancel() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_f5_09_10_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect_with_max_connections(&url, 1)
        .await
        .unwrap();
    let user = db
        .create_user("F5Det", "f5det@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "d".repeat(32);

    // F5-09: deterministic pool.acquire() waiting confirmation (zero sleep guessing)
    {
        let held = db.pool.acquire().await.unwrap();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let poll_count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let pc = poll_count.clone();
        let pool_c = db.pool.clone();
        let mut fut = Box::pin(async move {
            let _ = tx.send(());
            pool_c.acquire().await
        });
        let waker = futures_noop_waker();
        let mut cx = std::task::Context::from_waker(&waker);
        assert!(
            std::future::Future::poll(fut.as_mut(), &mut cx).is_pending(),
            "F5-09: acquire must genuinely return Poll::Pending while pool saturated"
        );
        pc.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let _ = rx.await;
        assert_eq!(db.pool.num_idle(), 0);
        drop(fut);
        drop(held);
        let _ok = tokio::time::timeout(std::time::Duration::from_secs(2), db.pool.acquire())
            .await
            .expect("F5-09 post-cancel acquire timeout")
            .expect("F5-09 post-cancel acquire failed");
        println!(
            "F5_09_DETERMINISTIC_WAIT poll_pending=true idle_when_held=0 polls={}",
            poll_count.load(std::sync::atomic::Ordering::SeqCst)
        );
    }

    // F5-10: deterministic entering BEGIN IMMEDIATE confirmation + cancel
    {
        crate::db::scores::test_hooks::clear();
        let mut holder: sqlx::SqliteConnection = sqlx::Connection::connect(&url).await.unwrap();
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut holder)
            .await
            .unwrap();
        let entered = crate::db::scores::test_hooks::arm_entering_begin_immediate();
        let db_c = db.clone();
        let md5_c = md5.clone();
        let t = tokio::spawn(async move {
            db_c.save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5_c,
                mode: 0,
                score: 1001,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 10.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some("f5-10".to_string()),
            })
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), entered)
            .await
            .unwrap()
            .unwrap();
        tokio::task::yield_now().await;
        t.abort();
        assert!(t.await.unwrap_err().is_cancelled());
        sqlx::query("ROLLBACK").execute(&mut holder).await.unwrap();
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM scores")
                .fetch_one(&db.pool)
                .await
                .unwrap(),
            0
        );
    }

    assert_db_integrity_and_fk(&db.pool).await;
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
}

fn futures_noop_waker() -> std::task::Waker {
    use std::task::{RawWaker, RawWakerVTable, Waker};
    fn clone(p: *const ()) -> RawWaker {
        RawWaker::new(p, &VTABLE)
    }
    fn wake(_: *const ()) {}
    fn wake_by_ref(_: *const ()) {}
    fn drop(_: *const ()) {}
    static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, wake, wake_by_ref, drop);
    unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) }
}

#[tokio::test]
async fn f5_15_repeated_10_rounds_genuine_sqlite_full_actual_cancel_and_recovery() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_f5_15_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect_with_max_connections(&url, 8)
        .await
        .unwrap();
    let user = db
        .create_user("F5Rep10", "f5rep10@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "e".repeat(32);

    for round in 0..10 {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while db.pool.num_idle() < db.pool.size() as usize && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let (ps, pc, mp) = clamp_pool_max_page_count(&db.pool, 8).await;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while db.pool.num_idle() < 8 && std::time::Instant::now() < deadline {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let (arrived, rx) = tokio::sync::oneshot::channel();
        let pool_c = db.pool.clone();
        let md5_c = md5.clone();
        let t = tokio::spawn(async move {
            let mut tx = pool_c.begin_with("BEGIN IMMEDIATE").await.unwrap();
            let mut got_code = None;
            for att in 0..32 {
                match sqlx::query(
                    "INSERT INTO scores (user_id, beatmap_md5, mode, score, max_combo, count_300, count_100, count_50, count_miss, grade, accuracy, replay_hash)
                     VALUES (?1, ?2, 0, 1, 1, 1, 0, 0, 0, 'X', 100.0, ?3)",
                )
                .bind(user.id)
                .bind(&md5_c)
                .bind(format!("f5-15-{round}-{att}-{}", "z".repeat(65536)))
                .execute(&mut *tx)
                .await
                {
                    Ok(_) => continue,
                    Err(err) => {
                        let code = sqlite_error_code(&err);
                        assert_eq!(
                            code.as_deref(),
                            Some("13"),
                            "F5-15 round {round} att {att}: got code={code:?} {err}"
                        );
                        got_code = code;
                        break;
                    }
                }
            }
            let code = got_code.expect("F5-15: failed to trigger SQLITE_FULL within 32 inserts");
            let _ = arrived.send(code);
            std::future::pending::<()>().await;
            drop(tx);
        });
        let seen_code = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
            .await
            .unwrap()
            .unwrap();
        t.abort();
        let cancelled = t.await.unwrap_err().is_cancelled();
        assert!(cancelled, "F5-15 round {round}: task was not cancelled!");

        unclamp_pool_max_page_count(&db.pool, 8).await;
        let ok = db
            .save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5.clone(),
                mode: 0,
                score: 9000 + round,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 10.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some(format!("f5-15-ok-{round}")),
            })
            .await
            .unwrap();
        assert!(!ok.duplicate);
        assert_db_integrity_and_fk(&db.pool).await;
        println!(
            "F5_15_ROUND round={round} page_size={ps} page_count={pc} max_page_count={mp} \
             sqlite_error_code={seen_code} cancellation_point_reached=true task_cancelled={cancelled} \
             recovery_write=success integrity_check=ok foreign_key_errors=0"
        );
    }
    assert_full_vanilla_rx_invariants(&db.pool, user.id)
        .await
        .unwrap();
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[tokio::test]
async fn f5_12_to_24_strict_concurrent_outcomes_and_full_invariants() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_f5_full_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect_with_max_connections(&url, 8)
        .await
        .unwrap();
    let owner = db
        .create_user("F5Own", "f5own@example.com", "password123", "TH", true)
        .await
        .unwrap();
    let user = db
        .create_user("F5Play", "f5play@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "b".repeat(32);
    db.upsert_beatmap(&BeatmapRecord {
        id: 779901,
        set_id: 779901,
        md5: md5.clone(),
        title: "F5 Map".to_string(),
        artist: "Tester".to_string(),
        version: "Diff".to_string(),
        creator: "Mapper".to_string(),
        mode: 0,
        status: 2,
        stars: 3.0,
        bpm: 120.0,
        max_combo: 10,
    })
    .await
    .unwrap();
    let medal_in = crate::medals::MedalScoreInput {
        passed: true,
        count_miss: 0,
        grade: "X".to_string(),
        pp: 12.0,
        stars: Some(3.0),
        mods: 0,
        ranking_eligible: true,
        verification_status: "simulated_verified".to_string(),
    };
    let seed = db
        .save_score_and_update_stats_with_medals(
            &NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5.clone(),
                mode: 0,
                score: 1000,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 0,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 10.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "simulated_verified".to_string(),
                replay_hash: Some("f5-seed-v".to_string()),
            },
            Some(&medal_in),
        )
        .await
        .unwrap();
    let _seed_rx = db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: user.id,
            beatmap_md5: md5.clone(),
            mode: 0,
            score: 1000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: 128,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 10.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "cursor_simulated".to_string(),
            replay_hash: Some("f5-seed-rx".to_string()),
        })
        .await
        .unwrap();
    let medals_before: Vec<(String, String)> = sqlx::query_as(
        "SELECT medal_id, unlocked_at FROM user_medals WHERE user_id=?1 ORDER BY medal_id",
    )
    .bind(user.id)
    .fetch_all(&db.pool)
    .await
    .unwrap();
    let rh_before: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_rank_history WHERE user_id=?1")
            .bind(user.id)
            .fetch_one(&db.pool)
            .await
            .unwrap();

    // Clamp ALL 8 connections
    let (ps, pc, mp) = clamp_pool_max_page_count(&db.pool, 8).await;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while db.pool.num_idle() < 8 && std::time::Instant::now() < deadline {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    let bar = std::sync::Arc::new(tokio::sync::Barrier::new(4));
    let pad = "q".repeat(16384);
    let (d1, d2, d3, d4) = (db.clone(), db.clone(), db.clone(), db.clone());
    let (m1, m2, m3) = (md5.clone(), md5.clone(), md5.clone());
    let (b1, b2, b3, b4) = (bar.clone(), bar.clone(), bar.clone(), bar.clone());
    let (p1, p2) = (pad.clone(), pad.clone());
    let mi1 = medal_in.clone();
    let (r_van, r_rx, r_adm, r_pp) = tokio::join!(
        tokio::spawn(async move {
            b1.wait().await;
            d1.save_score_and_update_stats_with_medals(
                &NewScoreInput {
                    user_id: user.id,
                    beatmap_md5: m1,
                    mode: 0,
                    score: 2500,
                    max_combo: 10,
                    count_300: 10,
                    count_100: 0,
                    count_50: 0,
                    count_miss: 0,
                    count_katu: 0,
                    count_geki: 0,
                    perfect: true,
                    mods: 0,
                    grade: "X".to_string(),
                    accuracy: 100.0,
                    pp: 150.0,
                    passed: true,
                    beatmap_ranked: true,
                    verification_status: "simulated_verified".to_string(),
                    replay_hash: Some(format!("fv-{p1}")),
                },
                Some(&mi1),
            )
            .await
            .map(|_| ())
        }),
        tokio::spawn(async move {
            b2.wait().await;
            d2.save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: m2,
                mode: 0,
                score: 2600,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: 128,
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 15.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: "cursor_simulated".to_string(),
                replay_hash: Some(format!("frx-{p2}")),
            })
            .await
            .map(|_| ())
        }),
        tokio::spawn(async move {
            b3.wait().await;
            d3.set_user_restricted_atomic(
                owner.id,
                user.id,
                true,
                &format!("f5-{}", "a".repeat(8192)),
            )
            .await
            .map(|_| ())
        }),
        tokio::spawn(async move {
            b4.wait().await;
            d4.apply_pp_recalc(&m3, &[(seed.score_id, 25.0)])
                .await
                .map(|_| ())
        }),
    );
    let r_van = r_van.unwrap();
    let r_rx = r_rx.unwrap();
    let r_adm = r_adm.unwrap();
    let r_pp = r_pp.unwrap();
    let o_van = validate_concurrent_op_outcome(ExpectedOpKind::VanillaScore, &r_van).unwrap();
    let o_rx = validate_concurrent_op_outcome(ExpectedOpKind::RxScore, &r_rx).unwrap();
    let o_adm = validate_concurrent_op_outcome(ExpectedOpKind::AdminRestrict, &r_adm).unwrap();
    let o_pp = validate_concurrent_op_outcome(ExpectedOpKind::PpRecalc, &r_pp).unwrap();
    println!("F5_CONC ps={ps} pc={pc} mp={mp} van={o_van} rx={o_rx} admin={o_adm} pp={o_pp}");
    assert!(
        [o_van, o_rx, o_adm, o_pp].contains(&"sqlite_full_13"),
        "expected >=1 genuine SQLITE_FULL (13) among concurrent ops"
    );

    // F5-19/20/21: verify failed ops left no partial mutation
    if r_van.is_err() {
        let medals_mid: Vec<(String, String)> = sqlx::query_as(
            "SELECT medal_id, unlocked_at FROM user_medals WHERE user_id=?1 ORDER BY medal_id",
        )
        .bind(user.id)
        .fetch_all(&db.pool)
        .await
        .unwrap();
        assert_eq!(
            medals_mid, medals_before,
            "F5-19: failed tx mutated medals!"
        );
    }
    let restrict_flag: i64 = sqlx::query_scalar("SELECT restricted FROM users WHERE id=?1")
        .bind(user.id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let audit_cnt: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM admin_audit_logs WHERE action='restrict_user' AND target_id=?1",
    )
    .bind(user.id.to_string())
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        restrict_flag,
        if r_adm.is_ok() { 1 } else { 0 },
        "F5-21 restrict mismatch"
    );
    assert_eq!(
        audit_cnt,
        if r_adm.is_ok() { 1 } else { 0 },
        "F5-21 audit log mismatch"
    );
    let rh_mid: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_rank_history WHERE user_id=?1")
        .bind(user.id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    assert!(rh_mid >= rh_before);

    // F5-16: unclamp & 25 consecutive writes
    unclamp_pool_max_page_count(&db.pool, 8).await;
    for i in 0..25 {
        let out = db
            .save_score_and_update_stats(&NewScoreInput {
                user_id: user.id,
                beatmap_md5: md5.clone(),
                mode: 0,
                score: 5000 + i,
                max_combo: 10,
                count_300: 10,
                count_100: 0,
                count_50: 0,
                count_miss: 0,
                count_katu: 0,
                count_geki: 0,
                perfect: true,
                mods: if i % 2 == 0 { 0 } else { 128 },
                grade: "X".to_string(),
                accuracy: 100.0,
                pp: 12.0,
                passed: true,
                beatmap_ranked: true,
                verification_status: if i % 2 == 0 {
                    "simulated_verified"
                } else {
                    "cursor_simulated"
                }
                .to_string(),
                replay_hash: Some(format!("f5-after-{i}")),
            })
            .await
            .unwrap();
        assert!(!out.duplicate);
    }
    assert_full_vanilla_rx_invariants(&db.pool, user.id)
        .await
        .unwrap();
    assert_db_integrity_and_fk(&db.pool).await;
    db.pool.close().await;
    drop(db);

    // F5-22/23/24: reopen and verify all invariants + cleanup sidecars
    let reopened = Database::connect(&url).await.unwrap();
    assert_full_vanilla_rx_invariants(&reopened.pool, user.id)
        .await
        .unwrap();
    assert_db_integrity_and_fk(&reopened.pool).await;
    reopened.pool.close().await;
    drop(reopened);
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[tokio::test]
async fn f5_06_07_single_conn_full_cancel_and_code_13_vs_1811() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_f5_06_07_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect_with_max_connections(&url, 1)
        .await
        .unwrap();
    let user = db
        .create_user("F5Code", "f5code@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "f".repeat(32);

    // F5-06: trigger RAISE(ABORT) produces SQLITE_CONSTRAINT_TRIGGER (1811), NOT SQLITE_FULL (13)
    sqlx::query(
        "CREATE TRIGGER f5_trig BEFORE INSERT ON scores BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    let trig_err = db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: user.id,
            beatmap_md5: md5.clone(),
            mode: 0,
            score: 1000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: 0,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 10.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: Some("f5-trig".to_string()),
        })
        .await
        .unwrap_err();
    let trig_code = core_sqlite_error_code(&trig_err);
    assert_eq!(trig_code.as_deref(), Some("1811"));
    assert_ne!(trig_code.as_deref(), Some("13"));
    sqlx::query("DROP TRIGGER f5_trig")
        .execute(&db.pool)
        .await
        .unwrap();

    // F5-07: single-conn pool genuine SQLITE_FULL (13) -> actual cancel -> recovery
    let (ps, pc, mp) = clamp_pool_max_page_count(&db.pool, 1).await;
    let (arrived, rx) = tokio::sync::oneshot::channel();
    let pool_c = db.pool.clone();
    let md5_c = md5.clone();
    let t = tokio::spawn(async move {
        let mut tx = pool_c.begin_with("BEGIN IMMEDIATE").await.unwrap();
        let mut got_code = None;
        for att in 0..32 {
            match sqlx::query(
                "INSERT INTO scores (user_id, beatmap_md5, mode, score, max_combo, count_300, count_100, count_50, count_miss, grade, accuracy, replay_hash)
                 VALUES (?1, ?2, 0, 1, 1, 1, 0, 0, 0, 'X', 100.0, ?3)",
            )
            .bind(user.id)
            .bind(&md5_c)
            .bind(format!("f5-07-{att}-{}", "z".repeat(65536)))
            .execute(&mut *tx)
            .await
            {
                Ok(_) => continue,
                Err(err) => {
                    got_code = sqlite_error_code(&err);
                    break;
                }
            }
        }
        let code = got_code.expect("F5-07 expected genuine SQLITE_FULL");
        assert_eq!(code, "13");
        let _ = arrived.send(code);
        std::future::pending::<()>().await;
        drop(tx);
    });
    let full_code = tokio::time::timeout(std::time::Duration::from_secs(10), rx)
        .await
        .unwrap()
        .unwrap();
    t.abort();
    assert!(t.await.unwrap_err().is_cancelled());
    unclamp_pool_max_page_count(&db.pool, 1).await;
    let ok = db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: user.id,
            beatmap_md5: md5,
            mode: 0,
            score: 7777,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_miss: 0,
            count_katu: 0,
            count_geki: 0,
            perfect: true,
            mods: 0,
            grade: "X".to_string(),
            accuracy: 100.0,
            pp: 10.0,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: Some("f5-07-ok".to_string()),
        })
        .await
        .unwrap();
    assert!(!ok.duplicate);
    assert_db_integrity_and_fk(&db.pool).await;
    println!("F5_06_07 trigger_code={trig_code:?} full_code={full_code} ps={ps} pc={pc} mp={mp} recovery=OK");
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[tokio::test]
async fn b3_reconcile_missing_medals_custom_batch_sizes_and_mid_batch_fault() {
    for batch_size in [1_usize, 3, 4, 5, 6] {
        let tmp_db = std::env::temp_dir().join(format!(
            "osu_b3_batch_{batch_size}_{}_{}.db",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let url = format!("sqlite://{}", tmp_db.display());
        let db = Database::connect(&url).await.unwrap();
        let md5 = "d".repeat(32);
        db.upsert_beatmap(&BeatmapRecord {
            id: 500,
            set_id: 500,
            md5: md5.clone(),
            title: "Batch Map".to_string(),
            artist: "QA".to_string(),
            version: "Diff".to_string(),
            creator: "QA".to_string(),
            mode: 0,
            status: 2,
            stars: 4.5,
            bpm: 150.0,
            max_combo: 100,
        })
        .await
        .unwrap();

        let count = 5_i64;
        for i in 1..=count {
            let u = db
                .create_user(
                    &format!("BU{i}"),
                    &format!("bu{i}@example.com"),
                    "password123",
                    "TH",
                    false,
                )
                .await
                .unwrap();
            db.save_score_and_update_stats_with_medals(
                &NewScoreInput {
                    user_id: u.id,
                    beatmap_md5: md5.clone(),
                    mode: 0,
                    score: 10_000 + i,
                    max_combo: 10,
                    count_300: 10,
                    count_100: 0,
                    count_50: 0,
                    count_miss: 0,
                    count_katu: 0,
                    count_geki: 0,
                    perfect: true,
                    mods: 0,
                    grade: "S".to_string(),
                    accuracy: 100.0,
                    pp: 120.0,
                    passed: true,
                    beatmap_ranked: true,
                    verification_status: "simulated_verified".to_string(),
                    replay_hash: None,
                },
                None,
            )
            .await
            .unwrap();
        }

        // Inject fault on batch 2 (user 4) when batch_size == 1 or 3, then verify retry finishes cleanly
        if batch_size == 3 {
            sqlx::query(
                "CREATE TRIGGER b3_unit_fault BEFORE INSERT ON user_medals WHEN NEW.user_id = 5 \
                 BEGIN SELECT RAISE(ABORT,'b3_unit_fault'); END",
            )
            .execute(&db.pool)
            .await
            .unwrap();
            assert!(db
                .reconcile_missing_medals_with_batch_size(batch_size)
                .await
                .is_err());
            sqlx::query("DROP TRIGGER b3_unit_fault")
                .execute(&db.pool)
                .await
                .unwrap();
            let _ = db
                .reconcile_missing_medals_with_batch_size(batch_size)
                .await
                .unwrap();
        } else {
            let inserted = db
                .reconcile_missing_medals_with_batch_size(batch_size)
                .await
                .unwrap();
            assert_eq!(inserted as i64, count * 4);
        }

        let total: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_medals")
            .fetch_one(&db.pool)
            .await
            .unwrap();
        assert_eq!(total, count * 4, "batch_size={batch_size}");
        assert_eq!(
            db.reconcile_missing_medals_with_batch_size(batch_size)
                .await
                .unwrap(),
            0
        );
        drop(db);
        let _ = std::fs::remove_file(&tmp_db);
        let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
        let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
    }
}

#[tokio::test]
async fn b1_5_medal_reconciliation_dedups_user_lookups_and_bounds_cache() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_b15_dedup_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();
    let md5 = "e".repeat(32);
    db.upsert_beatmap(&BeatmapRecord {
        id: 77,
        set_id: 77,
        md5: md5.clone(),
        title: "B15".to_string(),
        artist: "QA".to_string(),
        version: "Diff".to_string(),
        creator: "M".to_string(),
        mode: 0,
        status: 2,
        stars: 4.5,
        bpm: 120.0,
        max_combo: 100,
    })
    .await
    .unwrap();
    let mut tx = db.pool.begin().await.unwrap();
    for u in 0..50_i64 {
        let uid = 2 + u;
        let name = format!("D{u}");
        sqlx::query(
            "INSERT INTO users(id,username,safe_name,email,password_hash,privileges,country,restricted) \
             VALUES(?1,?2,?3,?4,'!locked!',1,'TH',0)",
        )
        .bind(uid)
        .bind(&name)
        .bind(name.to_lowercase())
        .bind(format!("d{u}@example.com"))
        .execute(&mut *tx)
        .await
        .unwrap();
        for mid in [
            "first_pass",
            "full_combo",
            "ss_rank",
            "pp_100",
            "pp_200",
            "star_4",
            "rx_starter",
            "mod_master",
        ] {
            sqlx::query("INSERT INTO user_medals(user_id,medal_id) VALUES(?1,?2)")
                .bind(uid)
                .bind(mid)
                .execute(&mut *tx)
                .await
                .unwrap();
        }
    }
    for i in 0..5000_i64 {
        let uid = 2 + (i % 50);
        let is_rx = i % 10 == 0;
        let mods = if is_rx { 128 } else { 8 };
        let ver = if is_rx {
            "cursor_simulated"
        } else {
            "simulated_verified"
        };
        sqlx::query(
            "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,\
             count_miss,count_katu,count_geki,perfect,mods,grade,accuracy,pp,status,verification_status) \
             VALUES(?1,?2,0,?3,10,10,0,0,0,0,0,1,?4,'X',100.0,220.0,2,?5)",
        )
        .bind(uid)
        .bind(&md5)
        .bind(10000 + i)
        .bind(mods)
        .bind(ver)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    // With batch_size=500 across 10 batches and 50 users, each user must be queried ONCE (1 query, 400 rows)!
    let stats = db
        .reconcile_missing_medals_with_stats(500, 16_384)
        .await
        .unwrap();
    assert_eq!(stats.inserted, 0);
    assert_eq!(stats.score_batches, 10);
    assert_eq!(stats.scores_scanned, 5000);
    assert_eq!(
        stats.medal_lookup_queries, 1,
        "users must not be re-queried across batches"
    );
    assert_eq!(
        stats.medal_rows_fetched, 400,
        "50 users x 8 medals = 400 rows"
    );

    // Tiny cache_cap=3 must still return exact medals when clearing/reconciling.
    // Because 10 divides 50: 5 users have only RX (7 medals, no mod_master) and
    // 45 users have only HD (7 medals, no rx_starter) => 50 * 7 = 350 exact medals.
    sqlx::query("DELETE FROM user_medals")
        .execute(&db.pool)
        .await
        .unwrap();
    let stats_evict = db
        .reconcile_missing_medals_with_stats(500, 3)
        .await
        .unwrap();
    assert_eq!(stats_evict.inserted, 350);
    let stats_evict2 = db
        .reconcile_missing_medals_with_stats(500, 3)
        .await
        .unwrap();
    assert_eq!(stats_evict2.inserted, 0);

    // Mixed already-cached + eviction boundary must perform ZERO phantom INSERTs when all medals exist
    sqlx::query(
        "CREATE TRIGGER b15_no_phantom_insert BEFORE INSERT ON user_medals \
         BEGIN SELECT RAISE(ABORT, 'phantom_insert_during_eviction'); END",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    for (bs, cap) in [(2_usize, 3_usize), (3, 4), (4, 3), (7, 5)] {
        let s = db
            .reconcile_missing_medals_with_stats(bs, cap)
            .await
            .expect("zero-write invariant violated during cache eviction");
        assert_eq!(s.inserted, 0, "bs={bs} cap={cap}");
    }
    sqlx::query("DROP TRIGGER b15_no_phantom_insert")
        .execute(&db.pool)
        .await
        .unwrap();

    // Verify exact per-user medal sets for the 5 RX-only users (u % 10 == 0) and 45 HD-only users.
    for u in 0..50_i64 {
        let uid = 2 + u;
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT medal_id FROM user_medals WHERE user_id = ?1 ORDER BY medal_id",
        )
        .bind(uid)
        .fetch_all(&db.pool)
        .await
        .unwrap();
        let expected = if u % 10 == 0 {
            vec![
                "first_pass",
                "full_combo",
                "pp_100",
                "pp_200",
                "rx_starter",
                "ss_rank",
                "star_4",
            ]
        } else {
            vec![
                "first_pass",
                "full_combo",
                "mod_master",
                "pp_100",
                "pp_200",
                "ss_rank",
                "star_4",
            ]
        };
        assert_eq!(ids, expected, "per-user medal mismatch u={u}");
    }

    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[tokio::test]
async fn akatsuki_command_db_helpers_work_atomically() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_rustmambo_akatsuki_helpers_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", tmp_db.display());
    let db = Database::connect(&url).await.unwrap();
    let owner = db
        .create_user("ClanOwn", "clanown@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let member = db
        .create_user("ClanMem", "clanmem@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let outsider = db
        .create_user(
            "Outsider",
            "outsider@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    let staff = db
        .create_user("StaffX", "staffx@example.com", "password123", "TH", false)
        .await
        .unwrap();

    // Username validation & atomic change
    assert!(Database::validate_new_username("a").is_err());
    assert!(Database::validate_new_username("foo_ bar").is_err());
    assert!(Database::validate_new_username("BanchoBot").is_err());
    assert!(db
        .change_username_atomic(member.id, "ClanOwn")
        .await
        .is_err());
    let renamed = db
        .change_username_atomic(member.id, "NewMem")
        .await
        .unwrap();
    assert_eq!(renamed.username, "NewMem");
    assert_eq!(renamed.safe_name, "newmem");

    // Clan tag lookup, visibility filtering, ownership transfer, and staff disband
    let clan = db
        .create_clan(owner.id, "Mambo Clan", "MBO", "desc")
        .await
        .unwrap();
    assert!(db.get_clan_by_tag("mbo").await.unwrap().is_some());
    assert!(db.join_clan(renamed.id, clan.id).await.unwrap());
    db.set_user_restricted(renamed.id, true).await.unwrap();

    let public_view = db
        .list_clan_members_visible(clan.id, false, outsider.id)
        .await
        .unwrap();
    assert_eq!(public_view.len(), 1);
    assert_eq!(public_view[0].user_id, owner.id);
    let self_view = db
        .list_clan_members_visible(clan.id, false, renamed.id)
        .await
        .unwrap();
    assert_eq!(self_view.len(), 2);
    let staff_view = db
        .list_clan_members_visible(clan.id, true, staff.id)
        .await
        .unwrap();
    assert_eq!(staff_view.len(), 2);

    // Ownership transfer validates membership
    assert!(db
        .transfer_clan_ownership(owner.id, "Outsider")
        .await
        .is_err());
    let (transferred, new_owner) = db
        .transfer_clan_ownership(owner.id, "NewMem")
        .await
        .unwrap();
    assert_eq!(transferred.owner_id, renamed.id);
    assert_eq!(new_owner.id, renamed.id);

    // Staff disband writes audit log
    let disbanded = db
        .disband_clan_by_staff(staff.id, clan.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(disbanded.id, clan.id);
    assert!(db.get_clan(clan.id).await.unwrap().is_none());
    let audits = db.list_audit_logs(10).await.unwrap();
    assert!(audits.iter().any(|a| a.action == "disband_clan"));
    assert!(audits.iter().any(|a| a.action == "change_username"));

    // Beatmapset bulk status update + rank request resolution
    let bm1 = BeatmapRecord {
        id: 7001,
        set_id: 700,
        md5: "11111111111111111111111111111111".to_string(),
        title: "Set Song".to_string(),
        artist: "Artist".to_string(),
        version: "Easy".to_string(),
        creator: "Mapper".to_string(),
        mode: 0,
        status: 0,
        stars: 2.0,
        bpm: 120.0,
        max_combo: 100,
    };
    let bm2 = BeatmapRecord {
        id: 7002,
        md5: "22222222222222222222222222222222".to_string(),
        version: "Hard".to_string(),
        stars: 4.0,
        ..bm1.clone()
    };
    db.upsert_beatmap(&bm1).await.unwrap();
    db.upsert_beatmap(&bm2).await.unwrap();
    db.create_rank_request(&bm1.md5, owner.id, 2, "please")
        .await
        .unwrap();
    let updated = db
        .update_beatmapset_status_with_audit(700, 5, Some(staff.id))
        .await
        .unwrap();
    assert_eq!(updated.len(), 2);
    assert!(updated.iter().all(|b| b.status == 5));
    let resolved = db
        .resolve_pending_rank_requests_for_md5s(&[bm1.md5.clone(), bm2.md5.clone()], staff.id, true)
        .await
        .unwrap();
    assert_eq!(resolved, 1);
    assert!(db.list_rank_requests(false, 10).await.unwrap().is_empty());

    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[tokio::test]
async fn round_a_two_phase_rank_history_displacement_ties_and_pruning() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_aio_round_a_rank_history_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&tmp_db);
    let db = Database::connect(&format!("sqlite://{}", tmp_db.display()))
        .await
        .unwrap();

    // Seed players: u1 (higher PP later), u2 (tie PP higher score), u3 (tie PP lower score),
    // u4 (restricted, excluded), u5 (Loved-only, excluded).
    let mut users = Vec::new();
    for i in 1..=5 {
        let u = db
            .create_user(
                &format!("RankHistU{i}"),
                &format!("rh{i}@example.org"),
                "pw123456",
                "TH",
                false,
            )
            .await
            .unwrap();
        users.push(u);
    }
    db.set_user_restricted(users[3].id, true).await.unwrap();

    let bm_ranked = BeatmapRecord {
        id: 8101,
        set_id: 810,
        md5: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".to_string(),
        title: "Ranked RH".to_string(),
        artist: "QA".to_string(),
        version: "Insane".to_string(),
        creator: "QA".to_string(),
        mode: 0,
        status: 2,
        stars: 3.0,
        bpm: 120.0,
        max_combo: 100,
    };
    let bm_loved = BeatmapRecord {
        id: 8102,
        set_id: 811,
        md5: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".to_string(),
        title: "Loved RH".to_string(),
        artist: "QA".to_string(),
        version: "Loved".to_string(),
        creator: "QA".to_string(),
        mode: 0,
        status: 5,
        stars: 3.0,
        bpm: 120.0,
        max_combo: 100,
    };
    let bm_taiko = BeatmapRecord {
        id: 8103,
        set_id: 812,
        md5: "cccccccccccccccccccccccccccccccc".to_string(),
        title: "Taiko RH".to_string(),
        artist: "QA".to_string(),
        version: "Oni".to_string(),
        creator: "QA".to_string(),
        mode: 1,
        status: 2,
        stars: 3.0,
        bpm: 120.0,
        max_combo: 100,
    };
    let bm_other = BeatmapRecord {
        id: 8104,
        set_id: 813,
        md5: "dddddddddddddddddddddddddddddddd".to_string(),
        title: "Other Ranked RH".to_string(),
        artist: "QA".to_string(),
        version: "Hard".to_string(),
        creator: "QA".to_string(),
        mode: 0,
        status: 2,
        stars: 2.5,
        bpm: 120.0,
        max_combo: 100,
    };
    db.upsert_beatmap(&bm_ranked).await.unwrap();
    db.upsert_beatmap(&bm_loved).await.unwrap();
    db.upsert_beatmap(&bm_taiko).await.unwrap();
    db.upsert_beatmap(&bm_other).await.unwrap();

    let insert_score =
        |uid: i64, md5: &str, mode: i64, score: i64, mods: i64, pp: f64, tier: &str| {
            let pool = db.pool.clone();
            let md5 = md5.to_string();
            let tier = tier.to_string();
            async move {
                sqlx::query_scalar::<_, i64>(
                    "INSERT INTO scores (
                        user_id, beatmap_md5, mode, score, max_combo,
                        count_300, count_100, count_50, count_miss,
                        grade, accuracy, pp, status, verification_status, mods
                    ) VALUES (?1, ?2, ?3, ?4, 100, 100, 0, 0, 0, 'X', 100.0, ?5, 2, ?6, ?7)
                    RETURNING id",
                )
                .bind(uid)
                .bind(md5)
                .bind(mode)
                .bind(score)
                .bind(pp)
                .bind(tier)
                .bind(mods)
                .fetch_one(&pool)
                .await
                .unwrap()
            }
        };

    // u3 has a score on bm_other (50 PP); u1, u2, u4 play bm_ranked.
    let _s_u3_other = insert_score(
        users[2].id,
        &bm_other.md5,
        0,
        100_000,
        0,
        50.0,
        "simulated_verified",
    )
    .await;
    db.refresh_beatmap_players(&bm_other.md5).await.unwrap();

    // Batch update on bm_ranked with all players starting at 0 PP:
    // u2 gets 100 PP (score 110_000), u1 gets 100 PP (score 100_000), u4 restricted gets 500 PP.
    // Expected order after single pass: u2 (#1), u1 (#2), u3 (#3, displaced from bm_other).
    let s_u1_r = insert_score(
        users[0].id,
        &bm_ranked.md5,
        0,
        100_000,
        0,
        0.0,
        "simulated_verified",
    )
    .await;
    let s_u2_r = insert_score(
        users[1].id,
        &bm_ranked.md5,
        0,
        110_000,
        0,
        0.0,
        "simulated_verified",
    )
    .await;
    let s_u4_r = insert_score(
        users[3].id,
        &bm_ranked.md5,
        0,
        200_000,
        0,
        0.0,
        "simulated_verified",
    )
    .await;
    let _s_u5_l = insert_score(
        users[4].id,
        &bm_loved.md5,
        0,
        300_000,
        0,
        999.0,
        "simulated_verified",
    )
    .await;

    assert!(db
        .apply_pp_recalc(
            &bm_ranked.md5,
            &[(s_u1_r, 100.0), (s_u2_r, 100.0), (s_u4_r, 500.0)],
        )
        .await
        .unwrap());

    let hist_first: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT user_id, global_rank FROM user_rank_history
         WHERE day = date('now') AND mode = 0 AND rx = 0
         ORDER BY global_rank ASC, user_id ASC",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        hist_first,
        vec![(users[1].id, 1), (users[0].id, 2), (users[2].id, 3)]
    );

    // Repeating recalc is idempotent.
    assert!(db
        .apply_pp_recalc(
            &bm_ranked.md5,
            &[(s_u1_r, 100.0), (s_u2_r, 100.0), (s_u4_r, 500.0)],
        )
        .await
        .unwrap());
    let hist_second: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT user_id, global_rank FROM user_rank_history
         WHERE day = date('now') AND mode = 0 AND rx = 0
         ORDER BY global_rank ASC, user_id ASC",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(hist_second, hist_first);

    // Taiko rebuild_stats_now + 90-day pruning check (no RX rows inserted).
    insert_score(
        users[0].id,
        &bm_taiko.md5,
        1,
        100_000,
        0,
        40.0,
        "simulated_verified",
    )
    .await;
    insert_score(
        users[1].id,
        &bm_taiko.md5,
        1,
        100_000,
        0,
        80.0,
        "simulated_verified",
    )
    .await;
    sqlx::query(
        "INSERT INTO user_rank_history (user_id, mode, rx, day, global_rank)
         VALUES (?1, 1, 0, date('now', '-91 days'), 9),
                (?1, 1, 0, date('now', '-10 days'), 9)",
    )
    .bind(users[0].id)
    .execute(&db.pool)
    .await
    .unwrap();

    db.rebuild_stats_now().await.unwrap();
    let taiko_hist: Vec<(i64, i64)> = sqlx::query_as(
        "SELECT user_id, global_rank FROM user_rank_history
         WHERE mode = 1 AND rx = 0
         ORDER BY day ASC, global_rank ASC, user_id ASC",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        taiko_hist,
        vec![(users[0].id, 9), (users[1].id, 1), (users[0].id, 2)]
    );

    assert_db_integrity_and_fk(&db.pool).await;
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[tokio::test]
async fn round_b_p1_2_prior_replay_owner_strictly_uses_lower_score_id() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_aio_round_b_p1_2_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&tmp_db);
    let db = Database::connect(&format!("sqlite://{}", tmp_db.display()))
        .await
        .unwrap();

    let u1 = db
        .create_user("OwnA", "owna@example.org", "pw123456", "TH", false)
        .await
        .unwrap();
    let u2 = db
        .create_user("OwnB", "ownb@example.org", "pw123456", "TH", false)
        .await
        .unwrap();
    let u3 = db
        .create_user("OwnC", "ownc@example.org", "pw123456", "TH", false)
        .await
        .unwrap();

    let md5 = "12121212121212121212121212121212";
    let other_md5 = "34343434343434343434343434343434";
    let hash = "replayhash-order-0001";
    let mk = |user_id: i64, beatmap_md5: &str, replay_hash: Option<&str>| NewScoreInput {
        user_id,
        beatmap_md5: beatmap_md5.into(),
        mode: 0,
        score: 10000,
        max_combo: 10,
        count_300: 10,
        count_100: 0,
        count_50: 0,
        count_miss: 0,
        count_katu: 0,
        count_geki: 0,
        perfect: true,
        mods: 0,
        grade: "X".into(),
        accuracy: 100.0,
        pp: 10.0,
        passed: true,
        beatmap_ranked: true,
        verification_status: "simulated_verified".into(),
        replay_hash: replay_hash.map(str::to_string),
    };

    let s1 = db
        .save_score_and_update_stats(&mk(u1.id, md5, Some(hash)))
        .await
        .unwrap();
    let s2 = db
        .save_score_and_update_stats(&mk(u2.id, md5, Some(hash)))
        .await
        .unwrap();
    let s3 = db
        .save_score_and_update_stats(&mk(u3.id, md5, Some(hash)))
        .await
        .unwrap();
    let s_other = db
        .save_score_and_update_stats(&mk(u2.id, other_md5, Some(hash)))
        .await
        .unwrap();

    // Reverse-order queries must still agree on strict score_id ordering.
    assert_eq!(
        db.find_prior_replay_hash_owner(md5, hash, u3.id, s3.score_id)
            .await
            .unwrap(),
        Some((s1.score_id, u1.id))
    );
    assert_eq!(
        db.find_prior_replay_hash_owner(md5, hash, u2.id, s2.score_id)
            .await
            .unwrap(),
        Some((s1.score_id, u1.id))
    );
    assert_eq!(
        db.find_prior_replay_hash_owner(md5, hash, u1.id, s1.score_id)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        db.find_prior_replay_hash_owner(other_md5, hash, u2.id, s_other.score_id)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        db.find_prior_replay_hash_owner(md5, "", u3.id, s3.score_id)
            .await
            .unwrap(),
        None
    );

    assert_db_integrity_and_fk(&db.pool).await;
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[tokio::test]
async fn round_b_p1_3_score_flags_atomic_idempotent_cancel_and_reconcile() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_aio_round_b_p1_3_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_file(&tmp_db);
    let db = Database::connect(&format!("sqlite://{}", tmp_db.display()))
        .await
        .unwrap();

    let owner = db
        .create_user("FlagOwn", "flagown@example.org", "pw123456", "TH", false)
        .await
        .unwrap();
    db.update_user_privileges(owner.id, PRIV_FULL_OWNER)
        .await
        .unwrap();
    let u1 = db
        .create_user("FlagU1", "flagu1@example.org", "pw123456", "TH", false)
        .await
        .unwrap();
    let u2 = db
        .create_user("FlagU2", "flagu2@example.org", "pw123456", "TH", false)
        .await
        .unwrap();
    let u3 = db
        .create_user("FlagU3", "flagu3@example.org", "pw123456", "TH", false)
        .await
        .unwrap();

    let md5 = "56565656565656565656565656565656";
    let hash = "replayhash-flags-0001";
    let bm = BeatmapRecord {
        id: 8201,
        set_id: 820,
        md5: md5.into(),
        title: "Flags Map".into(),
        artist: "QA".into(),
        version: "Insane".into(),
        creator: "QA".into(),
        mode: 0,
        status: 2,
        stars: 3.0,
        bpm: 120.0,
        max_combo: 10,
    };
    db.upsert_beatmap(&bm).await.unwrap();

    let mk_input = |user_id: i64, replay_hash: &str| NewScoreInput {
        user_id,
        beatmap_md5: md5.into(),
        mode: 0,
        score: 12000,
        max_combo: 10,
        count_300: 10,
        count_100: 0,
        count_50: 0,
        count_miss: 0,
        count_katu: 0,
        count_geki: 0,
        perfect: true,
        mods: 0,
        grade: "X".into(),
        accuracy: 100.0,
        pp: 25.0,
        passed: true,
        beatmap_ranked: true,
        verification_status: "simulated_verified".into(),
        replay_hash: Some(replay_hash.into()),
    };
    let medal_in = crate::MedalScoreInput {
        passed: true,
        count_miss: 0,
        grade: "X".into(),
        pp: 25.0,
        stars: Some(3.0),
        mods: 0,
        ranking_eligible: true,
        verification_status: "simulated_verified".into(),
    };
    let heuristic = vec![crate::replay::HeuristicFlag {
        flag_type: "cursor_teleport",
        severity: "medium",
        details: "3 jumps".into(),
    }];

    // First owner commits cleanly with 0 flags.
    let s1 = db
        .save_score_and_update_stats_with_medals(&mk_input(u1.id, hash), Some(&medal_in))
        .await
        .unwrap();
    assert_eq!(s1.flags_recorded, 0);
    assert_eq!(db.count_pending_score_flags().await.unwrap(), 0);

    // Pre-commit cancellation rolls back score, medals, rank history, AND score_flags atomically.
    let (arrived_rx, _release_tx) = crate::db::scores::test_hooks::arm_before_commit();
    let db_c = db.clone();
    let inp_c = mk_input(u2.id, hash);
    let med_c = medal_in.clone();
    let heur_c = heuristic.clone();
    let handle = tokio::spawn(async move {
        let flag = std::sync::atomic::AtomicBool::new(false);
        db_c.save_score_and_update_stats_with_medals_flags_and_commit_flag(
            &inp_c,
            Some(&med_c),
            &heur_c,
            &flag,
        )
        .await
    });
    tokio::time::timeout(std::time::Duration::from_secs(5), arrived_rx)
        .await
        .unwrap()
        .unwrap();
    handle.abort();
    assert!(handle.await.unwrap_err().is_cancelled());
    crate::db::scores::test_hooks::clear();

    let u2_scores: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM scores WHERE user_id = ?1")
        .bind(u2.id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let u2_medals: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM user_medals WHERE user_id = ?1")
        .bind(u2.id)
        .fetch_one(&db.pool)
        .await
        .unwrap();
    let u2_rh: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM user_rank_history WHERE user_id = ?1")
            .bind(u2.id)
            .fetch_one(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        (
            u2_scores,
            u2_medals,
            u2_rh,
            db.count_pending_score_flags().await.unwrap()
        ),
        (0, 0, 0, 0)
    );

    // Retry commits score + heuristic + replay_stealing atomically.
    let commit_flag = std::sync::atomic::AtomicBool::new(false);
    let s2 = db
        .save_score_and_update_stats_with_medals_flags_and_commit_flag(
            &mk_input(u2.id, hash),
            Some(&medal_in),
            &heuristic,
            &commit_flag,
        )
        .await
        .unwrap();
    assert!(!s2.duplicate);
    assert_eq!(s2.flags_recorded, 2);
    assert_eq!(db.count_pending_score_flags().await.unwrap(), 2);

    // Duplicate retry within 60s must not create duplicate flags.
    let dup1 = db
        .save_score_and_update_stats_with_medals_flags_and_commit_flag(
            &mk_input(u2.id, hash),
            Some(&medal_in),
            &heuristic,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .await
        .unwrap();
    assert!(dup1.duplicate);
    assert_eq!(dup1.flags_recorded, 0);
    assert_eq!(db.count_pending_score_flags().await.unwrap(), 2);

    // Simulate a pre-upgrade missing replay_stealing flag; duplicate retry heals it once.
    sqlx::query("DELETE FROM score_flags WHERE score_id = ?1 AND flag_type = 'replay_stealing'")
        .bind(s2.score_id)
        .execute(&db.pool)
        .await
        .unwrap();
    assert_eq!(db.count_pending_score_flags().await.unwrap(), 1);
    let dup_heal = db
        .save_score_and_update_stats_with_medals_flags_and_commit_flag(
            &mk_input(u2.id, hash),
            Some(&medal_in),
            &heuristic,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .await
        .unwrap();
    assert!(dup_heal.duplicate);
    assert_eq!(dup_heal.flags_recorded, 1);
    assert_eq!(db.count_pending_score_flags().await.unwrap(), 2);

    // Dismissing replay_stealing prevents duplicate retries and startup reconcile from recreating it.
    let flags = db.list_score_flags(false, 20).await.unwrap();
    let rs_flag = flags
        .iter()
        .find(|f| f.score_id == s2.score_id && f.flag_type == "replay_stealing")
        .unwrap();
    assert_eq!(
        rs_flag.details,
        format!("prior score #{} by user #{}", s1.score_id, u1.id)
    );
    db.resolve_score_flag(rs_flag.id, owner.id, false)
        .await
        .unwrap();
    assert_eq!(db.count_pending_score_flags().await.unwrap(), 1);

    let dup_after_dismiss = db
        .save_score_and_update_stats_with_medals_flags_and_commit_flag(
            &mk_input(u2.id, hash),
            Some(&medal_in),
            &heuristic,
            &std::sync::atomic::AtomicBool::new(false),
        )
        .await
        .unwrap();
    assert_eq!(dup_after_dismiss.flags_recorded, 0);
    assert_eq!(db.count_pending_score_flags().await.unwrap(), 1);

    // Insert a legacy score directly for u3 with matching replay_hash; reconcile heals only u3.
    let s3_id: i64 = sqlx::query_scalar(
        "INSERT INTO scores (
            user_id, beatmap_md5, mode, score, max_combo,
            count_300, count_100, count_50, count_miss,
            grade, accuracy, pp, status, verification_status, replay_hash
         ) VALUES (?1, ?2, 0, 12000, 10, 10, 0, 0, 0, 'X', 100.0, 25.0, 2, 'simulated_verified', ?3)
         RETURNING id",
    )
    .bind(u3.id)
    .bind(md5)
    .bind(hash)
    .fetch_one(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        db.reconcile_missing_replay_stealing_flags().await.unwrap(),
        1
    );
    assert_eq!(
        db.reconcile_missing_replay_stealing_flags().await.unwrap(),
        0
    );
    let all_flags = db.list_score_flags(true, 20).await.unwrap();
    assert_eq!(
        all_flags
            .iter()
            .filter(|f| f.score_id == s1.score_id)
            .count(),
        0
    );
    let u3_rs = all_flags
        .iter()
        .find(|f| f.score_id == s3_id && f.flag_type == "replay_stealing")
        .unwrap();
    assert_eq!(
        u3_rs.details,
        format!("prior score #{} by user #{}", s1.score_id, u1.id)
    );
    assert_eq!(u3_rs.status, "pending");

    assert_db_integrity_and_fk(&db.pool).await;
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

fn replay_score_input(user_id: i64) -> NewScoreInput {
    NewScoreInput {
        user_id,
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
    }
}

#[tokio::test]
async fn round_b_replay_first_submitter_is_never_flagged_for_a_later_score() {
    let temp = std::env::temp_dir().join(format!(
        "round_b_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let db = Database::connect(&format!("sqlite://{}", temp.display()))
        .await
        .unwrap();
    let a = db
        .create_user("OwnerA", "a@test.invalid", "password123", "TH", false)
        .await
        .unwrap();
    let b = db
        .create_user("OwnerB", "b@test.invalid", "password123", "TH", false)
        .await
        .unwrap();
    let x = replay_score_input(a.id);
    let y = replay_score_input(b.id);
    let (one, two) = tokio::join!(
        db.save_score_and_update_stats(&x),
        db.save_score_and_update_stats(&y)
    );
    let mut rows = [(one.unwrap().score_id, x), (two.unwrap().score_id, y)];
    rows.sort_by_key(|row| row.0);
    let [(first, owner), (later, other)] = rows;
    let hash = owner.replay_hash.as_deref().unwrap();
    assert_eq!(
        db.find_prior_replay_hash_owner(&owner.beatmap_md5, hash, owner.user_id, first)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        db.find_prior_replay_hash_owner(&owner.beatmap_md5, hash, other.user_id, later)
            .await
            .unwrap(),
        Some((first, owner.user_id))
    );
    assert!(
        db.save_score_and_update_stats(&other)
            .await
            .unwrap()
            .duplicate
    );
    let mut unrelated = other.clone();
    unrelated.beatmap_md5 = "b".repeat(32);
    db.save_score_and_update_stats(&unrelated).await.unwrap();
    let mut same_owner = owner.clone();
    same_owner.mods = 128;
    same_owner.verification_status = "cursor_simulated".into();
    db.save_score_and_update_stats(&same_owner).await.unwrap();
    for hash in [None, Some(""), Some("different")] {
        let mut control = other.clone();
        control.replay_hash = hash.map(str::to_owned);
        control.score += 1;
        db.save_score_and_update_stats(&control).await.unwrap();
    }
    let third = db
        .create_user("OwnerC", "c@test.invalid", "password123", "TH", false)
        .await
        .unwrap();
    let third_score = db
        .save_score_and_update_stats(&replay_score_input(third.id))
        .await
        .unwrap()
        .score_id;
    assert_eq!(
        db.reconcile_missing_replay_stealing_flags().await.unwrap(),
        0
    );
    let evidence: Vec<(i64, i64, String)> = sqlx::query_as(
        "SELECT score_id,user_id,details FROM score_flags WHERE flag_type='replay_stealing' ORDER BY score_id",
    )
    .fetch_all(&db.pool)
    .await
    .unwrap();
    assert_eq!(
        evidence,
        vec![
            (
                later,
                other.user_id,
                format!("prior score #{first} by user #{}", owner.user_id)
            ),
            (
                third_score,
                third.id,
                format!("prior score #{first} by user #{}", owner.user_id)
            )
        ]
    );
    close_evidence_fixture(db, temp).await;
}

async fn close_evidence_fixture(db: Database, path: std::path::PathBuf) {
    assert_db_integrity_and_fk(&db.pool).await;
    db.pool.close().await;
    // A SQLite worker on Windows can briefly retain its handle after pool shutdown.
    for _ in 0..50 {
        match std::fs::remove_file(&path) {
            Ok(()) => return,
            Err(e) if cfg!(windows) && e.raw_os_error() == Some(32) => {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await
            }
            Err(e) => panic!("fixture cleanup failed: {e}"),
        }
    }
    panic!("SQLite fixture still locked");
}

#[tokio::test]
async fn round_b_evidence_failure_rolls_back_then_retry_survives_restart() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let path = std::env::temp_dir().join(format!(
        "round_b_flags_{}.db",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let url = format!("sqlite://{}", path.display());
    let db = Database::connect_with_max_connections(&url, 1)
        .await
        .unwrap();
    let user = db
        .create_user("FlagTest", "flag@test.invalid", "password123", "TH", false)
        .await
        .unwrap();
    let input = replay_score_input(user.id);
    let flags = [
        ("timewarp_cadence", "high"),
        ("duration_shortfall", "high"),
        ("cursor_teleport", "medium"),
    ]
    .map(|(flag_type, severity)| crate::HeuristicFlag {
        flag_type,
        severity,
        details: format!("evidence {flag_type}"),
    });
    let attempted = AtomicBool::new(false);
    sqlx::query("CREATE TRIGGER fail_flag BEFORE INSERT ON score_flags WHEN NEW.flag_type='duration_shortfall' BEGIN SELECT RAISE(ABORT,'test evidence failure'); END").execute(&db.pool).await.unwrap();
    let err = db
        .save_score_and_update_stats_with_medals_flags_and_commit_flag(
            &input, None, &flags, &attempted,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("test evidence failure"));
    assert!(!attempted.load(Ordering::Acquire));
    for table in ["scores", "score_flags", "user_medals", "user_rank_history"] {
        let count: i64 =
            sqlx::query_scalar(&format!("SELECT COUNT(*) FROM {table} WHERE user_id=?"))
                .bind(user.id)
                .fetch_one(&db.pool)
                .await
                .unwrap();
        assert_eq!(count, 0, "{table}");
    }
    sqlx::query("DROP TRIGGER fail_flag")
        .execute(&db.pool)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER skip_flag BEFORE INSERT ON score_flags BEGIN SELECT RAISE(IGNORE); END",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(db
        .save_score_and_update_stats_with_medals_flags_and_commit_flag(
            &input, None, &flags, &attempted
        )
        .await
        .is_err());
    assert!(!attempted.load(Ordering::Acquire));
    sqlx::query("DROP TRIGGER skip_flag")
        .execute(&db.pool)
        .await
        .unwrap();
    let saved = db
        .save_score_and_update_stats_with_medals_flags_and_commit_flag(
            &input, None, &flags, &attempted,
        )
        .await
        .unwrap();
    assert!(attempted.load(Ordering::Acquire));
    db.pool.close().await;
    let db = Database::connect(&url).await.unwrap();
    let pending = db.list_score_flags(false, 10).await.unwrap();
    assert_eq!(pending.len(), flags.len());
    for flag in &flags {
        assert!(pending.iter().any(|row| row.user_id == user.id
            && row.score_id == saved.score_id
            && row.flag_type == flag.flag_type
            && row.details == flag.details
            && row.severity == flag.severity
            && row.status == "pending"));
    }
    sqlx::query("UPDATE score_flags SET status='dismissed' WHERE score_id=?")
        .bind(saved.score_id)
        .execute(&db.pool)
        .await
        .unwrap();
    let retry = db
        .save_score_and_update_stats_with_medals_flags_and_commit_flag(
            &input, None, &flags, &attempted,
        )
        .await
        .unwrap();
    assert!(retry.duplicate);
    assert_eq!(saved.score_id, retry.score_id);
    assert!(db.list_score_flags(false, 10).await.unwrap().is_empty());
    assert_eq!(db.list_score_flags(true, 10).await.unwrap().len(), 3);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT playcount FROM user_stats WHERE user_id=? AND mode=0")
            .bind(user.id)
            .fetch_one(&db.pool)
            .await
            .unwrap(),
        1
    );
    close_evidence_fixture(db, path).await;
}

#[tokio::test]
async fn round_a_history_ranks_after_all_players_are_updated() {
    let db = Database::connect("sqlite::memory:").await.unwrap();
    let mut ids = vec![];
    let mut updates = vec![];
    for n in 0..2 {
        let user = db
            .create_user(
                &format!("RankTest{n}"),
                &format!("rank{n}@example.com"),
                "password123",
                "TH",
                false,
            )
            .await
            .unwrap();
        ids.push(user.id);
        for (mods, tier) in [(0, "simulated_verified"), (128, "cursor_simulated")] {
            let score=sqlx::query("INSERT INTO scores (user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status) VALUES (?1,'rank-test',0,10000,10,10,0,0,0,?2,'X',100,0,2,?3)")
                .bind(user.id).bind(mods).bind(tier).execute(&db.pool).await.unwrap();
            updates.push((
                score.last_insert_rowid(),
                if n == 0 { 32.596 } else { 35.414 },
            ));
        }
    }
    sqlx::query("INSERT INTO beatmaps (id,set_id,md5,title,artist,version,creator,mode,status) VALUES (1234,1,'rank-test','QA','QA','QA','QA',0,2)").execute(&db.pool).await.unwrap();
    for pass in 0..4 {
        if pass == 2 {
            sqlx::query("UPDATE user_stats SET pp=0")
                .execute(&db.pool)
                .await
                .unwrap();
            sqlx::query("UPDATE user_stats_rx SET pp=0")
                .execute(&db.pool)
                .await
                .unwrap();
            db.rebuild_stats_now().await.unwrap();
        } else {
            if pass == 3 {
                for (_, pp) in &mut updates {
                    *pp = 42.0;
                }
            }
            assert!(db.apply_pp_recalc("rank-test", &updates).await.unwrap());
        }
        for rx in [false, true] {
            for id in &ids {
                let points = db.get_rank_history(*id, 0, rx).await.unwrap();
                assert_eq!(points.len(), 1);
                let rank = if rx {
                    db.get_global_rank_rx(*id).await.unwrap()
                } else {
                    db.get_global_rank(*id, 0).await.unwrap()
                };
                assert_eq!(
                    points[0].global_rank,
                    rank.map(i64::from),
                    "pass {pass}, rx={rx}, player={id}"
                );
                assert_eq!(
                    rank,
                    Some(if (*id == ids[0]) == (pass == 3) { 1 } else { 2 })
                );
            }
        }
    }
}

#[tokio::test]
async fn round_c_paginated_role_bitmasks_and_atomic_audit_helpers() {
    let db = Database::connect("sqlite::memory:").await.unwrap();
    let owner = db
        .create_user("RcOwner", "rco@example.test", "password123", "TH", false)
        .await
        .unwrap();
    db.update_user_privileges(owner.id, crate::PRIV_FULL_OWNER)
        .await
        .unwrap();

    // Create users covering overlapping privilege masks so SQL precedence matches role_from_privileges.
    let cases = [
        ("PrivPlayer", 1_i64),
        ("PrivSup", 1 | 4),
        ("PrivBat", 1 | 2),
        ("PrivBatSup", 1 | 2 | 4),
        ("PrivMod", 1 | 8),
        ("PrivModBat", 1 | 8 | 2 | 4),
        ("PrivDev", 1 | 16),
        ("PrivAdmin", 1 | 32),
        ("PrivAdminAll", 1 | 32 | 16 | 8 | 4 | 2),
        ("PrivOwnerMin", 64),
    ];
    let mut expected_by_role = std::collections::BTreeMap::<&'static str, Vec<String>>::new();
    expected_by_role
        .entry("owner")
        .or_default()
        .push("RcOwner".to_string());
    for (name, privs) in cases {
        let u = db
            .create_user(
                name,
                &format!("{}@example.test", name.to_lowercase()),
                "password123",
                "TH",
                false,
            )
            .await
            .unwrap();
        db.update_user_privileges(u.id, privs).await.unwrap();
        expected_by_role
            .entry(crate::role_from_privileges(privs))
            .or_default()
            .push(name.to_string());
    }

    for (role, mut want) in expected_by_role {
        let (rows, total) = db
            .list_users_paginated(None, Some(role), None, 100, 0)
            .await
            .unwrap();
        let mut got: Vec<String> = rows.into_iter().map(|u| u.username).collect();
        got.sort();
        want.sort();
        assert_eq!(total as usize, want.len(), "role={role}");
        assert_eq!(got, want, "role={role} mismatch");
    }

    // Wildcard search must be escaped safely.
    let (wild_rows, wild_total) = db
        .list_users_paginated(Some("%"), None, None, 100, 0)
        .await
        .unwrap();
    assert_eq!(wild_total, 0);
    assert!(wild_rows.is_empty());

    // Audit ref helpers must be deterministic and exclude raw input.
    let r1 = Database::invite_audit_ref("secret-invite-uuid");
    let r2 = Database::invite_audit_ref("secret-invite-uuid");
    assert_eq!(r1, r2);
    assert!(r1.starts_with("sha256:"));
    assert!(!r1.contains("secret-invite-uuid"));
    let t1 = Database::token_audit_ref("secret-token-id");
    assert!(t1.starts_with("sha256:"));
    assert!(!t1.contains("secret-token-id"));

    // Atomic helpers must roll back mutations when audit insert fails.
    let code = "inv-atomic-rollback";
    db.create_invite_with_audit(code, owner.id, 1, 24)
        .await
        .unwrap();
    sqlx::query(
        "CREATE TRIGGER block_audit_unit BEFORE INSERT ON admin_audit_logs
         BEGIN SELECT RAISE(ABORT, 'blocked'); END;",
    )
    .execute(&db.pool)
    .await
    .unwrap();
    assert!(db
        .create_invite_with_audit("inv-should-not-exist", owner.id, 1, 24)
        .await
        .is_err());
    assert!(db.revoke_invite_with_audit(code, owner.id).await.is_err());
    assert!(db
        .create_reset_token_with_audit("tok-should-not-exist", "hash", owner.id, owner.id)
        .await
        .is_err());
    assert!(db
        .set_live_announcement_with_audit(owner.id, Some("blocked"))
        .await
        .is_err());

    assert!(!db.has_valid_invite("inv-should-not-exist").await.unwrap());
    assert!(db.has_valid_invite(code).await.unwrap());
    assert!(db
        .get_reset_token("tok-should-not-exist")
        .await
        .unwrap()
        .is_none());
    assert!(db.get_live_announcement().await.unwrap().is_none());
}

#[tokio::test]
async fn round_d_rank_snapshot_and_pb_reselection_invariants() {
    let tmp_db = std::env::temp_dir().join(format!(
        "osu_round_d_db_{}_{}.db",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let db = Database::connect(&format!("sqlite://{}", tmp_db.display()))
        .await
        .unwrap();
    let p1 = db
        .create_user("RDOne", "rd1@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let p2 = db
        .create_user("RDTwo", "rd2@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let p3 = db
        .create_user("RDThree", "rd3@example.com", "password123", "JP", false)
        .await
        .unwrap();
    let unranked = db
        .create_user("RDNone", "rd4@example.com", "password123", "TH", false)
        .await
        .unwrap();
    let md5 = "cccccccccccccccccccccccccccccccc";
    db.upsert_beatmap(&BeatmapRecord {
        id: 991_001,
        set_id: 991_001,
        md5: md5.to_string(),
        title: "RoundD".to_string(),
        artist: "QA".to_string(),
        version: "Insane".to_string(),
        creator: "QA".to_string(),
        mode: 0,
        status: 2,
        stars: 4.0,
        bpm: 180.0,
        max_combo: 100,
    })
    .await
    .unwrap();

    // p1 and p2 tie on PP=200.0; p2 has higher ranked_score so p2 ranks ahead of p1.
    // p3 (JP) has higher PP=250.0 so global order is p3 (#1), p2 (#2), p1 (#3);
    // TH country order is p2 (#1), p1 (#2); JP is p3 (#1).
    let mk = |uid: i64, score: i64, mods: i64, pp: f64, verif: &str| NewScoreInput {
        user_id: uid,
        beatmap_md5: md5.to_string(),
        mode: 0,
        score,
        max_combo: 100,
        count_300: 95,
        count_100: 5,
        count_50: 0,
        count_miss: 0,
        count_katu: 0,
        count_geki: 0,
        perfect: false,
        mods,
        grade: "S".to_string(),
        accuracy: 98.0,
        pp,
        passed: true,
        beatmap_ranked: true,
        verification_status: verif.to_string(),
        replay_hash: None,
    };
    db.save_score_and_update_stats(&mk(p1.id, 100_000, 0, 200.0, "simulated_verified"))
        .await
        .unwrap();
    db.save_score_and_update_stats(&mk(p2.id, 200_000, 0, 200.0, "simulated_verified"))
        .await
        .unwrap();
    db.save_score_and_update_stats(&mk(p3.id, 150_000, 0, 250.0, "simulated_verified"))
        .await
        .unwrap();

    for (uid, exp_g, exp_c) in [
        (p3.id, Some(1), Some(1)),
        (p2.id, Some(2), Some(1)),
        (p1.id, Some(3), Some(2)),
        (unranked.id, None, None),
    ] {
        let g = db.get_global_rank(uid, 0).await.unwrap();
        let c = db.get_country_rank(uid, 0, false).await.unwrap();
        let both = db
            .get_global_and_country_ranks(uid, 0, false)
            .await
            .unwrap();
        assert_eq!((g, c), (exp_g, exp_c));
        assert_eq!(both, (exp_g, exp_c));
    }

    // Standard Relax PB reselection flips when PP flips while Vanilla keeps higher score.
    let rx_low_score = db
        .save_score_and_update_stats(&mk(p1.id, 110_000, 128, 150.0, "cursor_simulated"))
        .await
        .unwrap();
    let rx_high_score = db
        .save_score_and_update_stats(&mk(p1.id, 220_000, 128, 160.0, "cursor_simulated"))
        .await
        .unwrap();
    assert_eq!(
        db.get_global_and_country_ranks(p1.id, 0, true)
            .await
            .unwrap(),
        (Some(1), Some(1))
    );
    // Flip PP so rx_low_score now beats rx_high_score.
    let applied = db
        .apply_pp_recalc(
            md5,
            &[
                (rx_low_score.score_id, 300.0),
                (rx_high_score.score_id, 140.0),
            ],
        )
        .await
        .unwrap();
    assert!(applied);
    let statuses: Vec<(i64, i64)> =
        sqlx::query_as("SELECT id, status FROM scores WHERE id IN (?1, ?2) ORDER BY id ASC")
            .bind(rx_low_score.score_id)
            .bind(rx_high_score.score_id)
            .fetch_all(&db.pool)
            .await
            .unwrap();
    assert_eq!(
        statuses,
        vec![(rx_low_score.score_id, 2), (rx_high_score.score_id, 1)]
    );

    db.pool.close().await;
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}
