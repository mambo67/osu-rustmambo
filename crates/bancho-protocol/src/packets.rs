use bytes::BytesMut;

use crate::{PacketReader, PacketWriter, ProtocolError};

/// Packet IDs sent from the osu!stable client to Bancho.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum ClientPacketId {
    ChangeAction = 0,
    SendPublicMessage = 1,
    Logout = 2,
    RequestStatusUpdate = 3,
    Pong = 4,
    StartSpectating = 16,
    StopSpectating = 17,
    SpectateFrames = 18,
    CantSpectate = 21,
    SendPrivateMessage = 25,
    ChannelJoin = 63,
    ChannelPart = 78,
    FriendAdd = 73,
    FriendRemove = 74,
    ReceiveUpdates = 79,
    UserPresenceRequest = 97,
    UserPresenceRequestAll = 98,
    UserStatsRequest = 85,
}

impl ClientPacketId {
    fn from_u16(value: u16) -> Option<Self> {
        match value {
            0 => Some(Self::ChangeAction),
            1 => Some(Self::SendPublicMessage),
            2 => Some(Self::Logout),
            3 => Some(Self::RequestStatusUpdate),
            4 => Some(Self::Pong),
            16 => Some(Self::StartSpectating),
            17 => Some(Self::StopSpectating),
            18 => Some(Self::SpectateFrames),
            21 => Some(Self::CantSpectate),
            25 => Some(Self::SendPrivateMessage),
            63 => Some(Self::ChannelJoin),
            73 => Some(Self::FriendAdd),
            74 => Some(Self::FriendRemove),
            78 => Some(Self::ChannelPart),
            79 => Some(Self::ReceiveUpdates),
            85 => Some(Self::UserStatsRequest),
            97 => Some(Self::UserPresenceRequest),
            98 => Some(Self::UserPresenceRequestAll),
            _ => None,
        }
    }
}

/// Packet IDs sent from Bancho to the osu!stable client.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u16)]
pub enum ServerPacketId {
    UserId = 5,
    SendMessage = 7,
    Pong = 8,
    UserStats = 11,
    UserLogout = 12,
    SpectatorJoined = 13,
    SpectatorLeft = 14,
    SpectateFrames = 15,
    SpectatorCantSpectate = 22,
    FellowSpectatorJoined = 42,
    FellowSpectatorLeft = 43,
    Notification = 24,
    ChannelJoinSuccess = 64,
    ChannelInfo = 65,
    ChannelKick = 66,
    LoginPermissions = 71,
    FriendsList = 72,
    ProtocolVersion = 75,
    UserPresence = 83,
    Restart = 86,
    ChannelInfoEnd = 89,
    SilenceEnd = 92,
}

/// Decoded Bancho client login body (`POST /` without `osu-token`).
#[derive(Debug, Clone)]
pub struct LoginPayload {
    pub username: String,
    pub password_md5: String,
    pub osu_version: String,
    pub utc_offset: i8,
    pub display_city: bool,
    pub pm_private: bool,
}

impl LoginPayload {
    /// Parses the 3-line plaintext login body sent by osu!stable.
    pub fn parse(raw: &[u8]) -> Result<Self, ProtocolError> {
        let text = std::str::from_utf8(raw).map_err(|_| ProtocolError::MalformedLoginPayload)?;
        let mut lines = text.lines();
        let username = lines
            .next()
            .ok_or(ProtocolError::MalformedLoginPayload)?
            .trim()
            .to_string();
        let password_md5 = lines
            .next()
            .ok_or(ProtocolError::MalformedLoginPayload)?
            .trim()
            .to_string();
        let client_info = lines.next().ok_or(ProtocolError::MalformedLoginPayload)?;

        let parts: Vec<&str> = client_info.split('|').collect();
        if parts.len() < 5 {
            return Err(ProtocolError::MalformedLoginPayload);
        }

        let osu_version = parts[0].to_string();
        let utc_offset = parts[1].parse::<i8>().unwrap_or(0);
        let display_city = parts[2] == "1";
        let pm_private = parts[4] == "1";

        Ok(Self {
            username,
            password_md5,
            osu_version,
            utc_offset,
            display_city,
            pm_private,
        })
    }
}

