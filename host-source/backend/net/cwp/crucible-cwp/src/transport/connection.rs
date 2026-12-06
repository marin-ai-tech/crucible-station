use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::ops::Range;

use crate::packet::{DATA_HEADER_BYTES, MAX_DATAGRAM_BYTES, PacketHeader};
use crate::schema::Channel;

use super::{
    DataPacket, DataPacketError, FRAGMENT_BYTES, Fragment, Frame, MAX_MESSAGE_BYTES, Message,
    RELIABLE_WINDOW, Reassembler, ReassemblyError, ReassemblyLimits, ReceiveOutcome,
};

const CHANNELS: [Channel; 3] = [
    Channel::UnreliableSequenced,
    Channel::ReliableOrdered,
    Channel::ReliableUnordered,
];
const UNRELIABLE: usize = Channel::UnreliableSequenced as usize;
/// Unstarted unreliable messages beyond one send pass of the server (16 datagrams
/// of one fragment) are displaced by a new one: the receiver of a sequenced channel will
/// drop the old message anyway as soon as it receives a frame of the new one.
const UNRELIABLE_BACKLOG_BYTES: usize = 16 * FRAGMENT_BYTES;
const SENT_HISTORY: usize = 64;
const HALF_RANGE: u16 = 1 << 15;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ConnectionLimits {
    /// The total quota of outgoing frames of all channels, including those waiting for acknowledgement.
    /// When space runs out, unstarted unreliable messages are displaced first.
    pub max_queued_frames: usize,
    pub max_queued_bytes: usize,
    /// For reliable groups, space for all their fragments is reserved at once.
    pub reassembly: ReassemblyLimits,
}

impl Default for ConnectionLimits {
    fn default() -> Self {
        Self {
            max_queued_frames: 2048,
            max_queued_bytes: 2 * 1024 * 1024,
            reassembly: ReassemblyLimits::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueError {
    Closed,
    MessageTooLarge,
    QueueFull,
    SequenceExhausted,
}

impl fmt::Display for QueueError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Closed => "the CWP connection is closed",
            Self::MessageTooLarge => "the CWP message exceeds the allowed size",
            Self::QueueFull => "the CWP outgoing queue is full",
            Self::SequenceExhausted => "the CWP outgoing frame numbers are exhausted",
        })
    }
}

impl std::error::Error for QueueError {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReceiveError {
    Closed,
    Packet(DataPacketError),
    WrongConnection { expected: u32, actual: u32 },
    Reassembly(ReassemblyError),
}

impl fmt::Display for ReceiveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("the CWP connection is closed"),
            Self::Packet(error) => write!(f, "{error}"),
            Self::WrongConnection { expected, actual } => {
                write!(
                    f,
                    "the CWP packet is addressed to connection {actual}, expected {expected}"
                )
            }
            Self::Reassembly(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ReceiveError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Packet(error) => Some(error),
            Self::Reassembly(error) => Some(error),
            _ => None,
        }
    }
}

/// State of the DATA transport after the connection is assigned.
///
/// The time in `poll_send` and `receive` is given by the caller in monotonic milliseconds.
/// The socket, the sender address check and parameter negotiation are one level above.
pub struct Connection {
    id: u32,
    limits: ConnectionLimits,
    next_packet: u16,
    next_unreliable: u16,
    next_reliable: [u64; 2],
    next_channel: usize,
    outgoing: [VecDeque<Outgoing>; 3],
    queued_bytes: usize,
    evicted_frames: u64,
    sent: Vec<Option<SentPacket>>,
    smoothed_rtt_ms: f64,
    received: PacketAcks,
    ack_due: bool,
    reassembler: Reassembler,
    ordered_next: u16,
    // Ready messages before the skip. Their total frame count is limited by RELIABLE_WINDOW.
    ordered_ready: BTreeMap<u16, Message>,
    closed: bool,
}

