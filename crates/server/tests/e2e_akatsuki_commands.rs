//! End-to-end tests for the zero-migration Akatsuki (`bancho.py`) in-game command suite:
//! User commands, Staff commands (with fail-closed restricted-staff enforcement),
//! Multiplayer (`!mp`) referee/scrimmage commands, and Clan (`!clan`) commands.
//!
//! Each test keeps per-user Bancho chat/PM sends under the 10 msg / 10s rate limit.

mod common;

use bancho_protocol::{MatchData, PacketReader};
use common::*;
use osu_aio_core::{
    BeatmapRecord, NewScoreInput, PRIV_ADMIN, PRIV_BAT, PRIV_DEVELOPER, PRIV_MOD, PRIV_OWNER,
    PRIV_PLAYER, PRIV_SUPPORTER,
};
use serde_json::Value;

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

fn has_packet(bytes: &[u8], id: u16) -> bool {
    packets(bytes).iter().any(|(pid, _)| *pid == id)
}

fn match_packet(bytes: &[u8], id: u16) -> Option<MatchData> {
    packets(bytes)
        .into_iter()
        .rev()
        .find(|(pid, _)| *pid == id)
        .map(|(_, payload)| {
            let mut reader = PacketReader::new(&payload);
            MatchData::decode(&mut reader).unwrap()
        })
}

fn public_msg(channel: &str, content: &str) -> Vec<u8> {
    let mut payload = Vec::new();
    write_osu_string(&mut payload, "");
    write_osu_string(&mut payload, content);
    write_osu_string(&mut payload, channel);
    payload.extend_from_slice(&0_i32.to_le_bytes());
    frame(1, &payload)
}

fn pm_msg(target: &str, content: &str) -> Vec<u8> {
    let mut payload = Vec::new();
    write_osu_string(&mut payload, "");
    write_osu_string(&mut payload, content);
    write_osu_string(&mut payload, target);
    payload.extend_from_slice(&0_i32.to_le_bytes());
    frame(25, &payload)
}

async fn register_user(client: &reqwest::Client, base: &str, name: &str) -> (i64, String) {
    let res = client
        .post(format!("{base}/api/auth/register"))
        .json(&serde_json::json!({
            "username": name,
            "password": "password123",
            "email": format!("{name}@example.org"),
            "country": "TH"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), 201);
    let body: Value = res.json().await.unwrap();
    (
        body["user"]["id"].as_i64().unwrap(),
        body["token"].as_str().unwrap().to_string(),
    )
}

async fn bancho_login(client: &reqwest::Client, base_url: &str, username: &str) -> String {
    let pass_md5 = md5_hex(b"password123");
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
    let tok = res
        .headers()
        .get("cho-token")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    assert!(
        !tok.is_empty() && tok != "no",
        "login failed for {username}"
    );
    tok
}

async fn send_pkt(client: &reqwest::Client, base_url: &str, tok: &str, body: Vec<u8>) -> Vec<u8> {
    client
        .post(format!("{base_url}/"))
        .header("user-agent", "osu!")
        .header("osu-token", tok)
        .body(body)
        .send()
        .await
        .unwrap()
        .bytes()
        .await
        .unwrap()
        .to_vec()
}

fn txt(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).to_string()
}

