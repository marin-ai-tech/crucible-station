//! Harness: the adapter on the 127.0.0.1 loopback and a Lidgren client (`crucible-robust-net` as the client) that
//! behaves like an SS14 client when connecting (robust-protocol §12.5).
#![allow(dead_code)]

use std::net::{SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use crucible_ecs::World;
use crucible_players::{
    ConnectionId, NetUserId, PlayerSession, Players, PlayersSystem, ProfileStore,
    SqliteProfileStore,
};
use crucible_robust_net::{
    NetBuffer, NetConnectionStatus, NetDeliveryMethod, NetEvent, NetPeer, NetPeerConfiguration,
};
use crucible_robust_state::messages::{
    self, CVar, CVarValue, LoginStart, LoginSuccess, PlayerListEntry, id,
};
use crucible_robust_state::strings::package_hash;
use crucible_robust_state::{RobustConfig, RobustServer};

/// A world with the player system (as on the server, without the extension).
pub fn world() -> World {
    let mut builder = World::builder();
    builder.add_system(PlayersSystem);
    builder.build().expect("world with players").0
}

/// Adapter settings for tests: IPv4 on a free port, per-IP limits raised.
pub fn config() -> RobustConfig {
    RobustConfig {
        bind: "127.0.0.1:0".parse().unwrap(),
        max_ip_connections: 64,
        max_rapid_connections: 64,
        ..RobustConfig::default()
    }
}

/// Server in the process: the adapter and the world.
pub struct Harness {
    pub server: RobustServer,
    pub world: World,
}

impl Harness {
    pub fn new(config: RobustConfig) -> Self {
        Self::with_profiles(
            config,
            Box::new(SqliteProfileStore::open_in_memory().unwrap()),
        )
    }

    pub fn with_profiles(config: RobustConfig, profiles: Box<dyn ProfileStore>) -> Self {
        Self {
            server: RobustServer::start(config, profiles).expect("adapter started"),
            world: world(),
        }
    }

    pub fn addr(&self) -> SocketAddr {
        self.server.local_addr()
    }

    pub fn pump(&mut self) {
        self.server.pump(&mut self.world);
    }

    pub fn session_by_name(&self, name: &str) -> Option<PlayerSession> {
        self.world
            .resource::<Players>()?
            .sessions()
            .find(|s| s.name() == name)
            .cloned()
    }

    pub fn session(&self, user: &NetUserId) -> Option<PlayerSession> {
        self.world.resource::<Players>()?.session(user).cloned()
    }
}

/// Received game state.
#[derive(Clone, Debug)]
pub struct StateSeen {
    /// `GameState` body after decompression.
    pub body: Vec<u8>,
    /// Size of the Robust message (ID byte, lengths, body after compression).
    pub message_bytes: usize,
    pub method: NetDeliveryMethod,
    pub from: u32,
    pub to: u32,
}

/// What the client received.
#[derive(Clone, Debug)]
pub enum Received {
    /// Sign-in message without the ID byte.
    LoginSuccess(LoginSuccess),
    /// Message with the ID byte (the whole payload).
    Message { id: u8, data: NetBuffer },
}

/// Lidgren client behaving like an SS14 client up to RunLevel `Connected`.
pub struct Client {
    peer: NetPeer,
    socket: UdpSocket,
    epoch: Instant,
    pub server: SocketAddr,
    pub connection: Option<ConnectionId>,
    pub connected: bool,
    pub disconnected: Option<String>,
    pub received: Vec<Received>,
    /// Message table from `MsgStringTableEntries`.
    pub table: Option<Vec<(i32, String)>>,
    pub login: Option<LoginSuccess>,
    pub strings_hash: Option<[u8; 32]>,
    pub strings_verified: bool,
    pub sync_time_base: Option<(u32, i64)>,
    pub server_cvars: Option<(u32, Vec<CVar>)>,
    pub commands_received: bool,
    pub player_list: Option<Vec<PlayerListEntry>>,
    /// Answer the handshakes automatically (like an SS14 client).
    pub auto: bool,
    /// Request strings (`NeedsStrings = true`), like a client without a cache.
    pub needs_strings: bool,
    strings_finished: bool,
    transfer_acked: bool,
    paused: bool,
    /// Game states in the order received.
    pub states: Vec<StateSeen>,
    /// Acknowledge states (`MsgStateAck`), like an SS14 client.
    pub auto_ack: bool,
    /// Delivery method of each message with an ID.
    pub methods: Vec<(u8, NetDeliveryMethod)>,
    /// Delay of outgoing messages (one-way, like a slow network).
    pub latency: Duration,
    outbox: Vec<(Instant, NetBuffer, NetDeliveryMethod)>,
}

impl Client {
    pub fn connect(server: SocketAddr) -> Self {
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let unique = i64::from(socket.local_addr().unwrap().port()) * 7919;
        let mut peer = NetPeer::new(NetPeerConfiguration::robust_client(), unique);
        let connection = peer.connect(server);
        Self {
            peer,
            socket,
            epoch: Instant::now(),
            server,
            connection: Some(connection),
            connected: false,
            disconnected: None,
            received: Vec::new(),
            table: None,
            login: None,
            strings_hash: None,
            strings_verified: false,
            sync_time_base: None,
            server_cvars: None,
            commands_received: false,
            player_list: None,
            auto: true,
            needs_strings: true,
            strings_finished: false,
            transfer_acked: false,
            paused: false,
            states: Vec::new(),
            auto_ack: true,
            methods: Vec::new(),
            latency: Duration::ZERO,
            outbox: Vec::new(),
        }
    }

    /// Messages with ID `id` (the payload after the ID byte).
    pub fn messages(&self, id: u8) -> Vec<NetBuffer> {
        self.received
            .iter()
            .filter_map(|r| match r {
                Received::Message { id: i, data } if *i == id => {
                    let mut data = data.clone();
                    data.read_u8().unwrap();
                    Some(data)
                }
                _ => None,
            })
            .collect()
    }

    fn now(&self) -> f64 {
        self.epoch.elapsed().as_secs_f64()
    }

    /// Stop answering (the process is "killed"): no receiving, no sending.
    pub fn vanish(&mut self) {
        self.paused = true;
    }

    pub fn send(&mut self, data: NetBuffer, method: NetDeliveryMethod) {
        if !self.latency.is_zero() {
            self.outbox
                .push((Instant::now() + self.latency, data, method));
            return;
        }
        let connection = self.connection.expect("connection");
        self.peer
            .send_message(connection, data, method, 0)
            .expect("client send");
    }

    /// Sends already formed transport datagrams twice with the same numbers.
    pub fn send_with_transport_repeat(&mut self, data: NetBuffer) {
        let payload = data.data().to_vec();
        self.send(data, NetDeliveryMethod::ReliableOrdered);
        self.peer.heartbeat(self.now());
        let mut repeated = false;
        while let Some(datagram) = self.peer.poll_transmit() {
            self.socket
                .send_to(&datagram.payload, datagram.destination)
                .unwrap();
            if datagram
                .payload
                .windows(payload.len())
                .any(|part| part == payload)
            {
                self.socket
                    .send_to(&datagram.payload, datagram.destination)
                    .unwrap();
                repeated = true;
            }
        }
        assert!(
            repeated,
            "the datagram with the reliable request was repeated"
        );
    }

    pub fn send_message(
        &mut self,
        id: u8,
        body: impl FnOnce(&mut NetBuffer),
        method: NetDeliveryMethod,
    ) {
        let mut buffer = NetBuffer::new();
        buffer.write_u8(id);
        body(&mut buffer);
        self.send(buffer, method);
    }

    pub fn login(&mut self, name: &str) {
        let start = LoginStart {
            user_name: name.to_owned(),
            can_auth: false,
            need_pub_key: true,
            encrypt: true,
        };
        self.send(start.write(), NetDeliveryMethod::ReliableOrdered);
    }

    /// Close the client: Lidgren `Disconnect` with a reason, like the `disconnect` command.
    pub fn disconnect(&mut self, reason: &str) {
        let now = self.now();
        if let Some(connection) = self.connection {
            self.peer.disconnect(now, connection, reason);
        }
        // `Disconnect` goes out on the next protocol tick.
        self.peer.heartbeat(now);
        self.flush();
        self.paused = true;
    }

    fn flush(&mut self) {
        while let Some(t) = self.peer.poll_transmit() {
            let _ = self.socket.send_to(&t.payload, t.destination);
        }
    }

    pub fn pump(&mut self) {
        if self.paused {
            return;
        }
        let now_instant = Instant::now();
        let due: Vec<(Instant, NetBuffer, NetDeliveryMethod)> = {
            let (due, later) = std::mem::take(&mut self.outbox)
                .into_iter()
                .partition(|(at, _, _)| *at <= now_instant);
            self.outbox = later;
            due
        };
        if let Some(connection) = self.connection {
            for (_, data, method) in due {
                self.peer
                    .send_message(connection, data, method, 0)
                    .expect("client send");
            }
        }
        let mut buf = [0u8; 65_536];
        while let Ok((n, from)) = self.socket.recv_from(&mut buf) {
            let now = self.now();
            self.peer.handle_datagram(now, from, &buf[..n]);
        }
        let now = self.now();
        self.peer.heartbeat(now);
        while let Some(event) = self.peer.poll_event() {
            match event {
                NetEvent::StatusChanged { status, reason, .. } => match status {
                    NetConnectionStatus::Connected => self.connected = true,
                    NetConnectionStatus::Disconnected => {
                        self.connected = false;
                        self.disconnected = Some(reason);
                    }
                    _ => {}
                },
                NetEvent::Data(message) => self.on_data(message.data, message.delivery_method),
            }
        }
        self.flush();
    }

    fn on_data(&mut self, mut data: NetBuffer, method: NetDeliveryMethod) {
        if self.login.is_none() {
            let login =
                LoginSuccess::read(&mut data).expect("the first message is MsgLoginSuccess");
            assert_eq!(
                data.remaining_bits(),
                100 * 8,
                "100 zero bytes after MsgLoginSuccess"
            );
            assert!(data.read_bytes(100).unwrap().iter().all(|b| *b == 0));
            self.login = Some(login.clone());
            self.received.push(Received::LoginSuccess(login));
            return;
        }
        let whole = data.clone();
        let id = data.read_u8().expect("ID byte");
        self.received.push(Received::Message {
            id,
            data: whole.clone(),
        });
        self.methods.push((id, method));
        match id {
            49 => {
                let body = crucible_robust_state::game_state::read_msg_state(&mut data)
                    .expect("MsgState parses");
                let state = crucible_schema::Codec::new(crucible_schema::Schema::client().unwrap())
                    .decode_direct("Robust.Shared.GameStates.GameState", &body)
                    .expect("GameState is read by the codec to the last byte");
                let crucible_schema::WireValue::Fields(f) = &state else {
                    panic!("GameState fields")
                };
                let tick = |v: &crucible_schema::WireValue| match v {
                    crucible_schema::WireValue::Fields(x) => match x[0] {
                        crucible_schema::WireValue::Number(n) => n as u32,
                        _ => panic!("tick"),
                    },
                    _ => panic!("tick"),
                };
                let (from, to) = (tick(&f[3]), tick(&f[6]));
                self.states.push(StateSeen {
                    body,
                    message_bytes: whole.byte_length(),
                    method,
                    from,
                    to,
                });
                if self.auto_ack {
                    self.send_message(51, |b| b.write_u32(to), NetDeliveryMethod::Unreliable);
                }
            }
            id::STRING_TABLE_ENTRIES => {
                self.table = Some(messages::read_string_table_entries(&mut data).unwrap());
            }
            id::MAP_STR_SERVER_HANDSHAKE => {
                let len = data.read_var_i32().unwrap();
                assert_eq!(len, 32);
                let mut hash = [0u8; 32];
                data.read_bytes_into(&mut hash).unwrap();
                self.strings_hash = Some(hash);
                if self.auto {
                    let needs = self.needs_strings;
                    self.send_message(
                        id::MAP_STR_CLIENT_HANDSHAKE,
                        |b| b.write_bool(needs),
                        NetDeliveryMethod::ReliableOrdered,
                    );
                    if !needs {
                        self.strings_finished = true;
                        self.after_handshakes();
                    }
                }
            }
            id::MAP_STR_STRINGS => {
                let len = data.read_var_i32().unwrap() as usize;
                let package = data.read_bytes(len).unwrap();
                let raw = zstd::decode_all(package.as_slice()).expect("a single zstd frame");
                self.strings_verified = Some(package_hash(&raw)) == self.strings_hash;
                if self.auto {
                    self.send_message(
                        id::MAP_STR_CLIENT_HANDSHAKE,
                        |b| b.write_bool(false),
                        NetDeliveryMethod::ReliableOrdered,
                    );
                    self.strings_finished = true;
                    self.after_handshakes();
                }
            }
            id::TRANSFER_INIT => {
                assert!(!data.read_bool().unwrap(), "HTTP transfer channel is off");
                if self.auto {
                    self.send_message(
                        id::TRANSFER_ACK_INIT,
                        |_| {},
                        NetDeliveryMethod::ReliableOrdered,
                    );
                    self.transfer_acked = true;
                    self.after_handshakes();
                }
            }
            id::SYNC_TIME_BASE => {
                self.sync_time_base = Some((data.read_u32().unwrap(), data.read_i64().unwrap()));
            }
            id::CON_VARS => {
                let first = self.server_cvars.is_none();
                self.server_cvars = Some(messages::read_con_vars(&mut data).unwrap());
                if first && self.auto {
                    self.send_message(
                        id::PLAYER_LIST_REQ,
                        |_| {},
                        NetDeliveryMethod::ReliableUnordered,
                    );
                }
            }
            id::CON_CMD_REG => {
                messages::read_con_cmd_reg(&mut data).unwrap();
                self.commands_received = true;
            }
            id::PLAYER_LIST => {
                self.player_list = Some(messages::read_player_list(&mut data).unwrap());
            }
            _ => {}
        }
    }

    /// The client has finished both handshakes on its side: command request and its own CVars (step 10).
    fn after_handshakes(&mut self) {
        if !self.strings_finished || !self.transfer_acked {
            return;
        }
        self.send_message(
            id::CON_CMD_REG,
            |b| b.write_u16(0),
            NetDeliveryMethod::ReliableOrdered,
        );
        let vars = vec![
            CVar::new("net.interp", CVarValue::Bool(true)),
            CVar::new("net.buffer_size", CVarValue::Int(2)),
            CVar::new("net.pvs_budget", CVarValue::Int(50)),
            CVar::new("net.pvs_enter_budget", CVarValue::Int(200)),
        ];
        self.send_message(
            id::CON_VARS,
            |b| messages::write_con_vars(b, 0, &vars),
            NetDeliveryMethod::ReliableOrdered,
        );
    }

    /// Own session in `MsgPlayerList` with the status "connected": the sign of RunLevel `Connected`.
    pub fn run_level_connected(&self) -> bool {
        let (Some(login), Some(list)) = (&self.login, &self.player_list) else {
            return false;
        };
        list.iter()
            .any(|p| p.user_id == login.user_id && p.status == 2)
    }
}

/// Run the server and clients until the condition holds (for at most `timeout`).
pub fn run_until(
    harness: &mut Harness,
    clients: &mut [&mut Client],
    timeout: Duration,
    mut done: impl FnMut(&Harness, &[&mut Client]) -> bool,
) -> bool {
    let start = Instant::now();
    loop {
        for client in clients.iter_mut() {
            client.pump();
        }
        harness.pump();
        if done(harness, clients) {
            return true;
        }
        if start.elapsed() > timeout {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// Lidgren connection and sign-in: wait for the connection to be established, then `MsgLoginStart`.
pub fn connect_and_login(harness: &mut Harness, name: &str) -> Client {
    let mut client = Client::connect(harness.addr());
    assert!(
        run_until(
            harness,
            &mut [&mut client],
            Duration::from_secs(10),
            |_, c| c[0].connected
        ),
        "Lidgren connection was not established"
    );
    client.login(name);
    client
}

/// The full path to RunLevel `Connected`.
pub fn join(harness: &mut Harness, name: &str) -> Client {
    let mut client = connect_and_login(harness, name);
    assert!(
        run_until(
            harness,
            &mut [&mut client],
            Duration::from_secs(10),
            |_, c| { c[0].run_level_connected() }
        ),
        "client did not reach RunLevel Connected: {:?}",
        client.disconnected
    );
    client
}

/// Temporary profile database file (removed by the caller).
pub fn temp_db(tag: &str) -> std::path::PathBuf {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "crucible-robust-{tag}-{}-{nanos}.sqlite",
        std::process::id()
    ))
}
