// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetConnection.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetConnection.Handshake.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetConnection.Latency.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetConnectionStatus.cs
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

//! Lidgren connection: handshake, ping/pong and the remote side's time,
//! timeout, acknowledgements, packing messages into datagrams no larger than the MTU, channels and fragment reassembly.
//!
//! The connection knows nothing about the socket: outgoing datagrams go into the [`Transmit`] queue, events go into the
//! peer's [`NetEvent`] queue ([`crate::NetPeer`]). Time is `f64` seconds since the peer started (like `NetTime.Now`); on the wire
//! it is sent as `float32`.

use std::collections::VecDeque;
use std::net::SocketAddr;

use crate::buffer::NetBuffer;
use crate::channels::{
    NetSendResult, OutgoingMessage, ReceiveCounters, ReceivedMessage, ReceiverChannel,
    ReliableSender, ResendCounters, SenderChannel, UnreliableSender,
};
use crate::config::NetPeerConfiguration;
use crate::fragment::{FragmentAssembler, FragmentError};
use crate::peer::{IncomingMessage, NetEvent, Transmit};
use crate::protocol::{
    HEADER_BYTE_SIZE, MessageHeader, NUM_TOTAL_CHANNELS, NetDeliveryMethod, NetMessageType,
    RELIABLE_WINDOW_SIZE, UNRELIABLE_WINDOW_SIZE,
};

/// Transport connection identifier, a core type (`crucible-players`; glossary: "`ConnectionId` is the
/// identifier of the current transport connection", issued by the adapter). The peer issues them in increasing order from 1 and
/// never reuses them.
pub use crucible_players::ConnectionId;

/// Connection status (`NetConnectionStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NetConnectionStatus {
    None,
    /// We sent `Connect`.
    InitiatedConnect,
    /// `Connect` received, the response has not been sent yet.
    ReceivedInitiation,
    /// Waiting for approval (not used in Robust).
    RespondedAwaitingApproval,
    /// `ConnectResponse` sent, waiting for `ConnectionEstablished`.
    RespondedConnect,
    Connected,
    Disconnecting,
    Disconnected,
}

/// Connection statistics.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ConnectionStatistics {
    pub sent_packets: u64,
    pub sent_bytes: u64,
    pub sent_messages: u64,
    pub received_packets: u64,
    pub received_bytes: u64,
    pub received_messages: u64,
    /// Resends of reliable messages (across all channels).
    pub resends: ResendCounters,
    /// Dropped and held back by the receivers.
    pub receive: ReceiveCounters,
    /// Memory used for fragment reassembly, in bytes.
    pub fragment_bytes_reserved: usize,
}

/// Snapshot of a connection for the application.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ConnectionInfo {
    pub remote: SocketAddr,
    pub status: NetConnectionStatus,
    /// Average RTT, in seconds; `None` until the first pong.
    pub average_roundtrip_time: Option<f64>,
    /// Offset of the remote side's time relative to ours, in seconds (`RemoteTimeOffset`).
    pub remote_time_offset: f64,
    pub statistics: ConnectionStatistics,
}

/// Peer queues that the connection writes to.
pub(crate) struct Ctx<'a> {
    pub config: &'a NetPeerConfiguration,
    pub unique_identifier: i64,
    pub transmits: &'a mut VecDeque<Transmit>,
    pub events: &'a mut VecDeque<NetEvent>,
}

/// Packs messages into datagrams no larger than the MTU (`m_sendBuffer`, `QueueSendMessage`).
struct PacketWriter {
    buf: Vec<u8>,
    messages: usize,
    mtu: usize,
    remote: SocketAddr,
    sent_packets: u64,
    sent_bytes: u64,
    sent_messages: u64,
}

impl PacketWriter {
    fn flush(&mut self, out: &mut VecDeque<Transmit>) {
        if self.buf.is_empty() {
            return;
        }
        self.sent_packets += 1;
        self.sent_bytes += self.buf.len() as u64;
        self.messages = 0;
        out.push_back(Transmit {
            destination: self.remote,
            payload: std::mem::take(&mut self.buf),
        });
    }

    fn queue(&mut self, m: &OutgoingMessage, seq: u16, out: &mut VecDeque<Transmit>) {
        if self.buf.len() + m.encoded_size() > self.mtu && self.messages > 0 {
            self.flush(out);
        }
        m.encode(&mut self.buf, seq);
        self.messages += 1;
        self.sent_messages += 1;
        if self.buf.len() > self.mtu {
            self.flush(out);
        }
    }