impl Connection {
    pub fn new(id: u32, limits: ConnectionLimits) -> Self {
        Self {
            id,
            limits,
            // An empty acknowledgement has ack=0 and ack_bits=0. For outgoing packets
            // we reserve number 0 so that an empty acknowledgement does not remove frames from the queue.
            next_packet: 1,
            next_unreliable: 0,
            next_reliable: [0; 2],
            next_channel: 0,
            outgoing: std::array::from_fn(|_| VecDeque::new()),
            queued_bytes: 0,
            evicted_frames: 0,
            sent: (0..SENT_HISTORY).map(|_| None).collect(),
            smoothed_rtt_ms: 100.0,
            received: PacketAcks::default(),
            ack_due: false,
            reassembler: Reassembler::for_connection(limits.reassembly),
            ordered_next: 0,
            ordered_ready: BTreeMap::new(),
            closed: false,
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed
    }

    pub fn queued_frames(&self) -> usize {
        self.outgoing.iter().map(VecDeque::len).sum()
    }

    pub fn queued_bytes(&self) -> usize {
        self.queued_bytes
    }

    pub fn ack_due(&self) -> bool {
        self.ack_due
    }

    /// Unreliable frames displaced from the queue before sending.
    pub fn evicted_frames(&self) -> u64 {
        self.evicted_frames
    }

    /// Queues a message. The oldest unreliable messages that have not started sending
    /// are displaced for it: when the quota runs short and, for a new unreliable
    /// message, beyond one send pass. Reliable frames are not displaced.
    pub fn enqueue(&mut self, channel: Channel, bytes: &[u8]) -> Result<(), QueueError> {
        if self.closed {
            return Err(QueueError::Closed);
        }
        if bytes.len() > MAX_MESSAGE_BYTES {
            return Err(QueueError::MessageTooLarge);
        }
        let count = bytes.len().div_ceil(FRAGMENT_BYTES).max(1);
        let lane = channel as usize;
        let reliable = channel != Channel::UnreliableSequenced;
        let superseded = self
            .superseded(reliable, count, bytes.len())
            .ok_or(QueueError::QueueFull)?;

        let base = if reliable {
            let next = &mut self.next_reliable[lane - 1];
            let base = *next;
            *next = next
                .checked_add(count as u64)
                .ok_or(QueueError::SequenceExhausted)?;
            base
        } else {
            let id = self.next_unreliable;
            self.next_unreliable = id.wrapping_add(1);
            u64::from(id)
        };
        self.evicted_frames += superseded.len() as u64;
        for frame in self.outgoing[UNRELIABLE].drain(superseded) {
            self.queued_bytes -= frame.bytes.len();
        }
        for index in 0..count {
            let offset = index * FRAGMENT_BYTES;
            let end = (offset + FRAGMENT_BYTES).min(bytes.len());
            self.outgoing[lane].push_back(Outgoing {
                serial: if reliable { base + index as u64 } else { base },
                fragment: (count > 1).then_some(Fragment {
                    index: index as u8,
                    count: count as u8,
                }),
                bytes: bytes[offset..end].to_vec(),
                sent_at: None,
                acked: false,
            });
        }
        self.queued_bytes += bytes.len();
        Ok(())
    }

    /// Finds the oldest unstarted messages in the unreliable lane that must be displaced
    /// for a new one. `None` means there will not be enough space even after displacement; the queue is unchanged.
    fn superseded(&self, reliable: bool, frames: usize, bytes: usize) -> Option<Range<usize>> {
        let lane = &self.outgoing[UNRELIABLE];
        // The rest of a started message is sent in full: otherwise, under long overload
        // the client would not assemble a single large snapshot.
        let start = lane
            .front()
            .filter(|front| front.fragment.is_some_and(|fragment| fragment.index > 0))
            .map_or(0, |front| {
                lane.iter()
                    .take_while(|frame| frame.serial == front.serial)
                    .count()
            });
        let mut free_frames = self.limits.max_queued_frames - self.queued_frames();
        let mut free_bytes = self.limits.max_queued_bytes - self.queued_bytes;
        let mut backlog: usize = lane.range(start..).map(|frame| frame.bytes.len()).sum();
        let mut end = start;
        loop {
            let fits = frames <= free_frames && bytes <= free_bytes;
            if fits && (reliable || backlog + bytes <= UNRELIABLE_BACKLOG_BYTES) {
                return Some(start..end);
            }
            let Some(oldest) = lane.get(end) else {
                return fits.then_some(start..end);
            };
            let serial = oldest.serial;
            for frame in lane.range(end..).take_while(|frame| frame.serial == serial) {
                end += 1;
                free_frames += 1;
                free_bytes += frame.bytes.len();
                backlog -= frame.bytes.len();
            }
        }
    }

    /// Issues one datagram, including an empty acknowledgement if the queue is not ready yet.
    pub fn poll_send(&mut self, now_ms: u64) -> Option<Vec<u8>> {
        if self.closed {
            return None;
        }
        let header = self.next_header();
        let rto_ms = (self.smoothed_rtt_ms * 1.5 + 10.0).clamp(30.0, 1000.0) as u64;
        let mut packet = Vec::new();
        let mut references = Vec::new();
        for offset in 0..CHANNELS.len() {
            let lane = (self.next_channel + offset) % CHANNELS.len();
            let channel = CHANNELS[lane];
            let queue = &mut self.outgoing[lane];
            if channel == Channel::UnreliableSequenced {
                while let Some(outgoing) = queue.front() {
                    if !append(&header, outgoing.as_frame(channel), &mut packet) {
                        break;
                    }
                    self.queued_bytes -= queue.pop_front().expect("the frame exists").bytes.len();
                }
                continue;
            }

            for outgoing in queue.iter_mut().take(RELIABLE_WINDOW) {
                if outgoing.acked
                    || outgoing
                        .sent_at
                        .is_some_and(|sent| now_ms.saturating_sub(sent) < rto_ms)
                {
                    continue;
                }
                if !append(&header, outgoing.as_frame(channel), &mut packet) {
                    continue;
                }
                outgoing.sent_at = Some(now_ms);
                references.push(SentFrame {
                    lane,
                    serial: outgoing.serial,
                });
            }
        }

        if packet.is_empty() {
            if !self.ack_due {
                return None;
            }
            packet.extend_from_slice(&header.encode());
        }
        if !references.is_empty() {
            self.sent[usize::from(header.sequence) % SENT_HISTORY] = Some(SentPacket {
                sequence: header.sequence,
                sent_at: now_ms,
                references,
            });
        }
        self.packet_sent();
        self.next_channel = (self.next_channel + 1) % CHANNELS.len();
        Some(packet)
    }

    // The protocol already allows DATA without frames. We use the same header for keepalive.
    pub(crate) fn keepalive(&mut self) -> [u8; DATA_HEADER_BYTES] {
        let bytes = self.next_header().encode();
        self.packet_sent();
        bytes
    }

    fn next_header(&self) -> PacketHeader {
        PacketHeader {
            connection_id: self.id,
            sequence: self.next_packet,
            ack: self.received.latest.unwrap_or(0),
            ack_bits: self.received.bits,
        }
    }

    fn packet_sent(&mut self) {
        self.next_packet = self.next_packet.wrapping_add(1).max(1);
        self.ack_due = false;
    }

    /// The datagram structure is checked before handling. The reassembler quota delays
    /// the acknowledgement of reliable frames so that the sender repeats them after the RTO.
    pub fn receive(&mut self, now_ms: u64, bytes: &[u8]) -> Result<Vec<Message>, ReceiveError> {
        if self.closed {
            return Err(ReceiveError::Closed);
        }
        let packet = DataPacket::decode(bytes).map_err(ReceiveError::Packet)?;
        let header = packet.header;
        if header.connection_id != self.id {
            return Err(ReceiveError::WrongConnection {
                expected: self.id,
                actual: header.connection_id,
            });
        }
        let reliable = packet
            .frames()
            .any(|frame| frame.channel() != Channel::UnreliableSequenced);
        let mut delivered = Vec::new();
        let mut accepted = true;
        if !self.received.contains(header.sequence) {
            for frame in packet.frames() {
                match self.receive_frame(frame, &mut delivered) {
                    Ok(FrameAdmission::Accepted) => {}
                    Ok(FrameAdmission::Backpressure) => {
                        if frame.channel() != Channel::UnreliableSequenced {
                            accepted = false;
                        }
                    }
                    Err(error) => {
                        // With a broken message structure this session cannot continue.
                        // Messages already assembled from the datagram are not passed to the simulation.
                        self.closed = true;
                        return Err(ReceiveError::Reassembly(error));
                    }
                }
            }
        }
        if accepted {
            self.received.record(header.sequence);
            self.ack_due |= reliable;
        }
        self.apply_ack(header.ack, now_ms);
        for bit in 0..32u16 {
            if header.ack_bits & (1 << bit) != 0 {
                self.apply_ack(header.ack.wrapping_sub(bit + 1), now_ms);
            }
        }
        Ok(delivered)
    }

    fn receive_frame(
        &mut self,
        frame: Frame<'_>,
        delivered: &mut Vec<Message>,
    ) -> Result<FrameAdmission, ReassemblyError> {
        if frame.channel() == Channel::ReliableOrdered {
            let (id, count) = frame.fragment().map_or((frame.id(), 1), |fragment| {
                (
                    frame.id().wrapping_sub(u16::from(fragment.index)),
                    u16::from(fragment.count),
                )
            });
            let ahead = id.wrapping_sub(self.ordered_next);
            if ahead > HALF_RANGE {
                if self.ordered_next.wrapping_sub(id) < count {
                    return Err(ReassemblyError::ConflictingFragments);
                }
                return Ok(FrameAdmission::Accepted);
            }
            if usize::from(ahead) + usize::from(count) > RELIABLE_WINDOW {
                return Ok(FrameAdmission::Backpressure);
            }
        }

        let mut outcome = self.reassembler.push(frame);
        if frame.channel() != Channel::UnreliableSequenced
            && matches!(
                outcome,
                Err(ReassemblyError::PendingMessageLimit | ReassemblyError::PendingByteLimit)
            )
            && self.reassembler.discard_unreliable()
        {
            outcome = self.reassembler.push(frame);
        }
        match outcome {
            Ok(ReceiveOutcome::Delivered(message))
                if message.channel == Channel::ReliableOrdered =>
            {
                self.ordered_ready.insert(message.id, message);
                while let Some(ready) = self.ordered_ready.remove(&self.ordered_next) {
                    self.ordered_next =
                        self.ordered_next.wrapping_add(u16::from(ready.frame_count));
                    delivered.push(ready);
                }
            }
            Ok(ReceiveOutcome::Delivered(message)) => delivered.push(message),
            Ok(_) => {}
            Err(ReassemblyError::PendingMessageLimit | ReassemblyError::PendingByteLimit) => {
                return Ok(FrameAdmission::Backpressure);
            }
            Err(error) => return Err(error),
        }
        Ok(FrameAdmission::Accepted)
    }

    fn apply_ack(&mut self, sequence: u16, now_ms: u64) {
        if sequence == 0 {
            return;
        }
        let slot = &mut self.sent[usize::from(sequence) % SENT_HISTORY];
        if slot
            .as_ref()
            .is_none_or(|packet| packet.sequence != sequence)
        {
            return;
        }
        let packet = slot.take().expect("the number match was checked");
        let rtt = now_ms.saturating_sub(packet.sent_at) as f64;
        self.smoothed_rtt_ms = self.smoothed_rtt_ms * 0.875 + rtt * 0.125;
        for reference in packet.references {
            let queue = &mut self.outgoing[reference.lane];
            let Some(first) = queue.front() else { continue };
            let Some(index) = reference
                .serial
                .checked_sub(first.serial)
                .and_then(|difference| usize::try_from(difference).ok())
            else {
                continue;
            };
            if let Some(frame) = queue.get_mut(index) {
                frame.acked = true;
            }
        }
        for queue in &mut self.outgoing[1..] {
            while queue.front().is_some_and(|frame| frame.acked) {
                self.queued_bytes -= queue.pop_front().expect("the frame exists").bytes.len();
            }
        }
    }
}

fn append(header: &PacketHeader, frame: Frame<'_>, packet: &mut Vec<u8>) -> bool {
    if frame.encoded_len() + packet.len().max(DATA_HEADER_BYTES) > MAX_DATAGRAM_BYTES {
        return false;
    }
    if packet.is_empty() {
        packet.extend_from_slice(&header.encode());
    }
    frame.encode_into(packet);
    true
}

enum FrameAdmission {
    Accepted,
    Backpressure,
}

struct Outgoing {
    serial: u64,
    fragment: Option<Fragment>,
    bytes: Vec<u8>,
    sent_at: Option<u64>,
    acked: bool,
}

impl Outgoing {
    fn as_frame(&self, channel: Channel) -> Frame<'_> {
        Frame::new(channel, self.serial as u16, self.fragment, &self.bytes)
            .expect("the outgoing frame was built from a checked split")
    }
}

