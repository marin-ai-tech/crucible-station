//! Authenticated loopback IPC. The game thread only exchanges bounded messages with the worker.

use std::fs::File;
use std::io::{self, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, TrySendError, sync_channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::service_protocol::{
    ClientMessage, HEADER_BYTES, ServerMessage, decode, encode, payload_length,
};

const QUEUE_CAPACITY: usize = 8;
const TOKEN_BYTES: usize = 256;
const HELLO_TIMEOUT: Duration = Duration::from_secs(2);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
const POLL_INTERVAL: Duration = Duration::from_millis(2);

/// Identity of one authenticated socket. The game session outlives this identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BridgePeer(u64);

struct Link {
    stopped: AtomicBool,
    peer: AtomicU64,
}

pub struct LocalBridge {
    address: SocketAddr,
    link: Arc<Link>,
    outgoing: SyncSender<(BridgePeer, ServerMessage)>,
    incoming: Receiver<(BridgePeer, ClientMessage)>,
    worker: Option<JoinHandle<()>>,
}

impl LocalBridge {
    /// Reads the separate IPC token before starting its worker. Neither this file nor the socket
    /// is accessed from the simulation tick.
    pub fn listen(address: SocketAddr, token_file: &Path, build: String) -> io::Result<Self> {
        if !address.ip().is_loopback() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "agent IPC requires a loopback address",
            ));
        }
        let token = read_token(token_file)?;
        let listener = TcpListener::bind(address)?;
        listener.set_nonblocking(true)?;
        let address = listener.local_addr()?;
        let (outgoing, outbound) = sync_channel(QUEUE_CAPACITY);
        let (inbound, incoming) = sync_channel(QUEUE_CAPACITY);
        let link = Arc::new(Link {
            stopped: AtomicBool::new(false),
            peer: AtomicU64::new(0),
        });
        let worker_link = Arc::clone(&link);
        let worker = thread::Builder::new()
            .name("agent-ipc".to_owned())
            .spawn(move || {
                serve(listener, &token, &build, &worker_link, &inbound, &outbound);
            })?;
        Ok(Self {
            address,
            link,
            outgoing,
            incoming,
            worker: Some(worker),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.address
    }

    /// A new value identifies a reconnect. Pending game decisions stay with the server.
    pub fn peer(&self) -> Option<BridgePeer> {
        let peer = self.link.peer.load(Ordering::Acquire);
        (peer != 0).then_some(BridgePeer(peer))
    }

    pub fn try_recv(&self) -> Result<(BridgePeer, ClientMessage), TryRecvError> {
        self.incoming.try_recv()
    }

    /// The error returns the unsent message by value. A full offer is larger
    /// than clippy's error-size threshold; boxing it would allocate on every refused send.
    #[allow(clippy::result_large_err)]
    pub fn try_send(
        &self,
        peer: BridgePeer,
        message: ServerMessage,
    ) -> Result<(), TrySendError<ServerMessage>> {
        if self.peer() != Some(peer) {
            return Err(TrySendError::Disconnected(message));
        }
        self.outgoing
            .try_send((peer, message))
            .map_err(|error| match error {
                TrySendError::Full((_, message)) => TrySendError::Full(message),
                TrySendError::Disconnected((_, message)) => TrySendError::Disconnected(message),
            })?;
        if let Some(worker) = &self.worker {
            worker.thread().unpark();
        }
        Ok(())
    }
}

impl Drop for LocalBridge {
    fn drop(&mut self) {
        self.link.stopped.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

fn read_token(path: &Path) -> io::Result<String> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(token_error());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o777 != 0o600 {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "agent IPC token file must have mode 0600",
            ));
        }
    }
    let mut text = String::new();
    file.take((TOKEN_BYTES + 3) as u64)
        .read_to_string(&mut text)
        .map_err(|_| token_error())?;
    let token = text.strip_suffix('\n').unwrap_or(&text);
    let token = token.strip_suffix('\r').unwrap_or(token);
    if token.is_empty()
        || token.len() > TOKEN_BYTES
        || !token.bytes().all(|byte| byte.is_ascii_graphic())
    {
        return Err(token_error());
    }
    Ok(token.to_owned())
}

