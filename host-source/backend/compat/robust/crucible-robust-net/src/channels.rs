// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetSenderChannelBase.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetReliableSenderChannel.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetUnreliableSenderChannel.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetReliableOrderedReceiver.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetReliableUnorderedReceiver.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetUnreliableUnorderedReceiver.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetBitVector.cs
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

//! Send and receive channels.
//!
//! - Reliable sender: window of 64, a message is kept until it is acknowledged "in time"; it is resent after a delay
//!   of `25 ms + 2.1·RTT` and on a gap in the acknowledgements. A message with an early acknowledgement stays stored and
//!   is resent after the delay until the window reaches it, which is also how the C# server behaves.
//! - Unreliable sender: window of 128 with acknowledgements; free slots are counted modulo the window size,
//!   so this is not a hard limit. Unreliable messages are not resent.
//! - Receivers `ReliableOrdered` (holding back early messages), `ReliableUnordered`, `Unreliable`; every
//!   received message is acknowledged, including unreliable ones.

use std::collections::VecDeque;
use std::sync::Arc;

use crate::fragment::FragmentHeader;
use crate::protocol::{
    MessageHeader, NUM_SEQUENCE_NUMBERS, NetMessageType, relative_sequence_number,
};

/// Outgoing message or a piece of a fragmented message (`NetOutgoingMessage`).
#[derive(Clone, Debug)]
pub(crate) struct OutgoingMessage {
    pub message_type: NetMessageType,
    /// Data of the whole message (shared by the pieces).
    pub data: Arc<[u8]>,
    /// Length of this message or piece in bits.
    pub bit_length: usize,
    pub fragment: Option<FragmentHeader>,
}

impl OutgoingMessage {
    fn byte_length(&self) -> usize {
        self.bit_length.div_ceil(8)
    }

    /// Size on the wire (`GetEncodedSize`).
    pub fn encoded_size(&self) -> usize {
        crate::protocol::HEADER_BYTE_SIZE
            + self.fragment.map_or(0, |f| f.encoded_len())
            + self.byte_length()
    }

    /// Write the message with its header (`NetOutgoingMessage.Encode`).
    pub fn encode(&self, out: &mut Vec<u8>, sequence_number: u16) {
        let len = self.byte_length();
        match self.fragment {
            None => {
                MessageHeader {
                    message_type: self.message_type,
                    is_fragment: false,
                    sequence_number,
                    payload_bits: self.bit_length as u16,
                }
                .encode(out);
                out.extend_from_slice(&self.data[..len]);
            }
            Some(f) => {
                let mut hdr = Vec::with_capacity(8);
                f.write(&mut hdr);
                MessageHeader {
                    message_type: self.message_type,
                    is_fragment: true,
                    sequence_number,
                    payload_bits: (self.bit_length + hdr.len() * 8) as u16,
                }
                .encode(out);
                out.extend_from_slice(&hdr);
                let offset = f.chunk_number as usize * f.chunk_byte_size as usize;
                out.extend_from_slice(&self.data[offset..offset + len]);
            }
        }
    }
}

/// Where a channel puts messages for sending: `(message, number)`.
pub(crate) type SendSink<'a> = &'a mut dyn FnMut(&OutgoingMessage, u16);

/// Fixed-length bit vector (`NetBitVector`).
#[derive(Clone, Debug)]
pub(crate) struct BitVector(Vec<u64>);

impl BitVector {
    pub fn new(bits: usize) -> Self {
        Self(vec![0; bits.div_ceil(64)])
    }
    pub fn get(&self, i: usize) -> bool {
        self.0[i / 64] & (1 << (i % 64)) != 0
    }
    pub fn set(&mut self, i: usize, v: bool) {
        if v {
            self.0[i / 64] |= 1 << (i % 64);
        } else {
            self.0[i / 64] &= !(1 << (i % 64));
        }
    }
    pub fn clear(&mut self) {
        self.0.iter_mut().for_each(|w| *w = 0);
    }
}

const SEQ: u16 = NUM_SEQUENCE_NUMBERS;

/// Resend counters of the reliable sender.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResendCounters {
    /// Resends caused by the delay.
    pub by_delay: u64,
    /// Resends caused by a gap in the acknowledgements.
    pub by_hole: u64,
}

#[derive(Clone, Debug, Default)]
struct StoredMessage {
    message: Option<OutgoingMessage>,
    last_sent: f64,
    num_sent: u32,
    sequence_number: u16,
}