#[tokio::test]
async fn akatsuki_user_commands_part1_e2e() {
    let env = spawn_test_server("akatsuki_user_p1").await;
    let client = reqwest::Client::new();

    let (owner_id, _) = register_user(&client, &env.base_url, "U1Owner").await;
    let (sup_id, _) = register_user(&client, &env.base_url, "U1Sup").await;
    let (_player_id, _) = register_user(&client, &env.base_url, "U1Player").await;
    let (_other_id, _) = register_user(&client, &env.base_url, "U1Other").await;
    assert_eq!(owner_id, 2);

    env.db
        .update_user_privileges(sup_id, PRIV_PLAYER | PRIV_SUPPORTER)
        .await
        .unwrap();

    let owner_cho = bancho_login(&client, &env.base_url, "U1Owner").await;
    let sup_cho = bancho_login(&client, &env.base_url, "U1Sup").await;
    let player_cho = bancho_login(&client, &env.base_url, "U1Player").await;
    let other_cho = bancho_login(&client, &env.base_url, "U1Other").await;
    for t in [&owner_cho, &sup_cho, &player_cho, &other_cho] {
        send_pkt(&client, &env.base_url, t, Vec::new()).await;
    }

    // !help / ! / !h categorized & filtered
    let p_help = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!h"),
    )
    .await);
    assert!(
        p_help.contains("Individual commands") && p_help.contains("Command sets"),
        "{p_help}"
    );
    assert!(
        p_help.contains("!rs")
            && p_help.contains("!with")
            && p_help.contains("!mp")
            && p_help.contains("!clan"),
        "{p_help}"
    );
    assert!(
        !p_help.contains("!restrict") && !p_help.contains("!recalc"),
        "{p_help}"
    );
    let o_help = txt(&send_pkt(&client, &env.base_url, &owner_cho, pm_msg("BanchoBot", "!")).await);
    assert!(
        o_help.contains("!restrict") && o_help.contains("!recalc"),
        "{o_help}"
    );

    // !roll 0 -> "Roll what?"
    let roll0 = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!roll 0"),
    )
    .await);
    assert!(roll0.contains("Roll what?"), "{roll0}");

    // !block / !unblock drops PM from blocked user and restores after unblock
    let blk = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!block U1Other"),
    )
    .await);
    assert!(blk.contains("Added U1Other to blocked users."), "{blk}");
    send_pkt(
        &client,
        &env.base_url,
        &other_cho,
        pm_msg("U1Player", "spam-blocked"),
    )
    .await;
    let p_inbox = txt(&send_pkt(&client, &env.base_url, &player_cho, Vec::new()).await);
    assert!(!p_inbox.contains("spam-blocked"), "{p_inbox}");
    let ublk = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!unblock U1Other"),
    )
    .await);
    assert!(
        ublk.contains("Removed U1Other from blocked users."),
        "{ublk}"
    );
    send_pkt(
        &client,
        &env.base_url,
        &other_cho,
        pm_msg("U1Player", "hello-unblocked"),
    )
    .await;
    let p_inbox2 = txt(&send_pkt(&client, &env.base_url, &player_cho, Vec::new()).await);
    assert!(p_inbox2.contains("hello-unblocked"), "{p_inbox2}");

    // !server returns safe summary
    let srv = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!server"),
    )
    .await);
    assert!(
        srv.contains("Uptime:") && srv.contains("Online:") && srv.contains("Beatmaps:"),
        "{srv}"
    );

    // !changename: plain player denied, Supporter validation + duplicate + success with Restart(0)
    let p_cn = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!changename NopeName"),
    )
    .await);
    assert!(p_cn.contains("Permission denied"), "{p_cn}");
    let sup_bad = txt(&send_pkt(
        &client,
        &env.base_url,
        &sup_cho,
        pm_msg("BanchoBot", "!changename foo_ bar"),
    )
    .await);
    assert!(sup_bad.contains("not both"), "{sup_bad}");
    let sup_dup = txt(&send_pkt(
        &client,
        &env.base_url,
        &sup_cho,
        pm_msg("BanchoBot", "!changename U1Player"),
    )
    .await);
    assert!(sup_dup.contains("already taken"), "{sup_dup}");
    let sup_ok = send_pkt(
        &client,
        &env.base_url,
        &sup_cho,
        pm_msg("BanchoBot", "!changename U1SupNew"),
    )
    .await;
    assert!(has_packet(&sup_ok, 86), "expected Restart(0) on changename");
    assert_eq!(
        env.db
            .get_user_by_id(sup_id)
            .await
            .unwrap()
            .unwrap()
            .username,
        "U1SupNew"
    );

    // !reconnect self sends Restart(0)
    let rc = send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!reconnect"),
    )
    .await;
    assert!(has_packet(&rc, 86), "expected Restart(0) on reconnect");
}

