mod common;

#[allow(unused_imports)]
use std::sync::Arc;

#[allow(unused_imports)]
use base64::{engine::general_purpose::STANDARD as BASE64, Engine as _};
#[allow(unused_imports)]
use osu_aio_core::{
    rijndael256, BeatmapRecord, Database, NewScoreInput, ServerConfig, PRIV_FULL_OWNER,
};
#[allow(unused_imports)]
use serde_json::Value;

#[allow(unused_imports)]
use common::*;

#[tokio::test]
async fn api_unknown_routes_return_json_404_without_breaking_spa_fallback() {
    let env = spawn_test_server("api_fallback").await;
    let client = reqwest::Client::new();

    // Unknown API routes must be structured JSON 404s, never the SPA HTML fallback.
    for path in ["/api/does-not-exist", "/api"] {
        let res = client
            .get(format!("{}{}", env.base_url, path))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), reqwest::StatusCode::NOT_FOUND, "{path}");
        let content_type = res
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_default()
            .to_string();
        assert!(
            content_type.starts_with("application/json"),
            "expected JSON 404 for {path}, got {content_type}"
        );
        let body: Value = res.json().await.unwrap();
        assert!(body.get("error").and_then(Value::as_str).is_some());
    }

    // Registered API routes remain JSON and keep their existing shape.
    let res = client
        .get(format!("{}/api/scores/recent?limit=1", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), reqwest::StatusCode::OK);
    assert!(res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .starts_with("application/json"));
    let body: Value = res.json().await.unwrap();
    assert!(body.is_array());

    // Normal client-side routes still receive the embedded SPA document.
    let res = client
        .get(format!("{}/leaderboard/client-route", env.base_url))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), reqwest::StatusCode::OK);
    let content_type = res
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        content_type.starts_with("text/html"),
        "expected SPA HTML fallback, got {content_type}"
    );
    let body = res.text().await.unwrap();
    assert!(body.contains("/assets/"));
}

