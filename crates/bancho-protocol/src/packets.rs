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
    LobbyPart = 29,
    LobbyJoin = 30,
    MatchCreate = 31,
    MatchJoin = 32,
    MatchPart = 33,
    MatchChangeSlot = 38,
    MatchReady = 39,
    MatchLock = 40,
    MatchChangeSettings = 41,
    MatchStart = 44,
    MatchScoreUpdate = 47,
    MatchComplete = 49,
    MatchChangeMods = 51,
    MatchLoadComplete = 52,
    MatchNoBeatmap = 54,
    MatchNotReady = 55,
    MatchFailed = 56,
    MatchHasBeatmap = 59,
    MatchSkipRequest = 60,
    MatchTransferHost = 70,
    MatchChangeTeam = 77,
    MatchInvite = 87,
    MatchChangePassword = 90,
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
            29 => Some(Self::LobbyPart),
            30 => Some(Self::LobbyJoin),
            31 => Some(Self::MatchCreate),
            32 => Some(Self::MatchJoin),
            33 => Some(Self::MatchPart),
            38 => Some(Self::MatchChangeSlot),
            39 => Some(Self::MatchReady),
            40 => Some(Self::MatchLock),
            41 => Some(Self::MatchChangeSettings),
            44 => Some(Self::MatchStart),
            47 => Some(Self::MatchScoreUpdate),
            49 => Some(Self::MatchComplete),
            51 => Some(Self::MatchChangeMods),
            52 => Some(Self::MatchLoadComplete),
            54 => Some(Self::MatchNoBeatmap),
            55 => Some(Self::MatchNotReady),
            56 => Some(Self::MatchFailed),
            59 => Some(Self::MatchHasBeatmap),
            60 => Some(Self::MatchSkipRequest),
            70 => Some(Self::MatchTransferHost),
            77 => Some(Self::MatchChangeTeam),
            87 => Some(Self::MatchInvite),
            90 => Some(Self::MatchChangePassword),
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
    MatchUpdate = 26,
    MatchNew = 27,
    MatchDisband = 28,
    MatchJoinSuccess = 36,
    MatchJoinFail = 37,
    MatchStart = 46,
    MatchScoreUpdate = 48,
    MatchTransferHost = 50,
    MatchAllPlayersLoaded = 53,
    MatchPlayerFailed = 57,
    MatchComplete = 58,
    MatchSkip = 61,
    MatchPlayerSkipped = 81,
    MatchInvite = 88,
    MatchAbort = 106,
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

/// Multiplayer slot status bits (Bancho v19).
pub const SLOT_OPEN: u8 = 1;
pub const SLOT_LOCKED: u8 = 2;
pub const SLOT_NOT_READY: u8 = 4;
pub const SLOT_READY: u8 = 8;
pub const SLOT_NO_MAP: u8 = 16;
pub const SLOT_PLAYING: u8 = 32;
pub const SLOT_COMPLETE: u8 = 64;
pub const SLOT_QUIT: u8 = 128;
/// Statuses that carry a user id on the wire.
pub const SLOT_HAS_USER_MASK: u8 =
    SLOT_NOT_READY | SLOT_READY | SLOT_NO_MAP | SLOT_PLAYING | SLOT_COMPLETE;

/// `MatchData` wire structure (Bancho v19 multiplayer). Field order is the
/// exact byte order on the wire; do not reorder.
#[derive(Debug, Clone, PartialEq)]
pub struct MatchData {
    pub match_id: i16,
    pub in_progress: bool,
    pub match_type: u8,
    pub mods: u32,
    pub name: String,
    pub password: String,
    pub beatmap_name: String,
    pub beatmap_id: i32,
    pub beatmap_md5: String,
    pub slots_status: [u8; 16],
    pub slots_team: [u8; 16],
    pub slots_user_id: [i32; 16],
    pub host_id: i32,
    pub mode: u8,
    pub win_condition: u8,
    pub team_type: u8,
    pub freemods: bool,
    pub slot_mods: [u32; 16],
    pub seed: i32,
}