#[tokio::test]
async fn akatsuki_user_commands_part2_e2e() {
    let env = spawn_test_server("akatsuki_user_p2").await;
    let client = reqwest::Client::new();
    let md5_ranked = seed_fixture_beatmap(&env, 991101, 881101).await;
    let md5_pending = seed_fixture_beatmap(&env, 991102, 881102).await;
    env.db.update_beatmap_status(&md5_pending, 0).await.unwrap();

    let (owner_id, _) = register_user(&client, &env.base_url, "U2Owner").await;
    let (player_id, _) = register_user(&client, &env.base_url, "U2Player").await;
    assert_eq!(owner_id, 2);

    env.db
        .save_score_and_update_stats(&NewScoreInput {
            user_id: player_id,
            beatmap_md5: md5_ranked,
            mode: 0,
            score: 100_000,
            max_combo: 20,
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
            pp: 42.5,
            passed: true,
            beatmap_ranked: true,
            verification_status: "simulated_verified".to_string(),
            replay_hash: Some("ak-top-p2".to_string()),
        })
        .await
        .unwrap();

    let player_cho = bancho_login(&client, &env.base_url, "U2Player").await;
    send_pkt(&client, &env.base_url, &player_cho, Vec::new()).await;

    // /np -> !maplink / !q -> !with custom acc/combo/misses/mods -> !w breakdown
    let _ = send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg(
            "BanchoBot",
            "is listening to [https://osu.ppy.sh/b/991101 Map]",
        ),
    )
    .await;
    let q_link = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!q"),
    )
    .await);
    assert!(q_link.contains("/d/881101"), "{q_link}");
    let with_custom = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!with 98.5% 1m 8x HDDT"),
    )
    .await);
    assert!(
        with_custom.contains("+HDDT 1m 8x 98.50%:") && with_custom.contains("pp ("),
        "{with_custom}"
    );
    let w_bd = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!w HDDT"),
    )
    .await);
    assert!(w_bd.contains("+HDDT") && w_bd.contains("100%:"), "{w_bd}");

    // !top Akatsuki mode syntax + impossible combo + !recent alias !r
    let top_vn = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!top vn!std"),
    )
    .await);
    assert!(
        top_vn.contains("(vn!std)") && top_vn.contains("42.50pp"),
        "{top_vn}"
    );
    let top_imp = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!top rx!mania"),
    )
    .await);
    assert!(
        top_imp.contains("Impossible gamemode combination."),
        "{top_imp}"
    );
    let r_msg = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!r"),
    )
    .await);
    assert!(
        r_msg.contains("U2Player recent:") && r_msg.contains("42pp"),
        "{r_msg}"
    );

    // !request / !req on pending map
    let _ = send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg(
            "BanchoBot",
            "is listening to [https://osu.ppy.sh/b/991102 Pending]",
        ),
    )
    .await;
    let req_ok = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!req"),
    )
    .await);
    assert!(req_ok.contains("Request submitted."), "{req_ok}");
    assert_eq!(env.db.list_rank_requests(false, 10).await.unwrap().len(), 1);
}

