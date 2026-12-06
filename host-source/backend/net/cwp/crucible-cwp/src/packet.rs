//! Header of a UDP data packet.
//!
//! The layout is: kind 3, connection identifier u32, sequence and acknowledgement u16,
//! acknowledgement mask u32.
//! Multi-byte fields go least significant byte first.

use std::fmt;

pub const DATA_HEADER_BYTES: usize = 13;
pub const MAX_DATAGRAM_BYTES: usize = 1200;
pub const DATA_PACKET_KIND: u8 = 3;

/// Data packet fields. Control packets use a different layout.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PacketHeader {
    pub connection_id: u32,
    pub sequence: u16,
    pub ack: u16,
    pub ack_bits: u32,
}

impl PacketHeader {
    pub fn encode(self) -> [u8; DATA_HEADER_BYTES] {
        let mut bytes = [0; DATA_HEADER_BYTES];
        bytes[0] = DATA_PACKET_KIND;
        bytes[1..5].copy_from_slice(&self.connection_id.to_le_bytes());
        bytes[5..7].copy_from_slice(&self.sequence.to_le_bytes());
        bytes[7..9].copy_from_slice(&self.ack.to_le_bytes());
        bytes[9..13].copy_from_slice(&self.ack_bits.to_le_bytes());
        bytes
    }

    /// Parses one data datagram and separates its payload.
    pub fn decode(packet: &[u8]) -> Result<(Self, &[u8]), PacketError> {
        if packet.len() > MAX_DATAGRAM_BYTES {
            return Err(PacketError::DatagramTooLarge);
        }
        match packet.first().copied() {
            Some(DATA_PACKET_KIND) => {}
            Some(kind) => return Err(PacketError::UnexpectedKind(kind)),
            None => return Err(PacketError::TruncatedHeader),
        }
        let (header, payload) = packet
            .split_first_chunk::<DATA_HEADER_BYTES>()
            .ok_or(PacketError::TruncatedHeader)?;
        let [_, c0, c1, c2, c3, s0, s1, a0, a1, b0, b1, b2, b3] = *header;
        Ok((
            Self {
                connection_id: u32::from_le_bytes([c0, c1, c2, c3]),
                sequence: u16::from_le_bytes([s0, s1]),
                ack: u16::from_le_bytes([a0, a1]),
                ack_bits: u32::from_le_bytes([b0, b1, b2, b3]),
            },
            payload,
        ))
    }

    /// Checks a number against the already received acknowledgement, including the wrap past 65535.
    pub fn acknowledges(self, sequence: u16) -> bool {
        match self.ack.wrapping_sub(sequence) {
            0 => true,
            distance @ 1..=32 => self.ack_bits & (1 << (distance - 1)) != 0,
            _ => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacketError {
    TruncatedHeader,
    DatagramTooLarge,
    UnexpectedKind(u8),
}

impl fmt::Display for PacketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedHeader => f.write_str("truncated CWP data packet header"),
            Self::DatagramTooLarge => {
                write!(f, "CWP datagram is longer than {MAX_DATAGRAM_BYTES} bytes")
            }
            Self::UnexpectedKind(kind) => {
                write!(f, "expected a CWP data packet, got kind {kind}")
            }
        }
    }
}

impl std::error::Error for PacketError {}
