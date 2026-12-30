use super::commands::*;

#[test]
fn parse_osu_np_links() {
    assert_eq!(
        parse_np_message("[https://osu.ppy.sh/b/75 Kenji Ninuma - DISCO PRINCE [Normal]]"),
        Some((75, None))
    );
    assert_eq!(
            parse_np_message(
                "is listening to [https://osu.ppy.sh/beatmapsets/1#osu/75 Kenji Ninuma - DISCO PRINCE] +HDHR"
            ),
            Some((75, Some(8 | 16)))
        );
    assert_eq!(
        parse_np_message("is playing [https://osu.ppy.sh/beatmaps/961944 Map] +DT"),
        Some((961944, Some(64)))
    );
}

#[test]
fn channel_join_decision_handles_special_channels() {
    use super::{decide_channel_join, ChannelJoinDecision::*};
    assert_eq!(decide_channel_join("#lobby", false, false, false), Join);
    assert_eq!(
        decide_channel_join("#multiplayer", true, false, false),
        Join
    );
    assert_eq!(
        decide_channel_join("#multiplayer", false, false, false),
        Ignore
    );
    assert_eq!(decide_channel_join("#spectator", false, true, false), Join);
    assert_eq!(
        decide_channel_join("#spectator", false, false, false),
        Ignore
    );
    assert_eq!(decide_channel_join("#osu", false, false, true), Join);
    assert_eq!(decide_channel_join("#nope", false, false, false), Kick);
    // A DB row can never make a room-scoped channel joinable outside a room.
    assert_eq!(
        decide_channel_join("#multiplayer", false, false, true),
        Ignore
    );
}

#[tokio::test]
async fn b5_bancho_commands_recheck_live_db_and_sync_stale_session() {
    use crate::state::AppState;
    use osu_aio_core::{Database, ServerConfig, PRIV_ADMIN, PRIV_PLAYER};

    let tmp_db = std::env::temp_dir().join(format!(
        "osu_b5_bancho_unit_{}_{}.db",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let cfg = ServerConfig {
        database_url: format!("sqlite://{}", tmp_db.display()),
        data_dir: std::env::temp_dir().to_string_lossy().to_string(),
        ..Default::default()
    };
    let db = Database::connect(&cfg.database_url).await.unwrap();
    let admin = db
        .create_user(
            "StaleAdmin",
            "stale@example.com",
            "password123",
            "TH",
            false,
        )
        .await
        .unwrap();
    db.update_user_privileges(admin.id, PRIV_ADMIN)
        .await
        .unwrap();
    let state = AppState::new(cfg, db.clone());
    let tok = "stale-bancho-tok";
    let sess = AppState::build_session(
        admin.id as i32,
        admin.username.clone(),
        "TH".to_string(),
        0.0,
        0.0,
        7,
        PRIV_ADMIN as i32,
        0,
        0,
        100.0,
        0,
        0,
        0,
    );
    state.user_tokens.insert(admin.id as i32, tok.to_string());
    state.sessions.insert(tok.to_string(), sess);

    // Restrict directly in DB while cached Bancho session still shows restricted=false, admin=true
    db.set_user_restricted(admin.id, true).await.unwrap();
    handle_chat_command(
        &state,
        tok,
        admin.id as i32,
        &admin.username,
        "#osu",
        "!announce blocked",
    )
    .await;
    assert!(db.get_live_announcement().await.unwrap().is_none());
    assert!(
        state.sessions.get(tok).unwrap().restricted,
        "stale session must sync restricted=true from DB"
    );

    // Unrestrict and demote directly in DB -> !announce must still be denied & privileges synced
    db.set_user_restricted(admin.id, false).await.unwrap();
    db.update_user_privileges(admin.id, PRIV_PLAYER)
        .await
        .unwrap();
    handle_chat_command(
        &state,
        tok,
        admin.id as i32,
        &admin.username,
        "#osu",
        "!announce demoted",
    )
    .await;
    assert!(db.get_live_announcement().await.unwrap().is_none());
    assert!(!state.sessions.get(tok).unwrap().restricted);
    assert_eq!(
        state.sessions.get(tok).unwrap().privileges,
        PRIV_PLAYER as i32
    );

    // Restrict again and verify !mp referee command fails closed without side effects
    db.update_user_privileges(admin.id, PRIV_ADMIN)
        .await
        .unwrap();
    db.set_user_restricted(admin.id, true).await.unwrap();
    if let Some(mut s) = state.sessions.get_mut(tok) {
        s.restricted = false;
        s.privileges = PRIV_ADMIN as i32;
    }
    handle_mp_command(&state, tok, admin.id as i32, "!mp mods HDHR").await;
    assert!(state.sessions.get(tok).unwrap().restricted);

    drop(state);
    drop(db);
    let _ = std::fs::remove_file(&tmp_db);
    let _ = std::fs::remove_file(format!("{}-wal", tmp_db.display()));
    let _ = std::fs::remove_file(format!("{}-shm", tmp_db.display()));
}

#[test]
fn parses_akatsuki_with_args_in_any_order() {
    let parsed = parse_with_args(&[
        "98.5%".to_string(),
        "2m".to_string(),
        "450x".to_string(),
        "+HDDT".to_string(),
    ])
    .unwrap();
    assert_eq!(parsed.acc, Some(98.5));
    assert_eq!(parsed.misses, Some(2));
    assert_eq!(parsed.combo, Some(450));
    assert_eq!(parsed.mods, Some(8 | 64));
    assert!(!parsed.mods_explicit_nm);

    let nm = parse_with_args(&["NM".to_string()]).unwrap();
    assert_eq!(nm.mods, Some(0));
    assert!(nm.mods_explicit_nm);

    assert!(parse_with_args(&[]).is_err());
    assert!(parse_with_args(&["105%".to_string()]).is_err());
    assert!(parse_with_args(&["ZZ".to_string()]).is_err());
    assert!(parse_with_args(&[
        "100%".to_string(),
        "1m".to_string(),
        "10x".to_string(),
        "HD".to_string(),
        "extra".to_string(),
    ])
    .is_err());
}

#[test]
fn parses_akatsuki_top_modes_and_hidden_commands() {
    assert_eq!(
        parse_top_mode("vn!std"),
        Some(TopModeChoice::Ranked {
            mode: 0,
            rx: false,
            label: "vn!std"
        })
    );
    assert_eq!(
        parse_top_mode("rx!std"),
        Some(TopModeChoice::Ranked {
            mode: 0,
            rx: true,
            label: "rx!std"
        })
    );
    assert_eq!(parse_top_mode("rx!mania"), Some(TopModeChoice::Impossible));
    assert_eq!(parse_top_mode("ap!taiko"), Some(TopModeChoice::Impossible));
    assert_eq!(
        parse_top_mode("ap!std"),
        Some(TopModeChoice::Unranked("ap!std"))
    );
    assert_eq!(parse_top_mode("invalid!mode"), None);

    assert!(is_hidden_command("!help"));
    assert!(is_hidden_command("!"));
    assert!(is_hidden_command("!restrict Bob rx"));
    assert!(is_hidden_command("!mp force Bob"));
    assert!(is_hidden_command("!mp f Bob"));
    assert!(!is_hidden_command("!top vn!std"));
    assert!(!is_hidden_command("!roll 50"));
    assert!(!is_hidden_command("!mp settings"));
    assert!(is_mp_command_prefix("!mp"));
    assert!(is_mp_command_prefix("!MP mods HD"));
    assert!(!is_mp_command_prefix("!mpx"));
}
