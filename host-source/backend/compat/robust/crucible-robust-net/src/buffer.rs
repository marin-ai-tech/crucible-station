// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetBuffer.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetBuffer.Read.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetBuffer.Write.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetBitWriter.cs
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

//! Bit buffer `NetBuffer`.
//!
//! The layout is the same as in Lidgren: bits are written from least to most significant within a byte, integers are little-endian,
//! fields may start unaligned (bool takes 1 bit), alignment to a byte is explicit
//! ([`NetBuffer::write_pad_bits`] / [`NetBuffer::skip_pad_bits`]), `VariableInt32` is zigzag + a 7-bit varint,
//! a string is a varint byte length + UTF-8.
//!
//! Difference from C#: reading never silently "pads" past the end of the buffer. Any read beyond
//! the written bits, an unterminated or overflowing varint and invalid UTF-8 give a [`ReadError`]
//! (client input is untrusted; the reader is never more lenient than C#).

use std::fmt;

/// How many bytes are needed to hold `bits` bits.
#[must_use]
pub const fn bytes_to_hold_bits(bits: usize) -> usize {
    bits.div_ceil(8)
}

/// Error when reading from a [`NetBuffer`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReadError {
    /// Read past the end of the written data.
    Overflow {
        needed_bits: usize,
        remaining_bits: usize,
    },
    /// A varint that is too long or has bits outside the type.
    MalformedVarInt,
    /// The string is not UTF-8.
    InvalidUtf8,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Overflow {
                needed_bits,
                remaining_bits,
            } => {
                write!(
                    f,
                    "read past the end of the buffer: need {needed_bits} bits, {remaining_bits} left"
                )
            }
            Self::MalformedVarInt => f.write_str("malformed varint"),
            Self::InvalidUtf8 => f.write_str("string is not UTF-8"),
        }
    }
}

impl std::error::Error for ReadError {}

/// Lidgren bit buffer: writes append at the end, reads start at the read position.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct NetBuffer {
    data: Vec<u8>,
    bit_length: usize,
    read_position: usize,
}

impl fmt::Debug for NetBuffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NetBuffer")
            .field("bit_length", &self.bit_length)
            .field("read_position", &self.read_position)
            .field("data", &self.data())
            .finish()
    }
}

impl NetBuffer {
    /// Empty buffer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Empty buffer with room for `bytes` bytes.
    #[must_use]
    pub fn with_capacity(bytes: usize) -> Self {
        Self {
            data: Vec::with_capacity(bytes),
            bit_length: 0,
            read_position: 0,
        }
    }

