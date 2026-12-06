//! Network thread on `tokio` and channels to the simulation loop.
//!
//! [`NetHost::start`] opens a UDP socket and starts a separate thread with a single-threaded `tokio` runtime, in which
//! the [`NetPeer`] lives: receiving datagrams, protocol ticks (every 2 ms by default), sending. The simulation loop
//! shares nothing with the thread except two channels:
//! - commands ([`NetHost::send`], [`NetHost::disconnect`], [`NetHost::connect`]) are queued without blocking
//!   into an unbounded queue;
//! - events ([`NetHost::try_recv`], [`NetHost::drain_events`]) are taken without blocking.
//!
//! So the tick stays single-threaded: no call from the loop waits for the network.
//!
//! Socket errors do not stop the thread: `ConnectionReset` (ICMP "port unreachable", Windows) is skipped,
//! other receive and send errors are logged and counted ([`HostStatistics`]).

use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use socket2::{Domain, Protocol, Socket, Type};
use tokio::sync::mpsc;

use crate::buffer::NetBuffer;
use crate::config::NetPeerConfiguration;
use crate::connection::ConnectionId;
use crate::peer::{NetEvent, NetPeer};
use crate::protocol::NetDeliveryMethod;

/// Network thread settings.
#[derive(Debug, Clone)]
pub struct NetHostConfig {
    /// Socket address. `[::]:port` with `dual_stack` accepts both IPv4 and IPv6.
    pub bind: SocketAddr,
    /// Accept IPv4 on an IPv6 socket.
    pub dual_stack: bool,
    pub peer: NetPeerConfiguration,
    /// Protocol tick period.
    pub heartbeat_interval: Duration,
    /// Socket buffer size (as in Lidgren: 131,071 bytes).
    pub socket_buffer_size: usize,
    /// How many datagrams to receive in a row before yielding to the tick and commands.
    pub max_datagrams_per_poll: usize,
}

impl NetHostConfig {
    /// Robust server at `bind`.
    #[must_use]
    pub fn robust_server(bind: SocketAddr) -> Self {
        Self {
            bind,
            dual_stack: true,
            peer: NetPeerConfiguration::robust_server(),
            heartbeat_interval: Duration::from_millis(2),
            socket_buffer_size: 131_071,
            max_datagrams_per_poll: 1024,
        }
    }

    /// Robust client (tests, tools) on a free port.
    #[must_use]
    pub fn robust_client(bind: SocketAddr) -> Self {
        Self {
            peer: NetPeerConfiguration::robust_client(),
            ..Self::robust_server(bind)
        }
    }
}

enum Command {
    Send {
        connection: ConnectionId,
        data: NetBuffer,
        method: NetDeliveryMethod,
        channel: u8,
    },
    Disconnect {
        connection: ConnectionId,
        reason: String,
    },
    Connect {
        remote: SocketAddr,
    },
    Shutdown {
        reason: String,
    },
}

/// Network thread counters.
#[derive(Debug, Default)]
pub struct HostStatistics {
    pub datagrams_received: AtomicU64,
    pub datagrams_sent: AtomicU64,
    pub receive_errors: AtomicU64,
    pub send_errors: AtomicU64,
    pub rejected_sends: AtomicU64,
}

/// Network thread with channels to the simulation loop.
pub struct NetHost {
    commands: mpsc::UnboundedSender<Command>,
    events: std_mpsc::Receiver<NetEvent>,
    local_addr: SocketAddr,
    stats: Arc<HostStatistics>,
    thread: Option<JoinHandle<()>>,
}

fn bind_socket(config: &NetHostConfig) -> io::Result<std::net::UdpSocket> {
    let domain = if config.bind.is_ipv6() {
        Domain::IPV6
    } else {
        Domain::IPV4
    };
    let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    if config.bind.is_ipv6() {
        socket.set_only_v6(!config.dual_stack)?;
    }
    socket.set_recv_buffer_size(config.socket_buffer_size)?;
    socket.set_send_buffer_size(config.socket_buffer_size)?;
    socket.set_nonblocking(true)?;
    socket.bind(&config.bind.into())?;
    Ok(socket.into())
}

