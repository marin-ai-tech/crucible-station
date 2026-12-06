//! Non-blocking UDP server for the CWP transport and handshake.

use std::collections::{BTreeMap, hash_map::RandomState};
use std::fmt;
use std::hash::BuildHasher;
use std::io;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};

use crate::bits::BitReader;
use crate::negotiation::wire::{ServerHandshake, ServerReply, WelcomeSession};
use crate::negotiation::{Negotiator, PeerCapabilities};
use crate::packet::{DATA_PACKET_KIND, PacketHeader};
use crate::schema::{Channel, FIRST_DYNAMIC_MESSAGE_ID};
use crate::transport::{
    Connection, ConnectionLimits, DataPacket, Message, QueueError, ReassemblyLimits,
};

mod control;

const RECEIVE_PER_POLL: usize = 256;
/// Datagrams to one player per pass. Players receive them in a round-robin, one at a time.
const SEND_PER_PEER: usize = 16;
const REJECT_GRACE_MS: u64 = 1000;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct PeerId {
    pub address: SocketAddr,
    pub connection: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CloseReason {
    Disconnected,
    HandshakeTimeout,
    IdleTimeout,
    Rejected,
    Protocol,
}

#[derive(Debug, Eq, PartialEq)]
pub enum EndpointEvent {
    Ready { peer: PeerId, client_name: String },
    Message { peer: PeerId, message: Message },
    Closed { peer: PeerId, reason: CloseReason },
}

#[derive(Clone, Copy, Debug)]
pub struct EndpointConfig {
    pub max_peers: usize,
    pub max_pending_peers: usize,
    /// Time from the first Connect to readiness, five seconds by default.
    pub handshake_timeout_ms: u64,
    /// Time without valid incoming DATA in an active session.
    pub idle_timeout_ms: u64,
    /// Interval of an empty DATA when there are no outgoing packets. Zero disables keepalive.
    pub keepalive_interval_ms: u64,
    pub tick_rate: u16,
    /// Returns the wire ID of the player for Welcome. By default it uses the connection ID.
    pub player_id: fn(PeerId) -> u32,
    pub transport: ConnectionLimits,
}

impl Default for EndpointConfig {
    fn default() -> Self {
        Self {
            max_peers: 64,
            max_pending_peers: 16,
            handshake_timeout_ms: 5000,
            idle_timeout_ms: 5000,
            keepalive_interval_ms: 1000,
            tick_rate: 30,
            player_id: |peer| peer.connection,
            transport: ConnectionLimits {
                max_queued_frames: 512,
                max_queued_bytes: 512 * 1024,
                reassembly: ReassemblyLimits {
                    max_pending_messages: 16,
                    max_pending_bytes: 512 * 1024,
                    ..ReassemblyLimits::default()
                },
            },
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SendError {
    UnknownPeer,
    NotReady,
    Queue(QueueError),
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownPeer => f.write_str("the CWP connection does not exist"),
            Self::NotReady => f.write_str("the CWP client has not confirmed readiness yet"),
            Self::Queue(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for SendError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Queue(error) => Some(error),
            _ => None,
        }
    }
}

pub struct ServerEndpoint<'schema> {
    socket: UdpSocket,
    recv: Vec<u8>,
    sessions: Sessions<'schema>,
}

impl<'schema> ServerEndpoint<'schema> {
    pub fn bind(
        address: impl ToSocketAddrs,
        negotiator: Negotiator<'schema>,
        config: EndpointConfig,
    ) -> io::Result<Self> {
        Self::from_socket(UdpSocket::bind(address)?, negotiator, config)
    }

    pub fn from_socket(
        socket: UdpSocket,
        negotiator: Negotiator<'schema>,
        config: EndpointConfig,
    ) -> io::Result<Self> {
        socket.set_nonblocking(true)?;
        Ok(Self {
            socket,
            // Read the whole UDP datagram, then check the CWP limit, including oversized datagrams.
            recv: vec![0; 65536],
            sessions: Sessions::new(negotiator, config),
        })
    }

    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// Handles a bounded batch of UDP and sends the ready frames.
    /// The time is given by the caller in monotonic milliseconds.
    pub fn poll(&mut self, now_ms: u64, mut emit: impl FnMut(EndpointEvent)) -> io::Result<()> {
        self.sessions.expire(now_ms, &mut emit);
        for _ in 0..RECEIVE_PER_POLL {
            match self.socket.recv_from(&mut self.recv) {
                Ok((length, address)) => {
                    if let Some(reply) =
                        self.sessions
                            .receive(now_ms, address, &self.recv[..length], &mut emit)
                    {
                        send_to(&self.socket, address, &reply)?;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) if transient(&error) => continue,
                Err(error) => return Err(error),
            }
        }
        self.sessions.flush(now_ms, |address, bytes| {
            send_datagram(&self.socket, address, bytes)
        })
    }

    pub fn send(&mut self, peer: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), SendError> {
        self.sessions.send(peer, channel, bytes)
    }

    /// The declared capabilities of this active connection, after Welcome and Ready.
    pub fn capabilities(&self, peer: PeerId) -> Option<&PeerCapabilities> {
        let slot = self
            .sessions
            .peers
            .get(&peer.address)
            .filter(|slot| slot.peer == peer)?;
        slot.session.as_ref()?.handshake.capabilities()
    }

    /// Ends the given session and sends a best-effort Disconnect.
    pub fn disconnect(&mut self, peer: PeerId) -> io::Result<bool> {
        if !self.sessions.remove(peer) {
            return Ok(false);
        }
        send_to(
            &self.socket,
            peer.address,
            &control::disconnect(peer.connection),
        )?;
        Ok(true)
    }
}

fn send_to(socket: &UdpSocket, address: SocketAddr, bytes: &[u8]) -> io::Result<()> {
    match send_datagram(socket, address, bytes) {
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => Ok(()),
        result => result,
    }
}

/// Returns `WouldBlock` so that the send pass stops until the socket buffer is freed.
fn send_datagram(socket: &UdpSocket, address: SocketAddr, bytes: &[u8]) -> io::Result<()> {
    match socket.send_to(bytes, address) {
        Ok(sent) if sent == bytes.len() => Ok(()),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::WriteZero,
            "incomplete CWP datagram",
        )),
        // UDP may lose a packet even after a successful send. Reliable frames are repeated after the RTO.
        Err(error) if transient(&error) => Ok(()),
        Err(error) => Err(error),
    }
}

fn transient(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::Interrupted
    )
}