    /// A separate datagram holding a single service message (`SendLibrary`, `SendPing`, `SendPong`).
    fn send_library(
        &mut self,
        tp: NetMessageType,
        payload: &NetBuffer,
        out: &mut VecDeque<Transmit>,
    ) {
        let mut d = Vec::with_capacity(HEADER_BYTE_SIZE + payload.byte_length());
        MessageHeader {
            message_type: tp,
            is_fragment: false,
            sequence_number: 0,
            payload_bits: payload.bit_length() as u16,
        }
        .encode(&mut d);
        d.extend_from_slice(payload.data());
        self.sent_packets += 1;
        self.sent_bytes += d.len() as u64;
        self.sent_messages += 1;
        out.push_back(Transmit {
            destination: self.remote,
            payload: d,
        });
    }
}

/// Result of handling a handshake service message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HandshakeOutcome {
    Nothing,
    /// The connection is established: move it from handshakes to established connections.
    Accepted,
}

pub(crate) struct NetConnection {
    pub id: ConnectionId,
    pub remote: SocketAddr,
    pub status: NetConnectionStatus,
    outputted_status: NetConnectionStatus,
    initiator: bool,
    connect_requested: bool,
    disconnect_requested: bool,
    disconnect_send_bye: bool,
    disconnect_message: String,
    last_handshake_send_time: f64,
    handshake_attempts: u32,
    remote_unique_identifier: i64,
    sent_ping_number: u32,
    sent_ping_time: f64,
    average_rtt: f64,
    remote_time_offset: f64,
    timeout_deadline: f64,
    senders: Vec<Option<SenderChannel>>,
    receivers: Vec<Option<ReceiverChannel>>,
    outgoing_acks: VecDeque<(NetMessageType, u16)>,
    incoming_acks: VecDeque<(NetMessageType, u16)>,
    writer: PacketWriter,
    fragments: FragmentAssembler,
    receive_counters: ReceiveCounters,
    received_packets: u64,
    received_bytes: u64,
    received_messages: u64,
    released: Vec<ReceivedMessage>,
}

impl NetConnection {
    pub fn new(
        id: ConnectionId,
        remote: SocketAddr,
        config: &NetPeerConfiguration,
        initiator: bool,
    ) -> Self {
        Self {
            id,
            remote,
            status: NetConnectionStatus::None,
            outputted_status: NetConnectionStatus::None,
            initiator,
            connect_requested: initiator,
            disconnect_requested: false,
            disconnect_send_bye: false,
            disconnect_message: String::new(),
            last_handshake_send_time: 0.0,
            handshake_attempts: 0,
            remote_unique_identifier: 0,
            sent_ping_number: 0,
            sent_ping_time: 0.0,
            average_rtt: -1.0,
            remote_time_offset: 0.0,
            timeout_deadline: f64::MAX,
            senders: (0..NUM_TOTAL_CHANNELS).map(|_| None).collect(),
            receivers: (0..NUM_TOTAL_CHANNELS).map(|_| None).collect(),
            outgoing_acks: VecDeque::new(),
            incoming_acks: VecDeque::new(),
            writer: PacketWriter {
                buf: Vec::new(),
                messages: 0,
                mtu: config.mtu_for(remote),
                remote,
                sent_packets: 0,
                sent_bytes: 0,
                sent_messages: 0,
            },
            fragments: FragmentAssembler::new(config.reassembly),
            receive_counters: ReceiveCounters::default(),
            received_packets: 0,
            received_bytes: 0,
            received_messages: 0,
            released: Vec::new(),
        }
    }

    pub fn info(&self) -> ConnectionInfo {
        let mut resends = ResendCounters::default();
        for s in self.senders.iter().flatten() {
            if let SenderChannel::Reliable(r) = s {
                resends.by_delay += r.resends.by_delay;
                resends.by_hole += r.resends.by_hole;
            }
        }
        ConnectionInfo {
            remote: self.remote,
            status: self.status,
            average_roundtrip_time: (self.average_rtt >= 0.0).then_some(self.average_rtt),
            remote_time_offset: self.remote_time_offset,
            statistics: ConnectionStatistics {
                sent_packets: self.writer.sent_packets,
                sent_bytes: self.writer.sent_bytes,
                sent_messages: self.writer.sent_messages,
                received_packets: self.received_packets,
                received_bytes: self.received_bytes,
                received_messages: self.received_messages,
                resends,
                receive: self.receive_counters,
                fragment_bytes_reserved: self.fragments.reserved_bytes(),
            },
        }
    }