#[tokio::test]
async fn akatsuki_staff_commands_e2e() {
    let env = spawn_test_server("akatsuki_staff").await;
    let client = reqwest::Client::new();
    let _md5_ranked = seed_fixture_beatmap(&env, 991201, 881201).await;
    let md5_pending1 = seed_fixture_beatmap(&env, 991202, 881202).await;
    let md5_pending2 = md5_hex(b"staff-pending-set-diff-2");
    env.db
        .update_beatmap_status(&md5_pending1, 0)
        .await
        .unwrap();
    env.db
        .upsert_beatmap(&BeatmapRecord {
            id: 991203,
            set_id: 881202,
            md5: md5_pending2.clone(),
            title: "QA Pending".to_string(),
            artist: "RustMambo".to_string(),
            version: "Hard".to_string(),
            creator: "QA".to_string(),
            mode: 0,
            status: 0,
            stars: 3.5,
            bpm: 160.0,
            max_combo: 200,
        })
        .await
        .unwrap();

    let (owner_id, _) = register_user(&client, &env.base_url, "StOwner").await;
    let (admin_id, _) = register_user(&client, &env.base_url, "StAdmin").await;
    let (bat_id, _) = register_user(&client, &env.base_url, "StBat").await;
    let (player_id, _) = register_user(&client, &env.base_url, "StPlayer").await;
    let (victim_id, _) = register_user(&client, &env.base_url, "StVictim").await;
    assert_eq!(owner_id, 2);

    env.db
        .update_user_privileges(
            admin_id,
            PRIV_PLAYER | PRIV_ADMIN | PRIV_SUPPORTER | PRIV_MOD | PRIV_BAT | PRIV_DEVELOPER,
        )
        .await
        .unwrap();
    env.db
        .update_user_privileges(bat_id, PRIV_PLAYER | PRIV_BAT | PRIV_SUPPORTER)
        .await
        .unwrap();
    env.db
        .create_rank_request(&md5_pending1, player_id, 2, "please rank")
        .await
        .unwrap();

    let owner_cho = bancho_login(&client, &env.base_url, "StOwner").await;
    let admin_cho = bancho_login(&client, &env.base_url, "StAdmin").await;
    let bat_cho = bancho_login(&client, &env.base_url, "StBat").await;
    let player_cho = bancho_login(&client, &env.base_url, "StPlayer").await;
    let victim_cho = bancho_login(&client, &env.base_url, "StVictim").await;
    for t in [&owner_cho, &admin_cho, &bat_cho, &player_cho, &victim_cho] {
        send_pkt(&client, &env.base_url, t, Vec::new()).await;
    }

    // BAT: !reqs & !map love set
    let reqs = txt(&send_pkt(
        &client,
        &env.base_url,
        &bat_cho,
        pm_msg("BanchoBot", "!reqs"),
    )
    .await);
    assert!(
        reqs.contains("Total pending rank requests: 1") && reqs.contains("991202"),
        "{reqs}"
    );
    let _ = send_pkt(
        &client,
        &env.base_url,
        &bat_cho,
        pm_msg(
            "BanchoBot",
            "is listening to [https://osu.ppy.sh/b/991202 Pending]",
        ),
    )
    .await;
    let map_set = txt(&send_pkt(
        &client,
        &env.base_url,
        &bat_cho,
        pm_msg("BanchoBot", "!map love set"),
    )
    .await);
    assert!(
        map_set.contains("2 map(s)") && map_set.contains("love (5)"),
        "{map_set}"
    );
    assert_eq!(
        env.db
            .get_beatmap_by_md5(&md5_pending1)
            .await
            .unwrap()
            .unwrap()
            .status,
        5
    );
    assert_eq!(
        env.db
            .get_beatmap_by_md5(&md5_pending2)
            .await
            .unwrap()
            .unwrap()
            .status,
        5
    );
    assert!(env
        .db
        .list_rank_requests(false, 10)
        .await
        .unwrap()
        .is_empty());

    // Admin: !u (no email leak), !alert, !alertu, !restrict rx, !unrestrict aa
    let u_info = txt(&send_pkt(
        &client,
        &env.base_url,
        &admin_cho,
        pm_msg("BanchoBot", "!u StPlayer"),
    )
    .await);
    assert!(
        u_info.contains("StPlayer") && !u_info.contains("example.org"),
        "{u_info}"
    );
    let al = txt(&send_pkt(
        &client,
        &env.base_url,
        &admin_cho,
        pm_msg("BanchoBot", "!alert server-wide-test"),
    )
    .await);
    assert!(al.contains("Alert sent."), "{al}");
    let p_al = txt(&send_pkt(&client, &env.base_url, &player_cho, Vec::new()).await);
    assert!(p_al.contains("server-wide-test"), "{p_al}");
    let alu = txt(&send_pkt(
        &client,
        &env.base_url,
        &admin_cho,
        pm_msg("BanchoBot", "!alertu StPlayer dm-alert-123"),
    )
    .await);
    assert!(alu.contains("Alert sent."), "{alu}");
    let p_alu = txt(&send_pkt(&client, &env.base_url, &player_cho, Vec::new()).await);
    assert!(p_alu.contains("dm-alert-123"), "{p_alu}");

    let res_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &admin_cho,
        pm_msg("BanchoBot", "!restrict StVictim rx"),
    )
    .await);
    assert!(
        res_out.contains("using 3rd party programs (relax)"),
        "{res_out}"
    );
    assert_eq!(
        env.db
            .get_user_by_id(victim_id)
            .await
            .unwrap()
            .unwrap()
            .restricted,
        1
    );
    let victim_out = send_pkt(&client, &env.base_url, &victim_cho, Vec::new()).await;
    assert!(
        has_packet(&victim_out, 86),
        "expected Restart(0) packet on restrict"
    );
    // Privacy: normal player cannot view restricted victim via !top
    let hidden_top = txt(&send_pkt(
        &client,
        &env.base_url,
        &player_cho,
        pm_msg("BanchoBot", "!top vn!std StVictim"),
    )
    .await);
    assert!(hidden_top.contains("Player not found."), "{hidden_top}");
    let unres_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &admin_cho,
        pm_msg("BanchoBot", "!unrestrict StVictim aa"),
    )
    .await);
    assert!(
        unres_out.contains("having their appeal accepted"),
        "{unres_out}"
    );
    assert_eq!(
        env.db
            .get_user_by_id(victim_id)
            .await
            .unwrap()
            .unwrap()
            .restricted,
        0
    );

    // Owner: !addpriv / !rmpriv / !stealth / !debug / !recalc
    let ap_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &owner_cho,
        pm_msg("BanchoBot", "!addpriv StPlayer bat"),
    )
    .await);
    assert!(ap_out.contains("StPlayer"), "{ap_out}");
    assert_ne!(
        env.db
            .get_user_by_id(player_id)
            .await
            .unwrap()
            .unwrap()
            .privileges
            & PRIV_BAT,
        0
    );
    let rp_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &owner_cho,
        pm_msg("BanchoBot", "!rmpriv StPlayer bat"),
    )
    .await);
    assert!(rp_out.contains("StPlayer"), "{rp_out}");
    assert_eq!(
        env.db
            .get_user_by_id(player_id)
            .await
            .unwrap()
            .unwrap()
            .privileges
            & PRIV_BAT,
        0
    );
    let stealth_on = txt(&send_pkt(
        &client,
        &env.base_url,
        &owner_cho,
        pm_msg("BanchoBot", "!stealth"),
    )
    .await);
    assert!(stealth_on.contains("Stealth enabled."), "{stealth_on}");
    let dbg_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &owner_cho,
        pm_msg("BanchoBot", "!debug"),
    )
    .await);
    assert!(dbg_out.contains("Debug mode on"), "{dbg_out}");
    let _ = send_pkt(
        &client,
        &env.base_url,
        &owner_cho,
        pm_msg(
            "BanchoBot",
            "is listening to [https://osu.ppy.sh/b/991201 Map]",
        ),
    )
    .await;
    let rec_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &owner_cho,
        pm_msg("BanchoBot", "!recalc"),
    )
    .await);
    assert!(rec_out.contains("Queued PP recalculation"), "{rec_out}");
}