struct Sessions<'schema> {
    negotiator: Negotiator<'schema>,
    config: EndpointConfig,
    peers: BTreeMap<SocketAddr, Slot>,
    key: RandomState,
    candidate: u64,
    // Position of the player where the next send pass starts.
    flush_turn: usize,
}

impl<'schema> Sessions<'schema> {
    fn new(negotiator: Negotiator<'schema>, config: EndpointConfig) -> Self {
        Self {
            negotiator,
            config,
            peers: BTreeMap::new(),
            key: RandomState::new(),
            candidate: 0,
            flush_turn: 0,
        }
    }

    fn receive(
        &mut self,
        now_ms: u64,
        address: SocketAddr,
        bytes: &[u8],
        emit: &mut impl FnMut(EndpointEvent),
    ) -> Option<Vec<u8>> {
        match control::Request::decode(bytes) {
            Some(control::Request::Connect { nonce }) => {
                let peer = self.connect(address, nonce, now_ms)?;
                return Some(control::accept(nonce, peer.connection).to_vec());
            }
            Some(control::Request::Disconnect { connection }) => {
                let peer = PeerId {
                    address,
                    connection,
                };
                if self.remove(peer) {
                    emit(EndpointEvent::Closed {
                        peer,
                        reason: CloseReason::Disconnected,
                    });
                }
                return None;
            }
            None => {}
        };
        if bytes.first() != Some(&DATA_PACKET_KIND) {
            return None;
        }
        let (header, _) = PacketHeader::decode(bytes).ok()?;
        let slot = self.peers.get_mut(&address)?;
        if slot.peer.connection != header.connection_id {
            return None;
        }
        if slot.session.is_none() {
            // A single Connect with an open nonce is not enough to allocate transport buffers.
            // The first valid DATA must return the identifier issued in Accept.
            DataPacket::decode(bytes).ok()?;
        }
        let peer = slot.peer;
        let config = self.config;
        let session = slot
            .session
            .get_or_insert_with(|| Session::new(peer, now_ms, config));
        if session.receive(now_ms, bytes, &self.negotiator, emit) {
            return None;
        }
        self.peers.remove(&address);
        emit(EndpointEvent::Closed {
            peer,
            reason: CloseReason::Protocol,
        });
        Some(control::disconnect(peer.connection).to_vec())
    }