    /// The connection was started by us (we sent `Connect`).
    pub fn is_initiator(&self) -> bool {
        self.initiator
    }

    pub fn mtu(&self) -> usize {
        self.writer.mtu
    }

    /// Unacknowledged and waiting-to-send reliable messages (across all channels).
    pub fn unacked_reliable(&self) -> usize {
        self.senders
            .iter()
            .flatten()
            .map(|s| {
                if let SenderChannel::Reliable(r) = s {
                    r.unacked()
                } else {
                    0
                }
            })
            .sum()
    }

    pub fn reset_timeout(&mut self, now: f64, config: &NetPeerConfiguration) {
        self.timeout_deadline = now + config.connection_timeout;
    }

    pub fn note_datagram(&mut self, bytes: usize) {
        self.received_packets += 1;
        self.received_bytes += bytes as u64;
    }

    /// Resend delay: `25 ms + 2.1·RTT`; before the first RTT measurement it is taken as 100 ms.
    fn resend_delay(&self) -> f64 {
        let rtt = if self.average_rtt <= 0.0 {
            0.1
        } else {
            self.average_rtt
        };
        0.025 + rtt * 2.1
    }

    fn set_status(
        &mut self,
        now: f64,
        status: NetConnectionStatus,
        reason: &str,
        ctx: &mut Ctx<'_>,
    ) {
        self.status = status;
        if status == NetConnectionStatus::Connected {
            self.timeout_deadline = now + ctx.config.connection_timeout;
        }
        if self.outputted_status != status {
            self.outputted_status = status;
            ctx.events.push_back(NetEvent::StatusChanged {
                connection: self.id,
                remote: self.remote,
                status,
                reason: reason.to_owned(),
            });
        }
    }

    // ------------------------------------------------------------ handshake

    fn handshake_payload(now: f64, ctx: &Ctx<'_>) -> NetBuffer {
        let mut om = NetBuffer::with_capacity(13 + ctx.config.app_identifier.len());
        om.write_string(&ctx.config.app_identifier);
        om.write_i64(ctx.unique_identifier);
        om.write_f32(now as f32);
        om
    }

    fn send_connect(&mut self, now: f64, ctx: &mut Ctx<'_>) {
        let om = Self::handshake_payload(now, ctx);
        self.writer
            .send_library(NetMessageType::CONNECT, &om, ctx.transmits);
        self.connect_requested = false;
        self.last_handshake_send_time = now;
        self.handshake_attempts += 1;
        self.set_status(
            now,
            NetConnectionStatus::InitiatedConnect,
            "Locally requested connect",
            ctx,
        );
    }

    fn send_connect_response(&mut self, now: f64, ctx: &mut Ctx<'_>) {
        let om = Self::handshake_payload(now, ctx);
        self.writer
            .send_library(NetMessageType::CONNECT_RESPONSE, &om, ctx.transmits);
        self.last_handshake_send_time = now;
        self.handshake_attempts += 1;
        self.set_status(
            now,
            NetConnectionStatus::RespondedConnect,
            "Remotely requested connect",
            ctx,
        );
    }

    fn send_disconnect(&mut self, reason: &str, ctx: &mut Ctx<'_>) {
        let mut om = NetBuffer::new();
        om.write_string(crate::protocol::clamp_reason(reason));
        self.writer
            .send_library(NetMessageType::DISCONNECT, &om, ctx.transmits);
    }

    fn send_connection_established(&mut self, now: f64, ctx: &mut Ctx<'_>) {
        let mut om = NetBuffer::with_capacity(4);
        om.write_f32(now as f32);
        self.writer
            .send_library(NetMessageType::CONNECTION_ESTABLISHED, &om, ctx.transmits);
        self.handshake_attempts = 0;
        self.initialize_ping(now, ctx);
        if self.status != NetConnectionStatus::Connected {
            let reason = format!("Connected to {:X}", self.remote_unique_identifier);
            self.set_status(now, NetConnectionStatus::Connected, &reason, ctx);
        }
    }