#[tokio::test]
async fn akatsuki_restricted_staff_commands_fail_closed_e2e() {
    let env = spawn_test_server("akatsuki_res_staff").await;
    let client = reqwest::Client::new();
    let _md5 = seed_fixture_beatmap(&env, 991301, 881301).await;

    let (owner_id, _) = register_user(&client, &env.base_url, "RsOwn").await;
    let (res_admin_id, _) = register_user(&client, &env.base_url, "ResAdminA").await;
    let (res_owner_id, _) = register_user(&client, &env.base_url, "ResOwnerB").await;
    let (player_id, _) = register_user(&client, &env.base_url, "RsPlayer").await;
    let (victim_id, _) = register_user(&client, &env.base_url, "RsVictim").await;
    assert_eq!(owner_id, 2);

    env.db
        .update_user_privileges(
            res_admin_id,
            PRIV_PLAYER | PRIV_ADMIN | PRIV_SUPPORTER | PRIV_MOD | PRIV_BAT | PRIV_DEVELOPER,
        )
        .await
        .unwrap();
    env.db
        .update_user_privileges(
            res_owner_id,
            PRIV_PLAYER
                | PRIV_ADMIN
                | PRIV_SUPPORTER
                | PRIV_MOD
                | PRIV_BAT
                | PRIV_DEVELOPER
                | PRIV_OWNER,
        )
        .await
        .unwrap();

    let admin_cho = bancho_login(&client, &env.base_url, "ResAdminA").await;
    let owner_cho = bancho_login(&client, &env.base_url, "ResOwnerB").await;
    send_pkt(&client, &env.base_url, &admin_cho, Vec::new()).await;
    send_pkt(&client, &env.base_url, &owner_cho, Vec::new()).await;

    // Restrict directly in DB while cached Bancho sessions remain active
    env.db
        .set_user_restricted(res_admin_id, true)
        .await
        .unwrap();
    env.db
        .set_user_restricted(res_owner_id, true)
        .await
        .unwrap();
    env.db.set_user_restricted(victim_id, true).await.unwrap();
    let audit_before = env.db.list_audit_logs(50).await.unwrap().len();

    // Public #osu check: restricted staff denied via live DB and stale session synced
    let pub_deny = txt(&send_pkt(
        &client,
        &env.base_url,
        &admin_cho,
        public_msg("#osu", "!requests"),
    )
    .await);
    assert!(
        pub_deny.contains("Permission denied"),
        "expected fail-closed live DB denial on stale session: {pub_deny}"
    );
    let pub_deny_synced = txt(&send_pkt(
        &client,
        &env.base_url,
        &admin_cho,
        public_msg("#osu", "hello"),
    )
    .await);
    assert!(
        pub_deny_synced.contains("Your account is restricted"),
        "expected stale session to sync restricted=true after live DB check: {pub_deny_synced}"
    );

    // Split all 10 staff commands across the two restricted staff sessions (5 each)
    for cmd in [
        "!requests",
        "!map unrank map",
        "!user RsPlayer",
        "!restrict RsPlayer rx",
        "!unrestrict RsVictim aa",
    ] {
        let out =
            txt(&send_pkt(&client, &env.base_url, &admin_cho, pm_msg("BanchoBot", cmd)).await);
        assert!(
            out.contains("Permission denied"),
            "expected denied for {cmd}: {out}"
        );
    }

    for cmd in [
        "!alert hacked",
        "!alertu RsPlayer hacked",
        "!recalc all",
        "!addpriv RsPlayer admin",
        "!rmpriv RsPlayer supporter",
    ] {
        let out =
            txt(&send_pkt(&client, &env.base_url, &owner_cho, pm_msg("BanchoBot", cmd)).await);
        assert!(
            out.contains("Permission denied"),
            "expected denied for {cmd}: {out}"
        );
    }

    let audit_after = env.db.list_audit_logs(50).await.unwrap().len();
    assert_eq!(audit_before, audit_after);
    assert_eq!(
        env.db
            .get_user_by_id(player_id)
            .await
            .unwrap()
            .unwrap()
            .restricted,
        0
    );
    assert_eq!(
        env.db
            .get_user_by_id(victim_id)
            .await
            .unwrap()
            .unwrap()
            .restricted,
        1
    );
}