    fn connect(&mut self, address: SocketAddr, nonce: u32, now_ms: u64) -> Option<PeerId> {
        if let Some(slot) = self.peers.get(&address) {
            return (slot.nonce == nonce).then_some(slot.peer);
        }
        if self.peers.len() >= self.config.max_peers
            || self.peers.values().filter(|slot| !slot.is_ready()).count()
                >= self.config.max_pending_peers
        {
            return None;
        }
        let connection = (0..16).find_map(|_| {
            self.candidate = self.candidate.wrapping_add(1);
            let id = self.key.hash_one(self.candidate) as u32;
            (id != 0 && self.peers.values().all(|slot| slot.peer.connection != id)).then_some(id)
        })?;
        let peer = PeerId {
            address,
            connection,
        };
        self.peers.insert(
            address,
            Slot {
                peer,
                nonce,
                accepted_at: now_ms,
                session: None,
            },
        );
        Some(peer)
    }

    fn send(&mut self, peer: PeerId, channel: Channel, bytes: &[u8]) -> Result<(), SendError> {
        let slot = self
            .peers
            .get_mut(&peer.address)
            .filter(|slot| slot.peer == peer)
            .ok_or(SendError::UnknownPeer)?;
        let session = slot
            .session
            .as_mut()
            .filter(|session| session.handshake.is_active())
            .ok_or(SendError::NotReady)?;
        session
            .transport
            .enqueue(channel, bytes)
            .map_err(SendError::Queue)
    }

    fn remove(&mut self, peer: PeerId) -> bool {
        if self
            .peers
            .get(&peer.address)
            .is_some_and(|slot| slot.peer == peer)
        {
            self.peers.remove(&peer.address);
            return true;
        }
        false
    }

    fn expire(&mut self, now_ms: u64, emit: &mut impl FnMut(EndpointEvent)) {
        self.peers.retain(|_, slot| {
            if let Some(reason) = slot.expired(now_ms, self.config) {
                emit(EndpointEvent::Closed {
                    peer: slot.peer,
                    reason,
                });
                return false;
            }
            true
        });
    }

    /// Hands out datagrams round-robin, one to each player, and each pass starts
    /// with the next player. `WouldBlock` stops the pass: the datagram waits in the session,
    /// and the next pass starts with its player.
    fn flush(
        &mut self,
        now_ms: u64,
        mut output: impl FnMut(SocketAddr, &[u8]) -> io::Result<()>,
    ) -> io::Result<()> {
        let mut order: Vec<SocketAddr> = self
            .peers
            .iter()
            .filter(|(_, slot)| slot.session.is_some())
            .map(|(address, _)| *address)
            .collect();
        if order.is_empty() {
            return Ok(());
        }
        let first = self.flush_turn % order.len();
        order.rotate_left(first);
        self.flush_turn = first + 1;

        let mut sending: Vec<usize> = (0..order.len()).collect();
        for _ in 0..SEND_PER_PEER {
            let mut busy = Vec::with_capacity(sending.len());
            for position in sending {
                let address = order[position];
                match self
                    .session(address)
                    .send_next(now_ms, address, &mut output)?
                {
                    Sent::Datagram => busy.push(position),
                    Sent::Idle => {}
                    Sent::Blocked => {
                        self.flush_turn = first + position;
                        return Ok(());
                    }
                }
            }
            if busy.is_empty() {
                break;
            }
            sending = busy;
        }

        let interval = self.config.keepalive_interval_ms;
        if interval == 0 {
            return Ok(());
        }
        for address in order {
            let session = self.session(address);
            if session.handshake.is_active() && now_ms.saturating_sub(session.last_sent) >= interval
            {
                match output(address, &session.transport.keepalive()) {
                    Ok(()) => session.last_sent = now_ms,
                    Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                    Err(error) => return Err(error),
                }
            }
        }
        Ok(())
    }

    fn session(&mut self, address: SocketAddr) -> &mut Session {
        self.peers
            .get_mut(&address)
            .and_then(|slot| slot.session.as_mut())
            .expect("the send pass visits only active sessions")
    }
}

enum Sent {
    Datagram,
    Idle,
    Blocked,
}

struct Slot {
    peer: PeerId,
    nonce: u32,
    accepted_at: u64,
    session: Option<Session>,
}

impl Slot {
    fn is_ready(&self) -> bool {
        self.session
            .as_ref()
            .is_some_and(|session| session.handshake.is_active())
    }

