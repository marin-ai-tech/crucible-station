use std::collections::BTreeMap;
use std::fmt;

use crate::schema::Channel;

use super::frame::{FRAGMENT_BYTES, Fragment, Frame, MAX_MESSAGE_BYTES};

/// The frame ID window on each reliable channel. It matches the sender window.
pub const RELIABLE_WINDOW: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReassemblyLimits {
    pub max_message_bytes: usize,
    pub max_pending_messages: usize,
    /// The total size of stored fragments. The number of fragment tables is limited separately.
    pub max_pending_bytes: usize,
}

impl Default for ReassemblyLimits {
    fn default() -> Self {
        Self {
            max_message_bytes: MAX_MESSAGE_BYTES,
            max_pending_messages: 64,
            max_pending_bytes: 4 * 1024 * 1024,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Message {
    pub channel: Channel,
    /// For a reliable message this is the ID of the first frame.
    pub id: u16,
    pub frame_count: u8,
    pub bytes: Vec<u8>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum ReceiveOutcome {
    Pending,
    Delivered(Message),
    Duplicate,
    Stale,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReassemblyError {
    MessageTooLarge,
    PendingMessageLimit,
    PendingByteLimit,
    ConflictingFragments,
}

impl fmt::Display for ReassemblyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MessageTooLarge => "the CWP message exceeds the allowed size",
            Self::PendingMessageLimit => "the limit of unfinished CWP messages is exceeded",
            Self::PendingByteLimit => "the CWP fragment buffer limit is exceeded",
            Self::ConflictingFragments => "the metadata or content of CWP fragments conflict",
        })
    }
}

impl std::error::Error for ReassemblyError {}

/// A reassembler for one connection. Reliable messages are issued when assembly completes.
pub struct Reassembler {
    limits: ReassemblyLimits,
    reserve_reliable: bool,
    streams: [BTreeMap<u16, Pending>; 3],
    reliable: [ReliableWindow; 2],
    last_unreliable: Option<u16>,
    pending_bytes: usize,
    quota_bytes: usize,
}

impl Reassembler {
    pub fn new(limits: ReassemblyLimits) -> Self {
        Self::with_reservations(limits, false)
    }

    pub(super) fn for_connection(limits: ReassemblyLimits) -> Self {
        Self::with_reservations(limits, true)
    }

    fn with_reservations(limits: ReassemblyLimits, reserve_reliable: bool) -> Self {
        Self {
            limits,
            reserve_reliable,
            streams: std::array::from_fn(|_| BTreeMap::new()),
            reliable: std::array::from_fn(|_| ReliableWindow::new()),
            last_unreliable: None,
            pending_bytes: 0,
            quota_bytes: 0,
        }
    }

    pub fn pending_messages(&self) -> usize {
        self.streams.iter().map(BTreeMap::len).sum()
    }

    pub fn pending_bytes(&self) -> usize {
        self.pending_bytes
    }

    /// Removes an unfinished message by its base ID, for example on a connection timeout.
    pub fn discard(&mut self, channel: Channel, id: u16) -> bool {
        let Some(stream) = self.streams[channel as usize].remove(&id) else {
            return false;
        };
        self.pending_bytes -= stream.bytes;
        self.quota_bytes -= stream.quota_bytes;
        true
    }

    pub(super) fn discard_unreliable(&mut self) -> bool {
        let streams = &self.streams[Channel::UnreliableSequenced as usize];
        streams
            .first_key_value()
            .map(|(&id, _)| id)
            .is_some_and(|id| self.discard(Channel::UnreliableSequenced, id))
    }