/// Reliable sender (`NetReliableSenderChannel`).
#[derive(Debug)]
pub(crate) struct ReliableSender {
    window_start: u16,
    window_size: u16,
    send_start: u16,
    any_stored_resends: bool,
    received_acks: BitVector,
    stored: Vec<StoredMessage>,
    queued: VecDeque<OutgoingMessage>,
    pub resend_delay: f64,
    pub resends: ResendCounters,
}

/// Result of queueing (`NetSendResult`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum NetSendResult {
    /// Will be sent on the next tick.
    Sent,
    /// The window is full, the message waits in the queue.
    Queued,
    /// Dropped (the unreliable channel window overflowed or the size was exceeded).
    Dropped,
}

/// An acknowledgement arrived for a message that has not been sent yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct UnsentAck;

impl ReliableSender {
    pub fn new(window_size: u16, resend_delay: f64) -> Self {
        Self {
            window_start: 0,
            window_size,
            send_start: 0,
            any_stored_resends: false,
            received_acks: BitVector::new(SEQ as usize),
            stored: vec![StoredMessage::default(); window_size as usize],
            queued: VecDeque::new(),
            resend_delay,
            resends: ResendCounters::default(),
        }
    }

    fn allowed_sends(&self) -> u16 {
        self.window_size - ((self.send_start + SEQ - self.window_start) % SEQ)
    }

    pub fn needs_send(&self) -> bool {
        !self.queued.is_empty() || self.any_stored_resends
    }

    /// Messages without an "in time" acknowledgement, plus those in the queue.
    pub fn unacked(&self) -> usize {
        self.stored.iter().filter(|s| s.message.is_some()).count() + self.queued.len()
    }

    pub fn reset(&mut self) {
        self.received_acks.clear();
        self.stored
            .iter_mut()
            .for_each(|s| *s = StoredMessage::default());
        self.any_stored_resends = false;
        self.queued.clear();
        self.window_start = 0;
        self.send_start = 0;
    }

    pub fn enqueue(&mut self, message: OutgoingMessage) -> NetSendResult {
        self.queued.push_back(message);
        if self.queued.len() <= usize::from(self.allowed_sends()) {
            NetSendResult::Sent
        } else {
            NetSendResult::Queued
        }
    }

    pub fn send_queued(&mut self, now: f64, sink: SendSink<'_>) {
        self.any_stored_resends = false;
        for s in &mut self.stored {
            let Some(m) = &s.message else { continue };
            self.any_stored_resends = true;
            if s.last_sent > 0.0 && now - s.last_sent > self.resend_delay {
                self.resends.by_delay += 1;
                sink(m, s.sequence_number);
                s.last_sent = now;
                s.num_sent += 1;
            }
        }
        let mut num = self.allowed_sends();
        while num > 0 {
            let Some(m) = self.queued.pop_front() else {
                break;
            };
            let seq = self.send_start;
            self.send_start = (self.send_start + 1) % SEQ;
            sink(&m, seq);
            let slot = &mut self.stored[usize::from(seq % self.window_size)];
            debug_assert!(slot.message.is_none());
            slot.num_sent += 1;
            slot.message = Some(m);
            slot.last_sent = now;
            slot.sequence_number = seq;
            self.any_stored_resends = true;
            num -= 1;
        }
    }

    fn destore(&mut self, now: f64, index: usize) -> bool {
        const THRESHOLD: f64 = 2.0;
        let s = std::mem::take(&mut self.stored[index]);
        s.num_sent == 1 && now - s.last_sent < THRESHOLD
    }

    /// Handle an acknowledgement. Returns `Ok(true)` if it should extend the connection timeout.
    pub fn receive_ack(
        &mut self,
        now: f64,
        seq: u16,
        sink: SendSink<'_>,
    ) -> Result<bool, UnsentAck> {
        let seq = seq % SEQ;
        let relate = relative_sequence_number(seq, self.window_start);
        if relate < 0 {
            return Ok(false); // late or repeated
        }
        let ws = self.window_size;
        if relate == 0 {
            self.received_acks
                .set(usize::from(self.window_start), false);
            let mut reset = self.destore(now, usize::from(self.window_start % ws));
            self.window_start = (self.window_start + 1) % SEQ;
            while self.received_acks.get(usize::from(self.window_start)) {
                self.received_acks
                    .set(usize::from(self.window_start), false);
                reset |= self.destore(now, usize::from(self.window_start % ws));
                self.window_start = (self.window_start + 1) % SEQ;
            }
            return Ok(reset);
        }
        // An early acknowledgement counts only if the message has already been sent.
        if relative_sequence_number(seq, self.send_start) >= 0 || relate >= i32::from(ws) {
            return Err(UnsentAck);
        }
        self.received_acks.set(usize::from(seq), true);
        // Resend everything unacknowledged below this number (a gap in the acknowledgements).
        let mut rnr = seq;
        loop {
            rnr = (rnr + SEQ - 1) % SEQ;
            if !self.received_acks.get(usize::from(rnr)) {
                let slot = &mut self.stored[usize::from(rnr % ws)];
                if slot.num_sent == 1
                    && let Some(m) = &slot.message
                    && now - slot.last_sent >= self.resend_delay * 0.35
                {
                    slot.last_sent = now;
                    slot.num_sent += 1;
                    self.resends.by_hole += 1;
                    sink(m, rnr);
                }
            }
            if rnr == self.window_start {
                break;
            }
        }
        Ok(false)
    }
}

