// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetConstants.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetMessageType.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetDeliveryMethod.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetUtility.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetOutgoingMessage.cs
// modified: yes
// @end-provenance
//
// Ported to Rust from Lidgren.Network (lidgren-network-gen3, Space Wizards fork); modified.
// Notices of the source (file headers and LICENSE of the repository), verbatim:
//
// Copyright (c) 2010 Michael Lidgren
//
// The MIT License (MIT)
//
// Copyright (c) 2015 lidgren
// Copyright (c) 2026 Space Station 14 Contributors
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! Constants, message types, delivery methods and the Lidgren message header.
//!
//! A UDP datagram is one or more Lidgren messages in a row. The message header is 5 bytes:
//! `u8` type; `u16 LE` = `(number << 1) | fragment flag`; `u16 LE` payload length in **bits**
//! (robust-protocol §1). Sequence numbers wrap at 1024.

use std::fmt;

/// Size of the sequence number space (`NetConstants.NumSequenceNumbers`).
pub const NUM_SEQUENCE_NUMBERS: u16 = 1024;
/// Message header size in bytes.
pub const HEADER_BYTE_SIZE: usize = 5;
/// Unreliable sender window (`UnreliableWindowSize`).
pub const UNRELIABLE_WINDOW_SIZE: u16 = 128;
/// Reliable sender and receiver window (`ReliableOrderedWindowSize`, `DefaultWindowSize`).
pub const RELIABLE_WINDOW_SIZE: u16 = 64;
/// Sequence channels per delivery method.
pub const CHANNELS_PER_DELIVERY_METHOD: u8 = 32;
/// Total channel slots in a connection (`NumTotalChannels`): types 1..=98.
pub const NUM_TOTAL_CHANNELS: usize = 99;
/// Largest fragment group number (`MaxFragmentationGroups`).
pub const MAX_FRAGMENTATION_GROUPS: u32 = u16::MAX as u32 - 1;
/// Largest fragment piece size (`MaximumFragmentChunkSize`).
pub const MAXIMUM_FRAGMENT_CHUNK_SIZE: usize = (u16::MAX as usize + 1) / 8 - 1;
/// Largest size of a message being assembled (`MaximumFragmentGroupSize`, 16 MiB).
pub const MAXIMUM_FRAGMENT_GROUP_SIZE: usize = 16 * 1024 * 1024;
/// Largest number of groups assembled at the same time per connection (`MaximumConcurrentFragmentGroups`).
pub const MAXIMUM_CONCURRENT_FRAGMENT_GROUPS: usize = 64;

/// Lidgren message type, the first header byte (`NetMessageType`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NetMessageType(pub u8);

impl NetMessageType {
    pub const UNCONNECTED: Self = Self(0);
    pub const USER_UNRELIABLE: Self = Self(1);
    pub const USER_SEQUENCED1: Self = Self(2);
    pub const USER_RELIABLE_UNORDERED: Self = Self(34);
    pub const USER_RELIABLE_SEQUENCED1: Self = Self(35);
    pub const USER_RELIABLE_ORDERED1: Self = Self(67);
    pub const UNUSED1: Self = Self(99);
    pub const UNUSED29: Self = Self(127);
    pub const LIBRARY_ERROR: Self = Self(128);
    pub const PING: Self = Self(129);
    pub const PONG: Self = Self(130);
    pub const CONNECT: Self = Self(131);
    pub const CONNECT_RESPONSE: Self = Self(132);
    pub const CONNECTION_ESTABLISHED: Self = Self(133);
    pub const ACKNOWLEDGE: Self = Self(134);
    pub const DISCONNECT: Self = Self(135);
    pub const DISCOVERY: Self = Self(136);
    pub const DISCOVERY_RESPONSE: Self = Self(137);
    pub const NAT_PUNCH_MESSAGE: Self = Self(138);
    pub const NAT_INTRODUCTION: Self = Self(139);
    pub const EXPAND_MTU_REQUEST: Self = Self(140);
    pub const EXPAND_MTU_SUCCESS: Self = Self(141);
    pub const NAT_INTRODUCTION_CONFIRM_REQUEST: Self = Self(142);
    pub const NAT_INTRODUCTION_CONFIRMED: Self = Self(143);

    /// Library service message (128 and above).
    #[must_use]
    pub fn is_library(self) -> bool {
        self.0 >= Self::LIBRARY_ERROR.0
    }

    /// Unused range 99..=127: a datagram with such a type is dropped.
    #[must_use]
    pub fn is_unused(self) -> bool {
        (Self::UNUSED1.0..=Self::UNUSED29.0).contains(&self.0)
    }

    /// User message of a connection (1..=98).
    #[must_use]
    pub fn is_user_channel(self) -> bool {
        self.0 >= Self::USER_UNRELIABLE.0 && self.0 < Self::UNUSED1.0
    }

