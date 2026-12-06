use std::fmt;

use crate::packet::{PacketError, PacketHeader};
use crate::schema::Channel;

/// The split size, the same on all three channels.
pub const FRAGMENT_BYTES: usize = 1100;
pub const MAX_MESSAGE_BYTES: usize = FRAGMENT_BYTES * u8::MAX as usize;
const FLAG_FRAGMENT: u8 = 0b100;
const CHANNEL_MASK: u8 = 0b011;
const FRAME_HEADER_BYTES: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fragment {
    pub index: u8,
    pub count: u8,
}

/// One checked frame with a borrowed payload.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Frame<'a> {
    channel: Channel,
    id: u16,
    fragment: Option<Fragment>,
    bytes: &'a [u8],
}

impl<'a> Frame<'a> {
    pub fn new(
        channel: Channel,
        id: u16,
        fragment: Option<Fragment>,
        bytes: &'a [u8],
    ) -> Result<Self, FrameError> {
        if bytes.len() > FRAGMENT_BYTES {
            return Err(FrameError::FrameTooLarge);
        }
        if let Some(fragment) = fragment {
            if fragment.count < 2 || fragment.index >= fragment.count {
                return Err(FrameError::InvalidFragment);
            }
            let final_fragment = fragment.index + 1 == fragment.count;
            if bytes.is_empty() || (!final_fragment && bytes.len() != FRAGMENT_BYTES) {
                return Err(FrameError::InvalidFragmentLength);
            }
        }
        Ok(Self {
            channel,
            id,
            fragment,
            bytes,
        })
    }

    /// Parses the header and returns the frame and the remaining bytes of the datagram.
    pub fn decode_prefix(input: &'a [u8]) -> Result<(Self, &'a [u8]), FrameError> {
        let ([flags, id_lo, id_hi], mut rest) = take_header::<3>(input)?;
        if *flags & !(CHANNEL_MASK | FLAG_FRAGMENT) != 0 {
            return Err(FrameError::ReservedFlags(*flags));
        }
        let channel = match *flags & CHANNEL_MASK {
            0 => Channel::UnreliableSequenced,
            1 => Channel::ReliableOrdered,
            2 => Channel::ReliableUnordered,
            other => return Err(FrameError::UnknownChannel(other)),
        };
        let fragment = if *flags & FLAG_FRAGMENT != 0 {
            let ([index, count], tail) = take_header::<2>(rest)?;
            rest = tail;
            Some(Fragment {
                index: *index,
                count: *count,
            })
        } else {
            None
        };
        let (length, rest) = take_header::<2>(rest)?;
        let length = usize::from(u16::from_le_bytes(*length));
        if length > FRAGMENT_BYTES {
            return Err(FrameError::FrameTooLarge);
        }
        let (bytes, tail) = rest
            .split_at_checked(length)
            .ok_or(FrameError::TruncatedPayload)?;
        let frame = Self::new(
            channel,
            u16::from_le_bytes([*id_lo, *id_hi]),
            fragment,
            bytes,
        )?;
        Ok((frame, tail))
    }

    pub fn channel(&self) -> Channel {
        self.channel
    }

    /// The wire ID of the frame. On a reliable channel, fragments get different IDs.
    pub fn id(&self) -> u16 {
        self.id
    }

    pub fn fragment(&self) -> Option<Fragment> {
        self.fragment
    }

    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    pub fn encoded_len(&self) -> usize {
        let metadata = if self.fragment.is_some() { 2 } else { 0 };
        FRAME_HEADER_BYTES + metadata + self.bytes.len()
    }

    pub fn encode_into(&self, output: &mut Vec<u8>) {
        let mut flags = self.channel as u8;
        if self.fragment.is_some() {
            flags |= FLAG_FRAGMENT;
        }
        output.push(flags);
        output.extend_from_slice(&self.id.to_le_bytes());
        if let Some(Fragment { index, count }) = self.fragment {
            output.extend([index, count]);
        }
        // new/decode_prefix limit the length to 1100 bytes.
        output.extend_from_slice(&(self.bytes.len() as u16).to_le_bytes());
        output.extend_from_slice(self.bytes);
    }
}

fn take_header<const N: usize>(bytes: &[u8]) -> Result<(&[u8; N], &[u8]), FrameError> {
    bytes
        .split_first_chunk::<N>()
        .ok_or(FrameError::TruncatedHeader)
}

/// A datagram with the structure of all frames fully checked.
#[derive(Debug)]
pub struct DataPacket<'a> {
    pub header: PacketHeader,
    payload: &'a [u8],
}

impl<'a> DataPacket<'a> {
    /// Checks all frames before they are handled, including a truncated tail after a valid frame.
    pub fn decode(bytes: &'a [u8]) -> Result<Self, DataPacketError> {
        let (header, payload) = PacketHeader::decode(bytes).map_err(DataPacketError::Packet)?;
        let mut rest = payload;
        while !rest.is_empty() {
            let (_, tail) = Frame::decode_prefix(rest).map_err(DataPacketError::Frame)?;
            rest = tail;
        }
        Ok(Self { header, payload })
    }

    pub fn frames(&self) -> Frames<'a> {
        Frames { rest: self.payload }
    }
}

pub struct Frames<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for Frames<'a> {
    type Item = Frame<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.rest.is_empty() {
            return None;
        }
        let (frame, tail) =
            Frame::decode_prefix(self.rest).expect("the frames were already checked");
        self.rest = tail;
        Some(frame)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FrameError {
    TruncatedHeader,
    TruncatedPayload,
    ReservedFlags(u8),
    UnknownChannel(u8),
    InvalidFragment,
    InvalidFragmentLength,
    FrameTooLarge,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedHeader => f.write_str("truncated CWP frame header"),
            Self::TruncatedPayload => f.write_str("truncated CWP frame payload"),
            Self::ReservedFlags(flags) => {
                write!(f, "reserved CWP frame flags {flags:#04x}")
            }
            Self::UnknownChannel(channel) => write!(f, "unknown CWP channel {channel}"),
            Self::InvalidFragment => f.write_str("invalid CWP fragment index or count"),
            Self::InvalidFragmentLength => f.write_str("invalid CWP fragment length"),
            Self::FrameTooLarge => write!(f, "CWP frame is longer than {FRAGMENT_BYTES} bytes"),
        }
    }
}

impl std::error::Error for FrameError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DataPacketError {
    Packet(PacketError),
    Frame(FrameError),
}

impl fmt::Display for DataPacketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Packet(error) => write!(f, "{error}"),
            Self::Frame(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for DataPacketError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Packet(error) => Some(error),
            Self::Frame(error) => Some(error),
        }
    }
}