/// Player in-game status parsed from `ChangeAction` or sent via `UserStats`.
#[derive(Debug, Clone, Default)]
pub struct UserAction {
    pub action: u8,
    pub info_text: String,
    pub beatmap_md5: String,
    pub mods: u32,
    pub mode: u8,
    pub beatmap_id: i32,
}

/// Presence fields encoded into `ServerPacketId::UserPresence`.
#[derive(Debug, Clone)]
pub struct UserPresenceData {
    pub user_id: i32,
    pub username: String,
    pub utc_offset: i8,
    pub country_code: u8,
    pub bancho_privileges: u8,
    pub mode: u8,
    pub longitude: f32,
    pub latitude: f32,
    pub global_rank: i32,
}

/// Stats fields encoded into `ServerPacketId::UserStats`.
#[derive(Debug, Clone)]
pub struct UserStatsData {
    pub user_id: i32,
    pub action: UserAction,
    pub ranked_score: i64,
    pub accuracy: f32,
    pub playcount: i32,
    pub total_score: i64,
    pub global_rank: i32,
    pub pp: u16,
}

/// Maximum accepted `SpectateFrames` payload size (64 KiB, anti-DoS).
pub const MAX_SPECTATE_FRAMES_BYTES: usize = 64 * 1024;

/// Decoded client packet sent during Bancho polling.
#[derive(Debug, Clone)]
pub enum ClientPacket {
    ChangeAction(UserAction),
    SendPublicMessage { channel: String, content: String },
    SendPrivateMessage { target: String, content: String },
    Logout,
    RequestStatusUpdate,
    Pong,
    ChannelJoin(String),
    StartSpectating(i32),
    StopSpectating,
    SpectateFrames(Vec<u8>),
    CantSpectate,
    FriendAdd(i32),
    FriendRemove(i32),
    ChannelPart(String),
    UserStatsRequest(Vec<i32>),
    UserPresenceRequest(Vec<i32>),
    UserPresenceRequestAll,
    Unknown { id: u16, len: usize },
}

/// Decodes all framed packets contained in a client Bancho HTTP request body.
pub fn decode_client_packets(raw: &[u8]) -> Result<Vec<ClientPacket>, ProtocolError> {
    let mut outer = PacketReader::new(raw);
    let mut packets = Vec::new();

    while outer.remaining() >= 7 {
        let id = outer.read_u16()?;
        let compression = outer.read_u8()?;
        if compression != 0 {
            return Err(ProtocolError::CompressedPacketUnsupported);
        }
        let len = outer.read_u32()? as usize;
        let payload = outer.read_bytes(len)?;
        let packet = decode_single_packet(id, &payload)?;
        packets.push(packet);
    }

    Ok(packets)
}