struct SentFrame {
    lane: usize,
    // An absolute number rules out acknowledging a new frame with the same u16 after wrap-around.
    serial: u64,
}

struct SentPacket {
    sequence: u16,
    sent_at: u64,
    references: Vec<SentFrame>,
}

#[derive(Default)]
struct PacketAcks {
    latest: Option<u16>,
    bits: u32,
}

impl PacketAcks {
    fn contains(&self, sequence: u16) -> bool {
        self.latest
            .is_some_and(|latest| match latest.wrapping_sub(sequence) {
                0 => true,
                back @ 1..=32 => self.bits & (1 << (back - 1)) != 0,
                _ => false,
            })
    }

    fn record(&mut self, sequence: u16) {
        let Some(latest) = self.latest else {
            self.latest = Some(sequence);
            return;
        };
        match sequence.wrapping_sub(latest) {
            forward @ 1..=31 => {
                self.bits = (self.bits << forward) | (1 << (forward - 1));
                self.latest = Some(sequence);
            }
            32 => {
                self.bits = 1 << 31;
                self.latest = Some(sequence);
            }
            33..HALF_RANGE => {
                self.bits = 0;
                self.latest = Some(sequence);
            }
            _ => {
                let back = latest.wrapping_sub(sequence);
                if (1..=32).contains(&back) {
                    self.bits |= 1 << (back - 1);
                }
            }
        }
    }
}
