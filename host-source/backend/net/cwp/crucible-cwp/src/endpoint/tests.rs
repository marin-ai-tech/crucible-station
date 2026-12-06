use std::collections::BTreeSet;
use std::time::Duration;

use crate::negotiation::Version;
use crate::negotiation::wire::encode_ready;
use crate::schema::{Schema, WireTypeIds};
use crate::transport::{FRAGMENT_BYTES, Frame};

use super::*;

const NONCE: u32 = 0x1234_abcd;
const HELLO: &[u8] = b"\x01CWP\x01\x00\x01\x00\x01x\x00\x00";
const INPUT: &[u8] = b"\x10input";

struct Fixture {
    schema: Schema,
    ids: WireTypeIds,
    features: BTreeSet<String>,
}

impl Default for Fixture {
    fn default() -> Self {
        Self {
            schema: Schema::parse([]).unwrap(),
            ids: WireTypeIds::default(),
            features: BTreeSet::new(),
        }
    }
}

impl Fixture {
    fn negotiator(&self) -> Negotiator<'_> {
        Negotiator {
            version: Version { major: 1, minor: 2 },
            features: &self.features,
            required_features: &self.features,
            schema: &self.schema,
            assignments: &self.ids,
        }
    }
}

fn connect(nonce: u32) -> [u8; 6] {
    let mut bytes = [1, 0, 0, 0, 0, 0];
    bytes[1..5].copy_from_slice(&nonce.to_le_bytes());
    bytes
}

fn accepted(address: SocketAddr, bytes: &[u8]) -> PeerId {
    assert_eq!(bytes.len(), 9);
    assert_eq!(bytes[0], 2);
    assert_eq!(&bytes[1..5], &NONCE.to_le_bytes());
    PeerId {
        address,
        connection: u32::from_le_bytes(bytes[5..9].try_into().unwrap()),
    }
}