    /// Connection tick during the handshake (`UnconnectedHeartbeat`).
    pub fn unconnected_heartbeat(&mut self, now: f64, ctx: &mut Ctx<'_>) {
        if self.disconnect_requested {
            let reason = std::mem::take(&mut self.disconnect_message);
            self.execute_disconnect(now, &reason, true, ctx);
            return;
        }
        if self.connect_requested {
            match self.status {
                NetConnectionStatus::Connected | NetConnectionStatus::RespondedConnect => {
                    self.execute_disconnect(now, "Reconnecting", true, ctx);
                }
                NetConnectionStatus::Disconnected | NetConnectionStatus::Disconnecting => {}
                _ => self.send_connect(now, ctx),
            }
            return;
        }
        if now - self.last_handshake_send_time > ctx.config.resend_handshake_interval {
            if self.handshake_attempts >= ctx.config.maximum_handshake_attempts {
                self.execute_disconnect(
                    now,
                    "Failed to establish connection - no response from remote host",
                    true,
                    ctx,
                );
                return;
            }
            match self.status {
                NetConnectionStatus::InitiatedConnect => self.send_connect(now, ctx),
                NetConnectionStatus::RespondedConnect => self.send_connect_response(now, ctx),
                _ => {}
            }
        }
    }

    /// Disconnect (`ExecuteDisconnect`): clears the queues, and with `send_bye` sends `Disconnect` with a reason.
    pub fn execute_disconnect(
        &mut self,
        now: f64,
        reason: &str,
        send_bye: bool,
        ctx: &mut Ctx<'_>,
    ) {
        if self.status == NetConnectionStatus::Disconnected {
            return;
        }
        for s in self.senders.iter_mut().flatten() {
            match s {
                SenderChannel::Reliable(r) => r.reset(),
                SenderChannel::Unreliable(u) => u.reset(),
            }
        }
        self.writer.buf.clear();
        self.writer.messages = 0;
        if send_bye {
            self.send_disconnect(reason, ctx);
        }
        if self.status == NetConnectionStatus::ReceivedInitiation {
            self.status = NetConnectionStatus::Disconnected;
        } else {
            self.set_status(now, NetConnectionStatus::Disconnected, reason, ctx);
        }
        self.fragments.clear();
        self.disconnect_requested = false;
        self.connect_requested = false;
        self.handshake_attempts = 0;
    }

    /// Disconnect request from the application (`Disconnect`): executed on the next tick.
    pub fn request_disconnect(
        &mut self,
        now: f64,
        reason: &str,
        send_bye: bool,
        ctx: &mut Ctx<'_>,
    ) {
        if matches!(
            self.status,
            NetConnectionStatus::None | NetConnectionStatus::Disconnected
        ) {
            return;
        }
        self.disconnect_message = reason.to_owned();
        self.set_status(now, NetConnectionStatus::Disconnecting, reason, ctx);
        self.handshake_attempts = 0;
        self.disconnect_requested = true;
        self.disconnect_send_bye = send_bye;
    }

    /// Parse `Connect`/`ConnectResponse`: application identifier, node ID, time (`ValidateHandshakeData`).
    fn validate_handshake_data(&mut self, now: f64, payload: &[u8], ctx: &mut Ctx<'_>) -> bool {
        fn read(msg: &mut NetBuffer) -> Result<(String, i64, f32), crate::buffer::ReadError> {
            Ok((msg.read_string()?, msg.read_i64()?, msg.read_f32()?))
        }
        let mut msg = NetBuffer::from_bytes(payload.to_vec());
        // The remainder after the time is the remote side's "hail"; Robust does not use it.
        match read(&mut msg) {
            Ok((app, remote_id, remote_time)) => {
                self.initialize_remote_time_offset(now, remote_time);
                if app != ctx.config.app_identifier {
                    self.execute_disconnect(now, "Wrong application identifier!", true, ctx);
                    return false;
                }
                self.remote_unique_identifier = remote_id;
                true
            }
            Err(e) => {
                tracing::debug!(remote = %self.remote, error = %e, "handshake parsing failed");
                self.execute_disconnect(now, "Handshake data validation failed", true, ctx);
                false
            }
        }
    }