fn decode_single_packet(id: u16, payload: &[u8]) -> Result<ClientPacket, ProtocolError> {
    let mut r = PacketReader::new(payload);
    match ClientPacketId::from_u16(id) {
        Some(ClientPacketId::ChangeAction) => {
            let action = r.read_u8()?;
            let info_text = r.read_string()?;
            let beatmap_md5 = r.read_string()?;
            let mods = r.read_u32()?;
            let mode = r.read_u8()?;
            let beatmap_id = r.read_i32()?;
            Ok(ClientPacket::ChangeAction(UserAction {
                action,
                info_text,
                beatmap_md5,
                mods,
                mode,
                beatmap_id,
            }))
        }
        Some(ClientPacketId::SendPublicMessage) => {
            let _sender = r.read_string()?;
            let content = r.read_string()?;
            let channel = r.read_string()?;
            let _sender_id = r.read_i32()?;
            Ok(ClientPacket::SendPublicMessage { channel, content })
        }
        Some(ClientPacketId::SendPrivateMessage) => {
            let _sender = r.read_string()?;
            let content = r.read_string()?;
            let target = r.read_string()?;
            let _sender_id = r.read_i32()?;
            Ok(ClientPacket::SendPrivateMessage { target, content })
        }
        Some(ClientPacketId::Logout) => Ok(ClientPacket::Logout),
        Some(ClientPacketId::RequestStatusUpdate) => Ok(ClientPacket::RequestStatusUpdate),
        Some(ClientPacketId::Pong) => Ok(ClientPacket::Pong),
        Some(ClientPacketId::ChannelJoin) => Ok(ClientPacket::ChannelJoin(r.read_string()?)),
        Some(ClientPacketId::StartSpectating) => Ok(ClientPacket::StartSpectating(r.read_i32()?)),
        Some(ClientPacketId::StopSpectating) => Ok(ClientPacket::StopSpectating),
        Some(ClientPacketId::SpectateFrames) => {
            // Cap spectator frames at 64 KiB; oversized payloads are ignored
            // (decoded as Unknown) instead of being forwarded.
            if payload.len() > MAX_SPECTATE_FRAMES_BYTES {
                Ok(ClientPacket::Unknown {
                    id,
                    len: payload.len(),
                })
            } else {
                Ok(ClientPacket::SpectateFrames(payload.to_vec()))
            }
        }
        Some(ClientPacketId::CantSpectate) => Ok(ClientPacket::CantSpectate),
        Some(ClientPacketId::FriendAdd) => Ok(ClientPacket::FriendAdd(r.read_i32()?)),
        Some(ClientPacketId::FriendRemove) => Ok(ClientPacket::FriendRemove(r.read_i32()?)),
        Some(ClientPacketId::ChannelPart) => Ok(ClientPacket::ChannelPart(r.read_string()?)),
        Some(ClientPacketId::UserStatsRequest) => {
            Ok(ClientPacket::UserStatsRequest(r.read_i32_list()?))
        }
        Some(ClientPacketId::UserPresenceRequest) => {
            Ok(ClientPacket::UserPresenceRequest(r.read_i32_list()?))
        }
        Some(ClientPacketId::UserPresenceRequestAll) => Ok(ClientPacket::UserPresenceRequestAll),
        _ => Ok(ClientPacket::Unknown {
            id,
            len: payload.len(),
        }),
    }
}

/// Extension helpers on `PacketWriter` for standard Bancho server packets.
impl PacketWriter {
    pub fn write_user_id(&mut self, user_id: i32) {
        let mut p = BytesMut::with_capacity(4);
        Self::put_i32(&mut p, user_id);
        self.write_packet(ServerPacketId::UserId, &p);
    }

    pub fn write_protocol_version(&mut self, version: i32) {
        let mut p = BytesMut::with_capacity(4);
        Self::put_i32(&mut p, version);
        self.write_packet(ServerPacketId::ProtocolVersion, &p);
    }

    pub fn write_login_permissions(&mut self, privileges: i32) {
        let mut p = BytesMut::with_capacity(4);
        Self::put_i32(&mut p, privileges);
        self.write_packet(ServerPacketId::LoginPermissions, &p);
    }

    pub fn write_notification(&mut self, message: &str) {
        let mut p = BytesMut::with_capacity(message.len() + 4);
        Self::put_string(&mut p, message);
        self.write_packet(ServerPacketId::Notification, &p);
    }

    pub fn write_friends_list(&mut self, friend_ids: &[i32]) {
        let mut p = BytesMut::with_capacity(2 + friend_ids.len() * 4);
        Self::put_i32_list(&mut p, friend_ids);
        self.write_packet(ServerPacketId::FriendsList, &p);
    }

    pub fn write_channel_info(&mut self, name: &str, topic: &str, user_count: u16) {
        let mut p = BytesMut::with_capacity(name.len() + topic.len() + 8);
        Self::put_string(&mut p, name);
        Self::put_string(&mut p, topic);
        Self::put_u16(&mut p, user_count);
        self.write_packet(ServerPacketId::ChannelInfo, &p);
    }

    pub fn write_channel_info_end(&mut self) {
        self.write_packet(ServerPacketId::ChannelInfoEnd, &[]);
    }

    pub fn write_channel_join_success(&mut self, name: &str) {
        let mut p = BytesMut::with_capacity(name.len() + 4);
        Self::put_string(&mut p, name);
        self.write_packet(ServerPacketId::ChannelJoinSuccess, &p);
    }

    pub fn write_send_message(
        &mut self,
        sender: &str,
        content: &str,
        target: &str,
        sender_id: i32,
    ) {
        let mut p = BytesMut::with_capacity(sender.len() + content.len() + target.len() + 16);
        Self::put_string(&mut p, sender);
        Self::put_string(&mut p, content);
        Self::put_string(&mut p, target);
        Self::put_i32(&mut p, sender_id);
        self.write_packet(ServerPacketId::SendMessage, &p);
    }

