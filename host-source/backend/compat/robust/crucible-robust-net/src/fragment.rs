// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetFragmentationHelper.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetPeer.Fragmentation.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetPeer.ReceivedFragmentGroup.cs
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

//! Fragmentation and reassembly.
//!
//! A message longer than the MTU is cut into pieces; the payload of each piece starts with 4 varints: group, total bits,
//! piece size in bytes, piece number. Pieces travel over the same channel as the whole message.
//!
//! Reassembly is bounded (as in the Space Wizards Lidgren fork): at most [`MAXIMUM_FRAGMENT_GROUP_SIZE`] per group,
//! [`MAXIMUM_CONCURRENT_FRAGMENT_GROUPS`] groups and `max_bytes_per_connection` bytes per connection; a group
//! that has not been extended for `group_timeout` seconds is dropped. **Difference from Lidgren:** exceeding a limit is
//! not a silent drop of the piece but a [`FragmentError::LimitExceeded`] error, on which the connection is closed
//! (the `client-connection` specification, "Fragment reassembly limit"). A malformed piece is dropped.

use std::collections::HashMap;
use std::fmt;

use crate::protocol::{
    HEADER_BYTE_SIZE, MAXIMUM_CONCURRENT_FRAGMENT_GROUPS, MAXIMUM_FRAGMENT_CHUNK_SIZE,
    MAXIMUM_FRAGMENT_GROUP_SIZE,
};

/// Piece header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FragmentHeader {
    pub group: u32,
    pub total_bits: u32,
    pub chunk_byte_size: u32,
    pub chunk_number: u32,
}

fn write_var(out: &mut Vec<u8>, mut v: u32) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn var_len(mut v: u32) -> usize {
    let mut n = 1;
    while v >= 0x80 {
        n += 1;
        v >>= 7;
    }
    n
}

fn read_var(buf: &[u8], ptr: &mut usize) -> Option<u32> {
    let mut result: u32 = 0;
    let mut shift = 0;
    while shift <= 28 {
        let next = *buf.get(*ptr)?;
        *ptr += 1;
        result |= u32::from(next & 0x7F).checked_shl(shift)?;
        if next & 0x80 == 0 {
            if result > i32::MAX as u32 || (shift == 28 && next & 0x7F > 0x0F) {
                return None;
            }
            return Some(result);
        }
        shift += 7;
    }
    None
}

impl FragmentHeader {
    /// Write the header (`NetFragmentationHelper.WriteHeader`).
    pub fn write(&self, out: &mut Vec<u8>) {
        write_var(out, self.group);
        write_var(out, self.total_bits);
        write_var(out, self.chunk_byte_size);
        write_var(out, self.chunk_number);
    }

    /// Read the header; returns it and the payload offset (`TryReadHeader`).
    #[must_use]
    pub fn read(buf: &[u8]) -> Option<(Self, usize)> {
        let mut p = 0;
        let group = read_var(buf, &mut p)?;
        let total_bits = read_var(buf, &mut p)?;
        let chunk_byte_size = read_var(buf, &mut p)?;
        let chunk_number = read_var(buf, &mut p)?;
        Some((
            Self {
                group,
                total_bits,
                chunk_byte_size,
                chunk_number,
            },
            p,
        ))
    }

    /// Header size in bytes.
    #[must_use]
    pub fn encoded_len(&self) -> usize {
        var_len(self.group)
            + var_len(self.total_bits)
            + var_len(self.chunk_byte_size)
            + var_len(self.chunk_number)
    }
}

/// Header size as estimated by Lidgren (`GetFragmentationHeaderSize`; the second argument is the message bytes).
fn header_size_estimate(
    group: u32,
    total_bytes: u32,
    chunk_byte_size: u32,
    num_chunks: u32,
) -> usize {
    var_len(group)
        + var_len(total_bytes.saturating_mul(8))
        + var_len(chunk_byte_size)
        + var_len(num_chunks)
}

/// Piece size for a message of `total_bytes` bytes at the given MTU (`GetBestChunkSize`).
#[must_use]
pub fn best_chunk_size(group: u32, total_bytes: usize, mtu: usize) -> usize {
    let total = total_bytes as u32;
    let mut try_chunk = (mtu - HEADER_BYTE_SIZE - 4) as u32;
    let est = header_size_estimate(group, total, try_chunk, total / try_chunk);
    try_chunk = (mtu - HEADER_BYTE_SIZE - est) as u32;
    loop {
        try_chunk -= 1;
        let num_chunks = total.div_ceil(try_chunk);
        let header = header_size_estimate(group, total, try_chunk, num_chunks);
        if (try_chunk as usize) + header + HEADER_BYTE_SIZE + 1 < mtu {
            return try_chunk as usize;
        }
    }
}