/// Unreliable sender with a window and acknowledgements (`NetUnreliableSenderChannel`).
#[derive(Debug)]
pub(crate) struct UnreliableSender {
    window_start: u16,
    window_size: u16,
    send_start: u16,
    received_acks: BitVector,
    queued: VecDeque<OutgoingMessage>,
}

impl UnreliableSender {
    pub fn new(window_size: u16) -> Self {
        Self {
            window_start: 0,
            window_size,
            send_start: 0,
            received_acks: BitVector::new(SEQ as usize),
            queued: VecDeque::new(),
        }
    }

    /// Free slots are counted modulo the window size, as in Lidgren (a "sawtooth" limit).
    fn allowed_sends(&self) -> u16 {
        self.window_size - ((self.send_start + SEQ - self.window_start) % self.window_size)
    }

    pub fn needs_send(&self) -> bool {
        !self.queued.is_empty()
    }

    pub fn reset(&mut self) {
        self.received_acks.clear();
        self.queued.clear();
        self.window_start = 0;
        self.send_start = 0;
    }

    pub fn enqueue(&mut self, message: OutgoingMessage) -> NetSendResult {
        if self.queued.len() + 1 > usize::from(self.allowed_sends()) {
            return NetSendResult::Dropped;
        }
        self.queued.push_back(message);
        NetSendResult::Sent
    }

    pub fn send_queued(&mut self, sink: SendSink<'_>) {
        let mut num = self.allowed_sends();
        while num > 0 {
            let Some(m) = self.queued.pop_front() else {
                break;
            };
            let seq = self.send_start;
            self.send_start = (self.send_start + 1) % SEQ;
            sink(&m, seq);
            num -= 1;
        }
    }

    pub fn receive_ack(&mut self, seq: u16) {
        let seq = seq % SEQ;
        let relate = relative_sequence_number(seq, self.window_start);
        if relate < 0 {
            return;
        }
        if relate == 0 {
            self.received_acks
                .set(usize::from(self.window_start), false);
            self.window_start = (self.window_start + 1) % SEQ;
            return;
        }
        self.received_acks.set(usize::from(seq), true);
        while self.window_start != seq {
            self.received_acks
                .set(usize::from(self.window_start), false);
            self.window_start = (self.window_start + 1) % SEQ;
        }
    }
}

/// Channel sender.
#[derive(Debug)]
pub(crate) enum SenderChannel {
    Reliable(ReliableSender),
    Unreliable(UnreliableSender),
}

/// Lidgren message accepted by a channel (it may be a piece).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ReceivedMessage {
    pub message_type: NetMessageType,
    pub sequence_number: u16,
    pub is_fragment: bool,
    pub data: Vec<u8>,
    pub bit_length: usize,
}

/// Channel receiver.
#[derive(Debug)]
pub(crate) enum ReceiverChannel {
    /// `NetReliableOrderedReceiver`.
    ReliableOrdered {
        window_start: u16,
        window_size: u16,
        early: BitVector,
        withheld: Vec<Option<ReceivedMessage>>,
    },
    /// `NetReliableUnorderedReceiver`.
    ReliableUnordered {
        window_start: u16,
        window_size: u16,
        early: BitVector,
    },
    /// `NetUnreliableUnorderedReceiver`.
    Unreliable,
}

/// Receiver counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReceiveCounters {
    /// Dropped (repeats and out of window).
    pub dropped: u64,
    /// Held back until the gap is filled (`ReliableOrdered`).
    pub withheld: u64,
}

impl ReceiverChannel {
    pub fn reliable_ordered(window_size: u16) -> Self {
        Self::ReliableOrdered {
            window_start: 0,
            window_size,
            early: BitVector::new(window_size.into()),
            withheld: vec![None; window_size.into()],
        }
    }