    pub fn write_user_presence(&mut self, data: &UserPresenceData) {
        let mut p = BytesMut::with_capacity(32 + data.username.len());
        Self::put_i32(&mut p, data.user_id);
        Self::put_string(&mut p, &data.username);
        Self::put_u8(&mut p, (data.utc_offset as i16 + 24) as u8);
        Self::put_u8(&mut p, data.country_code);
        let packed_privs = (data.bancho_privileges & 0x1f) | ((data.mode & 0x07) << 5);
        Self::put_u8(&mut p, packed_privs);
        Self::put_f32(&mut p, data.longitude);
        Self::put_f32(&mut p, data.latitude);
        Self::put_i32(&mut p, data.global_rank);
        self.write_packet(ServerPacketId::UserPresence, &p);
    }

    pub fn write_user_stats(&mut self, data: &UserStatsData) {
        let mut p = BytesMut::with_capacity(64 + data.action.info_text.len());
        Self::put_i32(&mut p, data.user_id);
        Self::put_u8(&mut p, data.action.action);
        Self::put_string(&mut p, &data.action.info_text);
        Self::put_string(&mut p, &data.action.beatmap_md5);
        Self::put_u32(&mut p, data.action.mods);
        Self::put_u8(&mut p, data.action.mode);
        Self::put_i32(&mut p, data.action.beatmap_id);
        Self::put_i64(&mut p, data.ranked_score);
        Self::put_f32(&mut p, data.accuracy / 100.0);
        Self::put_i32(&mut p, data.playcount);
        Self::put_i64(&mut p, data.total_score);
        Self::put_i32(&mut p, data.global_rank);
        Self::put_u16(&mut p, data.pp);
        self.write_packet(ServerPacketId::UserStats, &p);
    }

    pub fn write_user_logout(&mut self, user_id: i32) {
        let mut p = BytesMut::with_capacity(5);
        Self::put_i32(&mut p, user_id);
        Self::put_u8(&mut p, 0);
        self.write_packet(ServerPacketId::UserLogout, &p);
    }

    pub fn write_pong(&mut self) {
        self.write_packet(ServerPacketId::Pong, &[]);
    }

    fn write_i32_packet(&mut self, id: ServerPacketId, value: i32) {
        let mut p = BytesMut::with_capacity(4);
        Self::put_i32(&mut p, value);
        self.write_packet(id, &p);
    }

    pub fn write_spectator_joined(&mut self, user_id: i32) {
        self.write_i32_packet(ServerPacketId::SpectatorJoined, user_id);
    }

    pub fn write_spectator_left(&mut self, user_id: i32) {
        self.write_i32_packet(ServerPacketId::SpectatorLeft, user_id);
    }

    pub fn write_spectate_frames(&mut self, raw: &[u8]) {
        self.write_packet(ServerPacketId::SpectateFrames, raw);
    }

    pub fn write_spectator_cant_spectate(&mut self, user_id: i32) {
        self.write_i32_packet(ServerPacketId::SpectatorCantSpectate, user_id);
    }

    pub fn write_fellow_spectator_joined(&mut self, user_id: i32) {
        self.write_i32_packet(ServerPacketId::FellowSpectatorJoined, user_id);
    }

    pub fn write_fellow_spectator_left(&mut self, user_id: i32) {
        self.write_i32_packet(ServerPacketId::FellowSpectatorLeft, user_id);
    }