/// Reassembly limits per connection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ReassemblyLimits {
    /// Largest size of one group, in bytes.
    pub max_group_bytes: usize,
    /// Largest number of groups at the same time.
    pub max_groups: usize,
    /// Largest sum of the declared group sizes, in bytes.
    pub max_bytes_per_connection: usize,
    /// Lifetime of a group without new pieces, in seconds.
    pub group_timeout: f64,
}

impl Default for ReassemblyLimits {
    fn default() -> Self {
        Self {
            max_group_bytes: MAXIMUM_FRAGMENT_GROUP_SIZE,
            max_groups: MAXIMUM_CONCURRENT_FRAGMENT_GROUPS,
            max_bytes_per_connection: 32 * 1024 * 1024,
            group_timeout: 30.0,
        }
    }
}

/// Error when receiving a piece.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FragmentError {
    /// The piece is malformed and dropped; the connection stays alive.
    Malformed(&'static str),
    /// A reassembly limit was exceeded: the connection must be closed.
    LimitExceeded(String),
}

impl fmt::Display for FragmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Malformed(why) => write!(f, "malformed fragment: {why}"),
            Self::LimitExceeded(why) => write!(f, "fragment reassembly limit exceeded: {why}"),
        }
    }
}

impl std::error::Error for FragmentError {}

struct Group {
    data: Vec<u8>,
    received: Vec<u64>,
    received_count: u32,
    total_bits: u32,
    chunk_byte_size: u32,
    total_chunks: u32,
    last_received: f64,
}

/// Fragment assembler for one connection (`NetPeer.HandleReleasedFragment`, `ReceivedFragmentGroup`).
pub struct FragmentAssembler {
    limits: ReassemblyLimits,
    groups: HashMap<u32, Group>,
}

impl FragmentAssembler {
    #[must_use]
    pub fn new(limits: ReassemblyLimits) -> Self {
        Self {
            limits,
            groups: HashMap::new(),
        }
    }

    /// How many groups are being assembled.
    #[must_use]
    pub fn group_count(&self) -> usize {
        self.groups.len()
    }

    /// Sum of the declared sizes of the groups being assembled, in bytes (memory used for assembly).
    #[must_use]
    pub fn reserved_bytes(&self) -> usize {
        self.groups.values().map(|g| g.data.len()).sum()
    }

    /// Drop groups that have not been extended for longer than the timeout.
    pub fn expire(&mut self, now: f64) {
        let oldest = now - self.limits.group_timeout;
        self.groups.retain(|_, g| g.last_received >= oldest);
    }

    /// Release everything.
    pub fn clear(&mut self) {
        self.groups.clear();
    }