    pub fn reliable_unordered(window_size: u16) -> Self {
        Self::ReliableUnordered {
            window_start: 0,
            window_size,
            early: BitVector::new(window_size.into()),
        }
    }

    /// Accept a message: the acknowledgement goes into `acks`, released messages go into `released`.
    pub fn receive(
        &mut self,
        msg: ReceivedMessage,
        acks: &mut VecDeque<(NetMessageType, u16)>,
        released: &mut Vec<ReceivedMessage>,
        counters: &mut ReceiveCounters,
    ) {
        let seq = msg.sequence_number % SEQ;
        match self {
            Self::Unreliable => {
                acks.push_back((msg.message_type, msg.sequence_number));
                released.push(msg);
            }
            Self::ReliableOrdered {
                window_start,
                window_size,
                early,
                withheld,
            } => {
                let relate = relative_sequence_number(seq, *window_start);
                acks.push_back((msg.message_type, msg.sequence_number));
                let ws = *window_size;
                if relate == 0 {
                    early.set(usize::from(*window_start % ws), false);
                    *window_start = (*window_start + 1) % SEQ;
                    released.push(msg);
                    let mut next = (seq + 1) % SEQ;
                    while early.get(usize::from(next % ws)) {
                        let slot = usize::from(next % ws);
                        if let Some(m) = withheld[slot].take() {
                            released.push(m);
                        }
                        early.set(usize::from(*window_start % ws), false);
                        *window_start = (*window_start + 1) % SEQ;
                        next = (next + 1) % SEQ;
                    }
                    return;
                }
                if relate < 0 || relate >= i32::from(ws) {
                    counters.dropped += 1;
                    return;
                }
                let slot = usize::from(seq % ws);
                if !early.get(slot) {
                    counters.withheld += 1;
                }
                early.set(slot, true);
                withheld[slot] = Some(msg);
            }
            Self::ReliableUnordered {
                window_start,
                window_size,
                early,
            } => {
                let relate = relative_sequence_number(seq, *window_start);
                acks.push_back((msg.message_type, msg.sequence_number));
                let ws = *window_size;
                if relate == 0 {
                    early.set(usize::from(*window_start % ws), false);
                    *window_start = (*window_start + 1) % SEQ;
                    released.push(msg);
                    let mut next = (seq + 1) % SEQ;
                    while early.get(usize::from(next % ws)) {
                        early.set(usize::from(*window_start % ws), false);
                        *window_start = (*window_start + 1) % SEQ;
                        next = (next + 1) % SEQ;
                    }
                    return;
                }
                if relate < 0 || relate >= i32::from(ws) {
                    counters.dropped += 1;
                    return;
                }
                let slot = usize::from(seq % ws);
                if early.get(slot) {
                    counters.dropped += 1;
                    return;
                }
                early.set(slot, true);
                released.push(msg);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(tp: u8) -> OutgoingMessage {
        OutgoingMessage {
            message_type: NetMessageType(tp),
            data: Arc::from(vec![1u8, 2, 3]),
            bit_length: 24,
            fragment: None,
        }
    }

    fn rmsg(tp: u8, seq: u16) -> ReceivedMessage {
        ReceivedMessage {
            message_type: NetMessageType(tp),
            sequence_number: seq,
            is_fragment: false,
            data: vec![seq as u8],
            bit_length: 8,
        }
    }

    #[test]
    fn reliable_window_is_64() {
        let mut s = ReliableSender::new(64, 0.1);
        for _ in 0..64 {
            assert_eq!(s.enqueue(msg(34)), NetSendResult::Sent);
        }
        assert_eq!(s.enqueue(msg(34)), NetSendResult::Queued);
        let mut sent = Vec::new();
        s.send_queued(1.0, &mut |_, seq| sent.push(seq));
        assert_eq!(sent.len(), 64);
        // Acknowledging the first one frees a slot for the 65th.
        assert!(s.receive_ack(1.01, 0, &mut |_, _| {}).unwrap());
        sent.clear();
        s.send_queued(1.02, &mut |_, seq| sent.push(seq));
        assert_eq!(sent, vec![64]);
    }

    #[test]
    fn resend_by_delay_and_by_hole() {
        let mut s = ReliableSender::new(64, 0.1);
        for _ in 0..3 {
            s.enqueue(msg(67));
        }
        s.send_queued(1.0, &mut |_, _| {});
        // Acknowledgement #2 before #0 and #1: a gap, so #0 and #1 are resent, but not right after sending.
        let mut resent = Vec::new();
        s.receive_ack(1.01, 2, &mut |_, seq| resent.push(seq))
            .unwrap();
        assert!(
            resent.is_empty(),
            "sent 10 ms ago, less than 0.35 of the delay"
        );
        s.receive_ack(1.05, 2, &mut |_, seq| resent.push(seq))
            .unwrap();
        resent.sort_unstable();
        assert_eq!(resent, vec![0, 1]);
        assert_eq!(s.resends.by_hole, 2);
        // After the delay all stored messages are resent, including the early-acknowledged #2 (as in C#).
        resent.clear();
        s.send_queued(1.3, &mut |_, seq| resent.push(seq));
        resent.sort_unstable();
        assert_eq!(resent, vec![0, 1, 2]);
        // Acknowledgements #0 and #1 move the window past the early #2.
        s.receive_ack(1.31, 0, &mut |_, _| {}).unwrap();
        s.receive_ack(1.31, 1, &mut |_, _| {}).unwrap();
        assert_eq!(s.unacked(), 0);
        assert_eq!(s.receive_ack(1.32, 10, &mut |_, _| {}), Err(UnsentAck));
    }

    #[test]
    fn sequence_numbers_wrap_at_1024() {
        let mut s = ReliableSender::new(64, 0.1);
        let mut last = Vec::new();
        for round in 0..20 {
            for _ in 0..60 {
                s.enqueue(msg(34));
            }
            let mut sent = Vec::new();
            s.send_queued(f64::from(round), &mut |_, seq| sent.push(seq));
            for &q in &sent {
                s.receive_ack(f64::from(round), q, &mut |_, _| {}).unwrap();
            }
            last = sent;
        }
        assert_eq!(*last.last().unwrap(), (20 * 60 - 1) % 1024);
    }

    #[test]
    fn unreliable_window_is_modulo() {
        let mut s = UnreliableSender::new(128);
        for _ in 0..127 {
            assert_eq!(s.enqueue(msg(1)), NetSendResult::Sent);
        }
        let mut n = 0;
        s.send_queued(&mut |_, _| n += 1);
        assert_eq!(n, 127);
        // 127 unacknowledged: one slot is free.
        assert_eq!(s.enqueue(msg(1)), NetSendResult::Sent);
        assert_eq!(s.enqueue(msg(1)), NetSendResult::Dropped);
        // Acknowledging the last one moves the window past all the skipped ones.
        s.receive_ack(126);
        for _ in 0..100 {
            s.enqueue(msg(1));
        }
    }

    #[test]
    fn ordered_receiver_withholds_and_releases_in_order() {
        let mut r = ReceiverChannel::reliable_ordered(64);
        let mut acks = VecDeque::new();
        let mut out = Vec::new();
        let mut c = ReceiveCounters::default();
        for seq in [2u16, 1, 1, 0, 0, 3] {
            r.receive(rmsg(67, seq), &mut acks, &mut out, &mut c);
        }
        let order: Vec<u16> = out.iter().map(|m| m.sequence_number).collect();
        assert_eq!(order, vec![0, 1, 2, 3]);
        assert_eq!(
            acks.len(),
            6,
            "every received message is acknowledged, including repeats"
        );
        assert_eq!(c.dropped, 1);
    }

    #[test]
    fn unordered_receiver_releases_early_once() {
        let mut r = ReceiverChannel::reliable_unordered(64);
        let mut acks = VecDeque::new();
        let mut out = Vec::new();
        let mut c = ReceiveCounters::default();
        for seq in [1u16, 1, 0, 2, 0, 1] {
            r.receive(rmsg(34, seq), &mut acks, &mut out, &mut c);
        }
        let order: Vec<u16> = out.iter().map(|m| m.sequence_number).collect();
        assert_eq!(order, vec![1, 0, 2]);
        assert_eq!(c.dropped, 3);
    }

    #[test]
    fn fragment_chunk_encoding() {
        let data: Arc<[u8]> = Arc::from(vec![9u8; 1527]);
        let chunk = OutgoingMessage {
            message_type: NetMessageType(67),
            data,
            bit_length: 687 * 8,
            fragment: Some(FragmentHeader {
                group: 1,
                total_bits: 12216,
                chunk_byte_size: 687,
                chunk_number: 0,
            }),
        };
        let mut out = Vec::new();
        chunk.encode(&mut out, 1);
        assert_eq!(out.len(), chunk.encoded_size());
        assert_eq!(out.len(), 698, "S2C datagrams are at most 700 bytes");
    }
}