#[tokio::test]
async fn akatsuki_clan_commands_e2e() {
    let env = spawn_test_server("akatsuki_clan").await;
    let client = reqwest::Client::new();

    let (owner_id, _) = register_user(&client, &env.base_url, "ClOwn").await;
    let (_host_id, _) = register_user(&client, &env.base_url, "ClH").await;
    let (_guest_id, _) = register_user(&client, &env.base_url, "ClG").await;
    let (_extra_id, _) = register_user(&client, &env.base_url, "ClE").await;
    let (res_id, _) = register_user(&client, &env.base_url, "ClRes").await;
    assert_eq!(owner_id, 2);

    let owner_cho = bancho_login(&client, &env.base_url, "ClOwn").await;
    let host_cho = bancho_login(&client, &env.base_url, "ClH").await;
    let guest_cho = bancho_login(&client, &env.base_url, "ClG").await;
    let extra_cho = bancho_login(&client, &env.base_url, "ClE").await;
    let res_cho = bancho_login(&client, &env.base_url, "ClRes").await;
    for t in [&owner_cho, &host_cho, &guest_cho, &extra_cho, &res_cho] {
        send_pkt(&client, &env.base_url, t, Vec::new()).await;
    }

    let ch = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        pm_msg("BanchoBot", "!clan h"),
    )
    .await);
    assert!(
        ch.contains("!clan create") && ch.contains("!clan transfer"),
        "{ch}"
    );
    let cc = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        pm_msg("BanchoBot", "!clan c MBO Mambo Squad"),
    )
    .await);
    assert!(cc.contains("[MBO] Mambo Squad founded."), "{cc}");
    let cj = txt(&send_pkt(
        &client,
        &env.base_url,
        &guest_cho,
        pm_msg("BanchoBot", "!clan join MBO"),
    )
    .await);
    assert!(cj.contains("Joined [MBO] Mambo Squad."), "{cj}");
    let _ = txt(&send_pkt(
        &client,
        &env.base_url,
        &res_cho,
        pm_msg("BanchoBot", "!clan join MBO"),
    )
    .await);
    env.db.set_user_restricted(res_id, true).await.unwrap();

    // Restricted member hidden from normal player's !clan info, visible to staff
    let ci_pub = txt(&send_pkt(
        &client,
        &env.base_url,
        &extra_cho,
        pm_msg("BanchoBot", "!clan i mbo"),
    )
    .await);
    assert!(
        ci_pub.contains("ClH") && ci_pub.contains("ClG") && !ci_pub.contains("ClRes"),
        "{ci_pub}"
    );
    let ci_staff = txt(&send_pkt(
        &client,
        &env.base_url,
        &owner_cho,
        pm_msg("BanchoBot", "!clan i mbo"),
    )
    .await);
    assert!(ci_staff.contains("ClRes"), "{ci_staff}");
    let cl = txt(&send_pkt(
        &client,
        &env.base_url,
        &extra_cho,
        pm_msg("BanchoBot", "!clan l 1"),
    )
    .await);
    assert!(cl.contains("[MBO] Mambo Squad"), "{cl}");
    let ct = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        pm_msg("BanchoBot", "!clan t ClG"),
    )
    .await);
    assert!(ct.contains("transferred to ClG"), "{ct}");
    let leave_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        pm_msg("BanchoBot", "!clan leave"),
    )
    .await);
    assert!(leave_out.contains("left [MBO] Mambo Squad"), "{leave_out}");
    let cd_other = txt(&send_pkt(
        &client,
        &env.base_url,
        &owner_cho,
        pm_msg("BanchoBot", "!clan d MBO"),
    )
    .await);
    assert!(
        cd_other.contains("[MBO] Mambo Squad disbanded."),
        "{cd_other}"
    );

    // Restricted staff cannot disband another player's clan
    let _ = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        pm_msg("BanchoBot", "!clan c ZZZ Other Clan"),
    )
    .await);
    env.db.set_user_restricted(owner_id, true).await.unwrap();
    let res_disband = txt(&send_pkt(
        &client,
        &env.base_url,
        &owner_cho,
        pm_msg("BanchoBot", "!clan d ZZZ"),
    )
    .await);
    assert!(res_disband.contains("Restricted"), "{res_disband}");
    assert!(env.db.get_clan_by_tag("ZZZ").await.unwrap().is_some());
}