impl Default for MatchData {
    fn default() -> Self {
        Self {
            match_id: 0,
            in_progress: false,
            match_type: 0,
            mods: 0,
            name: String::new(),
            password: String::new(),
            beatmap_name: String::new(),
            beatmap_id: 0,
            beatmap_md5: String::new(),
            slots_status: [SLOT_OPEN; 16],
            slots_team: [0; 16],
            slots_user_id: [0; 16],
            host_id: 0,
            mode: 0,
            win_condition: 0,
            team_type: 0,
            freemods: false,
            slot_mods: [0; 16],
            seed: 0,
        }
    }
}

impl MatchData {
    /// Password as shown to players outside the room: `""` when open,
    /// `" "` (one space) when password-protected. The real password must
    /// never be sent to non-members.
    pub fn masked_password(&self) -> &'static str {
        if self.password.is_empty() {
            ""
        } else {
            " "
        }
    }

    /// Encodes with an explicit password field (masked for lobby lists,
    /// real only for room members / join success).
    pub fn encode_with_password(&self, password: &str) -> Vec<u8> {
        let mut p = BytesMut::with_capacity(256);
        PacketWriter::put_i16(&mut p, self.match_id);
        PacketWriter::put_u8(&mut p, u8::from(self.in_progress));
        PacketWriter::put_u8(&mut p, self.match_type);
        PacketWriter::put_u32(&mut p, self.mods);
        PacketWriter::put_string(&mut p, &self.name);
        PacketWriter::put_string(&mut p, password);
        PacketWriter::put_string(&mut p, &self.beatmap_name);
        PacketWriter::put_i32(&mut p, self.beatmap_id);
        PacketWriter::put_string(&mut p, &self.beatmap_md5);
        for status in self.slots_status {
            PacketWriter::put_u8(&mut p, status);
        }
        for team in self.slots_team {
            PacketWriter::put_u8(&mut p, team);
        }
        for slot in 0..16 {
            if self.slots_status[slot] & SLOT_HAS_USER_MASK != 0 && self.slots_user_id[slot] > 0 {
                PacketWriter::put_i32(&mut p, self.slots_user_id[slot]);
            }
        }
        PacketWriter::put_i32(&mut p, self.host_id);
        PacketWriter::put_u8(&mut p, self.mode);
        PacketWriter::put_u8(&mut p, self.win_condition);
        PacketWriter::put_u8(&mut p, self.team_type);
        PacketWriter::put_u8(&mut p, u8::from(self.freemods));
        if self.freemods {
            for mods in self.slot_mods {
                PacketWriter::put_u32(&mut p, mods);
            }
        }
        PacketWriter::put_i32(&mut p, self.seed);
        p.to_vec()
    }

    /// Encodes for lobby listing (password masked).
    pub fn encode_masked(&self) -> Vec<u8> {
        self.encode_with_password(self.masked_password())
    }

    /// Encodes for room members (real password).
    pub fn encode_for_member(&self) -> Vec<u8> {
        self.encode_with_password(&self.password)
    }

    /// Decodes a `MatchData` payload.
    pub fn decode(r: &mut PacketReader<'_>) -> Result<Self, ProtocolError> {
        let match_id = r.read_i16()?;
        let in_progress = r.read_u8()? != 0;
        let match_type = r.read_u8()?;
        let mods = r.read_u32()?;
        let name = r.read_string()?;
        let password = r.read_string()?;
        let beatmap_name = r.read_string()?;
        let beatmap_id = r.read_i32()?;
        let beatmap_md5 = r.read_string()?;
        let mut slots_status = [0_u8; 16];
        for status in &mut slots_status {
            *status = r.read_u8()?;
        }
        let mut slots_team = [0_u8; 16];
        for team in &mut slots_team {
            *team = r.read_u8()?;
        }
        let mut slots_user_id = [0_i32; 16];
        for slot in 0..16 {
            if slots_status[slot] & SLOT_HAS_USER_MASK != 0 {
                slots_user_id[slot] = r.read_i32()?;
            }
        }
        let host_id = r.read_i32()?;
        let mode = r.read_u8()?;
        let win_condition = r.read_u8()?;
        let team_type = r.read_u8()?;
        let freemods = r.read_u8()? != 0;
        let mut slot_mods = [0_u32; 16];
        if freemods {
            for mods in &mut slot_mods {
                *mods = r.read_u32()?;
            }
        }
        let seed = r.read_i32()?;
        Ok(Self {
            match_id,
            in_progress,
            match_type,
            mods,
            name,
            password,
            beatmap_name,
            beatmap_id,
            beatmap_md5,
            slots_status,
            slots_team,
            slots_user_id,
            host_id,
            mode,
            win_condition,
            team_type,
            freemods,
            slot_mods,
            seed,
        })
    }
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
    LobbyPart,
    LobbyJoin,
    MatchCreate(Box<MatchData>),
    MatchJoin { match_id: i32, password: String },
    MatchPart,
    MatchChangeSlot(i32),
    MatchReady,
    MatchLock(i32),
    MatchChangeSettings(Box<MatchData>),
    MatchStart,
    MatchScoreUpdate(Vec<u8>),
    MatchComplete,
    MatchChangeMods(u32),
    MatchLoadComplete,
    MatchNoBeatmap,
    MatchNotReady,
    MatchFailed,
    MatchHasBeatmap,
    MatchSkipRequest,
    MatchTransferHost(i32),
    MatchChangeTeam,
    MatchInvite(i32),
    MatchChangePassword(Box<MatchData>),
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
        if packets.len() >= crate::MAX_CLIENT_PACKETS_PER_BATCH {
            return Err(ProtocolError::TooManyPackets);
        }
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
        Some(ClientPacketId::LobbyPart) => Ok(ClientPacket::LobbyPart),
        Some(ClientPacketId::LobbyJoin) => Ok(ClientPacket::LobbyJoin),
        Some(ClientPacketId::MatchCreate) => Ok(ClientPacket::MatchCreate(Box::new(
            MatchData::decode(&mut r)?,
        ))),
        Some(ClientPacketId::MatchJoin) => Ok(ClientPacket::MatchJoin {
            match_id: r.read_i32()?,
            password: r.read_string()?,
        }),
        Some(ClientPacketId::MatchPart) => Ok(ClientPacket::MatchPart),
        Some(ClientPacketId::MatchChangeSlot) => Ok(ClientPacket::MatchChangeSlot(r.read_i32()?)),
        Some(ClientPacketId::MatchReady) => Ok(ClientPacket::MatchReady),
        Some(ClientPacketId::MatchLock) => Ok(ClientPacket::MatchLock(r.read_i32()?)),
        Some(ClientPacketId::MatchChangeSettings) => Ok(ClientPacket::MatchChangeSettings(
            Box::new(MatchData::decode(&mut r)?),
        )),
        Some(ClientPacketId::MatchStart) => Ok(ClientPacket::MatchStart),
        Some(ClientPacketId::MatchScoreUpdate) => {
            Ok(ClientPacket::MatchScoreUpdate(payload.to_vec()))
        }
        Some(ClientPacketId::MatchComplete) => Ok(ClientPacket::MatchComplete),
        Some(ClientPacketId::MatchChangeMods) => Ok(ClientPacket::MatchChangeMods(r.read_u32()?)),
        Some(ClientPacketId::MatchLoadComplete) => Ok(ClientPacket::MatchLoadComplete),
        Some(ClientPacketId::MatchNoBeatmap) => Ok(ClientPacket::MatchNoBeatmap),
        Some(ClientPacketId::MatchNotReady) => Ok(ClientPacket::MatchNotReady),
        Some(ClientPacketId::MatchFailed) => Ok(ClientPacket::MatchFailed),
        Some(ClientPacketId::MatchHasBeatmap) => Ok(ClientPacket::MatchHasBeatmap),
        Some(ClientPacketId::MatchSkipRequest) => Ok(ClientPacket::MatchSkipRequest),
        Some(ClientPacketId::MatchTransferHost) => {
            Ok(ClientPacket::MatchTransferHost(r.read_i32()?))
        }
        Some(ClientPacketId::MatchChangeTeam) => Ok(ClientPacket::MatchChangeTeam),
        Some(ClientPacketId::MatchInvite) => Ok(ClientPacket::MatchInvite(r.read_i32()?)),
        Some(ClientPacketId::MatchChangePassword) => Ok(ClientPacket::MatchChangePassword(
            Box::new(MatchData::decode(&mut r)?),
        )),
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

    /// `MatchNew` for lobby listing (password masked).
    pub fn write_match_new(&mut self, data: &MatchData) {
        self.write_packet(ServerPacketId::MatchNew, &data.encode_masked());
    }

    /// `MatchUpdate`; `for_member` controls password masking.
    pub fn write_match_update(&mut self, data: &MatchData, for_member: bool) {
        let payload = if for_member {
            data.encode_for_member()
        } else {
            data.encode_masked()
        };
        self.write_packet(ServerPacketId::MatchUpdate, &payload);
    }

    pub fn write_match_disband(&mut self, match_id: i32) {
        self.write_i32_packet(ServerPacketId::MatchDisband, match_id);
    }

    pub fn write_match_join_success(&mut self, data: &MatchData) {
        self.write_packet(ServerPacketId::MatchJoinSuccess, &data.encode_for_member());
    }

    pub fn write_match_join_fail(&mut self) {
        self.write_packet(ServerPacketId::MatchJoinFail, &[]);
    }

    pub fn write_match_start(&mut self, data: &MatchData) {
        self.write_packet(ServerPacketId::MatchStart, &data.encode_for_member());
    }

    pub fn write_match_score_update(&mut self, raw: &[u8]) {
        self.write_packet(ServerPacketId::MatchScoreUpdate, raw);
    }

    pub fn write_match_player_skipped(&mut self, slot_id: i32) {
        self.write_i32_packet(ServerPacketId::MatchPlayerSkipped, slot_id);
    }

    pub fn write_match_all_players_loaded(&mut self) {
        self.write_packet(ServerPacketId::MatchAllPlayersLoaded, &[]);
    }

    pub fn write_match_player_failed(&mut self, slot_id: i32) {
        self.write_i32_packet(ServerPacketId::MatchPlayerFailed, slot_id);
    }

    pub fn write_match_complete(&mut self) {
        self.write_packet(ServerPacketId::MatchComplete, &[]);
    }

    pub fn write_match_skip(&mut self) {
        self.write_packet(ServerPacketId::MatchSkip, &[]);
    }

    pub fn write_match_transfer_host(&mut self) {
        self.write_packet(ServerPacketId::MatchTransferHost, &[]);
    }

    pub fn write_match_abort(&mut self) {
        self.write_packet(ServerPacketId::MatchAbort, &[]);
    }

    pub fn write_restart(&mut self, retry_ms: i32) {
        self.write_i32_packet(ServerPacketId::Restart, retry_ms);
    }

    /// Invite as a PM from the inviter with an `osump://` join link.
    pub fn write_match_invite(&mut self, from: &str, from_id: i32, data: &MatchData) {
        let content = format!(
            "Come join my multiplayer match: [osump://{}/{} {}]",
            data.match_id, data.password, data.name
        );
        self.write_send_message(from, &content, from, from_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_match(freemods: bool) -> MatchData {
        let mut data = MatchData {
            match_id: 7,
            in_progress: true,
            match_type: 0,
            mods: 64,
            name: "QA Room".to_string(),
            password: "secretpw".to_string(),
            beatmap_name: "Artist - Title [Insane]".to_string(),
            beatmap_id: 990003,
            beatmap_md5: "a".repeat(32),
            host_id: 2,
            mode: 0,
            win_condition: 3,
            team_type: 2,
            freemods,
            seed: 123456,
            ..Default::default()
        };
        data.slots_status[0] = SLOT_NOT_READY;
        data.slots_user_id[0] = 2;
        data.slots_team[0] = 2;
        data.slots_status[1] = SLOT_LOCKED;
        data.slots_status[3] = SLOT_READY;
        data.slots_user_id[3] = 3;
        data.slots_team[3] = 1;
        data.slots_status[15] = SLOT_NO_MAP;
        data.slots_user_id[15] = 4;
        data.slot_mods[0] = 8;
        data.slot_mods[3] = 16 | 64;
        data
    }

    #[test]
    fn match_data_roundtrip_without_freemods() {
        let data = sample_match(false);
        let bytes = data.encode_for_member();
        let mut reader = PacketReader::new(&bytes);
        let decoded = MatchData::decode(&mut reader).unwrap();
        assert_eq!(reader.remaining(), 0);
        assert_eq!(decoded.match_id, 7);
        assert!(decoded.in_progress);
        assert_eq!(decoded.name, "QA Room");
        assert_eq!(decoded.password, "secretpw");
        assert_eq!(decoded.beatmap_id, 990003);
        assert_eq!(decoded.slots_status[1], SLOT_LOCKED);
        assert_eq!(decoded.slots_user_id[0], 2);
        assert_eq!(decoded.slots_user_id[1], 0);
        assert_eq!(decoded.slots_user_id[3], 3);
        assert_eq!(decoded.slots_user_id[15], 4);
        assert_eq!(decoded.slots_team[3], 1);
        assert_eq!(decoded.host_id, 2);
        assert_eq!(decoded.win_condition, 3);
        assert_eq!(decoded.team_type, 2);
        assert!(!decoded.freemods);
        assert_eq!(decoded.slot_mods, [0; 16]);
        assert_eq!(decoded.seed, 123456);
        // Exact prefix bytes: match_id i16, in_progress, match_type, mods u32.
        assert_eq!(&bytes[..8], &[7, 0, 1, 0, 64, 0, 0, 0]);
    }

    #[test]
    fn match_data_roundtrip_with_freemods_and_masking() {
        let data = sample_match(true);
        let bytes = data.encode_for_member();
        let mut reader = PacketReader::new(&bytes);
        let decoded = MatchData::decode(&mut reader).unwrap();
        assert_eq!(reader.remaining(), 0);
        assert!(decoded.freemods);
        assert_eq!(decoded.slot_mods[0], 8);
        assert_eq!(decoded.slot_mods[3], 16 | 64);
        assert_eq!(decoded.seed, 123456);

        // Masked encoding never contains the real password.
        let masked = data.encode_masked();
        assert!(!String::from_utf8_lossy(&masked).contains("secretpw"));
        let mut reader = PacketReader::new(&masked);
        let decoded = MatchData::decode(&mut reader).unwrap();
        assert_eq!(decoded.password, " ");
        let mut open = sample_match(false);
        open.password.clear();
        let open_bytes = open.encode_masked();
        let mut reader = PacketReader::new(&open_bytes);
        assert_eq!(MatchData::decode(&mut reader).unwrap().password, "");
    }

    #[test]
    fn multiplayer_packet_ids_match_bancho_v19() {
        let client = [
            (ClientPacketId::LobbyPart, 29),
            (ClientPacketId::LobbyJoin, 30),
            (ClientPacketId::MatchCreate, 31),
            (ClientPacketId::MatchJoin, 32),
            (ClientPacketId::MatchPart, 33),
            (ClientPacketId::MatchChangeSlot, 38),
            (ClientPacketId::MatchReady, 39),
            (ClientPacketId::MatchLock, 40),
            (ClientPacketId::MatchChangeSettings, 41),
            (ClientPacketId::MatchStart, 44),
            (ClientPacketId::MatchScoreUpdate, 47),
            (ClientPacketId::MatchComplete, 49),
            (ClientPacketId::MatchChangeMods, 51),
            (ClientPacketId::MatchLoadComplete, 52),
            (ClientPacketId::MatchNoBeatmap, 54),
            (ClientPacketId::MatchNotReady, 55),
            (ClientPacketId::MatchFailed, 56),
            (ClientPacketId::MatchHasBeatmap, 59),
            (ClientPacketId::MatchSkipRequest, 60),
            (ClientPacketId::MatchTransferHost, 70),
            (ClientPacketId::MatchChangeTeam, 77),
            (ClientPacketId::MatchInvite, 87),
            (ClientPacketId::MatchChangePassword, 90),
        ];
        for (id, value) in client {
            assert_eq!(id as u16, value);
        }
        let server = [
            (ServerPacketId::MatchUpdate, 26),
            (ServerPacketId::MatchNew, 27),
            (ServerPacketId::MatchDisband, 28),
            (ServerPacketId::MatchJoinSuccess, 36),
            (ServerPacketId::MatchJoinFail, 37),
            (ServerPacketId::MatchStart, 46),
            (ServerPacketId::MatchScoreUpdate, 48),
            (ServerPacketId::MatchTransferHost, 50),
            (ServerPacketId::MatchAllPlayersLoaded, 53),
            (ServerPacketId::MatchPlayerFailed, 57),
            (ServerPacketId::MatchComplete, 58),
            (ServerPacketId::MatchSkip, 61),
            (ServerPacketId::MatchPlayerSkipped, 81),
            (ServerPacketId::MatchInvite, 88),
        ];
        for (id, value) in server {
            assert_eq!(id as u16, value);
        }
    }

    #[test]
    fn multiplayer_client_packets_decode() {
        fn framed(id: u16, payload: &[u8]) -> Vec<u8> {
            let mut bytes = Vec::new();
            bytes.extend_from_slice(&id.to_le_bytes());
            bytes.push(0);
            bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
            bytes.extend_from_slice(payload);
            bytes
        }
        let data = sample_match(true);
        let mut join_payload = 7_i32.to_le_bytes().to_vec();
        let mut pw = BytesMut::new();
        PacketWriter::put_string(&mut pw, "secretpw");
        join_payload.extend_from_slice(&pw);
        let mut raw = framed(30, &[]);
        raw.extend_from_slice(&framed(31, &data.encode_for_member()));
        raw.extend_from_slice(&framed(32, &join_payload));
        raw.extend_from_slice(&framed(38, &5_i32.to_le_bytes()));
        raw.extend_from_slice(&framed(51, &72_u32.to_le_bytes()));
        raw.extend_from_slice(&framed(47, &[1, 2, 3]));
        raw.extend_from_slice(&framed(87, &9_i32.to_le_bytes()));
        let packets = decode_client_packets(&raw).unwrap();
        assert!(matches!(packets[0], ClientPacket::LobbyJoin));
        assert!(matches!(&packets[1], ClientPacket::MatchCreate(d) if d.name == "QA Room"));
        assert!(matches!(
            &packets[2],
            ClientPacket::MatchJoin { match_id: 7, password } if password == "secretpw"
        ));
        assert!(matches!(packets[3], ClientPacket::MatchChangeSlot(5)));
        assert!(matches!(packets[4], ClientPacket::MatchChangeMods(72)));
        assert!(matches!(&packets[5], ClientPacket::MatchScoreUpdate(f) if f == &[1, 2, 3]));
        assert!(matches!(packets[6], ClientPacket::MatchInvite(9)));
    }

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

    #[test]
    fn rejects_too_many_packets_in_batch() {
        let mut raw = Vec::new();
        for _ in 0..=crate::MAX_CLIENT_PACKETS_PER_BATCH {
            // Ping packet (id=4, compression=0, len=0)
            raw.extend_from_slice(&4u16.to_le_bytes());
            raw.push(0);
            raw.extend_from_slice(&0u32.to_le_bytes());
        }
        assert!(matches!(
            decode_client_packets(&raw),
            Err(ProtocolError::TooManyPackets)
        ));
    }

    #[test]
    fn rejects_oversized_string() {
        let len = crate::MAX_STRING_BYTES + 1;
        let mut raw = vec![0x0b];
        // encode ULEB128
        let mut n = len;
        loop {
            let mut byte = (n & 0x7f) as u8;
            n >>= 7;
            if n != 0 {
                byte |= 0x80;
            }
            raw.push(byte);
            if n == 0 {
                break;
            }
        }
        let mut reader = PacketReader::new(&raw);
        assert!(matches!(
            reader.read_string(),
            Err(ProtocolError::StringTooLong)
        ));
    }

    #[test]
    fn encodes_match_abort_and_restart_packets() {
        let mut w = PacketWriter::new();
        w.write_match_abort();
        w.write_restart(0);
        let bytes = w.finish();

        // MatchAbort: id=106 (u16 LE), compression=0, len=0 (u32 LE)
        assert_eq!(&bytes[0..7], &[106, 0, 0, 0, 0, 0, 0]);
        // Restart(0): id=86 (u16 LE), compression=0, len=4 (u32 LE), payload=0 (i32 LE)
        assert_eq!(&bytes[7..18], &[86, 0, 0, 4, 0, 0, 0, 0, 0, 0, 0]);
    }
}