    /// Service message of a connection in the handshake (`ReceivedHandshake`).
    pub fn received_handshake(
        &mut self,
        now: f64,
        tp: NetMessageType,
        payload: &[u8],
        ctx: &mut Ctx<'_>,
    ) -> HandshakeOutcome {
        match tp {
            NetMessageType::CONNECT => match self.status {
                NetConnectionStatus::ReceivedInitiation => {
                    // Connection approval is disabled in Robust: respond with `ConnectResponse` immediately.
                    if self.validate_handshake_data(now, payload, ctx) {
                        self.send_connect_response(now, ctx);
                    }
                }
                NetConnectionStatus::RespondedConnect => self.send_connect_response(now, ctx),
                _ => {}
            },
            NetMessageType::CONNECT_RESPONSE => {
                return self.handle_connect_response(now, payload, ctx);
            }
            NetMessageType::CONNECTION_ESTABLISHED => {
                if self.status == NetConnectionStatus::RespondedConnect {
                    let mut msg = NetBuffer::from_bytes(payload.to_vec());
                    let Ok(remote_time) = msg.read_f32() else {
                        tracing::debug!(remote = %self.remote, "short ConnectionEstablished");
                        return HandshakeOutcome::Nothing;
                    };
                    self.initialize_remote_time_offset(now, remote_time);
                    self.initialize_ping(now, ctx);
                    let reason = format!("Connected to {:X}", self.remote_unique_identifier);
                    self.set_status(now, NetConnectionStatus::Connected, &reason, ctx);
                    return HandshakeOutcome::Accepted;
                }
            }
            NetMessageType::DISCONNECT => {
                let reason = NetBuffer::from_bytes(payload.to_vec())
                    .read_string()
                    .unwrap_or_else(|_| "Ouch".to_owned());
                self.execute_disconnect(now, &reason, false, ctx);
            }
            _ => {}
        }
        HandshakeOutcome::Nothing
    }

    fn handle_connect_response(
        &mut self,
        now: f64,
        payload: &[u8],
        ctx: &mut Ctx<'_>,
    ) -> HandshakeOutcome {
        match self.status {
            NetConnectionStatus::InitiatedConnect => {
                if self.validate_handshake_data(now, payload, ctx) {
                    self.send_connection_established(now, ctx);
                    return HandshakeOutcome::Accepted;
                }
            }
            NetConnectionStatus::Connected if self.initiator => {
                // Our ConnectionEstablished was lost: resend it.
                self.send_connection_established(now, ctx);
            }
            _ => {}
        }
        HandshakeOutcome::Nothing
    }

    // ------------------------------------------------------------ time and ping

    fn initialize_remote_time_offset(&mut self, now: f64, remote_send_time: f32) {
        self.remote_time_offset = (f64::from(remote_send_time) + self.average_rtt / 2.0) - now;
    }

    fn initialize_ping(&mut self, now: f64, ctx: &mut Ctx<'_>) {
        self.timeout_deadline = now + ctx.config.connection_timeout * 2.0;
        self.send_ping(now, ctx);
    }

    fn send_ping(&mut self, now: f64, ctx: &mut Ctx<'_>) {
        self.sent_ping_number = self.sent_ping_number.wrapping_add(1);
        self.sent_ping_time = now;
        let mut om = NetBuffer::with_capacity(1);
        om.write_u8(self.sent_ping_number as u8);
        self.writer
            .send_library(NetMessageType::PING, &om, ctx.transmits);
    }

    fn send_pong(&mut self, now: f64, ping_number: u8, ctx: &mut Ctx<'_>) {
        let mut om = NetBuffer::with_capacity(5);
        om.write_u8(ping_number);
        om.write_f32(now as f32);
        self.writer
            .send_library(NetMessageType::PONG, &om, ctx.transmits);
    }

    fn received_pong(&mut self, now: f64, pong_number: u8, remote_send_time: f32, ctx: &Ctx<'_>) {
        if pong_number != self.sent_ping_number as u8 {
            return;
        }
        self.timeout_deadline = now + ctx.config.connection_timeout;
        let rtt = (now - self.sent_ping_time).max(0.0);
        let diff = (f64::from(remote_send_time) + rtt / 2.0) - now;
        if self.average_rtt < 0.0 {
            self.remote_time_offset = diff;
            self.average_rtt = rtt;
        } else {
            self.average_rtt = self.average_rtt * 0.7 + rtt * 0.3;
            let n = f64::from(self.sent_ping_number.max(1));
            self.remote_time_offset = (self.remote_time_offset * (n - 1.0) + diff) / n;
        }
        let delay = self.resend_delay();
        for s in self.senders.iter_mut().flatten() {
            if let SenderChannel::Reliable(r) = s {
                r.resend_delay = delay;
            }
        }
    }

    // ------------------------------------------------------------ established connection

