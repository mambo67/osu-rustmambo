use std::net::SocketAddr;

use osu_aio_core::{
    auth::sha256_hex, BeatmapRecord, Database, NewScoreInput, ServerConfig, PRIV_ADMIN, PRIV_BAT,
    PRIV_FULL_OWNER, PRIV_MOD, PRIV_PLAYER, PRIV_SUPPORTER,
};
use osu_aio_server::build_router;
use osu_aio_server::state::AppState;
use serde_json::Value;
use sqlx::SqlitePool;

struct LocalEnv {
    base_dir: std::path::PathBuf,
    db_url: String,
    db: Database,
    state: AppState,
    base_url: String,
    handle: tokio::task::JoinHandle<()>,
}

impl Drop for LocalEnv {
    fn drop(&mut self) {
        self.handle.abort();
        let _ = std::fs::remove_dir_all(&self.base_dir);
    }
}

async fn spawn_local(label: &str) -> LocalEnv {
    let unique = format!(
        "osu_round_c_{}_{}_{}",
        label,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let base_dir = std::env::temp_dir().join(unique);
    let data_dir = base_dir.join("data");
    std::fs::create_dir_all(data_dir.join("beatmaps")).unwrap();
    std::fs::create_dir_all(data_dir.join("replays")).unwrap();

    let db_path = data_dir.join("test.db");
    let db_url = format!("sqlite://{}", db_path.display());
    let config = ServerConfig {
        server_name: "RustMambo-RoundC".to_string(),
        host: "127.0.0.1".to_string(),
        port: 0,
        domain: "localhost".to_string(),
        database_url: db_url.clone(),
        data_dir: data_dir.to_string_lossy().to_string(),
        registration_enabled: true,
        auto_owner_first_user: true,
        ..Default::default()
    };

    let db = Database::connect(&config.database_url).await.unwrap();
    let state = AppState::new(config, db.clone());
    let app = build_router(state.clone());

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await;
    });

    LocalEnv {
        base_dir,
        db_url,
        db,
        state,
        base_url: format!("http://{addr}"),
        handle,
    }
}

