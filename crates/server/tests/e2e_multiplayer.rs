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
async fn multiplayer_lobby_lifecycle() {
    use bancho_protocol::{MatchData, PacketReader};

    let env = spawn_test_server("multiplayer").await;
    let client = reqwest::Client::new();
    let base = format!("{}/api", env.base_url);
    let beatmap_md5 = seed_fixture_beatmap(&env, 990004, 880004).await;

    let register = |name: &'static str| {
        let client = client.clone();
        let base = base.clone();
        async move {
            let auth: Value = client
                .post(format!("{base}/auth/register"))
                .json(&serde_json::json!({
                    "username": name, "password": "password123",
                    "email": format!("{name}@example.org"), "country": "TH"
                }))
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            auth["user"]["id"].as_i64().unwrap()
        }
    };
    let host_id = register("MpHostQA").await;
    let guest_id = register("MpGuestQA").await;
    let lobby_id = register("MpLobbyQA").await;
    let other_id = register("MpOtherQA").await;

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
    let pass_md5 = md5_hex(b"password123");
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
    let host_cho = bancho_login("MpHostQA").await;
    let guest_cho = bancho_login("MpGuestQA").await;
    let lobby_cho = bancho_login("MpLobbyQA").await;
    let other_cho = bancho_login("MpOtherQA").await;
    for token in [&host_cho, &guest_cho, &lobby_cho, &other_cho] {
        send(token.clone(), Vec::new()).await;
    }

    // ChannelJoin regression: #lobby always joinable, room-scoped channels are
    // ignored (no kick) outside a room, unknown channels are kicked.
    let channel_join = |name: &str| {
        let mut payload = Vec::new();
        write_osu_string(&mut payload, name);
        frame(63, &payload)
    };
    let lobby_chat = send(lobby_cho.clone(), channel_join("#lobby")).await;
    assert!(has_packet(&lobby_chat, 64), "#lobby must be joinable");
    assert!(!has_packet(&lobby_chat, 66), "#lobby must not be kicked");
    for scoped in ["#multiplayer", "#spectator"] {
        let res = send(other_cho.clone(), channel_join(scoped)).await;
        assert!(
            !has_packet(&res, 64),
            "{scoped} must not join outside a room"
        );
        assert!(
            !has_packet(&res, 66),
            "{scoped} must not kick outside a room"
        );
    }
    let osu = send(other_cho.clone(), channel_join("#osu")).await;
    assert!(has_packet(&osu, 64));
    let unknown = send(other_cho.clone(), channel_join("#nope-qa")).await;
    assert!(has_packet(&unknown, 66), "unknown channel must be kicked");

    // Lobby observer joins first (no rooms yet).
    let lobby_join = send(lobby_cho.clone(), frame(30, &[])).await;
    assert!(!has_packet(&lobby_join, 27));

    // Host creates a password room.
    let mut create = MatchData {
        name: "QA Room".to_string(),
        password: "secretpw".to_string(),
        beatmap_name: "RustMambo - QA Map 990004 [Insane]".to_string(),
        beatmap_id: 990004,
        beatmap_md5: beatmap_md5.clone(),
        team_type: 2,
        ..Default::default()
    };
    let created = send(host_cho.clone(), frame(31, &create.encode_for_member())).await;
    let room = match_packet(&created, 36).expect("MatchJoinSuccess");
    assert_eq!(room.match_id, 1);
    assert_eq!(room.host_id, host_id as i32);
    assert_eq!(room.slots_user_id[0], host_id as i32);
    assert!(String::from_utf8_lossy(&created).contains("#multiplayer"));

    // Lobby list is masked: no real password anywhere.
    let lobby_inbox = send(lobby_cho.clone(), Vec::new()).await;
    assert!(!String::from_utf8_lossy(&lobby_inbox).contains("secretpw"));
    let listed = match_packet(&lobby_inbox, 27).expect("MatchNew in lobby");
    assert_eq!(listed.password, " ");
    assert_eq!(listed.name, "QA Room");

    // Wrong password fails, correct password joins.
    let join_packet = |match_id: i32, password: &str| {
        let mut payload = match_id.to_le_bytes().to_vec();
        write_osu_string(&mut payload, password);
        frame(32, &payload)
    };
    let wrong = send(guest_cho.clone(), join_packet(1, "wrongpw")).await;
    assert!(has_packet(&wrong, 37), "MatchJoinFail expected");
    let joined = send(guest_cho.clone(), join_packet(1, "secretpw")).await;
    let room = match_packet(&joined, 36).expect("guest MatchJoinSuccess");
    let guest_slot = room
        .slots_user_id
        .iter()
        .position(|&id| id == guest_id as i32)
        .unwrap();
    assert_eq!(guest_slot, 1);
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_packet(&host_inbox, 26));
    let lobby_inbox = send(lobby_cho.clone(), Vec::new()).await;
    assert!(!String::from_utf8_lossy(&lobby_inbox).contains("secretpw"));

    // Slot move + lock (locked slot rejects moves; locking occupied kicks).
    send(guest_cho.clone(), frame(38, &5_i32.to_le_bytes())).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    let room = match_packet(&host_inbox, 26).unwrap();
    assert_eq!(room.slots_user_id[5], guest_id as i32);
    let locked = send(host_cho.clone(), frame(40, &1_i32.to_le_bytes())).await; // lock slot 1
    send(guest_cho.clone(), frame(38, &1_i32.to_le_bytes())).await; // rejected, no update
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(
        !has_packet(&host_inbox, 26),
        "rejected move must not broadcast"
    );
    let room = match_packet(&locked, 26).unwrap();
    assert_eq!(room.slots_user_id[5], guest_id as i32);
    assert_eq!(room.slots_status[1], 2);
    send(host_cho.clone(), frame(40, &1_i32.to_le_bytes())).await; // unlock slot 1
    send(host_cho.clone(), frame(40, &5_i32.to_le_bytes())).await; // kick guest + lock 5
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    assert!(String::from_utf8_lossy(&guest_inbox).contains("#multiplayer"));
    assert!(has_packet(&guest_inbox, 66), "guest kicked from channel");
    send(host_cho.clone(), frame(40, &5_i32.to_le_bytes())).await; // unlock 5
    let rejoined = send(guest_cho.clone(), join_packet(1, "secretpw")).await;
    let room = match_packet(&rejoined, 36).unwrap();
    assert_eq!(room.slots_user_id[1], guest_id as i32);
    send(host_cho.clone(), Vec::new()).await;
    send(lobby_cho.clone(), Vec::new()).await;

    // Ready / not-ready / team change.
    send(guest_cho.clone(), frame(39, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    let room = match_packet(&host_inbox, 26).unwrap();
    assert_eq!(room.slots_status[1], 8);
    let team_before = room.slots_team[1];
    send(guest_cho.clone(), frame(55, &[])).await;
    send(guest_cho.clone(), frame(77, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    let room = match_packet(&host_inbox, 26).unwrap();
    assert_eq!(room.slots_status[1], 4);
    assert_ne!(room.slots_team[1], team_before);
    send(guest_cho.clone(), frame(39, &[])).await;
    send(host_cho.clone(), Vec::new()).await;

    // Host settings: freemods on + rename; guest Ready resets.
    create.name = "QA Room Renamed".to_string();
    create.freemods = true;
    create.win_condition = 3;
    send(host_cho.clone(), frame(41, &create.encode_for_member())).await;
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    let room = match_packet(&guest_inbox, 26).unwrap();
    assert_eq!(room.name, "QA Room Renamed");
    assert!(room.freemods);
    assert_eq!(room.slots_status[1], 4, "ready reset on settings change");

    // Freemods: guest picks HD, host picks DT (speed stays on match).
    send(guest_cho.clone(), frame(51, &8_u32.to_le_bytes())).await;
    send(host_cho.clone(), frame(51, &64_u32.to_le_bytes())).await;
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    let room = match_packet(&guest_inbox, 26).unwrap();
    assert_eq!(room.slot_mods[1], 8);
    assert_eq!(room.mods & 64, 64);
    send(host_cho.clone(), Vec::new()).await;
    send(lobby_cho.clone(), Vec::new()).await;

    // Invite the lobby observer (PM contains osump link with password).
    send(
        host_cho.clone(),
        frame(87, &(lobby_id as i32).to_le_bytes()),
    )
    .await;
    let lobby_inbox = send(lobby_cho.clone(), Vec::new()).await;
    let invite_text = String::from_utf8_lossy(&lobby_inbox).to_string();
    assert!(invite_text.contains("osump://1/secretpw"), "{invite_text}");

    // Start -> load -> all loaded -> skip -> score -> failed -> complete.
    send(guest_cho.clone(), frame(39, &[])).await;
    send(host_cho.clone(), Vec::new()).await;
    let started = send(host_cho.clone(), frame(44, &[])).await;
    let room = match_packet(&started, 46).expect("MatchStart");
    assert!(room.in_progress);
    assert_eq!(room.slots_status[0], 32);
    assert_eq!(room.slots_status[1], 32);
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    assert!(has_packet(&guest_inbox, 46));
    let lobby_inbox = send(lobby_cho.clone(), Vec::new()).await;
    assert!(!String::from_utf8_lossy(&lobby_inbox).contains("secretpw"));

    send(host_cho.clone(), frame(52, &[])).await;
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    assert!(!has_packet(&guest_inbox, 53), "not all loaded yet");
    send(guest_cho.clone(), frame(52, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_packet(&host_inbox, 53), "MatchAllPlayersLoaded");
    send(guest_cho.clone(), Vec::new()).await;

    send(host_cho.clone(), frame(60, &[])).await;
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    assert!(has_packet(&guest_inbox, 81), "MatchPlayerSkipped");
    assert!(!has_packet(&guest_inbox, 61));
    send(guest_cho.clone(), frame(60, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_packet(&host_inbox, 81) && has_packet(&host_inbox, 61));

    // Score frame slot byte is overwritten with the sender's real slot.
    let mut score_frame = vec![0_u8; 29];
    score_frame[4] = 99;
    send(guest_cho.clone(), frame(47, &score_frame)).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    let forwarded = packets(&host_inbox)
        .into_iter()
        .find(|(id, _)| *id == 48)
        .expect("MatchScoreUpdate forwarded");
    assert_eq!(forwarded.1[4], 1, "slot byte overwritten");
    // Garbage short frames are dropped.
    send(guest_cho.clone(), frame(47, &[1, 2, 3])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(!has_packet(&host_inbox, 48));

    send(guest_cho.clone(), frame(56, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_packet(&host_inbox, 57), "MatchPlayerFailed");

    send(host_cho.clone(), frame(49, &[])).await;
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    assert!(!has_packet(&guest_inbox, 58), "guest still playing");
    send(guest_cho.clone(), frame(49, &[])).await;
    let host_inbox = send(host_cho.clone(), Vec::new()).await;
    assert!(has_packet(&host_inbox, 58), "MatchComplete");
    let room = match_packet(&host_inbox, 26).unwrap();
    assert!(!room.in_progress);
    assert_eq!(room.slots_status[0], 4);
    assert_eq!(room.slots_status[1], 4);
    send(guest_cho.clone(), Vec::new()).await;
    send(lobby_cho.clone(), Vec::new()).await;

    // Second room for chat isolation; lobby observer joins it.
    let create2 = MatchData {
        name: "Second Room".to_string(),
        ..Default::default()
    };
    let created2 = send(other_cho.clone(), frame(31, &create2.encode_for_member())).await;
    let room2 = match_packet(&created2, 36).unwrap();
    assert_eq!(room2.match_id, 2);
    send(lobby_cho.clone(), join_packet(2, "")).await;
    send(other_cho.clone(), Vec::new()).await;

    let public = |sender: &str, content: &str| {
        let mut payload = Vec::new();
        write_osu_string(&mut payload, sender);
        write_osu_string(&mut payload, content);
        write_osu_string(&mut payload, "#multiplayer");
        payload.extend_from_slice(&0_i32.to_le_bytes());
        frame(1, &payload)
    };
    send(host_cho.clone(), public("MpHostQA", "hello-room1")).await;
    let guest_text =
        String::from_utf8_lossy(&send(guest_cho.clone(), Vec::new()).await).to_string();
    let lobby_text =
        String::from_utf8_lossy(&send(lobby_cho.clone(), Vec::new()).await).to_string();
    let other_text =
        String::from_utf8_lossy(&send(other_cho.clone(), Vec::new()).await).to_string();
    assert!(guest_text.contains("hello-room1"), "{guest_text}");
    assert!(!lobby_text.contains("hello-room1"), "{lobby_text}");
    assert!(!other_text.contains("hello-room1"), "{other_text}");

    send(other_cho.clone(), public("MpOtherQA", "hello-room2")).await;
    let lobby_text =
        String::from_utf8_lossy(&send(lobby_cho.clone(), Vec::new()).await).to_string();
    let host_text = String::from_utf8_lossy(&send(host_cho.clone(), Vec::new()).await).to_string();
    assert!(lobby_text.contains("hello-room2"), "{lobby_text}");
    assert!(!host_text.contains("hello-room2"), "{host_text}");

    // !mp settings replies inside the room only.
    let settings_reply = send(host_cho.clone(), public("MpHostQA", "!mp settings")).await;
    let host_text = String::from_utf8_lossy(&settings_reply).to_string();
    assert!(host_text.contains("Room #1"), "{host_text}");
    send(guest_cho.clone(), Vec::new()).await;

    // Web API lists both rooms without password/email.
    let rooms: Value = client
        .get(format!("{base}/multiplayer"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let rows = rooms.as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["name"], "QA Room Renamed");
    assert_eq!(rows[0]["has_password"], true);
    assert_eq!(rows[0]["player_count"], 2);
    assert_eq!(rows[0]["host_username"], "MpHostQA");
    assert_eq!(rows[1]["has_password"], false);
    let rooms_text = rooms.to_string();
    assert!(!rooms_text.contains("secretpw"), "{rooms_text}");
    assert!(!rooms_text.contains("\"password\""), "{rooms_text}");
    assert!(!rooms_text.contains("example.org"), "{rooms_text}");
    let _ = other_id;

    // Host leaves -> guest becomes host; last player leaves -> disband.
    // Re-join lobby to observe disband (lobby user left lobby list? still in
    // lobby_users from earlier LobbyJoin, so disband reaches them too).
    let host_left = send(host_cho.clone(), frame(33, &[])).await;
    assert!(has_packet(&host_left, 66));
    let guest_inbox = send(guest_cho.clone(), Vec::new()).await;
    assert!(has_packet(&guest_inbox, 50), "MatchTransferHost to guest");
    let room = match_packet(&guest_inbox, 26).unwrap();
    assert_eq!(room.host_id, guest_id as i32);

    send(guest_cho.clone(), frame(33, &[])).await;
    let lobby_inbox = send(lobby_cho.clone(), Vec::new()).await;
    let disband = packets(&lobby_inbox)
        .into_iter()
        .find(|(id, _)| *id == 28)
        .expect("MatchDisband for room 1");
    assert_eq!(disband.1, 1_i32.to_le_bytes());

    // Clean up room 2: everyone leaves, room disappears from the API.
    send(other_cho.clone(), frame(33, &[])).await;
    send(lobby_cho.clone(), frame(33, &[])).await;
    let rooms: Value = client
        .get(format!("{base}/multiplayer"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(rooms.as_array().unwrap().len(), 0);
}