    /// Service message of an established connection (`ReceivedLibraryMessage`).
    pub fn received_library_message(
        &mut self,
        now: f64,
        tp: NetMessageType,
        payload: &[u8],
        ctx: &mut Ctx<'_>,
    ) {
        match tp {
            NetMessageType::CONNECT | NetMessageType::CONNECTION_ESTABLISHED => {}
            NetMessageType::CONNECT_RESPONSE => {
                self.handle_connect_response(now, payload, ctx);
            }
            NetMessageType::DISCONNECT => {
                let mut msg = NetBuffer::from_bytes(payload.to_vec());
                self.disconnect_requested = true;
                self.disconnect_message = msg.read_string().unwrap_or_default();
                self.disconnect_send_bye = false;
            }
            NetMessageType::ACKNOWLEDGE => {
                if !payload.len().is_multiple_of(3) {
                    tracing::debug!(remote = %self.remote, "malformed Acknowledge length");
                    return;
                }
                for a in payload.as_chunks::<3>().0 {
                    let ack_type = NetMessageType(a[0]);
                    if !ack_type.is_user_channel() {
                        tracing::debug!(remote = %self.remote, ?ack_type, "acknowledgement of an invalid type");
                        break;
                    }
                    self.incoming_acks
                        .push_back((ack_type, u16::from_le_bytes([a[1], a[2]])));
                }
            }
            NetMessageType::PING => {
                if let Some(&n) = payload.first() {
                    self.send_pong(now, n, ctx);
                }
            }
            NetMessageType::PONG => {
                let mut msg = NetBuffer::from_bytes(payload.to_vec());
                if let (Ok(n), Ok(t)) = (msg.read_u8(), msg.read_f32()) {
                    self.received_pong(now, n, t, ctx);
                }
            }
            other => {
                tracing::debug!(remote = %self.remote, ?other, "service message is not handled")
            }
        }
    }

    /// User message of an established connection (`ReceivedMessage`).
    pub fn received_message(
        &mut self,
        now: f64,
        header: MessageHeader,
        payload: &[u8],
        ctx: &mut Ctx<'_>,
    ) {
        let tp = header.message_type;
        let method = tp.delivery_method();
        if !method.is_supported() || !tp.is_user_channel() {
            self.receive_counters.dropped += 1;
            tracing::debug!(remote = %self.remote, ?tp, "delivery method is not supported");
            return;
        }
        self.received_messages += 1;
        let slot = tp.channel_slot();
        let chan = self.receivers[slot].get_or_insert_with(|| match method {
            NetDeliveryMethod::ReliableOrdered => {
                ReceiverChannel::reliable_ordered(RELIABLE_WINDOW_SIZE)
            }
            NetDeliveryMethod::ReliableUnordered => {
                ReceiverChannel::reliable_unordered(RELIABLE_WINDOW_SIZE)
            }
            _ => ReceiverChannel::Unreliable,
        });
        let msg = ReceivedMessage {
            message_type: tp,
            sequence_number: header.sequence_number,
            is_fragment: header.is_fragment,
            data: payload.to_vec(),
            bit_length: usize::from(header.payload_bits),
        };
        self.released.clear();
        chan.receive(
            msg,
            &mut self.outgoing_acks,
            &mut self.released,
            &mut self.receive_counters,
        );
        let released = std::mem::take(&mut self.released);
        for m in &released {
            if self.status == NetConnectionStatus::Disconnected {
                break;
            }
            self.release(now, m, ctx);
        }
        self.released = released;
    }

    fn release(&mut self, now: f64, m: &ReceivedMessage, ctx: &mut Ctx<'_>) {
        let (data, bits) = if m.is_fragment {
            match self.fragments.receive(now, &m.data) {
                Ok(Some(done)) => done,
                Ok(None) => return,
                Err(FragmentError::Malformed(why)) => {
                    tracing::debug!(remote = %self.remote, why, "fragment dropped");
                    return;
                }
                Err(e @ FragmentError::LimitExceeded(_)) => {
                    tracing::warn!(remote = %self.remote, error = %e, "disconnect: fragment reassembly limit");
                    self.execute_disconnect(now, "Fragment reassembly limit exceeded", true, ctx);
                    return;
                }
            }
        } else {
            (m.data.clone(), m.bit_length)
        };
        let data = NetBuffer::from_bits(data, bits).expect("bit length matches the data");
        ctx.events.push_back(NetEvent::Data(IncomingMessage {
            connection: self.id,
            delivery_method: m.message_type.delivery_method(),
            sequence_channel: m.message_type.sequence_channel(),
            data,
        }));
    }