fn token_error() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid agent IPC token file")
}

fn same_token(expected: &str, provided: &str) -> bool {
    expected.len() == provided.len()
        && expected
            .bytes()
            .zip(provided.bytes())
            .fold(0_u8, |difference, (left, right)| {
                difference | (left ^ right)
            })
            == 0
}

fn serve(
    listener: TcpListener,
    token: &str,
    build: &str,
    link: &Link,
    incoming: &SyncSender<(BridgePeer, ClientMessage)>,
    outgoing: &Receiver<(BridgePeer, ServerMessage)>,
) {
    let mut peer_number = 0_u64;
    while !link.stopped.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, address)) if address.ip().is_loopback() => {
                let Some(next) = peer_number.checked_add(1) else {
                    break;
                };
                peer_number = next;
                let _ = exchange(
                    stream,
                    BridgePeer(next),
                    token,
                    build,
                    link,
                    incoming,
                    outgoing,
                );
                link.peer.store(0, Ordering::Release);
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                thread::park_timeout(POLL_INTERVAL);
            }
            Err(_) => break,
        }
    }
}

fn exchange(
    mut stream: TcpStream,
    peer: BridgePeer,
    token: &str,
    build: &str,
    link: &Link,
    incoming: &SyncSender<(BridgePeer, ClientMessage)>,
    outgoing: &Receiver<(BridgePeer, ServerMessage)>,
) -> io::Result<()> {
    stream.set_nonblocking(true)?;
    stream.set_nodelay(true)?;
    let accepted = Instant::now();
    let mut authorized = false;
    let mut reader = FrameReader::default();
    let mut writer = None;
    while !link.stopped.load(Ordering::Acquire) {
        if !authorized && accepted.elapsed() >= HELLO_TIMEOUT {
            return Err(timeout());
        }
        let message = reader.next(&mut stream)?;
        let received = message.is_some();
        if let Some(message) = message {
            match message {
                ClientMessage::Hello { token: provided }
                    if !authorized && same_token(token, &provided) =>
                {
                    writer = Some(PendingWrite::new(&ServerMessage::HelloAck {
                        build: build.to_owned(),
                    })?);
                    authorized = true;
                    link.peer.store(peer.0, Ordering::Release);
                }
                ClientMessage::Hello { .. } => return Err(authentication_error()),
                other if authorized => {
                    incoming.try_send((peer, other)).map_err(|_| {
                        io::Error::new(
                            io::ErrorKind::BrokenPipe,
                            "agent IPC receive queue unavailable",
                        )
                    })?;
                }
                _ => return Err(authentication_error()),
            }
        }

        if authorized && writer.is_none() {
            for _ in 0..QUEUE_CAPACITY {
                match outgoing.try_recv() {
                    Ok((owner, message)) if owner == peer => {
                        writer = Some(PendingWrite::new(&message)?);
                        break;
                    }
                    Ok(_) => {}
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
        }
        let sent = if let Some(pending) = writer.as_mut() {
            pending.flush(&mut stream)?
        } else {
            false
        };
        if sent {
            writer = None;
        }
        if !received && !sent {
            thread::park_timeout(POLL_INTERVAL);
        }
    }
    Ok(())
}

#[derive(Default)]
struct FrameReader {
    started: Option<Instant>,
    header: [u8; HEADER_BYTES],
    header_read: usize,
    payload: Vec<u8>,
    payload_read: usize,
}

impl FrameReader {
    fn next(&mut self, stream: &mut TcpStream) -> io::Result<Option<ClientMessage>> {
        if self
            .started
            .is_some_and(|time| time.elapsed() >= IO_TIMEOUT)
        {
            return Err(timeout());
        }
        let header_complete = fill(stream, &mut self.header, &mut self.header_read)?;
        if self.header_read != 0 {
            self.started.get_or_insert_with(Instant::now);
        }
        if !header_complete {
            return Ok(None);
        }
        if self.payload.is_empty() {
            let length = payload_length(self.header)?;
            self.payload.resize(length, 0);
        }
        if !fill(stream, &mut self.payload, &mut self.payload_read)? {
            return Ok(None);
        }
        let message = decode(&self.payload)?;
        self.header_read = 0;
        self.payload_read = 0;
        self.payload.clear();
        self.started = None;
        Ok(Some(message))
    }
}

fn fill(stream: &mut TcpStream, bytes: &mut [u8], read: &mut usize) -> io::Result<bool> {
    while *read < bytes.len() {
        match stream.read(&mut bytes[*read..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "agent IPC peer disconnected",
                ));
            }
            Ok(count) => *read += count,
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(true)
}

struct PendingWrite {
    started: Instant,
    bytes: Vec<u8>,
    written: usize,
}

impl PendingWrite {
    fn new(message: &ServerMessage) -> io::Result<Self> {
        Ok(Self {
            started: Instant::now(),
            bytes: encode(message)?,
            written: 0,
        })
    }

    fn flush(&mut self, stream: &mut TcpStream) -> io::Result<bool> {
        if self.started.elapsed() >= IO_TIMEOUT {
            return Err(timeout());
        }
        while self.written < self.bytes.len() {
            match stream.write(&self.bytes[self.written..]) {
                Ok(0) => {
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "agent IPC peer disconnected",
                    ));
                }
                Ok(count) => self.written += count,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        Ok(true)
    }
}

fn timeout() -> io::Error {
    io::Error::new(io::ErrorKind::TimedOut, "agent IPC frame timed out")
}

fn authentication_error() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "agent IPC authentication failed",
    )
}