    /// Delivery method of a user type (`NetUtility.GetDeliveryMethod`).
    #[must_use]
    pub fn delivery_method(self) -> NetDeliveryMethod {
        match self.0 {
            67.. => NetDeliveryMethod::ReliableOrdered,
            35.. => NetDeliveryMethod::ReliableSequenced,
            34 => NetDeliveryMethod::ReliableUnordered,
            2.. => NetDeliveryMethod::UnreliableSequenced,
            _ => NetDeliveryMethod::Unreliable,
        }
    }

    /// Sequence channel of a user type.
    #[must_use]
    pub fn sequence_channel(self) -> u8 {
        self.0.wrapping_sub(self.delivery_method() as u8)
    }

    /// User message type from the delivery method and channel.
    #[must_use]
    pub fn user(method: NetDeliveryMethod, sequence_channel: u8) -> Self {
        Self(method as u8 + sequence_channel)
    }

    /// Channel slot in a connection (`(int)tp - 1`).
    #[must_use]
    pub(crate) fn channel_slot(self) -> usize {
        usize::from(self.0) - 1
    }
}

impl fmt::Debug for NetMessageType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match *self {
            Self::UNCONNECTED => "Unconnected",
            Self::LIBRARY_ERROR => "LibraryError",
            Self::PING => "Ping",
            Self::PONG => "Pong",
            Self::CONNECT => "Connect",
            Self::CONNECT_RESPONSE => "ConnectResponse",
            Self::CONNECTION_ESTABLISHED => "ConnectionEstablished",
            Self::ACKNOWLEDGE => "Acknowledge",
            Self::DISCONNECT => "Disconnect",
            t if t.is_user_channel() => {
                return write!(f, "{:?}#{}", t.delivery_method(), t.sequence_channel());
            }
            t => return write!(f, "NetMessageType({})", t.0),
        };
        f.write_str(name)
    }
}

/// Delivery method (`NetDeliveryMethod`). Robust uses only `Unreliable`, `ReliableUnordered` and
/// `ReliableOrdered` (channels 0 and 16); this port does not support the sequenced methods.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum NetDeliveryMethod {
    Unknown = 0,
    Unreliable = 1,
    UnreliableSequenced = 2,
    ReliableUnordered = 34,
    ReliableSequenced = 35,
    ReliableOrdered = 67,
}

impl NetDeliveryMethod {
    /// Sender window (`NetUtility.GetWindowSize`).
    #[must_use]
    pub fn window_size(self) -> u16 {
        match self {
            Self::Unknown => 0,
            Self::Unreliable | Self::UnreliableSequenced => UNRELIABLE_WINDOW_SIZE,
            Self::ReliableOrdered | Self::ReliableSequenced | Self::ReliableUnordered => {
                RELIABLE_WINDOW_SIZE
            }
        }
    }

    /// Whether this port supports the method.
    #[must_use]
    pub fn is_supported(self) -> bool {
        matches!(
            self,
            Self::Unreliable | Self::ReliableUnordered | Self::ReliableOrdered
        )
    }

    /// Whether the method is reliable.
    #[must_use]
    pub fn is_reliable(self) -> bool {
        matches!(
            self,
            Self::ReliableUnordered | Self::ReliableSequenced | Self::ReliableOrdered
        )
    }
}

/// Largest length of a disconnect reason in bytes: a service message is not fragmented, and its length in bits
/// must fit in the 16 bits of the header.
pub const MAX_REASON_BYTES: usize = 1024;

/// Disconnect reason truncated to [`MAX_REASON_BYTES`] at a character boundary.
#[must_use]
pub fn clamp_reason(reason: &str) -> &str {
    if reason.len() <= MAX_REASON_BYTES {
        return reason;
    }
    let mut end = MAX_REASON_BYTES;
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    &reason[..end]
}

/// Relative sequence number in the range `-512..512` (`NetUtility.RelativeSequenceNumber`).
#[must_use]
pub fn relative_sequence_number(nr: u16, expected: u16) -> i32 {
    let n = i32::from(NUM_SEQUENCE_NUMBERS);
    (i32::from(nr) - i32::from(expected) + n + n / 2).rem_euclid(n) - n / 2
}

/// Lidgren message header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageHeader {
    pub message_type: NetMessageType,
    pub is_fragment: bool,
    /// 15 bits of number; for user messages `0..1024`.
    pub sequence_number: u16,
    /// Payload length in bits.
    pub payload_bits: u16,
}

impl MessageHeader {
    /// Payload length in bytes.
    #[must_use]
    pub fn payload_bytes(&self) -> usize {
        usize::from(self.payload_bits).div_ceil(8)
    }

    /// Write the 5 header bytes.
    pub fn encode(&self, out: &mut Vec<u8>) {
        out.push(self.message_type.0);
        out.push(((self.sequence_number << 1) as u8) | u8::from(self.is_fragment));
        out.push((self.sequence_number >> 7) as u8);
        out.extend_from_slice(&self.payload_bits.to_le_bytes());
    }