    pub fn write_channel_kick(&mut self, name: &str) {
        let mut p = BytesMut::with_capacity(name.len() + 4);
        Self::put_string(&mut p, name);
        self.write_packet(ServerPacketId::ChannelKick, &p);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_send_message() {
        let mut writer = PacketWriter::new();
        writer.write_send_message("BanchoBot", "Welcome!", "#osu", 1);
        let bytes = writer.finish();

        let mut reader = PacketReader::new(&bytes);
        assert_eq!(
            reader.read_u16().unwrap(),
            ServerPacketId::SendMessage as u16
        );
        assert_eq!(reader.read_u8().unwrap(), 0);
        let len = reader.read_u32().unwrap() as usize;
        let payload = reader.read_bytes(len).unwrap();

        let mut pr = PacketReader::new(&payload);
        assert_eq!(pr.read_string().unwrap(), "BanchoBot");
        assert_eq!(pr.read_string().unwrap(), "Welcome!");
        assert_eq!(pr.read_string().unwrap(), "#osu");
        assert_eq!(pr.read_i32().unwrap(), 1);
    }

    #[test]
    fn decode_friend_add_remove_packets() {
        fn framed(id: u16, target: i32) -> Vec<u8> {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&id.to_le_bytes());
            bytes.push(0);
            bytes.extend_from_slice(&4_u32.to_le_bytes());
            bytes.extend_from_slice(&target.to_le_bytes());
            bytes
        }
        let mut raw = framed(ClientPacketId::FriendAdd as u16, 42);
        raw.extend_from_slice(&framed(ClientPacketId::FriendRemove as u16, 7));
        let packets = decode_client_packets(&raw).unwrap();
        assert!(matches!(packets[0], ClientPacket::FriendAdd(42)));
        assert!(matches!(packets[1], ClientPacket::FriendRemove(7)));
    }

    #[test]
    fn spectator_packets_encode_decode() {
        fn framed(id: u16, payload: &[u8]) -> Vec<u8> {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&id.to_le_bytes());
            bytes.push(0);
            bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            bytes.extend_from_slice(payload);
            bytes
        }
        let mut raw = framed(
            ClientPacketId::StartSpectating as u16,
            &42_i32.to_le_bytes(),
        );
        raw.extend_from_slice(&framed(ClientPacketId::StopSpectating as u16, &[]));
        raw.extend_from_slice(&framed(ClientPacketId::SpectateFrames as u16, &[1, 2, 3]));
        raw.extend_from_slice(&framed(ClientPacketId::CantSpectate as u16, &[]));
        let big = vec![0_u8; MAX_SPECTATE_FRAMES_BYTES + 1];
        raw.extend_from_slice(&framed(ClientPacketId::SpectateFrames as u16, &big));
        let packets = decode_client_packets(&raw).unwrap();
        assert!(matches!(packets[0], ClientPacket::StartSpectating(42)));
        assert!(matches!(packets[1], ClientPacket::StopSpectating));
        assert!(matches!(&packets[2], ClientPacket::SpectateFrames(f) if f == &[1, 2, 3]));
        assert!(matches!(packets[3], ClientPacket::CantSpectate));
        assert!(matches!(packets[4], ClientPacket::Unknown { id: 18, .. }));

        let mut w = PacketWriter::new();
        w.write_spectator_joined(7);
        w.write_spectator_left(7);
        w.write_spectate_frames(&[9, 8]);
        w.write_spectator_cant_spectate(7);
        w.write_fellow_spectator_joined(8);
        w.write_fellow_spectator_left(8);
        w.write_channel_kick("#spectator");
        let bytes = w.finish();
        let mut reader = PacketReader::new(&bytes);
        let mut seen = Vec::new();
        while reader.remaining() >= 7 {
            let id = reader.read_u16().unwrap();
            assert_eq!(reader.read_u8().unwrap(), 0);
            let len = reader.read_u32().unwrap() as usize;
            let payload = reader.read_bytes(len).unwrap();
            seen.push((id, payload));
        }
        assert_eq!(
            seen.iter().map(|(id, _)| *id).collect::<Vec<_>>(),
            vec![13, 14, 15, 22, 42, 43, 66]
        );
        assert_eq!(seen[0].1, 7_i32.to_le_bytes());
        assert_eq!(seen[2].1, vec![9, 8]);
        assert_eq!(seen[4].1, 8_i32.to_le_bytes());
        let mut pr = PacketReader::new(&seen[6].1);
        assert_eq!(pr.read_string().unwrap(), "#spectator");
    }

    #[test]
    fn parse_login_payload() {
        let raw = b"peppy\n5f4dcc3b5aa765d61d8327deb882cf99\nb20250101.2|7|1|hash1:hash2:|0\n";
        let parsed = LoginPayload::parse(raw).unwrap();
        assert_eq!(parsed.username, "peppy");
        assert_eq!(parsed.utc_offset, 7);
        assert!(parsed.display_city);
        assert!(!parsed.pm_private);
    }
}