    pub fn push(&mut self, frame: Frame<'_>) -> Result<ReceiveOutcome, ReassemblyError> {
        let channel = frame.channel();
        let span = Span::for_frame(frame);
        let index = usize::from(frame.fragment().map_or(0, |fragment| fragment.index));
        let reserve = self.reserve_reliable
            && channel != Channel::UnreliableSequenced
            && frame.fragment().is_some();
        let max_bytes = if reserve {
            self.limits
                .max_message_bytes
                .min(self.limits.max_pending_bytes)
        } else {
            self.limits.max_message_bytes
        };
        if minimum_message_length(frame) > max_bytes {
            return Err(ReassemblyError::MessageTooLarge);
        }
        let streams = &self.streams[channel as usize];
        let replaced = if channel == Channel::UnreliableSequenced {
            if let Some(latest) = self.last_unreliable {
                if span.id == latest {
                    return Ok(ReceiveOutcome::Duplicate);
                }
                if !after(span.id, latest) {
                    return Ok(ReceiveOutcome::Stale);
                }
            }
            match streams.first_key_value() {
                Some((&pending, _)) if pending != span.id => {
                    if !after(span.id, pending) {
                        return Ok(ReceiveOutcome::Stale);
                    }
                    Some(pending)
                }
                _ => None,
            }
        } else {
            let window = &self.reliable[channel as usize - 1];
            if span.ids().any(|id| window.stale(id)) {
                return Ok(ReceiveOutcome::Stale);
            }
            if let Some(delivered) = span.ids().find_map(|id| window.get(id)) {
                return if delivered == span {
                    Ok(ReceiveOutcome::Duplicate)
                } else {
                    Err(ReassemblyError::ConflictingFragments)
                };
            }
            if streams
                .values()
                .any(|stream| stream.span.id != span.id && stream.span.overlaps(span))
            {
                return Err(ReassemblyError::ConflictingFragments);
            }
            None
        };

        let existing = streams.get(&span.id);
        if let Some(stream) = existing {
            if stream.span.count != span.count {
                return Err(ReassemblyError::ConflictingFragments);
            }
            if let Some(bytes) = &stream.parts[index] {
                return if bytes.as_slice() == frame.bytes() {
                    Ok(ReceiveOutcome::Duplicate)
                } else {
                    Err(ReassemblyError::ConflictingFragments)
                };
            }
        }
        if frame.fragment().is_none() {
            self.drop_replaced(channel, replaced);
            return Ok(self.deliver(channel, span, frame.bytes().to_vec()));
        }

        let remaining_streams = self.pending_messages() - replaced.is_some() as usize;
        if existing.is_none() && remaining_streams >= self.limits.max_pending_messages {
            return Err(ReassemblyError::PendingMessageLimit);
        }
        // When a reliable fragment is acknowledged, we promise to keep it until assembly.
        // A reserve for the whole group lets us accept the rest of it even when the buffer is full.
        let added = if reserve {
            if existing.is_some() {
                0
            } else {
                (usize::from(span.count) * FRAGMENT_BYTES).min(max_bytes)
            }
        } else {
            frame.bytes().len()
        };
        let released = replaced.map_or(0, |id| streams[&id].quota_bytes);
        let total = (self.quota_bytes - released)
            .checked_add(added)
            .filter(|&bytes| bytes <= self.limits.max_pending_bytes)
            .ok_or(ReassemblyError::PendingByteLimit)?;

        self.drop_replaced(channel, replaced);
        let streams = &mut self.streams[channel as usize];
        let stream = streams.entry(span.id).or_insert_with(|| Pending::new(span));
        stream.parts[index] = Some(frame.bytes().to_vec());
        stream.bytes += frame.bytes().len();
        stream.quota_bytes += added;
        stream.received += 1;
        self.pending_bytes += frame.bytes().len();
        self.quota_bytes = total;
        if stream.received != span.count {
            return Ok(ReceiveOutcome::Pending);
        }

        let complete = streams
            .remove(&span.id)
            .expect("the message was just assembled");
        self.pending_bytes -= complete.bytes;
        self.quota_bytes -= complete.quota_bytes;
        let mut bytes = Vec::with_capacity(complete.bytes);
        for part in complete.parts.into_iter().flatten() {
            bytes.extend(part);
        }
        Ok(self.deliver(channel, span, bytes))
    }

    fn drop_replaced(&mut self, channel: Channel, replaced: Option<u16>) {
        if let Some(id) = replaced {
            self.discard(channel, id);
        }
    }