    /// Buffer from ready-made bytes; the length in bits is `8 * bytes.len()`.
    #[must_use]
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        let bit_length = bytes.len() * 8;
        Self {
            data: bytes,
            bit_length,
            read_position: 0,
        }
    }

    /// Buffer from bytes with an exact length in bits (as in a Lidgren message). Extra bytes are discarded;
    /// `None` if there are not enough bytes for `bit_length`.
    #[must_use]
    pub fn from_bits(mut bytes: Vec<u8>, bit_length: usize) -> Option<Self> {
        let need = bytes_to_hold_bits(bit_length);
        if bytes.len() < need {
            return None;
        }
        bytes.truncate(need);
        Some(Self {
            data: bytes,
            bit_length,
            read_position: 0,
        })
    }

    /// Written bytes (the last one may be partially filled).
    #[must_use]
    pub fn data(&self) -> &[u8] {
        &self.data[..bytes_to_hold_bits(self.bit_length)]
    }

    /// Take the bytes.
    #[must_use]
    pub fn into_bytes(mut self) -> Vec<u8> {
        self.data.truncate(bytes_to_hold_bits(self.bit_length));
        self.data
    }

    /// Length in bits.
    #[must_use]
    pub fn bit_length(&self) -> usize {
        self.bit_length
    }

    /// Length in bytes (rounded up).
    #[must_use]
    pub fn byte_length(&self) -> usize {
        bytes_to_hold_bits(self.bit_length)
    }

    /// Read position in bits.
    #[must_use]
    pub fn read_position(&self) -> usize {
        self.read_position
    }

    /// Set the read position (in bits, not past the end).
    pub fn set_read_position(&mut self, bits: usize) {
        self.read_position = bits.min(self.bit_length);
    }

    /// How many bits are left to read.
    #[must_use]
    pub fn remaining_bits(&self) -> usize {
        self.bit_length - self.read_position
    }

    // ---------------------------------------------------------------- writing

    fn ensure_bits(&mut self, bit_length: usize) {
        let need = bytes_to_hold_bits(bit_length);
        if self.data.len() < need {
            self.data.resize(need, 0);
        }
    }

    /// Write the low `bits` (1..=8) bits of `value` at `offset` (port of `NetBitWriter.WriteByte`).
    fn put_bits_u8(data: &mut [u8], value: u8, bits: u32, offset: usize) {
        debug_assert!((1..=8).contains(&bits));
        let source = u32::from(value) & (0xFF >> (8 - bits));
        let p = offset >> 3;
        let bits_used = (offset & 7) as u32;
        let bits_free = 8 - bits_used;
        if bits_free >= bits {
            let bits_left = bits_free - bits;
            let mask = (0xFFu32 >> bits_free) | (0xFFu32 << (8 - bits_left));
            data[p] = ((u32::from(data[p]) & mask) | (source << bits_used)) as u8;
            return;
        }
        data[p] = ((u32::from(data[p]) & (0xFF >> bits_free)) | (source << bits_used)) as u8;
        let rest = bits - bits_free;
        data[p + 1] = ((u32::from(data[p + 1]) & (0xFFu32 << rest)) | (source >> bits_free)) as u8;
    }

    /// Write the low `bits` (1..=64) bits of the value, from least to most significant.
    pub fn write_bits(&mut self, value: u64, bits: u32) {
        assert!((1..=64).contains(&bits), "write_bits: 1 to 64 bits");
        self.ensure_bits(self.bit_length + bits as usize);
        let mut left = bits;
        let mut v = value;
        while left > 0 {
            let n = left.min(8);
            Self::put_bits_u8(&mut self.data, v as u8, n, self.bit_length);
            self.bit_length += n as usize;
            v = v.checked_shr(8).unwrap_or(0);
            left -= n;
        }
    }

    /// bool is one bit.
    pub fn write_bool(&mut self, value: bool) {
        self.write_bits(u64::from(value), 1);
    }

    pub fn write_u8(&mut self, value: u8) {
        self.write_bits(u64::from(value), 8);
    }

    pub fn write_i8(&mut self, value: i8) {
        self.write_u8(value as u8);
    }

    pub fn write_u16(&mut self, value: u16) {
        self.write_bits(u64::from(value), 16);
    }

    pub fn write_i16(&mut self, value: i16) {
        self.write_u16(value as u16);
    }

    pub fn write_u32(&mut self, value: u32) {
        self.write_bits(u64::from(value), 32);
    }

    pub fn write_i32(&mut self, value: i32) {
        self.write_u32(value as u32);
    }

    pub fn write_u64(&mut self, value: u64) {
        self.write_bits(value, 64);
    }

    pub fn write_i64(&mut self, value: i64) {
        self.write_u64(value as u64);
    }

    pub fn write_f32(&mut self, value: f32) {
        self.write_u32(value.to_bits());
    }

    pub fn write_f64(&mut self, value: f64) {
        self.write_u64(value.to_bits());
    }

    /// Bytes from the current position, including an unaligned one (port of `NetBitWriter.WriteBytes`).
    pub fn write_bytes(&mut self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let offset = self.bit_length;
        self.ensure_bits(offset + bytes.len() * 8);
        let first = offset & 7;
        let mut ptr = offset >> 3;
        if first == 0 {
            self.data[ptr..ptr + bytes.len()].copy_from_slice(bytes);
        } else {
            let last = 8 - first;
            for &b in bytes {
                self.data[ptr] &= 0xFF >> last;
                self.data[ptr] |= b << first;
                ptr += 1;
                self.data[ptr] &= 0xFF << first;
                self.data[ptr] |= b >> last;
            }
        }
        self.bit_length += bytes.len() * 8;
    }

    /// Append the contents of another buffer (exactly its bits).
    pub fn write_buffer(&mut self, other: &NetBuffer) {
        let whole = other.bit_length / 8;
        self.write_bytes(&other.data()[..whole]);
        let rest = (other.bit_length & 7) as u32;
        if rest > 0 {
            self.write_bits(u64::from(other.data[whole]), rest);
        }
    }

    /// Unsigned 7-bit varint; returns the number of bytes.
    pub fn write_var_u32(&mut self, value: u32) -> usize {
        self.write_var_u64(u64::from(value))
    }

    /// `WriteVariableInt32`: zigzag + varint.
    pub fn write_var_i32(&mut self, value: i32) -> usize {
        self.write_var_u32(((value << 1) ^ (value >> 31)) as u32)
    }

    /// Unsigned 7-bit varint (64 bits).
    pub fn write_var_u64(&mut self, value: u64) -> usize {
        let mut n = 1;
        let mut v = value;
        while v >= 0x80 {
            self.write_u8((v as u8) | 0x80);
            v >>= 7;
            n += 1;
        }
        self.write_u8(v as u8);
        n
    }

    /// `WriteVariableInt64`: zigzag + varint.
    pub fn write_var_i64(&mut self, value: i64) -> usize {
        self.write_var_u64(((value << 1) ^ (value >> 63)) as u64)
    }

    /// String: varint byte length + UTF-8 (an empty string is a single zero byte).
    pub fn write_string(&mut self, value: &str) {
        self.write_var_u32(u32::try_from(value.len()).expect("string longer than 4 GiB"));
        self.write_bytes(value.as_bytes());
    }

    /// Align the write position to a byte boundary.
    pub fn write_pad_bits(&mut self) {
        self.bit_length = bytes_to_hold_bits(self.bit_length) * 8;
        self.ensure_bits(self.bit_length);
    }

    /// Skip `bits` bits of writing (they stay zero).
    pub fn write_padding(&mut self, bits: usize) {
        self.ensure_bits(self.bit_length + bits);
        self.bit_length += bits;
    }

    // ---------------------------------------------------------------- reading

    fn check(&self, bits: usize) -> Result<(), ReadError> {
        let remaining = self.remaining_bits();
        if bits > remaining {
            return Err(ReadError::Overflow {
                needed_bits: bits,
                remaining_bits: remaining,
            });
        }
        Ok(())
    }

    /// Read `bits` (1..=8) bits at an offset (port of `NetBitWriter.ReadByte`).
    fn get_bits_u8(data: &[u8], bits: u32, offset: usize) -> u8 {
        let p = offset >> 3;
        let start = (offset & 7) as u32;
        if start == 0 && bits == 8 {
            return data[p];
        }
        let low = u32::from(data[p]) >> start;
        if bits <= 8 - start {
            return (low & (0xFF >> (8 - bits))) as u8;
        }
        let in_second = bits - (8 - start);
        let second = u32::from(data[p + 1]) & (0xFF >> (8 - in_second));
        (low | (second << (8 - start))) as u8
    }

    /// Read `bits` (1..=64) bits.
    pub fn read_bits(&mut self, bits: u32) -> Result<u64, ReadError> {
        assert!((1..=64).contains(&bits), "read_bits: 1 to 64 bits");
        self.check(bits as usize)?;
        let mut value = 0u64;
        let mut shift = 0u32;
        let mut left = bits;
        while left > 0 {
            let n = left.min(8);
            let b = Self::get_bits_u8(&self.data, n, self.read_position);
            value |= u64::from(b) << shift;
            self.read_position += n as usize;
            shift += n;
            left -= n;
        }
        Ok(value)
    }

    pub fn read_bool(&mut self) -> Result<bool, ReadError> {
        Ok(self.read_bits(1)? != 0)
    }

    pub fn read_u8(&mut self) -> Result<u8, ReadError> {
        Ok(self.read_bits(8)? as u8)
    }

    pub fn read_i8(&mut self) -> Result<i8, ReadError> {
        Ok(self.read_u8()? as i8)
    }

    pub fn read_u16(&mut self) -> Result<u16, ReadError> {
        Ok(self.read_bits(16)? as u16)
    }

    pub fn read_i16(&mut self) -> Result<i16, ReadError> {
        Ok(self.read_u16()? as i16)
    }

    pub fn read_u32(&mut self) -> Result<u32, ReadError> {
        Ok(self.read_bits(32)? as u32)
    }

    pub fn read_i32(&mut self) -> Result<i32, ReadError> {
        Ok(self.read_u32()? as i32)
    }

    pub fn read_u64(&mut self) -> Result<u64, ReadError> {
        self.read_bits(64)
    }

    pub fn read_i64(&mut self) -> Result<i64, ReadError> {
        Ok(self.read_u64()? as i64)
    }

    pub fn read_f32(&mut self) -> Result<f32, ReadError> {
        Ok(f32::from_bits(self.read_u32()?))
    }

    pub fn read_f64(&mut self) -> Result<f64, ReadError> {
        Ok(f64::from_bits(self.read_u64()?))
    }

    /// Read bytes into `into` from the current position (including an unaligned one).
    pub fn read_bytes_into(&mut self, into: &mut [u8]) -> Result<(), ReadError> {
        self.check(into.len() * 8)?;
        let start = self.read_position & 7;
        let mut ptr = self.read_position >> 3;
        if start == 0 {
            into.copy_from_slice(&self.data[ptr..ptr + into.len()]);
        } else {
            let second_len = 8 - start;
            let second_mask = 0xFFu32 >> second_len;
            for out in into.iter_mut() {
                let b = u32::from(self.data[ptr]) >> start;
                ptr += 1;
                let second = u32::from(self.data[ptr]) & second_mask;
                *out = (b | (second << second_len)) as u8;
            }
        }
        self.read_position += into.len() * 8;
        Ok(())
    }

    /// Read `count` bytes.
    pub fn read_bytes(&mut self, count: usize) -> Result<Vec<u8>, ReadError> {
        self.check(count.saturating_mul(8))?;
        let mut v = vec![0; count];
        self.read_bytes_into(&mut v)?;
        Ok(v)
    }

    /// Unsigned 7-bit varint, at most 5 bytes and without bits beyond `u32`.
    pub fn read_var_u32(&mut self) -> Result<u32, ReadError> {
        let v = self.read_var(5)?;
        u32::try_from(v).map_err(|_| ReadError::MalformedVarInt)
    }

    /// `ReadVariableInt32`: varint + zigzag.
    pub fn read_var_i32(&mut self) -> Result<i32, ReadError> {
        let n = self.read_var_u32()?;
        Ok(((n >> 1) as i32) ^ -((n & 1) as i32))
    }

    /// Unsigned 7-bit varint (64 bits), at most 10 bytes.
    pub fn read_var_u64(&mut self) -> Result<u64, ReadError> {
        self.read_var(10)
    }

    /// `ReadVariableInt64`: varint + zigzag.
    pub fn read_var_i64(&mut self) -> Result<i64, ReadError> {
        let n = self.read_var_u64()?;
        Ok(((n >> 1) as i64) ^ -((n & 1) as i64))
    }

    fn read_var(&mut self, max_bytes: u32) -> Result<u64, ReadError> {
        let start = self.read_position;
        let mut value = 0u64;
        for i in 0..max_bytes {
            let b = match self.read_u8() {
                Ok(b) => b,
                Err(e) => {
                    self.read_position = start;
                    return Err(e);
                }
            };
            let part = u64::from(b & 0x7F);
            let shift = 7 * i;
            if shift == 63 && part > 1 {
                self.read_position = start;
                return Err(ReadError::MalformedVarInt);
            }
            value |= part << shift;
            if b & 0x80 == 0 {
                return Ok(value);
            }
        }
        self.read_position = start;
        Err(ReadError::MalformedVarInt)
    }

    /// String: varint byte length + UTF-8. The length is checked against the remainder before allocating memory.
    pub fn read_string(&mut self) -> Result<String, ReadError> {
        let start = self.read_position;
        let len = self.read_var_u32()? as usize;
        if let Err(e) = self.check(len.saturating_mul(8)) {
            self.read_position = start;
            return Err(e);
        }
        let bytes = self.read_bytes(len)?;
        String::from_utf8(bytes).map_err(|_| {
            self.read_position = start;
            ReadError::InvalidUtf8
        })
    }

    /// Skip bits up to the byte boundary.
    pub fn skip_pad_bits(&mut self) {
        self.read_position = (bytes_to_hold_bits(self.read_position) * 8)
            .min(self.bit_length.max(self.read_position));
    }

    /// Skip `bits` bits.
    pub fn skip_bits(&mut self, bits: usize) -> Result<(), ReadError> {
        self.check(bits)?;
        self.read_position += bits;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Simple deterministic generator for round-trip tests.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
    }

    #[test]
    fn bool_is_one_bit_lsb_first() {
        let mut b = NetBuffer::new();
        b.write_bool(true);
        b.write_bool(false);
        b.write_bool(true);
        assert_eq!(b.bit_length(), 3);
        assert_eq!(b.data(), &[0b101]);
        b.write_u8(0xFF);
        assert_eq!(b.data(), &[0b1111_1101, 0b0000_0111]);
        assert!(b.read_bool().unwrap());
        assert!(!b.read_bool().unwrap());
        assert!(b.read_bool().unwrap());
        assert_eq!(b.read_u8().unwrap(), 0xFF);
        assert!(b.read_bool().is_err());
    }

    #[test]
    fn bool_then_pad_then_blob_like_login_success() {
        // `bool true` + alignment + bytes: this is how `MsgLoginSuccess` starts (robust-protocol §2).
        let mut b = NetBuffer::new();
        b.write_bool(true);
        b.write_pad_bits();
        b.write_bytes(&[0x04, b'R']);
        assert_eq!(b.data(), &[0x01, 0x04, b'R']);
        assert!(b.read_bool().unwrap());
        b.skip_pad_bits();
        assert_eq!(b.read_bytes(2).unwrap(), vec![0x04, b'R']);
    }

    #[test]
    fn zigzag_varint_matches_known_bytes() {
        // A 91-byte chat body: the length is `b6 01` (robust-protocol §3).
        let mut b = NetBuffer::new();
        assert_eq!(b.write_var_i32(91), 2);
        assert_eq!(b.data(), &[0xB6, 0x01]);
        let mut b = NetBuffer::new();
        b.write_var_i32(-1);
        b.write_var_i32(0);
        b.write_var_i32(i32::MIN);
        b.write_var_i32(i32::MAX);
        assert_eq!(b.read_var_i32().unwrap(), -1);
        assert_eq!(b.read_var_i32().unwrap(), 0);
        assert_eq!(b.read_var_i32().unwrap(), i32::MIN);
        assert_eq!(b.read_var_i32().unwrap(), i32::MAX);
    }

    #[test]
    fn varint_overlong_and_truncated_rejected() {
        let mut b = NetBuffer::from_bytes(vec![0x80, 0x80, 0x80, 0x80, 0x80, 0x01]);
        assert_eq!(b.read_var_u32(), Err(ReadError::MalformedVarInt));
        assert_eq!(b.read_position(), 0);
        let mut b = NetBuffer::from_bytes(vec![0xFF, 0xFF, 0xFF, 0xFF, 0x1F]);
        assert_eq!(b.read_var_u32(), Err(ReadError::MalformedVarInt));
        let mut b = NetBuffer::from_bytes(vec![0xFF, 0xFF, 0xFF, 0xFF, 0x0F]);
        assert_eq!(b.read_var_u32(), Ok(u32::MAX));
        let mut b = NetBuffer::from_bytes(vec![0x80]);
        assert!(matches!(b.read_var_u32(), Err(ReadError::Overflow { .. })));
    }

    #[test]
    fn strings_roundtrip_and_bounds() {
        let mut b = NetBuffer::new();
        b.write_bool(true); // unaligned string
        b.write_string("RobustToolbox");
        b.write_string("");
        b.write_string("Δοκιμή");
        assert!(b.read_bool().unwrap());
        assert_eq!(b.read_string().unwrap(), "RobustToolbox");
        assert_eq!(b.read_string().unwrap(), "");
        assert_eq!(b.read_string().unwrap(), "Δοκιμή");
        // Length greater than the remainder: an error without allocating memory.
        let mut b = NetBuffer::from_bytes(vec![0xFF, 0xFF, 0xFF, 0xFF, 0x0F, b'a']);
        assert!(matches!(b.read_string(), Err(ReadError::Overflow { .. })));
        assert_eq!(b.read_position(), 0);
        let mut b = NetBuffer::from_bytes(vec![2, 0xC3, 0x28]);
        assert_eq!(b.read_string(), Err(ReadError::InvalidUtf8));
    }

    #[test]
    fn connect_payload_from_cold_dump() {
        // Datagram 0 of the `cold` capture (Connect): the string "RobustToolbox", int64 node ID, float32 time.
        let payload = [
            0x0D, b'R', b'o', b'b', b'u', b's', b't', b'T', b'o', b'o', b'l', b'b', b'o', b'x',
            0x25, 0xDC, 0xC1, 0x50, 0xF8, 0x8C, 0x69, 0xC2, 0x35, 0xF3, 0x85, 0x41,
        ];
        let mut b = NetBuffer::from_bytes(payload.to_vec());
        assert_eq!(b.read_string().unwrap(), "RobustToolbox");
        let id = b.read_i64().unwrap();
        let t = b.read_f32().unwrap();
        assert_eq!(b.remaining_bits(), 0);
        let mut w = NetBuffer::new();
        w.write_string("RobustToolbox");
        w.write_i64(id);
        w.write_f32(t);
        assert_eq!(w.data(), &payload);
    }

    #[test]
    fn random_roundtrip_mixed_fields() {
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15);
        for _ in 0..200 {
            let mut ops = Vec::new();
            let mut b = NetBuffer::new();
            for _ in 0..(rng.next() % 40) {
                let kind = rng.next() % 9;
                let v = rng.next();
                match kind {
                    0 => b.write_bool(v & 1 == 1),
                    1 => b.write_u8(v as u8),
                    2 => b.write_u16(v as u16),
                    3 => b.write_u32(v as u32),
                    4 => b.write_u64(v),
                    5 => {
                        b.write_var_i32(v as i32);
                    }
                    6 => {
                        b.write_var_u64(v);
                    }
                    7 => b.write_bits(v, (v % 64) as u32 + 1),
                    _ => b.write_pad_bits(),
                }
                ops.push((kind, v));
            }
            let total = b.bit_length();
            let mut r = NetBuffer::from_bits(b.clone().into_bytes(), total).unwrap();
            for (kind, v) in ops {
                match kind {
                    0 => assert_eq!(r.read_bool().unwrap(), v & 1 == 1),
                    1 => assert_eq!(r.read_u8().unwrap(), v as u8),
                    2 => assert_eq!(r.read_u16().unwrap(), v as u16),
                    3 => assert_eq!(r.read_u32().unwrap(), v as u32),
                    4 => assert_eq!(r.read_u64().unwrap(), v),
                    5 => assert_eq!(r.read_var_i32().unwrap(), v as i32),
                    6 => assert_eq!(r.read_var_u64().unwrap(), v),
                    7 => {
                        let n = (v % 64) as u32 + 1;
                        let mask = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
                        assert_eq!(r.read_bits(n).unwrap(), v & mask);
                    }
                    _ => r.skip_pad_bits(),
                }
            }
            assert_eq!(r.remaining_bits(), 0);
        }
    }

    #[test]
    fn write_buffer_appends_exact_bits() {
        let mut a = NetBuffer::new();
        a.write_bits(0b101, 3);
        let mut b = NetBuffer::new();
        b.write_bool(true);
        b.write_buffer(&a);
        b.write_bool(true);
        assert_eq!(b.bit_length(), 5);
        assert_eq!(b.data(), &[0b11011]);
    }
}