    /// Accept the payload of a piece (with the fragment header). Returns the assembled message `(bytes, bits)`
    /// when the last piece of the group has arrived.
    pub fn receive(
        &mut self,
        now: f64,
        payload: &[u8],
    ) -> Result<Option<(Vec<u8>, usize)>, FragmentError> {
        let (h, ptr) = FragmentHeader::read(payload).ok_or(FragmentError::Malformed("header"))?;
        let total_bytes = (h.total_bits as usize).div_ceil(8);
        let len = payload.len() - ptr;
        if h.group == 0 || h.total_bits == 0 || h.chunk_byte_size == 0 || len == 0 {
            return Err(FragmentError::Malformed("zero header field or empty piece"));
        }
        if h.chunk_byte_size as usize > MAXIMUM_FRAGMENT_CHUNK_SIZE
            || len > h.chunk_byte_size as usize
        {
            return Err(FragmentError::Malformed("piece size"));
        }
        if total_bytes > self.limits.max_group_bytes {
            return Err(FragmentError::LimitExceeded(format!(
                "group {} declares {total_bytes} bytes with a limit of {}",
                h.group, self.limits.max_group_bytes
            )));
        }
        let total_chunks = total_bytes.div_ceil(h.chunk_byte_size as usize) as u32;
        let expected = if h.chunk_number + 1 == total_chunks {
            total_bytes - (total_chunks as usize - 1) * h.chunk_byte_size as usize
        } else {
            h.chunk_byte_size as usize
        };
        if h.chunk_number >= total_chunks || len != expected {
            return Err(FragmentError::Malformed(
                "piece number or length outside the group",
            ));
        }
        self.expire(now);
        if !self.groups.contains_key(&h.group) {
            if self.groups.len() >= self.limits.max_groups {
                return Err(FragmentError::LimitExceeded(format!(
                    "more than {} groups at the same time",
                    self.limits.max_groups
                )));
            }
            let reserved = self.reserved_bytes();
            if reserved + total_bytes > self.limits.max_bytes_per_connection {
                return Err(FragmentError::LimitExceeded(format!(
                    "{} bytes of assembly against a limit of {} per connection",
                    reserved + total_bytes,
                    self.limits.max_bytes_per_connection
                )));
            }
            self.groups.insert(
                h.group,
                Group {
                    data: vec![0; total_bytes],
                    received: vec![0; (total_chunks as usize).div_ceil(64)],
                    received_count: 0,
                    total_bits: h.total_bits,
                    chunk_byte_size: h.chunk_byte_size,
                    total_chunks,
                    last_received: now,
                },
            );
        }
        let g = self
            .groups
            .get_mut(&h.group)
            .expect("group has just been added");
        if g.total_bits != h.total_bits
            || g.chunk_byte_size != h.chunk_byte_size
            || g.total_chunks != total_chunks
        {
            return Err(FragmentError::Malformed("piece does not match the group"));
        }
        let (word, bit) = ((h.chunk_number / 64) as usize, h.chunk_number % 64);
        if g.received[word] & (1 << bit) != 0 {
            return Ok(None); // repeated piece
        }
        g.received[word] |= 1 << bit;
        g.received_count += 1;
        g.last_received = now;
        let offset = h.chunk_number as usize * h.chunk_byte_size as usize;
        g.data[offset..offset + len].copy_from_slice(&payload[ptr..]);
        if g.received_count == g.total_chunks {
            let g = self.groups.remove(&h.group).expect("group exists");
            return Ok(Some((g.data, g.total_bits as usize)));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chunks(group: u32, msg: &[u8], mtu: usize) -> Vec<Vec<u8>> {
        let size = best_chunk_size(group, msg.len(), mtu);
        msg.chunks(size)
            .enumerate()
            .map(|(i, c)| {
                let mut v = Vec::new();
                FragmentHeader {
                    group,
                    total_bits: (msg.len() * 8) as u32,
                    chunk_byte_size: size as u32,
                    chunk_number: i as u32,
                }
                .write(&mut v);
                v.extend_from_slice(c);
                v
            })
            .collect()
    }

    #[test]
    fn chunk_sizes_match_reference_server() {
        // At MTU 700 the pieces are 687 bytes (string table, group 1) and 684 (string package, 1.22 MB).
        assert_eq!(best_chunk_size(1, 1527, 700), 687);
        assert_eq!(best_chunk_size(2, 1_220_615, 700), 684);
    }

    #[test]
    fn reassembles_out_of_order_with_duplicates() {
        let msg: Vec<u8> = (0..5000u32).map(|i| i as u8).collect();
        let mut parts = chunks(7, &msg, 700);
        parts.reverse();
        let dup = parts[2].clone();
        parts.insert(3, dup);
        let mut a = FragmentAssembler::new(ReassemblyLimits::default());
        let mut done = None;
        for p in &parts {
            if let Some(r) = a.receive(0.0, p).unwrap() {
                assert!(done.is_none());
                done = Some(r);
            }
        }
        assert_eq!(done, Some((msg, 40000)));
        assert_eq!(a.group_count(), 0);
    }

    #[test]
    fn rejects_inconsistent_and_short_chunks() {
        let msg = vec![1u8; 2000];
        let parts = chunks(3, &msg, 700);
        let mut a = FragmentAssembler::new(ReassemblyLimits::default());
        let mut short = parts[0].clone();
        short.pop();
        assert!(matches!(
            a.receive(0.0, &short),
            Err(FragmentError::Malformed(_))
        ));
        assert!(matches!(
            a.receive(0.0, &[0x80]),
            Err(FragmentError::Malformed(_))
        ));
    }

    #[test]
    fn group_limits_are_errors() {
        let limits = ReassemblyLimits {
            max_group_bytes: 10_000,
            max_groups: 2,
            max_bytes_per_connection: 15_000,
            group_timeout: 30.0,
        };
        let mut a = FragmentAssembler::new(limits);
        let first = |group: u32, total: u32| {
            let mut v = Vec::new();
            FragmentHeader {
                group,
                total_bits: total * 8,
                chunk_byte_size: 600,
                chunk_number: 0,
            }
            .write(&mut v);
            v.extend_from_slice(&[0; 600]);
            v
        };
        let big = first(1, 20_000);
        assert!(matches!(
            a.receive(0.0, &big),
            Err(FragmentError::LimitExceeded(_))
        ));
        a.receive(0.0, &first(1, 8000)).unwrap();
        let too_much = first(2, 8000);
        assert!(matches!(
            a.receive(0.0, &too_much),
            Err(FragmentError::LimitExceeded(_))
        ));
        a.receive(0.0, &first(2, 1000)).unwrap();
        assert!(matches!(
            a.receive(0.0, &first(3, 1000)),
            Err(FragmentError::LimitExceeded(_))
        ));
        assert!(a.reserved_bytes() <= 15_000);
        // The timeout releases memory.
        a.expire(31.0);
        assert_eq!(a.reserved_bytes(), 0);
    }
}
