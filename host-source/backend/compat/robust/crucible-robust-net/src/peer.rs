// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetPeer.Internal.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetPeer.Send.cs
// modified: yes
// @end-provenance
// @provenance
// source: https://github.com/space-wizards/lidgren-network-gen3
// ref: 4a111ba2e392bc0adcf2b724999c40cbbaae4662
// path: Lidgren.Network/NetPeer.Fragmentation.cs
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

//! Lidgren peer without I/O (`NetPeer`).
//!
//! The peer accepts datagrams ([`NetPeer::handle_datagram`]) and ticks ([`NetPeer::heartbeat`]) with explicit time,
//! and hands out datagrams to send ([`NetPeer::poll_transmit`]) and events ([`NetPeer::poll_event`]). The socket and
//! thread live in [`crate::host`]; only the protocol is here, so the tests are deterministic.
//!
//! Entry protection: "Server full", a limit on connections from one IP, a limit on the connection rate from one
//! IP (with gradual "forgetting"), fragment reassembly limits (exceeding one closes only that connection),
//! malformed datagrams are dropped without panicking.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use crate::buffer::NetBuffer;
use crate::channels::{NetSendResult, OutgoingMessage};
use crate::config::NetPeerConfiguration;
use crate::connection::{
    ConnectionId, ConnectionInfo, Ctx, HandshakeOutcome, NetConnection, NetConnectionStatus,
};
use crate::fragment::{FragmentHeader, best_chunk_size};
use crate::protocol::{
    CHANNELS_PER_DELIVERY_METHOD, HEADER_BYTE_SIZE, MAX_FRAGMENTATION_GROUPS,
    MAXIMUM_FRAGMENT_GROUP_SIZE, MessageHeader, NetDeliveryMethod, NetMessageType, parse_datagram,
};

/// Datagram to send.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Transmit {
    pub destination: SocketAddr,
    pub payload: Vec<u8>,
}

/// User message received by a connection (assembled from fragments if there were several).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingMessage {
    pub connection: ConnectionId,
    pub delivery_method: NetDeliveryMethod,
    pub sequence_channel: u8,
    pub data: NetBuffer,
}

/// Peer event.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetEvent {
    /// Connection status change (`StatusChanged`) with a reason.
    StatusChanged {
        connection: ConnectionId,
        remote: SocketAddr,
        status: NetConnectionStatus,
        reason: String,
    },
    /// User data.
    Data(IncomingMessage),
}

/// Send error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    /// No such connection.
    UnknownConnection,
    /// The connection is not in the `Connected` state.
    NotConnected,
    /// The delivery method is not supported or the channel is out of range.
    InvalidChannel,
    /// The message is larger than the receiver's fragment reassembly limit.
    TooLarge,
}

impl std::fmt::Display for SendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::UnknownConnection => "no such connection",
            Self::NotConnected => "connection is not established",
            Self::InvalidChannel => "delivery method or channel is not supported",
            Self::TooLarge => "message is larger than the fragment reassembly limit",
        })
    }
}

impl std::error::Error for SendError {}

/// Peer counters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PeerStatistics {
    pub received_datagrams: u64,
    pub received_bytes: u64,
    /// Datagrams whose parsing stopped at a malformed message.
    pub malformed_datagrams: u64,
    /// "Server full" refusals.
    pub rejected_server_full: u64,
    /// Refusals because of the number of connections per IP.
    pub rejected_ip_connections: u64,
    /// Refusals because of the connection rate per IP.
    pub rejected_rapid_connections: u64,
}

/// Refusal text for frequent connections (verbatim from the Space Wizards Lidgren fork; the client shows it to the player).
fn rapid_rejection_text(wait_minutes: f64) -> String {
    format!(
        "We have detected too many connection attempts from you in a short time, and have temporarily blocked you.\n\
         Please wait {wait_minutes} minutes before attempting to connect to this server again.\n\
         The duration of this block will be extended if you attempt to connect again before it expired."
    )
}

/// IP without a port; IPv4 mapped into IPv6 is reduced to IPv4.
fn ip_key(addr: SocketAddr) -> IpAddr {
    addr.ip().to_canonical()
}