    fn expired(&self, now_ms: u64, config: EndpointConfig) -> Option<CloseReason> {
        if let Some(session) = &self.session {
            if let Some(rejected_at) = session.rejected_at {
                return (now_ms.saturating_sub(rejected_at) >= REJECT_GRACE_MS
                    || session.transport.queued_frames() == 0)
                    .then_some(CloseReason::Rejected);
            }
            if session.handshake.is_active() {
                return (now_ms.saturating_sub(session.last_recv) >= config.idle_timeout_ms)
                    .then_some(CloseReason::IdleTimeout);
            }
        }
        (now_ms.saturating_sub(self.accepted_at) >= config.handshake_timeout_ms)
            .then_some(CloseReason::HandshakeTimeout)
    }
}

struct Session {
    peer: PeerId,
    transport: Connection,
    handshake: ServerHandshake,
    welcome: WelcomeSession,
    welcome_sent: bool,
    name: Option<String>,
    rejected_at: Option<u64>,
    last_recv: u64,
    last_sent: u64,
    // A datagram that the full socket did not accept.
    held: Option<Vec<u8>>,
}

impl Session {
    fn new(peer: PeerId, now_ms: u64, config: EndpointConfig) -> Self {
        Self {
            peer,
            transport: Connection::new(peer.connection, config.transport),
            handshake: ServerHandshake::default(),
            welcome: WelcomeSession {
                session: peer.connection,
                player: (config.player_id)(peer),
                tick_rate: config.tick_rate,
            },
            welcome_sent: false,
            name: None,
            rejected_at: None,
            last_recv: now_ms,
            last_sent: now_ms,
            held: None,
        }
    }

    fn send_next(
        &mut self,
        now_ms: u64,
        address: SocketAddr,
        output: &mut impl FnMut(SocketAddr, &[u8]) -> io::Result<()>,
    ) -> io::Result<Sent> {
        let Some(bytes) = self
            .held
            .take()
            .or_else(|| self.transport.poll_send(now_ms))
        else {
            return Ok(Sent::Idle);
        };
        match output(address, &bytes) {
            Ok(()) => {
                self.last_sent = now_ms;
                self.welcome_sent |= self.name.is_some();
                Ok(Sent::Datagram)
            }
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                self.held = Some(bytes);
                Ok(Sent::Blocked)
            }
            Err(error) => Err(error),
        }
    }

    fn receive(
        &mut self,
        now_ms: u64,
        bytes: &[u8],
        negotiator: &Negotiator<'_>,
        emit: &mut impl FnMut(EndpointEvent),
    ) -> bool {
        let Ok(messages) = self.transport.receive(now_ms, bytes) else {
            return !self.transport.is_closed();
        };
        self.last_recv = now_ms;
        for message in messages {
            if self.handshake.is_active() {
                // IDs before the schema table are reserved for the handshake.
                let id = BitReader::new(&message.bytes)
                    .read_varuint()
                    .ok()
                    .and_then(|id| u32::try_from(id).ok());
                if id.is_some_and(|id| id >= FIRST_DYNAMIC_MESSAGE_ID) {
                    emit(EndpointEvent::Message {
                        peer: self.peer,
                        message,
                    });
                }
            } else if self.rejected_at.is_none() && message.channel == Channel::ReliableOrdered {
                let Ok(reply) = self
                    .handshake
                    .receive(&message.bytes, negotiator, self.welcome)
                else {
                    return false;
                };
                if !self.respond(now_ms, reply, emit) {
                    return false;
                }
            }
        }
        true
    }

    fn respond(
        &mut self,
        now_ms: u64,
        reply: ServerReply,
        emit: &mut impl FnMut(EndpointEvent),
    ) -> bool {
        match reply {
            ServerReply::Welcome {
                packet,
                client_name,
            } => {
                self.name = Some(client_name);
                self.transport
                    .enqueue(Channel::ReliableOrdered, &packet)
                    .is_ok()
            }
            ServerReply::Reject(packet) => {
                self.rejected_at = Some(now_ms);
                self.transport
                    .enqueue(Channel::ReliableOrdered, &packet)
                    .is_ok()
            }
            ServerReply::Ready => {
                if !self.welcome_sent {
                    return false;
                }
                let client_name = self.name.take().expect("Welcome was built before Ready");
                emit(EndpointEvent::Ready {
                    peer: self.peer,
                    client_name,
                });
                true
            }
        }
    }
}

#[cfg(test)]
mod tests;