#[tokio::test]
async fn akatsuki_mp_referee_commands_e2e() {
    let env = spawn_test_server("akatsuki_mp_ref").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 992001, 882001).await;

    let (owner_id, _) = register_user(&client, &env.base_url, "MpROwn").await;
    let (_host_id, _) = register_user(&client, &env.base_url, "MpRH").await;
    let (_guest_id, _) = register_user(&client, &env.base_url, "MpRG").await;
    let (_extra_id, _) = register_user(&client, &env.base_url, "MpRE").await;
    assert_eq!(owner_id, 2);

    let host_cho = bancho_login(&client, &env.base_url, "MpRH").await;
    let guest_cho = bancho_login(&client, &env.base_url, "MpRG").await;
    let extra_cho = bancho_login(&client, &env.base_url, "MpRE").await;
    for t in [&host_cho, &guest_cho, &extra_cho] {
        send_pkt(&client, &env.base_url, t, Vec::new()).await;
    }

    let create = MatchData {
        name: "Akatsuki Ref Room".to_string(),
        password: "".to_string(),
        beatmap_name: "RustMambo - QA Map [Insane]".to_string(),
        beatmap_id: 992001,
        beatmap_md5: md5,
        team_type: 0,
        ..Default::default()
    };
    let created = send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        frame(31, &create.encode_for_member()),
    )
    .await;
    let room = match_packet(&created, 36).expect("MatchJoinSuccess");
    let mut join_payload = (room.match_id as i32).to_le_bytes().to_vec();
    write_osu_string(&mut join_payload, "");
    send_pkt(&client, &env.base_url, &guest_cho, frame(32, &join_payload)).await;

    // Host: randpw, inv, addref, rmref, lock, unlock (6 msgs)
    let rpw = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp randpw"),
    )
    .await);
    assert!(rpw.contains("randomized"), "{rpw}");
    let inv = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp inv MpRE"),
    )
    .await);
    assert!(inv.contains("Invited MpRE"), "{inv}");
    let e_in = txt(&send_pkt(&client, &env.base_url, &extra_cho, Vec::new()).await);
    assert!(e_in.contains("osump://1/"), "{e_in}");
    let addref = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp addref MpRG"),
    )
    .await);
    assert!(addref.contains("MpRG added to match referees."), "{addref}");

    // Added referee (MpRG): listref, mods, fm on/off, teams, cond (6 msgs)
    let listref = txt(&send_pkt(
        &client,
        &env.base_url,
        &guest_cho,
        public_msg("#multiplayer", "!mp listref"),
    )
    .await);
    assert!(
        listref.contains("MpRH") && listref.contains("MpRG"),
        "{listref}"
    );
    let ref_mods = txt(&send_pkt(
        &client,
        &env.base_url,
        &guest_cho,
        public_msg("#multiplayer", "!mp mods HDHR"),
    )
    .await);
    assert!(ref_mods.contains("+HDHR"), "{ref_mods}");
    let fm_on = txt(&send_pkt(
        &client,
        &env.base_url,
        &guest_cho,
        public_msg("#multiplayer", "!mp fm on"),
    )
    .await);
    assert!(fm_on.contains("Freemods on."), "{fm_on}");
    let fm_off = txt(&send_pkt(
        &client,
        &env.base_url,
        &guest_cho,
        public_msg("#multiplayer", "!mp fm off"),
    )
    .await);
    assert!(fm_off.contains("Freemods off."), "{fm_off}");
    let teams_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &guest_cho,
        public_msg("#multiplayer", "!mp teams team-vs"),
    )
    .await);
    assert!(teams_out.contains("team type updated"), "{teams_out}");
    let cond_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &guest_cho,
        public_msg("#multiplayer", "!mp cond acc"),
    )
    .await);
    assert!(cond_out.contains("win condition updated"), "{cond_out}");

    let rmref = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp rmref MpRG"),
    )
    .await);
    assert!(
        rmref.contains("MpRG removed from match referees."),
        "{rmref}"
    );
    let lock_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp lock"),
    )
    .await);
    assert!(lock_out.contains("All unused slots locked."), "{lock_out}");
    let unlock_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp unlock"),
    )
    .await);
    assert!(
        unlock_out.contains("All locked slots unlocked."),
        "{unlock_out}"
    );
}