/// Lidgren peer: a server (`accept_incoming_connections`) or a client ([`NetPeer::connect`]).
pub struct NetPeer {
    config: NetPeerConfiguration,
    unique_identifier: i64,
    connections: BTreeMap<ConnectionId, NetConnection>,
    connected: HashMap<SocketAddr, ConnectionId>,
    handshakes: HashMap<SocketAddr, ConnectionId>,
    ip_connection_counts: HashMap<IpAddr, u32>,
    ip_connection_times: HashMap<IpAddr, u32>,
    next_limit_decay: f64,
    next_id: u64,
    last_fragment_group: u32,
    transmits: VecDeque<Transmit>,
    events: VecDeque<NetEvent>,
    stats: PeerStatistics,
}

macro_rules! ctx {
    ($self:ident) => {
        &mut Ctx {
            config: &$self.config,
            unique_identifier: $self.unique_identifier,
            transmits: &mut $self.transmits,
            events: &mut $self.events,
        }
    };
}

impl NetPeer {
    /// Peer with settings and a 64-bit ID (sent in `Connect`/`ConnectResponse`).
    #[must_use]
    pub fn new(config: NetPeerConfiguration, unique_identifier: i64) -> Self {
        Self {
            config,
            unique_identifier,
            connections: BTreeMap::new(),
            connected: HashMap::new(),
            handshakes: HashMap::new(),
            ip_connection_counts: HashMap::new(),
            ip_connection_times: HashMap::new(),
            next_limit_decay: 0.0,
            next_id: 1,
            last_fragment_group: 0,
            transmits: VecDeque::new(),
            events: VecDeque::new(),
            stats: PeerStatistics::default(),
        }
    }

    #[must_use]
    pub fn configuration(&self) -> &NetPeerConfiguration {
        &self.config
    }

    #[must_use]
    pub fn statistics(&self) -> PeerStatistics {
        self.stats
    }

    /// Number of connections, including handshakes.
    #[must_use]
    pub fn connection_count(&self) -> usize {
        self.connections.len()
    }

    /// Connection snapshot.
    #[must_use]
    pub fn connection(&self, id: ConnectionId) -> Option<ConnectionInfo> {
        self.connections.get(&id).map(NetConnection::info)
    }

    /// Unacknowledged reliable messages of the connection (for the reliable-delivery lag flag).
    #[must_use]
    pub fn unacked_reliable(&self, id: ConnectionId) -> Option<usize> {
        self.connections
            .get(&id)
            .map(NetConnection::unacked_reliable)
    }

    /// Next datagram to send.
    pub fn poll_transmit(&mut self) -> Option<Transmit> {
        self.transmits.pop_front()
    }

    /// Next event.
    pub fn poll_event(&mut self) -> Option<NetEvent> {
        self.events.pop_front()
    }

    fn new_connection(&mut self, remote: SocketAddr, initiator: bool) -> ConnectionId {
        let id = ConnectionId(self.next_id);
        self.next_id += 1;
        self.connections
            .insert(id, NetConnection::new(id, remote, &self.config, initiator));
        id
    }

    /// Start connecting to a remote peer (client): `Connect` goes out on the next tick.
    pub fn connect(&mut self, remote: SocketAddr) -> ConnectionId {
        if let Some(&id) = self
            .connected
            .get(&remote)
            .or_else(|| self.handshakes.get(&remote))
        {
            return id;
        }
        let id = self.new_connection(remote, true);
        self.handshakes.insert(remote, id);
        id
    }

    /// Disconnect with a reason (sent to the remote side).
    pub fn disconnect(&mut self, now: f64, id: ConnectionId, reason: &str) {
        if let Some(conn) = self.connections.get_mut(&id) {
            conn.request_disconnect(now, reason, true, ctx!(self));
        }
    }

    /// Disconnect all connections at once (peer shutdown).
    pub fn shutdown(&mut self, now: f64, reason: &str) {
        for conn in self.connections.values_mut() {
            conn.execute_disconnect(now, reason, true, ctx!(self));
        }
        self.sweep();
    }