fn data(peer: PeerId, sequence: u16, frames: &[Frame<'_>]) -> Vec<u8> {
    let mut bytes = PacketHeader {
        connection_id: peer.connection,
        sequence,
        ack: 0,
        ack_bits: 0,
    }
    .encode()
    .to_vec();
    for frame in frames {
        frame.encode_into(&mut bytes);
    }
    bytes
}

fn endpoint_output(sessions: &mut Sessions<'_>, now_ms: u64) -> Vec<Vec<u8>> {
    let mut datagrams = Vec::new();
    sessions
        .flush(now_ms, |_, bytes| {
            datagrams.push(bytes.to_vec());
            Ok(())
        })
        .unwrap();
    datagrams
}

#[test]
fn lost_accept_reuses_peer_with_fixed_deadline_and_cheap_pending_state() {
    let fixture = Fixture::default();
    let mut sessions = Sessions::new(
        fixture.negotiator(),
        EndpointConfig {
            max_pending_peers: 1,
            handshake_timeout_ms: 20,
            ..EndpointConfig::default()
        },
    );
    let address = ([127, 0, 0, 1], 31000).into();
    let foreign = ([127, 0, 0, 1], 31001).into();
    let mut unexpected = |event| panic!("unexpected event {event:?}");
    let mut unsupported_kcp = connect(NONCE);
    unsupported_kcp[5] = 1;
    assert!(
        sessions
            .receive(0, address, &unsupported_kcp, &mut unexpected)
            .is_none()
    );
    assert!(
        sessions
            .receive(0, address, &connect(NONCE)[..5], &mut unexpected)
            .is_none()
    );
    let first = sessions
        .receive(0, address, &connect(NONCE), &mut unexpected)
        .unwrap();
    let peer = accepted(address, &first);
    assert!(sessions.peers[&address].session.is_none());
    assert_eq!(
        sessions.receive(12, address, &connect(NONCE), &mut unexpected),
        Some(first)
    );
    assert!(
        sessions
            .receive(12, address, &connect(NONCE + 1), &mut unexpected)
            .is_none()
    );
    assert!(
        sessions
            .receive(12, foreign, &connect(NONCE), &mut unexpected)
            .is_none()
    );
    assert!(
        sessions
            .receive(12, foreign, &data(peer, 1, &[]), &mut unexpected)
            .is_none()
    );
    let mut malformed = data(peer, 1, &[]);
    malformed.push(0);
    assert!(
        sessions
            .receive(13, address, &malformed, &mut unexpected)
            .is_none()
    );
    assert!(sessions.peers[&address].session.is_none());

    let mut events = Vec::new();
    sessions.expire(20, &mut |event| events.push(event));
    assert_eq!(
        events,
        [EndpointEvent::Closed {
            peer,
            reason: CloseReason::HandshakeTimeout
        }]
    );
    assert!(
        sessions
            .receive(20, foreign, &connect(NONCE), &mut unexpected)
            .is_some()
    );
}

#[test]
fn early_ready_and_pre_ready_game_traffic_have_no_effect() {
    let fixture = Fixture::default();
    let mut sessions = Sessions::new(fixture.negotiator(), EndpointConfig::default());
    let address = ([127, 0, 0, 1], 31002).into();
    let accepted_datagram = sessions
        .receive(0, address, &connect(NONCE), &mut |_| {})
        .unwrap();
    let peer = accepted(address, &accepted_datagram);
    assert_eq!(
        sessions.send(peer, Channel::UnreliableSequenced, INPUT),
        Err(SendError::NotReady)
    );
    let input = Frame::new(Channel::UnreliableSequenced, 0, None, INPUT).unwrap();
    let hello = Frame::new(Channel::ReliableOrdered, 0, None, HELLO).unwrap();
    let ready = Frame::new(Channel::ReliableOrdered, 1, None, b"\x04").unwrap();
    let mut events = Vec::new();
    let response = sessions
        .receive(
            1,
            address,
            &data(peer, 1, &[input, hello, ready]),
            &mut |event| {
                events.push(event);
            },
        )
        .unwrap();
    assert_eq!(response, control::disconnect(peer.connection));
    assert_eq!(
        events,
        [EndpointEvent::Closed {
            peer,
            reason: CloseReason::Protocol
        }]
    );
    assert_eq!(
        sessions.send(peer, Channel::UnreliableSequenced, INPUT),
        Err(SendError::UnknownPeer)
    );
}

#[test]
fn rejection_retries_and_never_delivers_game_messages() {
    let fixture = Fixture::default();
    let mut sessions = Sessions::new(fixture.negotiator(), EndpointConfig::default());
    let address = ([127, 0, 0, 1], 31003).into();
    let accept = sessions
        .receive(0, address, &connect(NONCE), &mut |_| {})
        .unwrap();
    let peer = accepted(address, &accept);
    let mut client = Connection::new(peer.connection, ConnectionLimits::default());
    let mut wrong_version = HELLO.to_vec();
    wrong_version[4] = 2;
    client
        .enqueue(Channel::ReliableOrdered, &wrong_version)
        .unwrap();
    assert!(
        sessions
            .receive(1, address, &client.poll_send(1).unwrap(), &mut |_| {})
            .is_none()
    );
    let lost = endpoint_output(&mut sessions, 1);
    assert_eq!(lost.len(), 1);
    assert!(endpoint_output(&mut sessions, 160).is_empty());
    let retry = endpoint_output(&mut sessions, 161);
    assert_eq!(retry.len(), 1);
    let response = client.receive(161, &retry[0]).unwrap();
    assert_eq!(response[0].channel, Channel::ReliableOrdered);
    assert_eq!(&response[0].bytes[..2], &[3, 2]);
    assert_eq!(
        sessions.send(peer, Channel::UnreliableSequenced, INPUT),
        Err(SendError::NotReady)
    );
    client
        .enqueue(Channel::ReliableOrdered, &encode_ready())
        .unwrap();
    client.enqueue(Channel::UnreliableSequenced, INPUT).unwrap();
    let mut events = Vec::new();
    sessions.receive(
        162,
        address,
        &client.poll_send(162).unwrap(),
        &mut |event| events.push(event),
    );
    assert!(events.is_empty());
    sessions.expire(163, &mut |event| events.push(event));
    assert_eq!(
        events,
        [EndpointEvent::Closed {
            peer,
            reason: CloseReason::Rejected
        }]
    );
}

#[test]
fn disconnect_checks_both_address_and_connection_id() {
    let fixture = Fixture::default();
    let mut sessions = Sessions::new(fixture.negotiator(), EndpointConfig::default());
    let address = ([127, 0, 0, 1], 31004).into();
    let foreign = ([127, 0, 0, 1], 31005).into();
    let accept = sessions
        .receive(0, address, &connect(NONCE), &mut |_| {})
        .unwrap();
    let peer = accepted(address, &accept);
    let mut events = Vec::new();
    let mut emit = |event| events.push(event);
    let disconnect = control::disconnect(peer.connection);
    sessions.receive(1, foreign, &disconnect, &mut emit);
    sessions.receive(
        1,
        address,
        &control::disconnect(peer.connection ^ 1),
        &mut emit,
    );
    assert!(sessions.peers.contains_key(&address));
    sessions.receive(1, address, &disconnect, &mut emit);
    sessions.receive(1, address, &disconnect, &mut emit);
    assert_eq!(
        events,
        [EndpointEvent::Closed {
            peer,
            reason: CloseReason::Disconnected
        }]
    );
    assert!(!sessions.peers.contains_key(&address));
}

#[test]
fn loopback_negotiates_ready_delivers_both_ways_and_expires_idle_peer() {
    let fixture = Fixture::default();
    let mut endpoint = ServerEndpoint::bind(
        ("127.0.0.1", 0),
        fixture.negotiator(),
        EndpointConfig {
            keepalive_interval_ms: 50,
            idle_timeout_ms: 100,
            tick_rate: 60,
            player_id: |_| 7,
            ..EndpointConfig::default()
        },
    )
    .unwrap();
    let client_socket = UdpSocket::bind(("127.0.0.1", 0)).unwrap();
    client_socket
        .connect(endpoint.local_addr().unwrap())
        .unwrap();
    client_socket
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let mut buffer = [0; 1200];
    let mut events = Vec::new();

    client_socket.send(&connect(NONCE)).unwrap();
    endpoint.poll(0, |event| events.push(event)).unwrap();
    let length = client_socket.recv(&mut buffer).unwrap();
    let peer = accepted(client_socket.local_addr().unwrap(), &buffer[..length]);
    assert!(events.is_empty());
    let mut client = Connection::new(peer.connection, ConnectionLimits::default());

    client.enqueue(Channel::ReliableOrdered, HELLO).unwrap();
    client.enqueue(Channel::UnreliableSequenced, INPUT).unwrap();
    client_socket.send(&client.poll_send(1).unwrap()).unwrap();
    endpoint.poll(1, |event| events.push(event)).unwrap();
    let length = client_socket.recv(&mut buffer).unwrap();
    let welcome = client.receive(1, &buffer[..length]).unwrap();
    assert_eq!(welcome[0].channel, Channel::ReliableOrdered);
    assert_eq!(welcome[0].bytes[0], 2);
    assert_eq!(&welcome[0].bytes[5..9], &peer.connection.to_le_bytes());
    assert_eq!(&welcome[0].bytes[9..15], &[7, 0, 0, 0, 60, 0]);
    assert!(events.is_empty());
    assert_eq!(
        endpoint.send(peer, Channel::UnreliableSequenced, INPUT),
        Err(SendError::NotReady)
    );

    client
        .enqueue(Channel::ReliableOrdered, &encode_ready())
        .unwrap();
    client_socket.send(&client.poll_send(2).unwrap()).unwrap();
    endpoint.poll(2, |event| events.push(event)).unwrap();
    let length = client_socket.recv(&mut buffer).unwrap();
    assert!(client.receive(2, &buffer[..length]).unwrap().is_empty());
    assert_eq!(
        events,
        [EndpointEvent::Ready {
            peer,
            client_name: "x".to_owned()
        }]
    );
    events.clear();

    client.enqueue(Channel::UnreliableSequenced, INPUT).unwrap();
    client_socket.send(&client.poll_send(3).unwrap()).unwrap();
    endpoint
        .send(peer, Channel::UnreliableSequenced, b"\x10state")
        .unwrap();
    endpoint.poll(3, |event| events.push(event)).unwrap();
    let length = client_socket.recv(&mut buffer).unwrap();
    assert_eq!(
        client.receive(3, &buffer[..length]).unwrap()[0].bytes,
        b"\x10state"
    );
    assert_eq!(
        events,
        [EndpointEvent::Message {
            peer,
            message: Message {
                channel: Channel::UnreliableSequenced,
                id: 1,
                frame_count: 1,
                bytes: INPUT.to_vec()
            },
        }]
    );
    events.clear();

    endpoint.poll(53, |event| events.push(event)).unwrap();
    let length = client_socket.recv(&mut buffer).unwrap();
    let keepalive = DataPacket::decode(&buffer[..length]).unwrap();
    assert_eq!(keepalive.header.connection_id, peer.connection);
    assert_eq!(keepalive.frames().count(), 0);
    client_socket.send(&data(peer, 4, &[])).unwrap();
    endpoint.poll(70, |event| events.push(event)).unwrap();
    endpoint.poll(103, |event| events.push(event)).unwrap();
    assert!(events.is_empty());
    endpoint.poll(170, |event| events.push(event)).unwrap();
    assert_eq!(
        events,
        [EndpointEvent::Closed {
            peer,
            reason: CloseReason::IdleTimeout
        }]
    );
}

fn ready_peer(sessions: &mut Sessions<'_>, address: SocketAddr) -> (PeerId, Connection) {
    let accept = sessions
        .receive(0, address, &connect(NONCE), &mut |_| {})
        .unwrap();
    let peer = accepted(address, &accept);
    let mut client = Connection::new(peer.connection, ConnectionLimits::default());
    client.enqueue(Channel::ReliableOrdered, HELLO).unwrap();
    sessions.receive(1, address, &client.poll_send(1).unwrap(), &mut |_| {});
    for datagram in peer_output(sessions, address, 1) {
        client.receive(1, &datagram).unwrap();
    }
    client
        .enqueue(Channel::ReliableOrdered, &encode_ready())
        .unwrap();
    let mut events = Vec::new();
    sessions.receive(2, address, &client.poll_send(2).unwrap(), &mut |event| {
        events.push(event)
    });
    assert!(matches!(events.as_slice(), [EndpointEvent::Ready { .. }]));
    for datagram in peer_output(sessions, address, 2) {
        client.receive(2, &datagram).unwrap();
    }
    (peer, client)
}

fn peer_output(sessions: &mut Sessions<'_>, address: SocketAddr, now_ms: u64) -> Vec<Vec<u8>> {
    let mut datagrams = Vec::new();
    sessions
        .flush(now_ms, |to, bytes| {
            if to == address {
                datagrams.push(bytes.to_vec());
            }
            Ok(())
        })
        .unwrap();
    datagrams
}

#[test]
fn full_socket_serves_every_peer_and_keeps_the_newest_snapshot() {
    // The socket buffer takes eight datagrams per pass, then answers WouldBlock.
    const SOCKET_DATAGRAMS: usize = 8;
    let snapshot = |tick: u8| vec![tick; 40 * FRAGMENT_BYTES];
    let fixture = Fixture::default();
    let mut sessions = Sessions::new(
        fixture.negotiator(),
        EndpointConfig {
            keepalive_interval_ms: 0,
            ..EndpointConfig::default()
        },
    );
    // The loaded player goes first in address order.
    let busy_address = ([127, 0, 0, 1], 31010).into();
    let quiet_address = ([127, 0, 0, 1], 31011).into();
    let (busy, mut busy_client) = ready_peer(&mut sessions, busy_address);
    let (quiet, mut quiet_client) = ready_peer(&mut sessions, quiet_address);
    let mut newest = None;
    for tick in 0..60u8 {
        let now = 10 + u64::from(tick) * 33;
        // The client does not acknowledge snapshots, so the server sends a full one every tick.
        sessions
            .send(busy, Channel::UnreliableSequenced, &snapshot(tick))
            .unwrap();
        sessions
            .send(quiet, Channel::UnreliableSequenced, &[0x10, tick])
            .unwrap();
        let mut datagrams = Vec::new();
        let result = sessions.flush(now, |to, bytes| {
            if datagrams.len() == SOCKET_DATAGRAMS {
                return Err(io::ErrorKind::WouldBlock.into());
            }
            datagrams.push((to, bytes.to_vec()));
            Ok(())
        });
        let mut quiet_messages = Vec::new();
        for (to, datagram) in &datagrams {
            if *to == quiet_address {
                quiet_messages.extend(quiet_client.receive(now, datagram).unwrap());
            } else {
                for message in busy_client.receive(now, datagram).unwrap() {
                    newest = Some(message.bytes[0]);
                }
            }
        }
        assert_eq!(
            quiet_messages
                .iter()
                .map(|message| message.bytes.as_slice())
                .collect::<Vec<_>>(),
            [&[0x10, tick][..]],
            "tick {tick}"
        );
        assert!(result.is_ok(), "tick {tick}: {result:?}");
        let queued = sessions.peers[&busy_address]
            .session
            .as_ref()
            .unwrap()
            .transport
            .queued_frames();
        assert!(queued <= 80, "tick {tick}: {queued} frames in the queue");
    }
    // Under overload the client still assembles whole snapshots.
    assert!(newest.is_some());
    for now in 2000..2100 {
        for datagram in peer_output(&mut sessions, busy_address, now) {
            for message in busy_client.receive(now, &datagram).unwrap() {
                newest = Some(message.bytes[0]);
            }
        }
    }
    assert_eq!(newest, Some(59));
}