#[tokio::test]
async fn akatsuki_mp_scrim_and_force_commands_e2e() {
    let env = spawn_test_server("akatsuki_mp_scrim").await;
    let client = reqwest::Client::new();
    let md5 = seed_fixture_beatmap(&env, 992101, 882101).await;

    let (owner_id, _) = register_user(&client, &env.base_url, "MpSOwn").await;
    let (_host_id, _) = register_user(&client, &env.base_url, "MpSH").await;
    let (_guest_id, _) = register_user(&client, &env.base_url, "MpSG").await;
    let (_extra_id, _) = register_user(&client, &env.base_url, "MpSE").await;
    assert_eq!(owner_id, 2);

    let owner_cho = bancho_login(&client, &env.base_url, "MpSOwn").await;
    let host_cho = bancho_login(&client, &env.base_url, "MpSH").await;
    let guest_cho = bancho_login(&client, &env.base_url, "MpSG").await;
    let extra_cho = bancho_login(&client, &env.base_url, "MpSE").await;
    for t in [&owner_cho, &host_cho, &guest_cho, &extra_cho] {
        send_pkt(&client, &env.base_url, t, Vec::new()).await;
    }

    let create = MatchData {
        name: "Akatsuki Scrim Room".to_string(),
        password: "".to_string(),
        beatmap_name: "RustMambo - QA Map [Insane]".to_string(),
        beatmap_id: 992101,
        beatmap_md5: md5.clone(),
        team_type: 2, // TeamVs (defaults to Red = 2)
        ..Default::default()
    };
    let created = send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        frame(31, &create.encode_for_member()),
    )
    .await;
    let room = match_packet(&created, 36).expect("MatchJoinSuccess");
    let mut join_payload = (room.match_id as i32).to_le_bytes().to_vec();
    write_osu_string(&mut join_payload, "");
    send_pkt(&client, &env.base_url, &guest_cho, frame(32, &join_payload)).await;
    // Switch guest to Blue team (frame 77 = MatchChangeTeam) for a real Red vs Blue match
    send_pkt(&client, &env.base_url, &guest_cho, frame(77, &[])).await;

    // Host: st (ready check), st f, a (MatchAbort 106), scrim bo3, st f, rm, end, f denied (8 msgs)
    let st_wait = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp st"),
    )
    .await);
    assert!(st_wait.contains("Not all players are ready"), "{st_wait}");
    let st_force = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp st f"),
    )
    .await);
    assert!(st_force.contains("Good luck!"), "{st_force}");
    let aborted = send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp a"),
    )
    .await;
    assert!(has_packet(&aborted, 106), "expected MatchAbort packet 106");

    let scrim_start = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp scrim bo3"),
    )
    .await);
    assert!(scrim_start.contains("first to 2 points"), "{scrim_start}");
    let _ = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp st f"),
    )
    .await);
    let mut host_frame = vec![0u8; 29];
    host_frame[17..21].copy_from_slice(&50_000_i32.to_le_bytes());
    host_frame[26] = 200; // HP > 0 (passed)
    let mut guest_frame = vec![0u8; 29];
    guest_frame[17..21].copy_from_slice(&10_000_i32.to_le_bytes());
    guest_frame[26] = 200;
    send_pkt(&client, &env.base_url, &host_cho, frame(47, &host_frame)).await;
    send_pkt(&client, &env.base_url, &guest_cho, frame(47, &guest_frame)).await;
    send_pkt(&client, &env.base_url, &host_cho, frame(49, &[])).await;
    send_pkt(&client, &env.base_url, &guest_cho, frame(49, &[])).await;
    let host_after_round = txt(&send_pkt(&client, &env.base_url, &host_cho, Vec::new()).await);
    assert!(
        host_after_round.contains("wins the round!") && host_after_round.contains("Red 1 - 0 Blue"),
        "{host_after_round}"
    );
    let rm_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp rm"),
    )
    .await);
    assert!(rm_out.contains("deducted from Red Team"), "{rm_out}");
    let end_out = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp end"),
    )
    .await);
    assert!(end_out.contains("Scrimmage ended."), "{end_out}");
    let host_deny = txt(&send_pkt(
        &client,
        &env.base_url,
        &host_cho,
        public_msg("#multiplayer", "!mp f MpSE"),
    )
    .await);
    assert!(host_deny.contains("Permission denied"), "{host_deny}");

    // Admin/Owner !mp f forces MpSE into a passworded room
    let own_create = MatchData {
        name: "Admin Locked Room".to_string(),
        password: "secretpw".to_string(),
        beatmap_name: "RustMambo - QA Map [Insane]".to_string(),
        beatmap_id: 992101,
        beatmap_md5: md5,
        ..Default::default()
    };
    let own_created = send_pkt(
        &client,
        &env.base_url,
        &owner_cho,
        frame(31, &own_create.encode_for_member()),
    )
    .await;
    assert!(match_packet(&own_created, 36).is_some());
    let forced = txt(&send_pkt(
        &client,
        &env.base_url,
        &owner_cho,
        public_msg("#multiplayer", "!mp f MpSE"),
    )
    .await);
    assert!(forced.contains("Welcome."), "{forced}");
    let e_forced = send_pkt(&client, &env.base_url, &extra_cho, Vec::new()).await;
    assert!(
        match_packet(&e_forced, 36).is_some(),
        "MpSE should be forced into locked room"
    );
}