    /// Send a message. Messages larger than the MTU are cut into fragments (except `Unreliable`: those go out
    /// whole, as with `UnreliableSizeBehaviour.IgnoreMTU`; longer than 65,535 bits they are dropped).
    pub fn send_message(
        &mut self,
        id: ConnectionId,
        data: NetBuffer,
        method: NetDeliveryMethod,
        sequence_channel: u8,
    ) -> Result<NetSendResult, SendError> {
        let channel_ok = match method {
            NetDeliveryMethod::Unreliable | NetDeliveryMethod::ReliableUnordered => {
                sequence_channel == 0
            }
            NetDeliveryMethod::ReliableOrdered => sequence_channel < CHANNELS_PER_DELIVERY_METHOD,
            _ => false,
        };
        if !channel_ok {
            return Err(SendError::InvalidChannel);
        }
        let conn = self
            .connections
            .get_mut(&id)
            .ok_or(SendError::UnknownConnection)?;
        if conn.status != NetConnectionStatus::Connected {
            return Err(SendError::NotConnected);
        }
        let tp = NetMessageType::user(method, sequence_channel);
        let bits = data.bit_length();
        let bytes = data.byte_length();
        let mtu = conn.mtu();
        if method == NetDeliveryMethod::Unreliable || HEADER_BYTE_SIZE + bytes <= mtu {
            if bits > usize::from(u16::MAX) {
                tracing::warn!(bits, "unreliable message longer than 65,535 bits dropped");
                return Ok(NetSendResult::Dropped);
            }
            let msg = OutgoingMessage {
                message_type: tp,
                data: Arc::from(data.into_bytes()),
                bit_length: bits,
                fragment: None,
            };
            return Ok(conn.enqueue(msg));
        }
        if bytes > MAXIMUM_FRAGMENT_GROUP_SIZE {
            return Err(SendError::TooLarge);
        }
        self.last_fragment_group += 1;
        if self.last_fragment_group >= MAX_FRAGMENTATION_GROUPS {
            self.last_fragment_group = 1;
        }
        let group = self.last_fragment_group;
        let chunk = best_chunk_size(group, bytes, mtu);
        let num_chunks = bytes.div_ceil(chunk);
        let data: Arc<[u8]> = Arc::from(data.into_bytes());
        let mut result = NetSendResult::Sent;
        let mut bits_left = bits;
        for i in 0..num_chunks {
            let chunk_bits = bits_left.min(chunk * 8);
            let msg = OutgoingMessage {
                message_type: tp,
                data: Arc::clone(&data),
                bit_length: chunk_bits,
                fragment: Some(FragmentHeader {
                    group,
                    total_bits: (bytes * 8) as u32,
                    chunk_byte_size: chunk as u32,
                    chunk_number: i as u32,
                }),
            };
            result = result.max(conn.enqueue(msg));
            bits_left -= chunk_bits;
        }
        Ok(result)
    }

    /// Remove closed connections and release their per-IP accounting.
    fn sweep(&mut self) {
        let dead: Vec<ConnectionId> = self
            .connections
            .iter()
            .filter(|(_, c)| c.status == NetConnectionStatus::Disconnected)
            .map(|(&id, _)| id)
            .collect();
        for id in dead {
            let conn = self.connections.remove(&id).expect("connection exists");
            if self.connected.get(&conn.remote) == Some(&id) {
                self.connected.remove(&conn.remote);
            }
            if self.handshakes.get(&conn.remote) == Some(&id) {
                self.handshakes.remove(&conn.remote);
            }
            if !conn_initiated_locally(&conn) {
                let ip = ip_key(conn.remote);
                if let Some(c) = self.ip_connection_counts.get_mut(&ip) {
                    *c -= 1;
                    if *c == 0 {
                        self.ip_connection_counts.remove(&ip);
                    }
                }
            }
        }
    }

    /// Peer tick: handshake resends, ping, timeouts, acknowledgements, sending queues,
    /// "forgetting" frequent connections.
    pub fn heartbeat(&mut self, now: f64) {
        let ids: Vec<ConnectionId> = self.connections.keys().copied().collect();
        for id in ids {
            let conn = self.connections.get_mut(&id).expect("connection exists");
            if self.handshakes.get(&conn.remote) == Some(&id) {
                conn.unconnected_heartbeat(now, ctx!(self));
            } else if conn.status != NetConnectionStatus::Disconnected {
                conn.heartbeat(now, ctx!(self));
            }
        }
        self.sweep();
        if now > self.next_limit_decay {
            self.next_limit_decay = now + self.config.rapid_connection_window;
            let decay = self.config.rapid_connection_decay;
            for t in self.ip_connection_times.values_mut() {
                *t = t.saturating_sub(decay);
            }
            self.ip_connection_times.retain(|_, t| *t > 0);
        }
    }