    /// Put a message into a channel (`EnqueueMessage`).
    pub fn enqueue(&mut self, msg: OutgoingMessage) -> NetSendResult {
        let tp = msg.message_type;
        let delay = self.resend_delay();
        let chan =
            self.senders[tp.channel_slot()].get_or_insert_with(|| match tp.delivery_method() {
                NetDeliveryMethod::Unreliable => {
                    SenderChannel::Unreliable(UnreliableSender::new(UNRELIABLE_WINDOW_SIZE))
                }
                _ => SenderChannel::Reliable(ReliableSender::new(RELIABLE_WINDOW_SIZE, delay)),
            });
        match chan {
            SenderChannel::Reliable(r) => r.enqueue(msg),
            SenderChannel::Unreliable(u) => u.enqueue(msg),
        }
    }

    /// Tick of an established connection (`Heartbeat`).
    pub fn heartbeat(&mut self, now: f64, ctx: &mut Ctx<'_>) {
        if now > self.timeout_deadline {
            self.execute_disconnect(now, "Connection timed out", true, ctx);
            return;
        }
        if self.status == NetConnectionStatus::Connected
            && now > self.sent_ping_time + ctx.config.ping_interval
        {
            self.send_ping(now, ctx);
        }
        self.fragments.expire(now);
        if self.disconnect_requested {
            let reason = std::mem::take(&mut self.disconnect_message);
            let bye = self.disconnect_send_bye;
            self.execute_disconnect(now, &reason, bye, ctx);
            return;
        }

        // Acknowledgements: 3 bytes each, as many as fit in the datagram.
        while !self.outgoing_acks.is_empty() {
            let w = &mut self.writer;
            let mut room = w.mtu.saturating_sub(w.buf.len() + HEADER_BYTE_SIZE) / 3;
            if room == 0 {
                w.flush(ctx.transmits);
                room = (w.mtu - HEADER_BYTE_SIZE) / 3;
            }
            let acks = room.min(self.outgoing_acks.len());
            MessageHeader {
                message_type: NetMessageType::ACKNOWLEDGE,
                is_fragment: false,
                sequence_number: 0,
                payload_bits: (acks * 3 * 8) as u16,
            }
            .encode(&mut w.buf);
            for (tp, seq) in self.outgoing_acks.drain(..acks) {
                w.buf.push(tp.0);
                w.buf.extend_from_slice(&seq.to_le_bytes());
            }
            w.messages += 1;
            w.sent_messages += 1;
            if !self.outgoing_acks.is_empty() {
                w.flush(ctx.transmits);
            }
        }

        // Received acknowledgements (they may cause resends on a gap).
        let mut reset = false;
        while let Some((tp, seq)) = self.incoming_acks.pop_front() {
            let writer = &mut self.writer;
            let transmits = &mut *ctx.transmits;
            match &mut self.senders[tp.channel_slot()] {
                None => {}
                Some(SenderChannel::Unreliable(u)) => u.receive_ack(seq),
                Some(SenderChannel::Reliable(r)) => {
                    match r.receive_ack(now, seq, &mut |m: &OutgoingMessage, s: u16| {
                        writer.queue(m, s, transmits)
                    }) {
                        Ok(rt) => reset |= rt,
                        Err(_) => {
                            tracing::debug!(remote = %self.remote, ?tp, seq, "acknowledgement of an unsent message")
                        }
                    }
                }
            }
        }
        if reset {
            self.reset_timeout(now, ctx.config);
        }

        // Channel queues, reliable ones first (reverse slot order).
        for slot in (0..NUM_TOTAL_CHANNELS).rev() {
            let writer = &mut self.writer;
            let transmits = &mut *ctx.transmits;
            match &mut self.senders[slot] {
                Some(SenderChannel::Reliable(r)) if r.needs_send() => {
                    r.send_queued(now, &mut |m: &OutgoingMessage, s: u16| {
                        writer.queue(m, s, transmits)
                    });
                }
                Some(SenderChannel::Unreliable(u)) if u.needs_send() => {
                    u.send_queued(&mut |m: &OutgoingMessage, s: u16| writer.queue(m, s, transmits));
                }
                _ => {}
            }
        }
        self.writer.flush(ctx.transmits);
    }
}