/// Receive error after which the socket is still usable: ICMP refusals for a specific destination.
fn is_transient(e: &io::Error) -> bool {
    matches!(
        e.kind(),
        io::ErrorKind::ConnectionReset
            | io::ErrorKind::ConnectionRefused
            | io::ErrorKind::WouldBlock
            | io::ErrorKind::Interrupted
    )
}

impl NetHost {
    /// Open the socket and start the network thread.
    pub fn start(config: NetHostConfig) -> io::Result<Self> {
        let std_socket = bind_socket(&config)?;
        let local_addr = std_socket.local_addr()?;
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let stats = Arc::new(HostStatistics::default());
        let thread_stats = Arc::clone(&stats);
        let unique_identifier = {
            use std::hash::{BuildHasher, Hasher};
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write(local_addr.to_string().as_bytes());
            h.finish() as i64
        };
        let thread = std::thread::Builder::new()
            .name("crucible-robust-net".into())
            .spawn(move || {
                let rt = match tokio::runtime::Builder::new_current_thread()
                    .enable_io()
                    .enable_time()
                    .build()
                {
                    Ok(rt) => rt,
                    Err(e) => {
                        tracing::error!(error = %e, "failed to start the network thread runtime");
                        return;
                    }
                };
                let peer = NetPeer::new(config.peer.clone(), unique_identifier);
                rt.block_on(run(std_socket, peer, config, cmd_rx, ev_tx, thread_stats));
            })?;
        Ok(Self {
            commands: cmd_tx,
            events: ev_rx,
            local_addr,
            stats,
            thread: Some(thread),
        })
    }

    /// Socket address.
    #[must_use]
    pub fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Thread counters.
    #[must_use]
    pub fn statistics(&self) -> &HostStatistics {
        &self.stats
    }

    /// Put a message into the send queue (does not block). Send errors (no connection and so on)
    /// are logged and counted in [`HostStatistics::rejected_sends`].
    pub fn send(
        &self,
        connection: ConnectionId,
        data: NetBuffer,
        method: NetDeliveryMethod,
        channel: u8,
    ) {
        let _ = self.commands.send(Command::Send {
            connection,
            data,
            method,
            channel,
        });
    }

    /// Disconnect with a reason (does not block).
    pub fn disconnect(&self, connection: ConnectionId, reason: &str) {
        let _ = self.commands.send(Command::Disconnect {
            connection,
            reason: reason.to_owned(),
        });
    }

    /// Connect to a remote peer (client); the outcome is `StatusChanged` events.
    pub fn connect(&self, remote: SocketAddr) {
        let _ = self.commands.send(Command::Connect { remote });
    }

    /// Take one event without waiting.
    pub fn try_recv(&self) -> Option<NetEvent> {
        self.events.try_recv().ok()
    }

    /// Take all accumulated events without waiting.
    pub fn drain_events(&self, out: &mut Vec<NetEvent>) {
        out.extend(self.events.try_iter());
    }

    /// Wait for an event for at most `timeout` (for tests and tools; the simulation loop does not do this).
    pub fn recv_timeout(&self, timeout: Duration) -> Option<NetEvent> {
        self.events.recv_timeout(timeout).ok()
    }

    /// Disconnect all connections with a reason and stop the thread.
    pub fn shutdown(mut self, reason: &str) {
        self.stop(reason);
    }

    fn stop(&mut self, reason: &str) {
        if let Some(t) = self.thread.take() {
            let _ = self.commands.send(Command::Shutdown {
                reason: reason.to_owned(),
            });
            let _ = t.join();
        }
    }
}

impl Drop for NetHost {
    fn drop(&mut self) {
        self.stop("Server shutting down");
    }
}

