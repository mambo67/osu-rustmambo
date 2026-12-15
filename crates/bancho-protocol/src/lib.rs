//! Binary codec for the osu!stable Bancho protocol.

pub mod packets;
pub mod reader;
pub mod writer;

pub use packets::{
    ClientPacket, ClientPacketId, LoginPayload, ServerPacketId, UserAction, UserPresenceData,
    UserStatsData,
};
pub use reader::PacketReader;
pub use writer::PacketWriter;

use thiserror::Error;

/// Errors returned while decoding Bancho packets or login payloads.
#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("unexpected end of buffer while reading {0}")]
    UnexpectedEof(&'static str),
    #[error("invalid string tag byte: 0x{0:02x}")]
    InvalidStringTag(u8),
    #[error("invalid utf-8 string: {0}")]
    InvalidUtf8(#[from] std::string::FromUtf8Error),
    #[error("uleb128 integer overflow")]
    UlebOverflow,
    #[error("compressed bancho packets are not supported")]
    CompressedPacketUnsupported,
    #[error("malformed login payload")]
    MalformedLoginPayload,
}