#[cfg(test)]
mod tests {
    use std::fs::{self, OpenOptions};
    use std::net::{Ipv4Addr, Shutdown};
    use std::path::PathBuf;

    use crate::controller::DecisionOutcome;
    use crate::service_protocol::{ServiceFailure, read_frame, write_frame};

    use super::*;

    const TEST_TOKEN: &str = "test-only-token";
    static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

    struct TokenFile(PathBuf);

    impl TokenFile {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "crucible-agent-ipc-test-{}-{}",
                std::process::id(),
                NEXT_FILE.fetch_add(1, Ordering::Relaxed)
            ));
            let mut options = OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            writeln!(options.open(&path).unwrap(), "{TEST_TOKEN}").unwrap();
            Self(path)
        }
    }

    impl Drop for TokenFile {
        fn drop(&mut self) {
            let _ = fs::remove_file(&self.0);
        }
    }

    fn eventually<T>(mut f: impl FnMut() -> Option<T>) -> T {
        let started = Instant::now();
        loop {
            if let Some(value) = f() {
                return value;
            }
            assert!(started.elapsed() < Duration::from_secs(3));
            thread::sleep(POLL_INTERVAL);
        }
    }

    fn stream(bridge: &LocalBridge) -> TcpStream {
        let stream = TcpStream::connect(bridge.local_addr()).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        stream
    }

    fn authenticate(bridge: &LocalBridge) -> (TcpStream, BridgePeer) {
        let mut stream = stream(bridge);
        let hello = encode(&ClientMessage::Hello {
            token: TEST_TOKEN.into(),
        })
        .unwrap();
        stream.write_all(&hello[..2]).unwrap();
        thread::sleep(POLL_INTERVAL * 3);
        stream.write_all(&hello[2..]).unwrap();
        assert_eq!(
            read_frame::<ServerMessage>(&mut stream).unwrap(),
            ServerMessage::HelloAck {
                build: "0.3.0@0123456789ab".to_owned(),
            }
        );
        (stream, eventually(|| bridge.peer()))
    }

    fn health() -> ClientMessage {
        ClientMessage::Health {
            offer_id: 1,
            decision_id: "issued-by-gateway".to_owned(),
            reason: ServiceFailure::QuotaExhausted,
        }
    }

    #[test]
    fn authenticates_before_forwarding_and_marks_new_socket_after_restart() {
        let token = TokenFile::new();
        let bridge = LocalBridge::listen(
            (Ipv4Addr::LOCALHOST, 0).into(),
            &token.0,
            "0.3.0@0123456789ab".into(),
        )
        .unwrap();
        let mut unauthenticated = stream(&bridge);
        write_frame(&mut unauthenticated, &health()).unwrap();
        assert!(read_frame::<ServerMessage>(&mut unauthenticated).is_err());
        assert_eq!(bridge.peer(), None);
        assert!(matches!(bridge.try_recv(), Err(TryRecvError::Empty)));
        drop(unauthenticated);

        let mut wrong_token = stream(&bridge);
        write_frame(
            &mut wrong_token,
            &ClientMessage::Hello {
                token: "different".into(),
            },
        )
        .unwrap();
        assert!(read_frame::<ServerMessage>(&mut wrong_token).is_err());
        assert_eq!(bridge.peer(), None);
        drop(wrong_token);

        let (mut first, first_peer) = authenticate(&bridge);
        write_frame(&mut first, &health()).unwrap();
        let (peer, message) = eventually(|| bridge.try_recv().ok());
        assert_eq!(peer, first_peer);
        assert!(matches!(
            message,
            ClientMessage::Health {
                offer_id: 1,
                reason: ServiceFailure::QuotaExhausted,
                ..
            }
        ));
        first.shutdown(Shutdown::Both).unwrap();
        drop(first);
        eventually(|| bridge.peer().is_none().then_some(()));

        let (mut second, second_peer) = authenticate(&bridge);
        assert_ne!(first_peer, second_peer);
        let response = ServerMessage::Result {
            offer_id: 1,
            decision_id: "issued-by-gateway".into(),
            outcome: DecisionOutcome::Completed,
        };
        assert!(matches!(
            bridge.try_send(first_peer, response.clone()),
            Err(TrySendError::Disconnected(_))
        ));
        bridge.try_send(second_peer, response.clone()).unwrap();
        assert_eq!(read_frame::<ServerMessage>(&mut second).unwrap(), response);
    }

    #[test]
    fn receive_queue_stays_bounded_when_simulation_is_not_polling() {
        let token = TokenFile::new();
        let bridge = LocalBridge::listen(
            (Ipv4Addr::LOCALHOST, 0).into(),
            &token.0,
            "0.3.0@0123456789ab".into(),
        )
        .unwrap();
        let (mut client, peer) = authenticate(&bridge);
        let burst = encode(&health()).unwrap().repeat(QUEUE_CAPACITY + 1);
        client.write_all(&burst).unwrap();
        eventually(|| bridge.peer().is_none().then_some(()));
        for _ in 0..QUEUE_CAPACITY {
            let (incoming, _) = bridge.try_recv().ok().unwrap();
            assert_eq!(incoming, peer);
        }
        assert!(matches!(bridge.try_recv(), Err(TryRecvError::Empty)));
    }

    #[cfg(unix)]
    #[test]
    fn requires_a_private_token_file() {
        use std::os::unix::fs::PermissionsExt;

        let token = TokenFile::new();
        fs::set_permissions(&token.0, fs::Permissions::from_mode(0o644)).unwrap();
        let result = LocalBridge::listen(
            (Ipv4Addr::LOCALHOST, 0).into(),
            &token.0,
            "0.3.0@0123456789ab".into(),
        );
        assert_eq!(
            result.err().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
    }
}