async fn login(client: &reqwest::Client, base_url: &str, username: &str, password: &str) -> String {
    let res = client
        .post(format!("{base_url}/api/auth/login"))
        .json(&serde_json::json!({ "username": username, "password": password }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 200, "login failed for {username}");
    let body: Value = res.json().await.unwrap();
    body["token"].as_str().unwrap().to_string()
}

fn minimal_osu(bid: i64) -> Vec<u8> {
    let mut s = format!(
        "osu file format v14\n[General]\nMode:0\n[Metadata]\nBeatmapID:{bid}\n\
         [Difficulty]\nHPDrainRate:5\nCircleSize:4\nOverallDifficulty:7\n\
         ApproachRate:9\nSliderMultiplier:1.4\nSliderTickRate:1\n\
         [TimingPoints]\n0,500,4,2,0,100,1,0\n[HitObjects]\n"
    );
    for i in 0..10 {
        s.push_str(&format!(
            "{},160,{},1,0,0:0:0:0:\n",
            128 + (i % 2) * 160,
            1000 + i * 500
        ));
    }
    s.into_bytes()
}

#[tokio::test]
async fn c1_admin_audit_atomic_no_secret_leak_and_complete_coverage() {
    let env = spawn_local("c1").await;
    let client = reqwest::Client::new();
    let pool = SqlitePool::connect(&env.db_url).await.unwrap();

    let owner = env
        .db
        .create_user(
            "AuditOwner",
            "owner@example.test",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    env.db
        .update_user_privileges(owner.id, PRIV_FULL_OWNER)
        .await
        .unwrap();
    let player = env
        .db
        .create_user(
            "AuditTarget",
            "target@example.test",
            "password123",
            "JP",
            false,
        )
        .await
        .unwrap();

    let owner_tok = login(&client, &env.base_url, "AuditOwner", "password123").await;

    // 1. Seed a ranked beatmap with one score so bulk PP recalc has work to inspect.
    let osu_bytes = minimal_osu(77001);
    let map_md5 = osu_aio_core::auth::md5_hex(&osu_bytes);
    std::fs::write(env.base_dir.join("data/beatmaps/77001.osu"), &osu_bytes).unwrap();
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 77001,
            set_id: 7700,
            md5: map_md5.clone(),
            artist: "Audit".into(),
            title: "Map".into(),
            version: "Normal".into(),
            creator: "Mapper".into(),
            mode: 0,
            status: 2,
            stars: 2.0,
            bpm: 120.0,
            max_combo: 10,
        })
        .await
        .unwrap();
    env.db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: player.id,
            beatmap_md5: map_md5.clone(),
            mode: 0,
            score: 50_000,
            max_combo: 10,
            count_300: 10,
            count_100: 0,
            count_50: 0,
            count_geki: 0,
            count_katu: 0,
            count_miss: 0,
            grade: "SS".into(),
            accuracy: 100.0,
            mods: 0,
            pp: 10.0,
            perfect: true,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".into(),
            replay_hash: None,
        })
        .await
        .unwrap();

    // 2. Invite create/revoke, reset token, and announcement must audit without raw secrets.
    let create_res = client
        .post(format!("{}/api/admin/invites", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({ "max_uses": 3, "expires_in_hours": 24 }))
        .send()
        .await
        .unwrap();
    assert_eq!(create_res.status(), 200);
    assert_eq!(
        create_res
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("private, no-store")
    );
    let invite_code = create_res.json::<Value>().await.unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();
    let expected_invite_ref = format!("sha256:{}", &sha256_hex(invite_code.as_bytes())[..12]);

    let revoke_res = client
        .delete(format!("{}/api/admin/invites/{invite_code}", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(revoke_res.status(), 200);

    let reset_res = client
        .post(format!(
            "{}/api/admin/users/{}/reset-token",
            env.base_url, player.id
        ))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(reset_res.status(), 200);
    assert_eq!(
        reset_res
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("private, no-store")
    );
    let reset_token = reset_res.json::<Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    let (token_id, token_secret) = reset_token.split_once('.').unwrap();
    let expected_token_ref = format!("sha256:{}", &sha256_hex(token_id.as_bytes())[..12]);

    let ann_res = client
        .put(format!("{}/api/admin/announcement", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({ "message": "Audit OK" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ann_res.status(), 200);

    let clear_res = client
        .put(format!("{}/api/admin/announcement", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({ "message": null }))
        .send()
        .await
        .unwrap();
    assert_eq!(clear_res.status(), 200);

    let audit_res = client
        .get(format!("{}/api/admin/audit?limit=50", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(audit_res.status(), 200);
    assert_eq!(
        audit_res
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("private, no-store")
    );
    let audit_text = audit_res.text().await.unwrap();
    assert!(
        !audit_text.contains(&invite_code),
        "raw invite code leaked into audit log: {audit_text}"
    );
    assert!(
        !audit_text.contains(token_secret),
        "raw reset secret leaked into audit log: {audit_text}"
    );
    assert!(
        !audit_text.contains(token_id),
        "raw reset token_id leaked into audit log: {audit_text}"
    );
    let audit_rows: Vec<Value> = serde_json::from_str(&audit_text).unwrap();
    let create_row = audit_rows
        .iter()
        .find(|r| r["action"] == "create_invite")
        .expect("create_invite audit row missing");
    let revoke_row = audit_rows
        .iter()
        .find(|r| r["action"] == "revoke_invite")
        .expect("revoke_invite audit row missing");
    assert_eq!(create_row["target_id"], expected_invite_ref);
    assert_eq!(revoke_row["target_id"], expected_invite_ref);
    let reset_row = audit_rows
        .iter()
        .find(|r| r["action"] == "create_reset_token")
        .expect("create_reset_token audit row missing");
    assert!(
        reset_row["details"]
            .as_str()
            .unwrap_or("")
            .contains(&expected_token_ref),
        "reset token audit row missing non-secret token_ref: {reset_row}"
    );

    // 3. Cache-Control: private, no-store on sensitive admin GET routes.
    for path in [
        "/api/admin/users",
        &format!("/api/admin/users/{}", player.id),
        "/api/admin/invites",
        "/api/admin/flags",
        "/api/admin/rank-requests",
    ] {
        let res = client
            .get(format!("{}{path}", env.base_url))
            .bearer_auth(&owner_tok)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200, "GET {path} failed");
        assert_eq!(
            res.headers()
                .get("cache-control")
                .and_then(|v| v.to_str().ok()),
            Some("private, no-store"),
            "missing private, no-store on {path}"
        );
    }

    // 4. Create a second active invite before blocking audit inserts.
    let active_invite = client
        .post(format!("{}/api/admin/invites", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({ "max_uses": 2, "expires_in_hours": 12 }))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap()["code"]
        .as_str()
        .unwrap()
        .to_string();

    let invites_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM invite_codes")
        .fetch_one(&pool)
        .await
        .unwrap();
    let resets_before: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM password_reset_tokens")
        .fetch_one(&pool)
        .await
        .unwrap();

    sqlx::query(
        "CREATE TRIGGER skip_log BEFORE INSERT ON admin_audit_logs BEGIN SELECT RAISE(IGNORE); END",
    )
    .execute(&pool)
    .await
    .unwrap();
    let response = client
        .post(format!("{}/api/admin/invites", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), 500);
    assert_eq!(
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM invite_codes")
            .fetch_one(&pool)
            .await
            .unwrap(),
        invites_before
    );
    sqlx::query("DROP TRIGGER skip_log")
        .execute(&pool)
        .await
        .unwrap();

    // Block all audit inserts with a SQLite trigger and verify atomic rollback + HTTP 500.
    sqlx::query(
        "CREATE TRIGGER block_audit_test BEFORE INSERT ON admin_audit_logs
         BEGIN SELECT RAISE(ABORT, 'audit_blocked'); END;",
    )
    .execute(&pool)
    .await
    .unwrap();

    let r_inv = client
        .post(format!("{}/api/admin/invites", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({ "max_uses": 1, "expires_in_hours": 12 }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r_inv.status(),
        500,
        "create invite must fail when audit fails"
    );

    let r_rev = client
        .delete(format!(
            "{}/api/admin/invites/{active_invite}",
            env.base_url
        ))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(
        r_rev.status(),
        500,
        "revoke invite must fail when audit fails"
    );

    let r_rst = client
        .post(format!(
            "{}/api/admin/users/{}/reset-token",
            env.base_url, player.id
        ))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(
        r_rst.status(),
        500,
        "reset token must fail when audit fails"
    );

    let r_ann = client
        .put(format!("{}/api/admin/announcement", env.base_url))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({ "message": "should rollback" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r_ann.status(),
        500,
        "announcement must fail when audit fails"
    );

    let r_role = client
        .patch(format!(
            "{}/api/admin/users/{}/role",
            env.base_url, player.id
        ))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({ "role": "supporter" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r_role.status(),
        500,
        "role update must fail when audit fails"
    );

    let r_restrict = client
        .patch(format!(
            "{}/api/admin/users/{}/restrict",
            env.base_url, player.id
        ))
        .bearer_auth(&owner_tok)
        .json(&serde_json::json!({ "restricted": true, "reason": "blocked" }))
        .send()
        .await
        .unwrap();
    assert_eq!(
        r_restrict.status(),
        500,
        "restrict must fail when audit fails"
    );

    let r_pp = client
        .post(format!("{}/api/admin/recalculate-all-pp", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(
        r_pp.status(),
        500,
        "bulk PP recalc must fail when start audit fails"
    );

    let invites_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM invite_codes")
        .fetch_one(&pool)
        .await
        .unwrap();
    let active_revoked: i64 =
        sqlx::query_scalar("SELECT revoked FROM invite_codes WHERE code = ?1")
            .bind(&active_invite)
            .fetch_one(&pool)
            .await
            .unwrap();
    let resets_after: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM password_reset_tokens")
        .fetch_one(&pool)
        .await
        .unwrap();
    let ann_after = env.db.get_live_announcement().await.unwrap();
    let player_after = env.db.get_user_by_id(player.id).await.unwrap().unwrap();

    assert_eq!(
        invites_after, invites_before,
        "invite insert was not rolled back"
    );
    assert_eq!(active_revoked, 0, "invite revoke was not rolled back");
    assert_eq!(
        resets_after, resets_before,
        "reset token insert was not rolled back"
    );
    assert_eq!(ann_after, None, "announcement update was not rolled back");
    assert_eq!(
        player_after.privileges, PRIV_PLAYER,
        "role update was not rolled back"
    );
    assert_eq!(
        player_after.restricted, 0,
        "restrict update was not rolled back"
    );

    sqlx::query("DROP TRIGGER block_audit_test")
        .execute(&pool)
        .await
        .unwrap();

    // 5. Verify bulk PP recalc distinguishes inflight skips from status changes.
    env.state.pp_recalc_inflight.insert(map_md5.clone());
    let pp_res = client
        .post(format!("{}/api/admin/recalculate-all-pp", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    env.state.pp_recalc_inflight.remove(&map_md5);
    assert_eq!(pp_res.status(), 200);
    let summary: Value = pp_res.json().await.unwrap();
    assert_eq!(
        summary["maps_skipped_inflight"], 1,
        "expected maps_skipped_inflight=1, got {summary}"
    );
    assert_eq!(
        summary["maps_skipped_status_changed"], 0,
        "inflight skip must not be reported as status_changed: {summary}"
    );
}

#[tokio::test]
async fn c2_admin_users_pagination_filters_minimal_payload_and_520_users() {
    let env = spawn_local("c2").await;
    let client = reqwest::Client::new();
    let pool = SqlitePool::connect(&env.db_url).await.unwrap();

    let owner = env
        .db
        .create_user(
            "PageOwner",
            "owner@example.test",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    env.db
        .update_user_privileges(owner.id, PRIV_FULL_OWNER)
        .await
        .unwrap();
    let admin = env
        .db
        .create_user(
            "PageAdmin",
            "admin@example.test",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    env.db
        .update_user_privileges(admin.id, PRIV_ADMIN | PRIV_PLAYER)
        .await
        .unwrap();
    let mod_u = env
        .db
        .create_user("PageMod", "mod@example.test", "password123", "US", false)
        .await
        .unwrap();
    env.db
        .update_user_privileges(mod_u.id, PRIV_MOD | PRIV_PLAYER)
        .await
        .unwrap();
    let bat_u = env
        .db
        .create_user("PageBat", "bat@example.test", "password123", "JP", false)
        .await
        .unwrap();
    env.db
        .update_user_privileges(bat_u.id, PRIV_BAT | PRIV_PLAYER)
        .await
        .unwrap();
    let sup_u = env
        .db
        .create_user("PageSup", "sup@example.test", "password123", "KR", false)
        .await
        .unwrap();
    env.db
        .update_user_privileges(sup_u.id, PRIV_SUPPORTER | PRIV_PLAYER)
        .await
        .unwrap();

    // Seed remaining 515 players directly with SQL so the test stays fast (total 520 non-bot users).
    let mut tx = pool.begin().await.unwrap();
    for i in 6..=520_i64 {
        let uname = format!("StaffUser{i:03}");
        let safe = uname.to_lowercase();
        let email = format!("u{i}@secret.example.test");
        let restricted = i64::from(i == 510 || i == 515);
        sqlx::query(
            "INSERT INTO users (id, username, safe_name, email, password_hash, privileges, country, bio, restricted)
             VALUES (?1, ?2, ?3, ?4, 'unused', 1, 'TH', 'private bio', ?5)",
        )
        .bind(i + 1) // id=1 is BanchoBot, 2..6 are seeded above
        .bind(&uname)
        .bind(&safe)
        .bind(&email)
        .bind(restricted)
        .execute(&mut *tx)
        .await
        .unwrap();
    }
    tx.commit().await.unwrap();

    let owner_tok = login(&client, &env.base_url, "PageOwner", "password123").await;
    let admin_tok = login(&client, &env.base_url, "PageAdmin", "password123").await;
    let mod_tok = login(&client, &env.base_url, "PageMod", "password123").await;

    // 1. Default paginated response: 25 per page, total 520, zero email/bio fields.
    let res1 = client
        .get(format!("{}/api/admin/users", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(res1.status(), 200);
    assert_eq!(
        res1.headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("private, no-store")
    );
    let page1: Value = res1.json().await.unwrap();
    assert!(
        page1.is_object(),
        "expected paginated object envelope, got {page1}"
    );
    assert_eq!(page1["total"], 520);
    assert_eq!(page1["page"], 1);
    assert_eq!(page1["limit"], 25);
    assert_eq!(page1["offset"], 0);
    assert_eq!(page1["total_pages"], 21);
    let items1 = page1["items"].as_array().unwrap();
    assert_eq!(items1.len(), 25);
    for item in items1 {
        assert!(
            item.get("email").is_none(),
            "email must not be in list payload: {item}"
        );
        assert!(
            item.get("bio").is_none(),
            "bio must not be in list payload: {item}"
        );
    }

    // 2. Reach user #520 beyond the old 500-user cap.
    let page21: Value = client
        .get(format!("{}/api/admin/users?page=21&limit=25", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let items21 = page21["items"].as_array().unwrap();
    assert_eq!(items21.len(), 20);
    assert_eq!(items21.last().unwrap()["username"], "StaffUser520");

    // 3. Search by username and by #id.
    let by_name: Value = client
        .get(format!("{}/api/admin/users?q=StaffUser515", env.base_url))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(by_name["total"], 1);
    assert_eq!(by_name["items"][0]["username"], "StaffUser515");

    let by_id: Value = client
        .get(format!("{}/api/admin/users?q=%23516", env.base_url))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        by_id["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|u| u["id"] == 516 && u["username"] == "StaffUser515"),
        "expected id 516 in search result: {by_id}"
    );

    // 4. Role & restricted filters + invalid filter validation.
    for (role, expected_name) in [
        ("owner", "PageOwner"),
        ("admin", "PageAdmin"),
        ("mod", "PageMod"),
        ("bat", "PageBat"),
        ("supporter", "PageSup"),
    ] {
        let body: Value = client
            .get(format!("{}/api/admin/users?role={role}", env.base_url))
            .bearer_auth(&owner_tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(body["total"], 1, "role={role}: {body}");
        assert_eq!(body["items"][0]["username"], expected_name);
    }
    let players: Value = client
        .get(format!("{}/api/admin/users?role=player", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(players["total"], 515);

    let restricted_only: Value = client
        .get(format!("{}/api/admin/users?restricted=true", env.base_url))
        .bearer_auth(&owner_tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(restricted_only["total"], 2);

    assert_eq!(
        client
            .get(format!("{}/api/admin/users?role=wizard", env.base_url))
            .bearer_auth(&owner_tok)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
    assert_eq!(
        client
            .get(format!("{}/api/admin/users?restricted=maybe", env.base_url))
            .bearer_auth(&owner_tok)
            .send()
            .await
            .unwrap()
            .status(),
        400
    );

    // 5. Detail endpoint returns email for staff only with private, no-store.
    let detail_res = client
        .get(format!("{}/api/admin/users/516", env.base_url))
        .bearer_auth(&admin_tok)
        .send()
        .await
        .unwrap();
    assert_eq!(detail_res.status(), 200);
    assert_eq!(
        detail_res
            .headers()
            .get("cache-control")
            .and_then(|v| v.to_str().ok()),
        Some("private, no-store")
    );
    let detail: Value = detail_res.json().await.unwrap();
    assert_eq!(detail["user"]["username"], "StaffUser515");
    assert_eq!(detail["user"]["email"], "u515@secret.example.test");

    assert_eq!(
        client
            .get(format!("{}/api/admin/users/1", env.base_url))
            .bearer_auth(&owner_tok)
            .send()
            .await
            .unwrap()
            .status(),
        404
    );
    assert_eq!(
        client
            .get(format!("{}/api/admin/users/516", env.base_url))
            .bearer_auth(&mod_tok)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );

    // 6. Mid-session restriction immediately revokes Admin access to paginated list.
    assert_eq!(
        client
            .patch(format!(
                "{}/api/admin/users/{}/restrict",
                env.base_url, admin.id
            ))
            .bearer_auth(&owner_tok)
            .json(&serde_json::json!({ "restricted": true, "reason": "mid-session" }))
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client
            .get(format!("{}/api/admin/users?page=2", env.base_url))
            .bearer_auth(&admin_tok)
            .send()
            .await
            .unwrap()
            .status(),
        403
    );
}