    /// Parse the 5 header bytes.
    #[must_use]
    pub fn decode(bytes: &[u8; HEADER_BYTE_SIZE]) -> Self {
        let low = bytes[1];
        let high = bytes[2];
        Self {
            message_type: NetMessageType(bytes[0]),
            is_fragment: low & 1 == 1,
            sequence_number: u16::from(low >> 1) | (u16::from(high) << 7),
            payload_bits: u16::from_le_bytes([bytes[3], bytes[4]]),
        }
    }
}

/// Datagram parsing error; parsing stops, and messages already parsed remain valid
/// (like `NetPeer.ReceiveSocketData`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DatagramError {
    /// The declared payload length is greater than the rest of the datagram.
    PayloadTooLong {
        stated_bytes: usize,
        remaining_bytes: usize,
    },
    /// A type from the unused range 99..=127.
    UnusedMessageType(u8),
}

impl fmt::Display for DatagramError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::PayloadTooLong {
                stated_bytes,
                remaining_bytes,
            } => {
                write!(
                    f,
                    "payload length {stated_bytes} is greater than the rest of the datagram {remaining_bytes}"
                )
            }
            Self::UnusedMessageType(t) => write!(f, "unused message type {t}"),
        }
    }
}

impl std::error::Error for DatagramError {}

/// Parses a datagram into messages: an iterator of `(header, payload)`. A tail shorter than a header is ignored.
pub fn parse_datagram(datagram: &[u8]) -> DatagramMessages<'_> {
    DatagramMessages {
        data: datagram,
        ptr: 0,
        failed: false,
    }
}

/// Iterator over the messages of a datagram.
pub struct DatagramMessages<'a> {
    data: &'a [u8],
    ptr: usize,
    failed: bool,
}

impl<'a> Iterator for DatagramMessages<'a> {
    type Item = Result<(MessageHeader, &'a [u8]), DatagramError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed || self.data.len() - self.ptr < HEADER_BYTE_SIZE {
            return None;
        }
        let mut raw = [0u8; HEADER_BYTE_SIZE];
        raw.copy_from_slice(&self.data[self.ptr..self.ptr + HEADER_BYTE_SIZE]);
        let header = MessageHeader::decode(&raw);
        self.ptr += HEADER_BYTE_SIZE;
        let len = header.payload_bytes();
        let remaining = self.data.len() - self.ptr;
        if len > remaining {
            self.failed = true;
            return Some(Err(DatagramError::PayloadTooLong {
                stated_bytes: len,
                remaining_bytes: remaining,
            }));
        }
        if header.message_type.is_unused() {
            self.failed = true;
            return Some(Err(DatagramError::UnusedMessageType(header.message_type.0)));
        }
        let payload = &self.data[self.ptr..self.ptr + len];
        self.ptr += len;
        Some(Ok((header, payload)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_sequence_wraps_at_1024() {
        assert_eq!(relative_sequence_number(5, 5), 0);
        assert_eq!(relative_sequence_number(6, 5), 1);
        assert_eq!(relative_sequence_number(4, 5), -1);
        assert_eq!(relative_sequence_number(0, 1023), 1);
        assert_eq!(relative_sequence_number(1023, 0), -1);
        assert_eq!(relative_sequence_number(511, 0), 511);
        assert_eq!(relative_sequence_number(512, 0), -512);
    }

    #[test]
    fn header_roundtrip() {
        for seq in [0u16, 1, 127, 128, 761, 1023] {
            for frag in [false, true] {
                let h = MessageHeader {
                    message_type: NetMessageType::USER_RELIABLE_ORDERED1,
                    is_fragment: frag,
                    sequence_number: seq,
                    payload_bits: 5497,
                };
                let mut v = Vec::new();
                h.encode(&mut v);
                assert_eq!(v.len(), HEADER_BYTE_SIZE);
                assert_eq!(MessageHeader::decode(&v.clone().try_into().unwrap()), h);
            }
        }
    }

    #[test]
    fn delivery_methods_by_type() {
        assert_eq!(
            NetMessageType(1).delivery_method(),
            NetDeliveryMethod::Unreliable
        );
        assert_eq!(
            NetMessageType(34).delivery_method(),
            NetDeliveryMethod::ReliableUnordered
        );
        assert_eq!(
            NetMessageType(67).delivery_method(),
            NetDeliveryMethod::ReliableOrdered
        );
        assert_eq!(NetMessageType(83).sequence_channel(), 16);
        assert_eq!(
            NetMessageType::user(NetDeliveryMethod::ReliableOrdered, 16),
            NetMessageType(83)
        );
    }

    #[test]
    fn datagram_with_bad_length_stops_parsing() {
        let mut d = Vec::new();
        MessageHeader {
            message_type: NetMessageType::PING,
            is_fragment: false,
            sequence_number: 0,
            payload_bits: 8,
        }
        .encode(&mut d);
        d.push(7);
        MessageHeader {
            message_type: NetMessageType::PING,
            is_fragment: false,
            sequence_number: 0,
            payload_bits: 800,
        }
        .encode(&mut d);
        let items: Vec<_> = parse_datagram(&d).collect();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].as_ref().unwrap().1, &[7]);
        assert!(items[1].is_err());
    }
}