    fn deliver(&mut self, channel: Channel, span: Span, bytes: Vec<u8>) -> ReceiveOutcome {
        if channel == Channel::UnreliableSequenced {
            self.last_unreliable = Some(span.id);
        } else {
            let window = &mut self.reliable[channel as usize - 1];
            window.record(span);
            self.streams[channel as usize].retain(|_, stream| {
                if stream.span.ids().any(|id| window.stale(id)) {
                    self.pending_bytes -= stream.bytes;
                    self.quota_bytes -= stream.quota_bytes;
                    false
                } else {
                    true
                }
            });
        }
        ReceiveOutcome::Delivered(Message {
            channel,
            id: span.id,
            frame_count: span.count,
            bytes,
        })
    }
}

fn minimum_message_length(frame: Frame<'_>) -> usize {
    let Some(Fragment { index, count }) = frame.fragment() else {
        return frame.bytes().len();
    };
    let last_length = if index + 1 == count {
        frame.bytes().len()
    } else {
        1
    };
    usize::from(count - 1) * FRAGMENT_BYTES + last_length
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    id: u16,
    count: u8,
}

impl Span {
    fn for_frame(frame: Frame<'_>) -> Self {
        let fragment = frame.fragment().unwrap_or(Fragment { index: 0, count: 1 });
        // Unreliable fragments share one ID, reliable ones occupy a range of IDs.
        let id = if frame.channel() == Channel::UnreliableSequenced {
            frame.id()
        } else {
            frame.id().wrapping_sub(u16::from(fragment.index))
        };
        Self {
            id,
            count: fragment.count,
        }
    }

    fn ids(self) -> impl Iterator<Item = u16> {
        (0..u16::from(self.count)).map(move |offset| self.id.wrapping_add(offset))
    }

    fn overlaps(self, other: Self) -> bool {
        self.id.wrapping_sub(other.id) < u16::from(other.count)
            || other.id.wrapping_sub(self.id) < u16::from(self.count)
    }
}

struct Pending {
    span: Span,
    parts: Vec<Option<Vec<u8>>>,
    received: u8,
    bytes: usize,
    quota_bytes: usize,
}

impl Pending {
    fn new(span: Span) -> Self {
        Self {
            span,
            parts: vec![None; usize::from(span.count)],
            received: 0,
            bytes: 0,
            quota_bytes: 0,
        }
    }
}

struct ReliableWindow {
    latest: Option<u16>,
    seen: [Option<Span>; RELIABLE_WINDOW],
}

impl ReliableWindow {
    fn new() -> Self {
        Self {
            latest: None,
            seen: [None; RELIABLE_WINDOW],
        }
    }

    fn stale(&self, id: u16) -> bool {
        self.latest.is_some_and(|latest| {
            !after(id, latest) && usize::from(latest.wrapping_sub(id)) >= RELIABLE_WINDOW
        })
    }

    fn get(&self, id: u16) -> Option<Span> {
        // A future ID may share a slot with the previous wrap of the window.
        let latest = self.latest?;
        if after(id, latest) || self.stale(id) {
            return None;
        }
        self.seen[usize::from(id) % RELIABLE_WINDOW]
    }

    fn record(&mut self, span: Span) {
        for id in span.ids() {
            match self.latest {
                Some(latest) if after(id, latest) => {
                    let distance = id.wrapping_sub(latest);
                    if usize::from(distance) >= RELIABLE_WINDOW {
                        self.seen.fill(None);
                    } else {
                        for offset in 1..=distance {
                            let index = usize::from(latest.wrapping_add(offset)) % RELIABLE_WINDOW;
                            self.seen[index] = None;
                        }
                    }
                    self.latest = Some(id);
                }
                None => self.latest = Some(id),
                _ => {}
            }
            self.seen[usize::from(id) % RELIABLE_WINDOW] = Some(span);
        }
    }
}

fn after(candidate: u16, previous: u16) -> bool {
    (1..0x8000).contains(&candidate.wrapping_sub(previous))
}