    /// Accept a datagram from `from` (`ReceiveSocketData`). Malformed data does not cause a panic: parsing
    /// stops, and messages already parsed are handled.
    pub fn handle_datagram(&mut self, now: f64, from: SocketAddr, datagram: &[u8]) {
        self.stats.received_datagrams += 1;
        self.stats.received_bytes += datagram.len() as u64;
        if datagram.len() < HEADER_BYTE_SIZE {
            return;
        }
        let sender = self.connected.get(&from).copied();
        let mut malformed = false;
        for item in parse_datagram(datagram) {
            let (header, payload) = match item {
                Ok(x) => x,
                Err(e) => {
                    tracing::debug!(%from, error = %e, "malformed datagram");
                    malformed = true;
                    break;
                }
            };
            let tp = header.message_type;
            match sender {
                Some(id) => {
                    let Some(conn) = self.connections.get_mut(&id) else {
                        break;
                    };
                    if conn.status == NetConnectionStatus::Disconnected {
                        break;
                    }
                    if tp.is_library() {
                        conn.received_library_message(now, tp, payload, ctx!(self));
                    } else if tp != NetMessageType::UNCONNECTED {
                        conn.received_message(now, header, payload, ctx!(self));
                    }
                }
                None if tp.is_library() => {
                    self.received_unconnected_library_message(now, from, tp, payload)
                }
                None => {} // data without a connection is not accepted
            }
        }
        if malformed {
            self.stats.malformed_datagrams += 1;
        } else if let Some(id) = sender
            && let Some(conn) = self.connections.get_mut(&id)
        {
            conn.note_datagram(datagram.len());
            if conn.status == NetConnectionStatus::Connected {
                conn.reset_timeout(now, &self.config);
            }
        }
        self.sweep();
    }

    fn send_rejection(&mut self, reason: &str, to: SocketAddr) {
        if !self.config.send_connection_rejection_reasons {
            return;
        }
        let mut om = NetBuffer::new();
        om.write_string(crate::protocol::clamp_reason(reason));
        let mut d = Vec::with_capacity(HEADER_BYTE_SIZE + om.byte_length());
        MessageHeader {
            message_type: NetMessageType::DISCONNECT,
            is_fragment: false,
            sequence_number: 0,
            payload_bits: om.bit_length() as u16,
        }
        .encode(&mut d);
        d.extend_from_slice(om.data());
        self.transmits.push_back(Transmit {
            destination: to,
            payload: d,
        });
    }

    /// Service message from a peer without an established connection (`ReceivedUnconnectedLibraryMessage`).
    fn received_unconnected_library_message(
        &mut self,
        now: f64,
        from: SocketAddr,
        tp: NetMessageType,
        payload: &[u8],
    ) {
        if let Some(&id) = self.handshakes.get(&from) {
            let conn = self.connections.get_mut(&id).expect("handshake exists");
            if conn.received_handshake(now, tp, payload, ctx!(self)) == HandshakeOutcome::Accepted {
                self.handshakes.remove(&from);
                self.connected.insert(from, id);
            }
            return;
        }
        if tp != NetMessageType::CONNECT {
            tracing::trace!(%from, ?tp, "service message from an unknown peer");
            return;
        }
        if !self.config.accept_incoming_connections {
            return;
        }
        if self.handshakes.len() + self.connected.len() >= self.config.maximum_connections {
            self.stats.rejected_server_full += 1;
            self.send_rejection("Server full", from);
            return;
        }
        let ip = ip_key(from);
        let con_count = self.ip_connection_counts.get(&ip).copied().unwrap_or(0);
        if con_count >= self.config.maximum_ip_connections {
            self.stats.rejected_ip_connections += 1;
            self.send_rejection("Too many connections from your network", from);
            return;
        }
        let times = self.ip_connection_times.get(&ip).copied().unwrap_or(0);
        let max = self.config.maximum_rapid_connections;
        self.ip_connection_times.insert(ip, times.saturating_add(1));
        if times >= max {
            self.stats.rejected_rapid_connections += 1;
            if times > max.saturating_mul(2) {
                return; // persistent offenders are silently ignored
            }
            let wait = (f64::from(times) * self.config.rapid_connection_window
                / 60.0
                / f64::from(self.config.rapid_connection_decay.max(1)))
            .ceil();
            self.send_rejection(&rapid_rejection_text(wait), from);
            return;
        }
        let id = self.new_connection(from, false);
        self.handshakes.insert(from, id);
        self.ip_connection_counts.insert(ip, con_count + 1);
        let conn = self.connections.get_mut(&id).expect("just created");
        conn.status = NetConnectionStatus::ReceivedInitiation;
        conn.received_handshake(now, tp, payload, ctx!(self));
    }
}

fn conn_initiated_locally(conn: &NetConnection) -> bool {
    conn.is_initiator()
}