#[tokio::test]
async fn community_search_and_map_boards() {
    let env = spawn_test_server("community").await;
    let md5 = seed_fixture_beatmap(&env, 910020, 910021).await;
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    sqlx::raw_sql(r"INSERT INTO users(id,username,safe_name,email,password_hash) VALUES
        (2,'Blue Moon','blue_moon','a@example.org','!'),
        (3,'BlueSky','bluesky','b@example.org','!'),
        (4,'Test%\','test%\','c@example.org','!');
        INSERT INTO user_stats(user_id,mode,pp,ranked_score) VALUES (2,0,10,200),(3,0,50,100),(4,0,0,0);").execute(&pool).await.unwrap();
    for (uid, mods, score, pp, tier) in [
        (2, 0, 200, 10, "simulated_verified"),
        (3, 0, 100, 50, "simulated_verified"),
        (2, 128, 80, 40, "cursor_simulated"),
        (3, 128, 50, 60, "cursor_simulated"),
        (4, 128, 999, 999, "unverified"),
    ] {
        sqlx::query("INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
        VALUES(?,?,0,?,1,1,0,0,0,?,'X',100,?,2,?)").bind(uid).bind(&md5).bind(score).bind(mods).bind(pp).bind(tier).execute(&pool).await.unwrap();
    }
    pool.close().await;
    let client = reqwest::Client::new();
    let base = format!("{}/api", env.base_url);
    for (query, n) in [
        ("bLuE", 2),
        ("moon", 1),
        ("blue&limit=1", 1),
        ("BanchoBot", 0),
        ("nobody", 0),
        ("%20", 0),
        ("", 0),
        ("%25", 1),
        ("_", 1),
        ("%5C", 1),
    ] {
        let rows: Value = client
            .get(format!("{base}/users/search?q={query}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_public(&rows);
        assert_eq!(rows.as_array().unwrap().len(), n, "{query}");
        if n > 0 {
            assert_eq!(rows[0].as_object().unwrap().len(), 7);
        }
        if query == "_" {
            assert_eq!(rows[0]["id"], 2);
            assert_eq!(rows[0]["global_rank"], 2);
            assert_eq!(rows[0]["ranking_eligible"], true);
        }
        if query == "%25" {
            assert!(rows[0]["global_rank"].is_null());
            assert_eq!(rows[0]["ranking_eligible"], false);
        }
    }
    assert!(client
        .get(format!("{base}/users/2"))
        .send()
        .await
        .unwrap()
        .status()
        .is_success());
    for (rx, uid) in [(0, 2), (1, 3)] {
        let data: Value = client
            .get(format!("{base}/beatmaps/{md5}?rx={rx}"))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_public(&data);
        assert_eq!(data["beatmap"]["md5"], md5);
        assert_eq!(data["scores"].as_array().unwrap().len(), 2);
        let row = &data["scores"][0];
        assert_eq!(row["user_id"], uid);
        assert_eq!(row["rank"], 1);
        assert_eq!(row["ranking_eligible"], true);
        assert_eq!(row["has_replay"], false);
    }
    env.db.update_beatmap_status(&md5, 5).await.unwrap();
    let local: Value = client
        .get(format!("{base}/beatmaps/{md5}?rx=1&limit=1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(local["scores"].as_array().unwrap().len(), 1);
    assert_eq!(local["scores"][0]["ranking_eligible"], false);
    for missing in ["bad", "00000000000000000000000000000000"] {
        let r = client
            .get(format!("{base}/beatmaps/{missing}"))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404);
        assert_eq!(
            r.json::<Value>().await.unwrap()["error"],
            "Beatmap not found"
        );
    }
    assert_eq!(
        client
            .get(format!("{base}/beatmaps/{md5}?rx=1&mode=1"))
            .send()
            .await
            .unwrap()
            .status(),
        400
    );
}

#[tokio::test]
async fn beatmap_search_filters_pagination_and_privacy() {
    let env = spawn_test_server("beatmap-search").await;
    let maps = [
        (
            920001,
            "a",
            "Blue Sky",
            "Aurora",
            "Insane",
            "MapperOne",
            0,
            2,
            5.5,
        ),
        (
            920002,
            "b",
            "blue moon",
            "Luna",
            "Hard",
            "Someone",
            0,
            5,
            3.0,
        ),
        (
            920003,
            "c",
            "100%_Fun\\Day",
            "Party",
            "Extra",
            "MapperOne",
            1,
            2,
            7.25,
        ),
        (
            920004,
            "d",
            "Quiet Rain",
            "Aurora",
            "Easy",
            "Calm",
            3,
            0,
            1.2,
        ),
    ];
    for (id, ch, title, artist, version, creator, mode, status, stars) in maps {
        env.db
            .upsert_beatmap(&BeatmapRecord {
                id,
                set_id: id + 1,
                md5: ch.repeat(32),
                title: title.to_string(),
                artist: artist.to_string(),
                version: version.to_string(),
                creator: creator.to_string(),
                mode,
                status,
                stars,
                bpm: 180.0,
                max_combo: 1000,
            })
            .await
            .unwrap();
    }
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    sqlx::raw_sql(
        "INSERT INTO users(id,username,safe_name,email,password_hash) VALUES
            (2,'Searcher','searcher','s@example.org','!'),
            (3,'Other','other','o@example.org','!')",
    )
    .execute(&pool)
    .await
    .unwrap();
    // Map a: two real scores plus a BanchoBot score that must not be counted.
    for (uid, ch) in [(2, "a"), (3, "a"), (1, "a"), (2, "b"), (2, "c")] {
        sqlx::query(
            "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
             VALUES(?,?,0,1000,10,10,0,0,0,0,'X',100,10,2,'simulated_verified')",
        )
        .bind(uid)
        .bind(ch.repeat(32))
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;

    let client = reqwest::Client::new();
    let base = format!("{}/api/beatmaps/search", env.base_url);
    let get = |qs: &str| {
        let client = client.clone();
        let url = format!("{base}?{qs}");
        async move {
            client
                .get(url)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };

    // Case-insensitive substring over title/artist/version/creator.
    for (qs, total) in [
        ("q=BLUE", 2),
        ("q=aurora", 2),
        ("q=insane", 1),
        ("q=mapperone", 2),
        ("q=nothing-matches-this", 0),
    ] {
        let data = get(qs).await;
        assert_public(&data);
        assert_eq!(data["total"], total, "{qs}");
        assert_eq!(
            data["items"].as_array().unwrap().len(),
            total as usize,
            "{qs}"
        );
    }
    let blue = get("q=BLUE").await;
    assert_eq!(blue["items"][0]["title"], "Blue Sky");
    assert_eq!(
        blue["items"][0]["score_count"], 2,
        "BanchoBot must be excluded"
    );
    assert_eq!(blue["items"][1]["score_count"], 1);
    assert_eq!(blue["items"][0].as_object().unwrap().len(), 13);

    // LIKE wildcards in the query match literally.
    for qs in ["q=%25", "q=_", "q=%5C"] {
        let data = get(qs).await;
        assert_eq!(data["total"], 1, "{qs}");
        assert_eq!(data["items"][0]["id"], 920003, "{qs}");
    }

    // Mode/status/star filters.
    for (qs, total) in [
        ("mode=1", 1),
        ("mode=0", 2),
        ("status=5", 1),
        ("status=0", 1),
        ("status=2", 2),
        ("min_stars=5", 2),
        ("max_stars=3", 2),
        ("min_stars=3&max_stars=6", 2),
        ("q=aurora&max_stars=2", 1),
    ] {
        let data = get(qs).await;
        assert_public(&data);
        assert_eq!(data["total"], total, "{qs}");
    }

    // Pagination, clamping and ordering (score_count desc first).
    let page1 = get("limit=2&offset=0").await;
    assert_eq!(page1["total"], 4);
    assert_eq!(page1["limit"], 2);
    assert_eq!(page1["offset"], 0);
    assert_eq!(page1["items"][0]["id"], 920001);
    assert_eq!(page1["items"].as_array().unwrap().len(), 2);
    let page2 = get("limit=2&offset=2").await;
    assert_eq!(page2["items"].as_array().unwrap().len(), 2);
    assert_eq!(page2["items"][1]["id"], 920004);
    assert_eq!(page2["items"][1]["score_count"], 0);
    let clamped = get("limit=100&offset=-5").await;
    assert_eq!(clamped["limit"], 50);
    assert_eq!(clamped["offset"], 0);
    assert_eq!(clamped["items"].as_array().unwrap().len(), 4);
    let beyond = get("offset=99").await;
    assert_eq!(beyond["total"], 4);
    assert!(beyond["items"].as_array().unwrap().is_empty());

    // Invalid filters are rejected, not silently ignored.
    for qs in [
        "mode=4",
        "mode=-1",
        "status=1",
        "min_stars=6&max_stars=5",
        "min_stars=NaN",
        "sort=invalid",
    ] {
        let res = client.get(format!("{base}?{qs}")).send().await.unwrap();
        assert_eq!(res.status(), 400, "{qs}");
        assert!(res.json::<Value>().await.unwrap()["error"].is_string());
    }

    // Default sort prioritizes Ranked (status=2) over higher-star Loved/Pending
    // when score_count ties at 0, while maps with scores still come first.
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 920005,
            set_id: 920006,
            md5: "e".repeat(32),
            title: "Mega Loved".to_string(),
            artist: "Chaos".to_string(),
            version: "Impossible".to_string(),
            creator: "MapperTwo".to_string(),
            mode: 0,
            status: 5,
            stars: 99.0,
            bpm: 300.0,
            max_combo: 2000,
        })
        .await
        .unwrap();
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 920006,
            set_id: 920007,
            md5: "f".repeat(32),
            title: "Alpha Ranked".to_string(),
            artist: "Order".to_string(),
            version: "Normal".to_string(),
            creator: "MapperThree".to_string(),
            mode: 0,
            status: 2,
            stars: 2.0,
            bpm: 120.0,
            max_combo: 200,
        })
        .await
        .unwrap();

    let default_all = get("limit=10").await;
    let default_ids: Vec<i64> = default_all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["id"].as_i64().unwrap())
        .collect();
    assert_eq!(
        default_ids,
        vec![920001, 920003, 920002, 920006, 920005, 920004],
        "scored maps first (2,1,1), then Ranked (920006) ahead of 99* Loved (920005) and Pending (920004)"
    );

    let by_stars_desc = get("sort=stars_desc&limit=10").await;
    assert_eq!(by_stars_desc["items"][0]["id"], 920005);

    let by_stars_asc = get("sort=stars_asc&limit=10").await;
    assert_eq!(by_stars_asc["items"][0]["id"], 920004);

    let by_bpm_desc = get("sort=bpm_desc&limit=10").await;
    assert_eq!(by_bpm_desc["items"][0]["id"], 920005);

    let by_title_asc = get("sort=title_asc&limit=10").await;
    assert_eq!(by_title_asc["items"][0]["id"], 920003); // "100%_Fun\\Day"

    // The legacy staff list endpoint keeps its original shape.
    let legacy: Value = client
        .get(format!("{}/api/beatmaps", env.base_url))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(legacy.as_array().unwrap().len(), 6);
}

#[tokio::test]
async fn community_avatar_lifecycle() {
    use image::ImageFormat::{Jpeg, Png, WebP};
    let env = spawn_test_server("avatars").await;
    let client = reqwest::Client::new();
    let base = &env.base_url;
    let auth: Value = client
        .post(format!("{base}/api/auth/register"))
        .json(&serde_json::json!({
            "username":"AvatarQA","password":"ExampleTest123","email":"avatar@example.org"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bearer = auth["token"].as_str().unwrap();
    let id = auth["user"]["id"].as_i64().unwrap();
    let url = format!("{base}/api/users/me/avatar");
    let view = format!("{base}/a/{id}");
    assert_eq!(client.post(&url).send().await.unwrap().status(), 401);
    assert_eq!(client.delete(&url).send().await.unwrap().status(), 401);
    for fmt in [Png, Jpeg, WebP] {
        // Non-square input must be center-cropped and resized to 256x256 PNG,
        // whatever supported format was uploaded.
        let source =
            image::DynamicImage::ImageRgba8(image::ImageBuffer::from_fn(400, 200, |x, y| {
                image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
            }));
        let mut buf = std::io::Cursor::new(Vec::new());
        source.write_to(&mut buf, fmt).unwrap();
        let bytes = buf.into_inner();
        let post = client.post(&url).bearer_auth(bearer);
        let post = if fmt == Jpeg {
            let mut body=b"--qa\r\nContent-Disposition: form-data; name=\"avatar\"; filename=\"a.png\"\r\nContent-Type: image/png\r\n\r\n".to_vec();
            body.extend(&bytes);
            body.extend(b"\r\n--qa--\r\n");
            post.header("content-type", "multipart/form-data; boundary=qa")
                .body(body)
        } else {
            post.body(bytes.clone())
        };
        let response = post.send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.json::<Value>().await.unwrap()["avatar_url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("/a/{id}?v=")));
        for req in [
            client.get(&view),
            client
                .get(format!("{base}/{id}"))
                .header("host", "a.example.org"),
        ] {
            let res = req.send().await.unwrap();
            assert_eq!(res.status(), 200);
            assert_eq!(res.headers()["content-type"], "image/png");
            assert_eq!(res.headers()["x-content-type-options"], "nosniff");
            assert_eq!(
                res.headers()["cache-control"],
                "public, max-age=60, must-revalidate"
            );
            let served = res.bytes().await.unwrap();
            assert_ne!(served, bytes);
            assert_eq!(image::guess_format(&served).unwrap(), Png);
            let decoded = image::load_from_memory(&served).unwrap();
            assert_eq!((decoded.width(), decoded.height()), (256, 256));
        }
    }
    for (body, code) in [
        (b"<svg/>".to_vec(), 400),
        (b"\x89PNG\r\n\x1a\njunk".to_vec(), 400),
        (vec![0u8; 2 * 1024 * 1024 + 1], 413),
    ] {
        let res = client
            .post(&url)
            .bearer_auth(bearer)
            .header("content-type", "image/png")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), code);
        assert!(res.json::<Value>().await.unwrap()["error"].is_string());
    }
    for bad in ["0", "-1", "%2E%2E%2Ftest.db", "abc"] {
        assert_eq!(
            client
                .get(format!("{base}/a/{bad}"))
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
    }
    assert_eq!(
        client.get(&view).send().await.unwrap().headers()["content-type"],
        "image/png"
    );
    assert_eq!(
        client
            .delete(&url)
            .bearer_auth(bearer)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        client.get(&view).send().await.unwrap().headers()["content-type"],
        "image/svg+xml"
    );
}

#[tokio::test]
async fn beatmap_difficulties_has_scores_country_and_profile_upgrades() {
    let env = spawn_test_server("upgrades").await;
    // One set with three difficulties (two modes), one Loved map with a
    // score, and one map with set_id 0.
    for (id, set_id, ch, version, mode, status, stars) in [
        (701, 700, "a", "Easy", 0, 2, 1.5),
        (702, 700, "b", "Insane", 0, 2, 5.5),
        (703, 700, "c", "Oni", 1, 2, 4.0),
        (801, 800, "d", "Loved Diff", 0, 5, 6.0),
        (802, 0, "e", "Orphan", 0, 2, 2.0),
    ] {
        env.db
            .upsert_beatmap(&BeatmapRecord {
                id,
                set_id,
                md5: ch.repeat(32),
                title: "Upgrade Song".to_string(),
                artist: "Artist".to_string(),
                version: version.to_string(),
                creator: "Mapper".to_string(),
                mode,
                status,
                stars,
                bpm: 180.0,
                max_combo: 1000,
            })
            .await
            .unwrap();
    }
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    sqlx::raw_sql(
        "INSERT INTO users(id,username,safe_name,email,password_hash,country) VALUES
            (2,'ThaiOne','thaione','t1@example.org','!','TH'),
            (3,'ThaiTwo','thaitwo','t2@example.org','!','th'),
            (4,'JapanOne','japanone','j1@example.org','!','JP'),
            (5,'Unranked','unranked','u@example.org','!','TH');
         INSERT INTO user_stats(user_id,mode,pp,ranked_score) VALUES
            (2,0,100,1000),(3,0,50,500),(4,0,200,2000),(5,0,0,0);",
    )
    .execute(&pool)
    .await
    .unwrap();
    // (user, map, grade, pp, verification)
    for (uid, ch, grade, pp, tier) in [
        (2, "a", "XH", 60, "simulated_verified"),
        (2, "b", "S", 40, "simulated_verified"),
        // Loved-map PB: map-local only, must not count toward grade counts.
        (2, "d", "X", 999, "simulated_verified"),
        (3, "a", "A", 50, "simulated_verified"),
        (4, "a", "X", 200, "simulated_verified"),
        (5, "a", "X", 10, "unverified"),
    ] {
        sqlx::query(
            "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
             VALUES(?,?,0,1000,10,10,0,0,0,0,?,100,?,2,?)",
        )
        .bind(uid)
        .bind(ch.repeat(32))
        .bind(grade)
        .bind(pp)
        .bind(tier)
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;

    let client = reqwest::Client::new();
    let base = format!("{}/api", env.base_url);
    let get = |url: String| {
        let client = client.clone();
        async move {
            client
                .get(url)
                .send()
                .await
                .unwrap()
                .error_for_status()
                .unwrap()
                .json::<Value>()
                .await
                .unwrap()
        }
    };

    // Difficulty switcher: same set, ordered mode ASC, stars ASC.
    let board = get(format!("{base}/beatmaps/{}", "b".repeat(32))).await;
    assert_public(&board);
    let diffs = board["difficulties"].as_array().unwrap();
    assert_eq!(
        diffs
            .iter()
            .map(|d| d["id"].as_i64().unwrap())
            .collect::<Vec<_>>(),
        vec![701, 702, 703]
    );
    assert_eq!(diffs[0]["version"], "Easy");
    assert_eq!(diffs[2]["mode"], 1);
    assert_eq!(diffs[0].as_object().unwrap().len(), 9);
    // set_id <= 0 returns an empty difficulties list.
    let orphan = get(format!("{base}/beatmaps/{}", "e".repeat(32))).await;
    assert_eq!(orphan["difficulties"].as_array().unwrap().len(), 0);

    // has_scores filters to maps with real player scores.
    for qs in ["has_scores=1", "has_scores=true"] {
        let data = get(format!("{base}/beatmaps/search?{qs}")).await;
        assert_public(&data);
        assert_eq!(data["total"], 3, "{qs}");
    }
    let all = get(format!("{base}/beatmaps/search")).await;
    assert_eq!(all["total"], 5);

    // Country leaderboard: ranks restart at 1 inside the country.
    let th = get(format!("{base}/leaderboard?country=TH")).await;
    assert!(!th.to_string().contains("example.org"));
    let th_rows = th.as_array().unwrap();
    assert_eq!(th_rows.len(), 2);
    assert_eq!(th_rows[0]["user_id"], 2);
    assert_eq!(th_rows[0]["rank"], 1);
    assert_eq!(th_rows[1]["user_id"], 3);
    assert_eq!(th_rows[1]["rank"], 2);
    assert!(th_rows.iter().all(|r| r["ranking_eligible"] == true));
    let jp = get(format!("{base}/leaderboard?country=jp")).await;
    assert_eq!(jp.as_array().unwrap().len(), 1);
    assert_eq!(jp[0]["user_id"], 4);
    assert_eq!(jp[0]["rank"], 1);
    for bad in ["THA", "T1", "12", "T"] {
        let res = client
            .get(format!("{base}/leaderboard?country={bad}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 400, "{bad}");
        assert!(res.json::<Value>().await.unwrap()["error"].is_string());
    }

    // Profile: country rank, grade counts, banner flag, score set ids.
    let profile = get(format!("{base}/users/2")).await;
    // Privacy: the public profile never exposes the account email.
    assert!(profile["user"].get("email").is_none());
    assert!(!profile.to_string().contains("example.org"));
    assert_eq!(profile["global_rank"], 2);
    assert_eq!(profile["country_rank"], 1);
    assert_eq!(
        profile["grade_counts"],
        serde_json::json!({"ssh": 1, "ss": 0, "sh": 0, "s": 1, "a": 0})
    );
    assert_eq!(profile["has_banner"], false);
    assert_eq!(profile["top_scores"][0]["beatmap_set_id"], 700);
    assert!(profile["recent_scores"]
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s.get("beatmap_set_id").is_some()));

    let thai_two = get(format!("{base}/users/3")).await;
    assert_eq!(thai_two["global_rank"], 3);
    assert_eq!(thai_two["country_rank"], 2);
    assert_eq!(thai_two["grade_counts"]["a"], 1);

    // Unranked invariant: global_rank null => country_rank null, no grades.
    let unranked = get(format!("{base}/users/5")).await;
    assert!(unranked["user"].get("email").is_none());
    assert!(unranked["global_rank"].is_null());
    assert!(unranked["country_rank"].is_null());
    assert_eq!(
        unranked["grade_counts"],
        serde_json::json!({"ssh": 0, "ss": 0, "sh": 0, "s": 0, "a": 0})
    );

    // Recent activity carries the beatmap set id for cover art.
    let recent = get(format!("{base}/scores/recent?limit=5")).await;
    assert_public(&recent);
    assert!(recent
        .as_array()
        .unwrap()
        .iter()
        .all(|s| s["beatmap_set_id"].as_i64().is_some()));
}

#[tokio::test]
async fn community_banner_lifecycle() {
    use image::ImageFormat::{Jpeg, Png, WebP};
    let env = spawn_test_server("banners").await;
    let client = reqwest::Client::new();
    let base = &env.base_url;
    let auth: Value = client
        .post(format!("{base}/api/auth/register"))
        .json(&serde_json::json!({
            "username":"BannerQA","password":"ExampleTest123","email":"banner@example.org"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let bearer = auth["token"].as_str().unwrap();
    let id = auth["user"]["id"].as_i64().unwrap();
    let url = format!("{base}/api/users/me/banner");
    let view = format!("{base}/b/{id}");

    // No banner yet: plain 404, and has_banner is false.
    assert_eq!(client.get(&view).send().await.unwrap().status(), 404);
    let profile: Value = client
        .get(format!("{base}/api/users/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(profile["has_banner"], false);
    assert_eq!(client.post(&url).send().await.unwrap().status(), 401);
    assert_eq!(client.delete(&url).send().await.unwrap().status(), 401);

    for fmt in [Png, Jpeg, WebP] {
        // Non-banner-shaped input is center-cropped to 1200x320 PNG.
        let source =
            image::DynamicImage::ImageRgba8(image::ImageBuffer::from_fn(800, 800, |x, y| {
                image::Rgba([(x % 256) as u8, (y % 256) as u8, ((x + y) % 256) as u8, 255])
            }));
        let mut buf = std::io::Cursor::new(Vec::new());
        source.write_to(&mut buf, fmt).unwrap();
        let bytes = buf.into_inner();
        let post = client.post(&url).bearer_auth(bearer);
        let post = if fmt == Jpeg {
            let mut body = b"--qa\r\nContent-Disposition: form-data; name=\"banner\"; filename=\"b.png\"\r\nContent-Type: image/png\r\n\r\n".to_vec();
            body.extend(&bytes);
            body.extend(b"\r\n--qa--\r\n");
            post.header("content-type", "multipart/form-data; boundary=qa")
                .body(body)
        } else {
            post.body(bytes.clone())
        };
        let response = post.send().await.unwrap();
        assert_eq!(response.status(), 200);
        assert!(response.json::<Value>().await.unwrap()["banner_url"]
            .as_str()
            .unwrap()
            .starts_with(&format!("/b/{id}?v=")));

        let res = client.get(&view).send().await.unwrap();
        assert_eq!(res.status(), 200);
        assert_eq!(res.headers()["content-type"], "image/png");
        assert_eq!(res.headers()["x-content-type-options"], "nosniff");
        assert_eq!(
            res.headers()["cache-control"],
            "public, max-age=60, must-revalidate"
        );
        let served = res.bytes().await.unwrap();
        assert_eq!(image::guess_format(&served).unwrap(), Png);
        let decoded = image::load_from_memory(&served).unwrap();
        assert_eq!((decoded.width(), decoded.height()), (1200, 320));
    }

    let profile: Value = client
        .get(format!("{base}/api/users/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(profile["has_banner"], true);

    for (body, code) in [
        (b"<svg/>".to_vec(), 400),
        (b"\x89PNG\r\n\x1a\njunk".to_vec(), 400),
        (vec![0u8; 4 * 1024 * 1024 + 1], 413),
    ] {
        let res = client
            .post(&url)
            .bearer_auth(bearer)
            .header("content-type", "image/png")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), code);
        assert!(res.json::<Value>().await.unwrap()["error"].is_string());
    }
    for bad in ["0", "-1", "abc"] {
        assert_eq!(
            client
                .get(format!("{base}/b/{bad}"))
                .send()
                .await
                .unwrap()
                .status(),
            400
        );
    }

    // Reset removes the banner: 404 again and has_banner flips back.
    assert_eq!(
        client
            .delete(&url)
            .bearer_auth(bearer)
            .send()
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(client.get(&view).send().await.unwrap().status(), 404);
    let profile: Value = client
        .get(format!("{base}/api/users/{id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(profile["has_banner"], false);
}

#[tokio::test]
async fn community_social_features() {
    let env = spawn_test_server("social").await;
    let client = reqwest::Client::new();
    let base = format!("{}/api", env.base_url);
    let beatmap_md5 = seed_fixture_beatmap(&env, 990002, 880002).await;

    let register = |name: &'static str, email: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let auth: Value = client
                .post(format!("{base}/auth/register"))
                .json(&serde_json::json!({
                    "username": name, "password": "password123",
                    "email": email, "country": "TH"
                }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            (
                auth["user"]["id"].as_i64().unwrap(),
                auth["token"].as_str().unwrap().to_string(),
            )
        }
    };
    let (alice_id, alice_token) = register("AliceQA", "alice@example.org").await;
    let (bob_id, bob_token) = register("BobQA", "bob@example.org").await;

    // Seed eligible Vanilla + RX scores, then recompute (snapshots history).
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    for (uid, mods, grade, pp, tier) in [
        (alice_id, 8, "XH", 100.0, "simulated_verified"),
        (bob_id, 0, "S", 50.0, "simulated_verified"),
        (alice_id, 128 | 8, "X", 80.0, "cursor_simulated"),
    ] {
        sqlx::query(
            "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
             VALUES(?,?,0,1000000,1000,900,50,10,5,?,?,99.0,?,2,?)",
        )
        .bind(uid)
        .bind(&beatmap_md5)
        .bind(mods)
        .bind(grade)
        .bind(pp)
        .bind(tier)
        .execute(&pool)
        .await
        .unwrap();
    }
    let bot_score_id: i64 = sqlx::query_scalar(
        "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
         VALUES(1,?,0,1,1,1,0,0,0,0,'X',100,1,2,'simulated_verified') RETURNING id",
    )
    .bind(&beatmap_md5)
    .fetch_one(&pool)
    .await
    .unwrap();
    pool.close().await;
    env.db.recalculate_all_ranking_stats().await.unwrap();

    // --- Profile bio/country ---
    let no_token = client
        .patch(format!("{base}/users/me/profile"))
        .json(&serde_json::json!({"bio": "hi"}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_token.status(), 401);
    assert!(no_token.json::<Value>().await.unwrap()["error"].is_string());

    let patched: Value = client
        .patch(format!("{base}/users/me/profile"))
        .bearer_auth(&alice_token)
        .json(&serde_json::json!({"bio": "  Hello\nworld  ", "country": "jp"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(patched["ok"], true);
    assert_eq!(patched["user"]["bio"], "Hello\nworld");
    assert_eq!(patched["user"]["country"], "JP");

    for bad in [
        serde_json::json!({"bio": "x".repeat(501)}),
        serde_json::json!({"bio": "bad\u{0007}bell"}),
        serde_json::json!({"country": "XX"}),
        serde_json::json!({"country": "T1"}),
    ] {
        let res = client
            .patch(format!("{base}/users/me/profile"))
            .bearer_auth(&alice_token)
            .json(&bad)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 400, "{bad}");
    }

    let profile: Value = client
        .get(format!("{base}/users/{alice_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(profile["user"]["bio"], "Hello\nworld");
    assert!(profile["user"].get("email").is_none());
    assert!(!profile.to_string().contains("example.org"));
    assert!(!profile.to_string().contains("password_hash"));
    // Rank history snapshot recorded by the recompute.
    let history = profile["rank_history"].as_array().unwrap();
    assert!(!history.is_empty());
    assert_eq!(history[0]["global_rank"], 1);
    assert!(history[0]["pp"].as_f64().unwrap() > 0.0);
    let rx_profile: Value = client
        .get(format!("{base}/users/{alice_id}?mode=0&rx=1"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!rx_profile["rank_history"].as_array().unwrap().is_empty());

    // --- Score detail ---
    let score_id = profile["top_scores"][0]["id"].as_i64().unwrap();
    let detail: Value = client
        .get(format!("{base}/scores/{score_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["count_300"], 900);
    assert_eq!(detail["count_100"], 50);
    assert_eq!(detail["count_50"], 10);
    assert_eq!(detail["count_miss"], 5);
    assert_eq!(detail["rx"], false);
    assert_eq!(detail["ranking_eligible"], true);
    assert_eq!(detail["beatmap_set_id"], 880002);
    assert!(detail.get("email").is_none());
    assert!(!detail.to_string().contains("password_hash"));
    for (id, status) in [(999999, 404), (0, 400), (bot_score_id, 404)] {
        let res = client
            .get(format!("{base}/scores/{id}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), status, "score {id}");
        assert!(res.json::<Value>().await.unwrap()["error"].is_string());
    }
    // /scores/recent still wins over /scores/{id}.
    let recent = client
        .get(format!("{base}/scores/recent"))
        .send()
        .await
        .unwrap();
    assert_eq!(recent.status(), 200);

    // --- Friends web API ---
    let no_token = client
        .get(format!("{base}/users/me/friends"))
        .send()
        .await
        .unwrap();
    assert_eq!(no_token.status(), 401);

    let added: Value = client
        .post(format!("{base}/users/{bob_id}/friend"))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        added,
        serde_json::json!({"ok": true, "friend": true, "mutual": false})
    );
    let added_back: Value = client
        .post(format!("{base}/users/{alice_id}/friend"))
        .bearer_auth(&bob_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(added_back["mutual"], true);
    let friends: Value = client
        .get(format!("{base}/users/me/friends"))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(friends.as_array().unwrap().len(), 1);
    assert_eq!(friends[0]["id"], bob_id);
    assert_eq!(friends[0]["mutual"], true);
    assert_eq!(friends[0]["online"], false);
    assert!(!friends.to_string().contains("example.org"));
    for (id, status) in [(alice_id, 400), (1, 400), (999999, 404)] {
        let res = client
            .post(format!("{base}/users/{id}/friend"))
            .bearer_auth(&alice_token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), status, "friend {id}");
    }

    // --- Password change + session revocation ---
    let second_login: Value = client
        .post(format!("{base}/auth/login"))
        .json(&serde_json::json!({"username": "AliceQA", "password": "password123"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let second_token = second_login["token"].as_str().unwrap().to_string();

    let old_cho_res = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .body(format!(
            "AliceQA\n{}\nb20250101|420|0|deadbeef|\n",
            md5_hex(b"password123")
        ))
        .send()
        .await
        .unwrap();
    let old_cho_token = old_cho_res
        .headers()
        .get("cho-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(!old_cho_token.is_empty() && old_cho_token != "no");

    let wrong = client
        .post(format!("{base}/users/me/password"))
        .bearer_auth(&alice_token)
        .json(
            &serde_json::json!({"current_password": "nope-nope", "new_password": "newpassword456"}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(wrong.status(), 401);
    let still_alive_cho = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .header("osu-token", &old_cho_token)
        .body("")
        .send()
        .await
        .unwrap();
    assert_eq!(
        still_alive_cho
            .headers()
            .get("cho-token")
            .and_then(|v| v.to_str().ok()),
        Some(old_cho_token.as_str())
    );
    let short = client
        .post(format!("{base}/users/me/password"))
        .bearer_auth(&alice_token)
        .json(&serde_json::json!({"current_password": "password123", "new_password": "short"}))
        .send()
        .await
        .unwrap();
    assert_eq!(short.status(), 400);
    let changed: Value = client
        .post(format!("{base}/users/me/password"))
        .bearer_auth(&alice_token)
        .json(&serde_json::json!({"current_password": "password123", "new_password": "newpassword456"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(changed["ok"], true);
    let kicked_cho = client
        .post(format!("{}/", env.base_url))
        .header("user-agent", "osu!")
        .header("osu-token", &old_cho_token)
        .body("")
        .send()
        .await
        .unwrap();
    assert_eq!(
        kicked_cho
            .headers()
            .get("cho-token")
            .and_then(|v| v.to_str().ok()),
        Some("no")
    );
    // Other session revoked, current session still works.
    let revoked = client
        .get(format!("{base}/auth/me"))
        .bearer_auth(&second_token)
        .send()
        .await
        .unwrap();
    assert_eq!(revoked.status(), 401);
    let still_ok = client
        .get(format!("{base}/auth/me"))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap();
    assert_eq!(still_ok.status(), 200);
    // Web login with the new password; old password rejected.
    let relogin = client
        .post(format!("{base}/auth/login"))
        .json(&serde_json::json!({"username": "AliceQA", "password": "newpassword456"}))
        .send()
        .await
        .unwrap();
    assert_eq!(relogin.status(), 200);
    let old_login = client
        .post(format!("{base}/auth/login"))
        .json(&serde_json::json!({"username": "AliceQA", "password": "password123"}))
        .send()
        .await
        .unwrap();
    assert_eq!(old_login.status(), 401);

    // --- osu-getfriends.php ---
    let new_md5 = md5_hex(b"newpassword456");
    let friends_body = client
        .get(format!(
            "{}/web/osu-getfriends.php?u=AliceQA&h={new_md5}",
            env.base_url
        ))
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(friends_body, bob_id.to_string());
    let bad_friends = client
        .get(format!(
            "{}/web/osu-getfriends.php?u=AliceQA&h=deadbeef",
            env.base_url
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_friends.status(), 401);

    // --- Bancho: login friends list, commands, friend packets ---
    fn frame(id: u16, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.push(0);
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }
    fn pm_packet(content: &str) -> Vec<u8> {
        let mut payload = Vec::new();
        write_osu_string(&mut payload, "AliceQA");
        write_osu_string(&mut payload, content);
        write_osu_string(&mut payload, "BanchoBot");
        payload.extend_from_slice(&0_i32.to_le_bytes());
        frame(25, &payload)
    }
    fn friends_list_ids(bytes: &[u8]) -> Option<Vec<i32>> {
        let mut offset = 0;
        let mut found = None;
        while offset + 7 <= bytes.len() {
            let id = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
            let len = u32::from_le_bytes([
                bytes[offset + 3],
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
            ]) as usize;
            let payload = &bytes[offset + 7..offset + 7 + len];
            if id == 72 && payload.len() >= 2 {
                let count = u16::from_le_bytes([payload[0], payload[1]]) as usize;
                found = Some(
                    (0..count)
                        .map(|i| {
                            i32::from_le_bytes([
                                payload[2 + i * 4],
                                payload[3 + i * 4],
                                payload[4 + i * 4],
                                payload[5 + i * 4],
                            ])
                        })
                        .collect(),
                );
            }
            offset += 7 + len;
        }
        found
    }

    let bancho_login = |username: &'static str, pass_md5: String| {
        let client = client.clone();
        let base_url = env.base_url.clone();
        async move {
            let res = client
                .post(format!("{base_url}/"))
                .header("user-agent", "osu!")
                .body(format!(
                    "{username}\n{pass_md5}\nb20250101|420|0|deadbeef|\n"
                ))
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            let token = res
                .headers()
                .get("cho-token")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string();
            assert!(!token.is_empty() && token != "no", "Bancho login failed");
            let bytes = res.bytes().await.unwrap().to_vec();
            (token, bytes)
        }
    };
    // Bancho login works with the new password and carries the friends list.
    let (alice_cho, login_bytes) = bancho_login("AliceQA", new_md5.clone()).await;
    assert_eq!(friends_list_ids(&login_bytes), Some(vec![bob_id as i32]));

    let bancho_send = |token: String, body: Vec<u8>| {
        let client = client.clone();
        let base_url = env.base_url.clone();
        async move {
            client
                .post(format!("{base_url}/"))
                .header("user-agent", "osu!")
                .header("osu-token", token)
                .body(body)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .to_vec()
        }
    };
    let pm = |content: &'static str| {
        let send = bancho_send(alice_cho.clone(), pm_packet(content));
        async move { String::from_utf8_lossy(&send.await).to_string() }
    };

    let help = pm("!help").await;
    assert!(help.contains("!rs") && help.contains("!with"), "{help}");
    let rs = pm("!rs").await;
    assert!(rs.contains("AliceQA recent:") && rs.contains("XH"), "{rs}");
    assert!(!rs.contains("example.org"));
    let rs_rx = pm("!rs rx").await;
    assert!(
        rs_rx.contains("recent (RX)") && rs_rx.contains("+HDRX"),
        "{rs_rx}"
    );
    let top = pm("!top").await;
    assert!(top.contains("AliceQA top plays: #1"), "{top}");
    let stats = pm("!stats").await;
    assert!(
        stats.contains("Global Rank #1") && stats.contains("Country Rank #1 JP"),
        "{stats}"
    );
    assert!(!stats.contains("example.org"));
    let bob_stats = pm("!stats BobQA").await;
    assert!(bob_stats.contains("BobQA stats"), "{bob_stats}");

    // /np records the map; !with recomputes PP for other mods.
    let np = pm("is listening to [https://osu.ppy.sh/b/990002 RustMambo - QA Map 990002 [Insane]]")
        .await;
    assert!(np.contains("QA Map 990002") && np.contains("pp"), "{np}");
    let with = pm("!with HDDT").await;
    assert!(with.contains("+HDDT") && with.contains("100%:"), "{with}");
    let with_nm = pm("!with NM").await;
    assert!(with_nm.contains("NM"), "{with_nm}");

    // Public channel command reaches other players.
    let (bob_cho, _) = bancho_login("BobQA", md5_hex(b"password123")).await;
    let mut public_payload = Vec::new();
    write_osu_string(&mut public_payload, "AliceQA");
    write_osu_string(&mut public_payload, "!top BobQA");
    write_osu_string(&mut public_payload, "#osu");
    public_payload.extend_from_slice(&0_i32.to_le_bytes());
    bancho_send(alice_cho.clone(), frame(1, &public_payload)).await;
    let bob_inbox = bancho_send(bob_cho, Vec::new()).await;
    let bob_text = String::from_utf8_lossy(&bob_inbox);
    assert!(bob_text.contains("BobQA top plays"), "{bob_text}");

    // FriendRemove packet persists and echoes an empty friends list.
    let remove = bancho_send(alice_cho.clone(), frame(74, &(bob_id as i32).to_le_bytes())).await;
    assert_eq!(friends_list_ids(&remove), Some(vec![]));
    let friends_after: Value = client
        .get(format!("{base}/users/me/friends"))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(friends_after.as_array().unwrap().len(), 0);
    // FriendAdd packet restores it (Bancho -> web sync).
    let add = bancho_send(alice_cho, frame(73, &(bob_id as i32).to_le_bytes())).await;
    assert_eq!(friends_list_ids(&add), Some(vec![bob_id as i32]));
    // Web DELETE removes and returns the documented shape.
    let removed: Value = client
        .delete(format!("{base}/users/{bob_id}/friend"))
        .bearer_auth(&alice_token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        removed,
        serde_json::json!({"ok": true, "friend": false, "mutual": false})
    );
}

#[tokio::test]
async fn spectator_clans_medals_and_standings_scopes() {
    let env = spawn_test_server("clans").await;
    let client = reqwest::Client::new();
    let base = format!("{}/api", env.base_url);
    let beatmap_md5 = seed_fixture_beatmap(&env, 990003, 880003).await;

    let register = |name: &'static str, country: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let auth: Value = client
                .post(format!("{base}/auth/register"))
                .json(&serde_json::json!({
                    "username": name, "password": "password123",
                    "email": format!("{name}@example.org"), "country": country
                }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            (
                auth["user"]["id"].as_i64().unwrap(),
                auth["token"].as_str().unwrap().to_string(),
            )
        }
    };
    let (host_id, host_token) = register("HostQA", "TH").await;
    let (spec_id, spec_token) = register("SpecQA", "TH").await;
    let (other_id, other_token) = register("OtherQA", "JP").await;
    let (friend_id, friend_token) = register("FriendQA", "TH").await;

    // Eligible scores for Host/Spec/Other on the fixture map.
    let pool = sqlx::SqlitePool::connect(&format!(
        "sqlite://{}",
        env.base_dir.join("data/test.db").display()
    ))
    .await
    .unwrap();
    for (uid, score, pp) in [
        (host_id, 1_000_000_i64, 120.0_f64),
        (spec_id, 900_000, 100.0),
        (other_id, 1_100_000, 150.0),
    ] {
        sqlx::query(
            "INSERT INTO scores(user_id,beatmap_md5,mode,score,max_combo,count_300,count_100,count_50,count_miss,mods,grade,accuracy,pp,status,verification_status)
             VALUES(?,?,0,?,1000,900,50,10,0,0,'S',99.0,?,2,'simulated_verified')",
        )
        .bind(uid)
        .bind(&beatmap_md5)
        .bind(score)
        .bind(pp)
        .execute(&pool)
        .await
        .unwrap();
    }
    pool.close().await;
    env.db.recalculate_all_ranking_stats().await.unwrap();

    // --- Friends (v=3) & Country (v=4) standings ---
    // Host adds Spec as friend (one-way is enough for the friends tab).
    let added = client
        .post(format!("{base}/users/{spec_id}/friend"))
        .bearer_auth(&host_token)
        .send()
        .await
        .unwrap();
    assert_eq!(added.status(), 200);
    let pass_md5 = md5_hex(b"password123");
    let get_scores = |v: u8, user: Option<&'static str>| {
        let client = client.clone();
        let url = format!(
            "{}/web/osu-osz2-getscores.php?c={}&m=0&v={}{}",
            env.base_url,
            beatmap_md5,
            v,
            user.map(|u| format!("&us={u}&ha={pass_md5}"))
                .unwrap_or_default()
        );
        async move { client.get(url).send().await.unwrap().text().await.unwrap() }
    };
    let friends_board = get_scores(3, Some("HostQA")).await;
    assert!(friends_board.contains("HostQA"), "{friends_board}");
    assert!(friends_board.contains("SpecQA"), "{friends_board}");
    assert!(!friends_board.contains("OtherQA"), "{friends_board}");
    let country_board = get_scores(4, Some("HostQA")).await;
    assert!(country_board.contains("HostQA") && country_board.contains("SpecQA"));
    assert!(!country_board.contains("OtherQA"), "{country_board}");
    let jp_board = get_scores(4, Some("OtherQA")).await;
    assert!(jp_board.contains("OtherQA"), "{jp_board}");
    assert!(!jp_board.contains("HostQA"), "{jp_board}");
    let anon_friends = get_scores(3, None).await;
    assert!(!anon_friends.contains("HostQA"), "{anon_friends}");
    let anon_country = get_scores(4, None).await;
    assert!(!anon_country.contains("HostQA"), "{anon_country}");

    // --- Clans ---
    let no_token = client
        .post(format!("{base}/clans"))
        .json(&serde_json::json!({"name": "Alpha", "tag": "ALP"}))
        .send()
        .await
        .unwrap();
    assert_eq!(no_token.status(), 401);
    assert!(no_token.json::<Value>().await.unwrap()["error"].is_string());
    for bad in [
        serde_json::json!({"name": "Al", "tag": "ALP"}),
        serde_json::json!({"name": "Alpha", "tag": "A!"}),
        serde_json::json!({"name": "Alpha", "tag": "TOOLONG7"}),
        serde_json::json!({"name": "Alpha", "tag": "ALP", "description": "x".repeat(201)}),
    ] {
        let res = client
            .post(format!("{base}/clans"))
            .bearer_auth(&friend_token)
            .json(&bad)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 400, "{bad}");
    }
    let alpha: Value = client
        .post(format!("{base}/clans"))
        .bearer_auth(&host_token)
        .json(&serde_json::json!({"name": "Alpha", "tag": "ALP", "description": "first clan"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    let alpha_id = alpha["id"].as_i64().unwrap();
    assert_eq!(alpha["owner_id"], host_id);
    assert_eq!(alpha["member_count"], 1);

    // Duplicate name (case-insensitive) conflicts.
    let dup = client
        .post(format!("{base}/clans"))
        .bearer_auth(&friend_token)
        .json(&serde_json::json!({"name": "alpha", "tag": "ZZZ"}))
        .send()
        .await
        .unwrap();
    assert_eq!(dup.status(), 409);

    let beta: Value = client
        .post(format!("{base}/clans"))
        .bearer_auth(&other_token)
        .json(&serde_json::json!({"name": "Beta", "tag": "BET"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let beta_id = beta["id"].as_i64().unwrap();

    for token in [&spec_token, &friend_token] {
        let res = client
            .post(format!("{base}/clans/{alpha_id}/join"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
    }
    // Already in a clan: join and create both conflict.
    let join_again = client
        .post(format!("{base}/clans/{beta_id}/join"))
        .bearer_auth(&spec_token)
        .send()
        .await
        .unwrap();
    assert_eq!(join_again.status(), 409);
    let create_again = client
        .post(format!("{base}/clans"))
        .bearer_auth(&spec_token)
        .json(&serde_json::json!({"name": "Gamma", "tag": "GAM"}))
        .send()
        .await
        .unwrap();
    assert_eq!(create_again.status(), 409);
    let join_missing = client
        .post(format!("{base}/clans/999999/join"))
        .bearer_auth(&friend_token)
        .send()
        .await
        .unwrap();
    assert_eq!(join_missing.status(), 404);

    let clans: Value = client
        .get(format!("{base}/clans"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let clan_rows = clans.as_array().unwrap();
    assert_eq!(clan_rows.len(), 2);
    // Alpha (Host+Spec PP) outranks Beta (Other PP).
    assert_eq!(clan_rows[0]["id"], alpha_id);
    assert_eq!(clan_rows[0]["member_count"], 3);
    assert!(clan_rows[0]["total_pp"].as_f64().unwrap() > 0.0);
    assert!(!clans.to_string().contains("example.org"));

    let detail: Value = client
        .get(format!("{base}/clans/{alpha_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["members"].as_array().unwrap().len(), 3);
    assert_eq!(detail["members"][0]["clan_role"], "owner");
    assert!(!detail.to_string().contains("example.org"));
    assert!(!detail.to_string().contains("password_hash"));
    let missing = client
        .get(format!("{base}/clans/999999"))
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    assert!(missing.json::<Value>().await.unwrap()["error"].is_string());

    // [TAG] on leaderboard, recent scores and profile.
    let leaderboard: Value = client
        .get(format!("{base}/leaderboard?mode=0"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let host_row = leaderboard
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["user_id"] == host_id)
        .unwrap();
    assert_eq!(host_row["clan_tag"], "ALP");
    let recent: Value = client
        .get(format!("{base}/scores/recent"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(recent
        .as_array()
        .unwrap()
        .iter()
        .any(|r| r["user_id"] == host_id && r["clan_tag"] == "ALP"));

    // --- Medals ---
    let earned = env
        .db
        .award_medals_for_score(
            host_id,
            &osu_aio_core::MedalScoreInput {
                passed: true,
                count_miss: 0,
                grade: "XH".to_string(),
                pp: 250.0,
                stars: Some(5.5),
                mods: 8 | 64,
                ranking_eligible: true,
                verification_status: "simulated_verified".to_string(),
            },
        )
        .await
        .unwrap();
    assert!(earned.contains(&"pp_200") && earned.contains(&"ss_rank"));
    let profile: Value = client
        .get(format!("{base}/users/{host_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(profile["clan"]["tag"], "ALP");
    assert_eq!(profile["clan"]["name"], "Alpha");
    let medal_ids: Vec<&str> = profile["medals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    for id in [
        "first_pass",
        "full_combo",
        "ss_rank",
        "pp_100",
        "pp_200",
        "star_5",
        "mod_master",
    ] {
        assert!(medal_ids.contains(&id), "{id} in {medal_ids:?}");
    }
    assert!(!profile.to_string().contains("example.org"));

    // Disband is owner-only.
    let forbidden = client
        .delete(format!("{base}/clans/{alpha_id}"))
        .bearer_auth(&spec_token)
        .send()
        .await
        .unwrap();
    assert_eq!(forbidden.status(), 403);

    // Owner leaves -> earliest member (Spec) becomes owner.
    let left = client
        .post(format!("{base}/clans/leave"))
        .bearer_auth(&host_token)
        .send()
        .await
        .unwrap();
    assert_eq!(left.status(), 200);
    let detail: Value = client
        .get(format!("{base}/clans/{alpha_id}"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(detail["owner_id"], spec_id);
    assert_eq!(detail["member_count"], 2);
    // Remaining members leave; last one deletes the clan.
    for token in [&spec_token, &friend_token] {
        let res = client
            .post(format!("{base}/clans/leave"))
            .bearer_auth(token)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), 200);
    }
    let gone = client
        .get(format!("{base}/clans/{alpha_id}"))
        .send()
        .await
        .unwrap();
    assert_eq!(gone.status(), 404);
    // Owner disbands Beta.
    let disbanded = client
        .delete(format!("{base}/clans/{beta_id}"))
        .bearer_auth(&other_token)
        .send()
        .await
        .unwrap();
    assert_eq!(disbanded.status(), 200);
    let clans: Value = client
        .get(format!("{base}/clans"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(clans.as_array().unwrap().len(), 0);
    let _ = friend_id;

    // --- Spectator mode over Bancho ---
    fn frame(id: u16, payload: &[u8]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&id.to_le_bytes());
        bytes.push(0);
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(payload);
        bytes
    }
    fn packets(bytes: &[u8]) -> Vec<(u16, Vec<u8>)> {
        let mut out = Vec::new();
        let mut offset = 0;
        while offset + 7 <= bytes.len() {
            let id = u16::from_le_bytes([bytes[offset], bytes[offset + 1]]);
            let len = u32::from_le_bytes([
                bytes[offset + 3],
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
            ]) as usize;
            out.push((id, bytes[offset + 7..offset + 7 + len].to_vec()));
            offset += 7 + len;
        }
        out
    }
    fn has_i32_packet(bytes: &[u8], id: u16, value: i32) -> bool {
        packets(bytes)
            .iter()
            .any(|(pid, payload)| *pid == id && payload == &value.to_le_bytes())
    }
    fn has_channel_packet(bytes: &[u8], id: u16, channel: &str) -> bool {
        packets(bytes)
            .iter()
            .any(|(pid, payload)| *pid == id && String::from_utf8_lossy(payload).contains(channel))
    }
    let bancho_login = |username: &'static str| {
        let client = client.clone();
        let base_url = env.base_url.clone();
        let pass_md5 = pass_md5.clone();
        async move {
            let res = client
                .post(format!("{base_url}/"))
                .header("user-agent", "osu!")
                .body(format!(
                    "{username}\n{pass_md5}\nb20250101|420|0|deadbeef|\n"
                ))
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), 200);
            res.headers()
                .get("cho-token")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default()
                .to_string()
        }
    };
    let send = |token: String, body: Vec<u8>| {
        let client = client.clone();
        let base_url = env.base_url.clone();
        async move {
            client
                .post(format!("{base_url}/"))
                .header("user-agent", "osu!")
                .header("osu-token", token)
                .body(body)
                .send()
                .await
                .unwrap()
                .bytes()
                .await
                .unwrap()
                .to_vec()
        }
    };
    let host_cho = bancho_login("HostQA").await;
    let spec_cho = bancho_login("SpecQA").await;
    let other_cho = bancho_login("OtherQA").await;
    let friend_cho = bancho_login("FriendQA").await;
    // Drain login queues.
    for token in [&host_cho, &spec_cho, &other_cho, &friend_cho] {
        send(token.clone(), Vec::new()).await;
    }

    // Spec starts spectating Host.
    let spec_join = send(spec_cho.clone(), frame(16, &(host_id as i32).to_le_bytes())).await;
    assert!(has_channel_packet(&spec_join, 64, "#spectator"));
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(
        has_i32_packet(&host_inbox, 13, spec_id as i32),
        "{host_inbox:?}"
    );
    assert!(has_channel_packet(&host_inbox, 64, "#spectator"));

    // Other joins as fellow spectator.
    let other_join = send(
        other_cho.clone(),
        frame(16, &(host_id as i32).to_le_bytes()),
    )
    .await;
    assert!(has_i32_packet(&other_join, 42, spec_id as i32));
    let spec_inbox = send(spec_cho.clone(), Vec::new()).await;
    assert!(has_i32_packet(&spec_inbox, 42, other_id as i32));
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_i32_packet(&host_inbox, 13, other_id as i32));

    // Frames from host reach both spectators verbatim.
    send(host_cho.clone(), frame(18, &[1, 2, 3, 4])).await;
    for token in [&spec_cho, &other_cho] {
        let inbox = send(token.clone(), Vec::new()).await;
        assert!(
            packets(&inbox)
                .iter()
                .any(|(id, payload)| *id == 15 && payload == &[1, 2, 3, 4]),
            "{inbox:?}"
        );
    }
    // CantSpectate reaches the host.
    send(spec_cho.clone(), frame(21, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_i32_packet(&host_inbox, 22, spec_id as i32));

    // Friend spectates Other, forming a separate #spectator group.
    send(
        friend_cho.clone(),
        frame(16, &(other_id as i32).to_le_bytes()),
    )
    .await;
    send(other_cho.clone(), Vec::new()).await;
    let public = |sender: &str, content: &str| {
        let mut payload = Vec::new();
        write_osu_string(&mut payload, sender);
        write_osu_string(&mut payload, content);
        write_osu_string(&mut payload, "#spectator");
        payload.extend_from_slice(&0_i32.to_le_bytes());
        frame(1, &payload)
    };
    send(spec_cho.clone(), public("SpecQA", "hello-host-group")).await;
    let host_text = String::from_utf8_lossy(&send(host_cho.clone(), Vec::new()).await).to_string();
    let other_text =
        String::from_utf8_lossy(&send(other_cho.clone(), Vec::new()).await).to_string();
    let friend_text =
        String::from_utf8_lossy(&send(friend_cho.clone(), Vec::new()).await).to_string();
    assert!(host_text.contains("hello-host-group"), "{host_text}");
    assert!(other_text.contains("hello-host-group"), "{other_text}");
    assert!(!friend_text.contains("hello-host-group"), "{friend_text}");

    send(friend_cho.clone(), public("FriendQA", "hello-other-group")).await;
    let other_text =
        String::from_utf8_lossy(&send(other_cho.clone(), Vec::new()).await).to_string();
    let host_text = String::from_utf8_lossy(&send(host_cho.clone(), Vec::new()).await).to_string();
    assert!(other_text.contains("hello-other-group"), "{other_text}");
    assert!(!host_text.contains("hello-other-group"), "{host_text}");

    // Spec stops: host + fellow notified, spec kicked from channel.
    let spec_leave = send(spec_cho.clone(), frame(17, &[])).await;
    assert!(has_channel_packet(&spec_leave, 66, "#spectator"));
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_i32_packet(&host_inbox, 14, spec_id as i32));
    let other_inbox = send(other_cho.clone(), Vec::new()).await;
    assert!(has_i32_packet(&other_inbox, 43, spec_id as i32));

    // Host disconnects: remaining spectator (Other) is kicked cleanly.
    send(host_cho.clone(), frame(2, &[])).await;
    let other_inbox = send(other_cho.clone(), Vec::new()).await;
    assert!(
        has_channel_packet(&other_inbox, 66, "#spectator"),
        "{other_inbox:?}"
    );
}