async fn run(
    std_socket: std::net::UdpSocket,
    mut peer: NetPeer,
    config: NetHostConfig,
    mut commands: mpsc::UnboundedReceiver<Command>,
    events: std_mpsc::Sender<NetEvent>,
    stats: Arc<HostStatistics>,
) {
    let socket = match tokio::net::UdpSocket::from_std(std_socket) {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(error = %e, "socket was not accepted by the runtime");
            return;
        }
    };
    let epoch = Instant::now();
    let now = || epoch.elapsed().as_secs_f64();
    let mut buf = vec![0u8; 65_536];
    let mut tick = tokio::time::interval(config.heartbeat_interval);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut shutting_down = None;
    loop {
        tokio::select! {
            r = socket.recv_from(&mut buf) => {
                match r {
                    Ok((n, from)) => {
                        stats.datagrams_received.fetch_add(1, Ordering::Relaxed);
                        peer.handle_datagram(now(), from, &buf[..n]);
                        // Take what is already in the socket, without yielding to the loop.
                        for _ in 1..config.max_datagrams_per_poll {
                            match socket.try_recv_from(&mut buf) {
                                Ok((n, from)) => {
                                    stats.datagrams_received.fetch_add(1, Ordering::Relaxed);
                                    peer.handle_datagram(now(), from, &buf[..n]);
                                }
                                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                                Err(e) => {
                                    receive_error(&e, &stats).await;
                                    break;
                                }
                            }
                        }
                    }
                    Err(e) => receive_error(&e, &stats).await,
                }
            }
            cmd = commands.recv() => {
                let t = now();
                match cmd {
                    None => shutting_down = Some("Server shutting down".to_owned()),
                    Some(Command::Shutdown { reason }) => shutting_down = Some(reason),
                    Some(Command::Send { connection, data, method, channel }) => {
                        if let Err(e) = peer.send_message(connection, data, method, channel) {
                            stats.rejected_sends.fetch_add(1, Ordering::Relaxed);
                            tracing::debug!(?connection, error = %e, "message was not sent");
                        }
                    }
                    Some(Command::Disconnect { connection, reason }) => peer.disconnect(t, connection, &reason),
                    Some(Command::Connect { remote }) => {
                        peer.connect(remote);
                    }
                }
                if let Some(reason) = &shutting_down {
                    peer.shutdown(t, reason);
                }
            }
            _ = tick.tick() => peer.heartbeat(now()),
        }
        while let Some(t) = peer.poll_transmit() {
            match socket.try_send_to(&t.payload, t.destination) {
                Ok(_) => {
                    stats.datagrams_sent.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    match socket.send_to(&t.payload, t.destination).await {
                        Ok(_) => {
                            stats.datagrams_sent.fetch_add(1, Ordering::Relaxed);
                        }
                        Err(e) => send_error(&e, t.destination, &stats),
                    }
                }
                Err(e) => send_error(&e, t.destination, &stats),
            }
        }
        while let Some(e) = peer.poll_event() {
            let _ = events.send(e);
        }
        if shutting_down.is_some() {
            return;
        }
    }
}

async fn receive_error(e: &io::Error, stats: &HostStatistics) {
    stats.receive_errors.fetch_add(1, Ordering::Relaxed);
    if is_transient(e) {
        tracing::debug!(error = %e, "UDP receive error skipped");
    } else {
        tracing::warn!(error = %e, "UDP receive error");
        // Do not spin the loop on a persistent error.
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

fn send_error(e: &io::Error, to: SocketAddr, stats: &HostStatistics) {
    stats.send_errors.fetch_add(1, Ordering::Relaxed);
    tracing::debug!(error = %e, %to, "UDP send error");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_errors_classified() {
        assert!(is_transient(&io::Error::from(
            io::ErrorKind::ConnectionReset
        )));
        assert!(is_transient(&io::Error::from(
            io::ErrorKind::ConnectionRefused
        )));
        assert!(!is_transient(&io::Error::from(
            io::ErrorKind::PermissionDenied
        )));
    }
}
