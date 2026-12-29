//! HTTP endpoints for the official SS14 launcher.
//!
//! The launcher at the address `ss14://host:port` reads `GET /status` and `GET /info` over TCP on the same port
//! number as the game UDP, then downloads the content zip from `build.download_url` and checks its
//! SHA-256 against `build.hash`. It fetches the engine itself by `build.engine_version`. The format is described in
//! `docs/research/launcher-endpoints.md` (clean room: public documentation and responses of live
//! servers). Only the zip download mode is implemented, without a manifest or ACZ.
//!
//! The port is open to strangers. Every connection has its own thread, carries one request and has limits on time and
//! on the number of connections per address, so a slow or silent client does not hold up the others.

use std::collections::HashMap;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::net::{IpAddr, Ipv6Addr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crucible_ecs::World;
use crucible_loop::RoundPhase;
use crucible_players::{Players, SessionStatus};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Engine version of the pinned client: an SS14 fork on an unmodified RobustToolbox v294.0.3.
pub(crate) const DEFAULT_ENGINE_VERSION: &str = "294.0.3";
pub(crate) const DEFAULT_FORK_ID: &str = "crucible";
const ZIP_PATH: &str = "/client.zip";
/// How often the server loop refreshes the status snapshot.
const STATUS_PERIOD: Duration = Duration::from_secs(1);
/// Concurrent content zip downloads; beyond that, `503` with `Retry-After`.
const MAX_DOWNLOADS: usize = 32;
/// Open connections, downloads included. Each one takes a thread and at most two file descriptors.
const MAX_CONNECTIONS: usize = 256;
/// Connections that one address may have open besides its downloads.
const SPARE_CONNECTIONS_PER_ADDRESS: usize = 16;
/// How often the listener looks for a new connection and for the end of the server.
const ACCEPT_PERIOD: Duration = Duration::from_millis(20);
/// A client must send its request within this time and this size.
const REQUEST_TIME: Duration = Duration::from_secs(10);
const MAX_REQUEST_HEAD: usize = 8 * 1024;
/// How long a finished connection waits for the client to close it.
const CLOSE_TIME: Duration = Duration::from_secs(2);
/// A response ends when its client accepts no data for this long.
const WRITE_STALL: Duration = Duration::from_secs(30);
/// The same for the content zip. The system reports progress only after a large part of its send buffer has left,
/// which takes longer than 30 seconds on a slow shared uplink.
const ZIP_STALL: Duration = Duration::from_secs(150);
/// After the grace time a download must keep this average speed, in bytes per second. It is low on purpose: many
/// players may share the slow uplink of a home server, and a download that is cut off starts again from zero.
const LOWEST_SPEED: f64 = 8.0 * 1024.0;
const SPEED_GRACE: Duration = Duration::from_secs(60);
const ZIP_CHUNK: usize = 256 * 1024;
/// Settings from the `--launcher-*` keys.
#[derive(Clone, Debug)]
pub(crate) struct LauncherConfig {
    pub(crate) client_zip: PathBuf,
    pub(crate) engine_version: String,
    pub(crate) fork_id: String,
    pub(crate) description: String,
    /// Concurrent content zip downloads that one address may have.
    pub(crate) downloads_per_address: usize,
}
impl LauncherConfig {
    pub(crate) fn new(client_zip: PathBuf) -> Self {
        Self {
            client_zip,
            engine_version: DEFAULT_ENGINE_VERSION.to_owned(),
            fork_id: DEFAULT_FORK_ID.to_owned(),
            description: String::new(),
            downloads_per_address: 8,
        }
    }
}

/// What the server reports about itself, apart from the build.
#[derive(Clone, Debug)]
pub(crate) struct ServerIdentity {
    pub(crate) name: String,
    pub(crate) preset: String,
    pub(crate) soft_max_players: i64,
}

/// Snapshot of the changing part of `/status`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct StatusSnapshot {
    pub(crate) players: usize,
    pub(crate) run_level: u8,
    pub(crate) round_id: u32,
}

impl StatusSnapshot {
    pub(crate) fn capture(world: &World, phase: RoundPhase, round: u32) -> Self {
        let players = world.resource::<Players>().map_or(0, |players| {
            players
                .sessions()
                .filter(|session| {
                    matches!(
                        session.status(),
                        SessionStatus::Connected | SessionStatus::InGame
                    )
                })
                .count()
        });
        Self {
            players,
            run_level: run_level(phase),
            round_id: round,
        }
    }
}

/// The launcher `run_level`: 0 is the lobby before a round, 1 is a running round, 2 is after a round.
fn run_level(phase: RoundPhase) -> u8 {
    match phase {
        RoundPhase::Lobby | RoundPhase::PreRound => 0,
        RoundPhase::InRound => 1,
        RoundPhase::PostRound => 2,
    }
}

struct Shared {
    identity: ServerIdentity,
    config: LauncherConfig,
    /// SHA-256 of the content zip, 64 hex characters in upper case.
    hash: String,
    status: Mutex<StatusSnapshot>,
    connections: Places,
    downloads: Places,
    stopping: AtomicBool,
}
impl Shared {
    fn status_json(&self) -> Value {
        let status = *self.status.lock().expect("status snapshot");
        json!({
            "name": self.identity.name,
            "players": status.players,
            "soft_max_players": self.identity.soft_max_players,
            "tags": [],
            "map": Value::Null,
            "preset": self.identity.preset,
            "round_id": status.round_id,
            "run_level": status.run_level,
            "panic_bunker": false,
        })
    }

    fn info_json(&self, host: &str) -> Value {
        json!({
            "connect_address": "",
            "auth": { "mode": "Disabled", "public_key": "" },
            "build": {
                "engine_version": self.config.engine_version,
                "fork_id": self.config.fork_id,
                "version": &self.hash[..16],
                "download_url": format!("http://{host}{ZIP_PATH}"),
                "hash": self.hash,
                "acz": false,
            },
            "desc": self.config.description,
            "links": [],
        })
    }
}

/// The launcher HTTP server on its own threads. Stopped on `drop`.
pub(crate) struct LauncherHttp {
    shared: Arc<Shared>,
    listener: Option<JoinHandle<()>>,
    local_addr: SocketAddr,
    last_update: Option<Instant>,
}

impl LauncherHttp {
    /// Computes the SHA-256 of the content zip and opens HTTP on `bind` (TCP).
    pub(crate) fn start(
        bind: SocketAddr,
        config: LauncherConfig,
        identity: ServerIdentity,
    ) -> Result<Self, String> {
        let hash = sha256_hex(&config.client_zip)
            .map_err(|error| format!("content zip {}: {error}", config.client_zip.display()))?;
        let listener = TcpListener::bind(bind)
            .and_then(|listener| listener.set_nonblocking(true).map(|()| listener))
            .map_err(|error| format!("launcher HTTP on TCP {bind}: {error}"))?;
        let local_addr = listener
            .local_addr()
            .map_err(|error| format!("launcher HTTP address: {error}"))?;
        let per_address = config.downloads_per_address.max(1);
        let shared = Arc::new(Shared {
            identity,
            config,
            hash,
            status: Mutex::new(StatusSnapshot::default()),
            connections: Places::new(
                MAX_CONNECTIONS,
                per_address.saturating_add(SPARE_CONNECTIONS_PER_ADDRESS),
            ),
            downloads: Places::new(MAX_DOWNLOADS, per_address),
            stopping: AtomicBool::new(false),
        });
        let thread = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("launcher-http".into())
                .spawn(move || accept(&shared, &listener, local_addr))
                .map_err(|error| format!("launcher HTTP thread: {error}"))?
        };
        tracing::info!(
            address = %local_addr,
            hash = %shared.hash,
            zip = %shared.config.client_zip.display(),
            engine = %shared.config.engine_version,
            "launcher HTTP listening on TCP"
        );
        Ok(Self {
            shared,
            listener: Some(thread),
            local_addr,
            last_update: None,
        })
    }

    #[cfg(test)]
    pub(crate) fn local_addr(&self) -> SocketAddr {
        self.local_addr
    }

    /// Refreshes the status snapshot at most once per second.
    pub(crate) fn update(&mut self, capture: impl FnOnce() -> StatusSnapshot) {
        let now = Instant::now();
        if self
            .last_update
            .is_some_and(|last| now.duration_since(last) < STATUS_PERIOD)
        {
            return;
        }
        self.last_update = Some(now);
        *self.shared.status.lock().expect("status snapshot") = capture();
    }

    #[cfg(test)]
    pub(crate) fn set_status(&self, status: StatusSnapshot) {
        *self.shared.status.lock().expect("status snapshot") = status;
    }
}

impl Drop for LauncherHttp {
    fn drop(&mut self) {
        // The listener thread never waits for a client. Running downloads see the flag at their next write.
        self.shared.stopping.store(true, Ordering::Release);
        if let Some(listener) = self.listener.take() {
            let _ = listener.join();
        }
        tracing::info!(address = %self.local_addr, "launcher HTTP stopped");
    }
}

pub(super) fn sha256_hex(path: &Path) -> std::io::Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1 << 20];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02X}"))
        .collect())
}

/// Counted places with a limit in total and for one address.
#[derive(Clone)]
struct Places {
    held: Arc<Mutex<HashMap<IpAddr, usize>>>,
    total: usize,
    per_address: usize,
}

/// One held place. It is free again when this value is dropped.
struct Place {
    places: Places,
    owner: IpAddr,
}

impl Places {
    fn new(total: usize, per_address: usize) -> Self {
        Self {
            held: Arc::default(),
            total,
            per_address,
        }
    }

    fn take(&self, address: IpAddr) -> Option<Place> {
        let owner = place_owner(address);
        let mut held = self.held.lock().expect("places");
        if held.values().sum::<usize>() >= self.total
            || held.get(&owner).copied().unwrap_or(0) >= self.per_address
        {
            return None;
        }
        *held.entry(owner).or_default() += 1;
        drop(held);
        Some(Place {
            places: self.clone(),
            owner,
        })
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        let mut held = self.places.held.lock().expect("places");
        if let Some(count) = held.get_mut(&self.owner) {
            *count -= 1;
            if *count == 0 {
                held.remove(&self.owner);
            }
        }
    }
}

/// The part of an address that one computer usually cannot change: an IPv6 host owns a whole /64.
fn place_owner(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => IpAddr::V6(Ipv6Addr::from_bits(v6.to_bits() >> 64 << 64)),
        v4 => v4,
    }
}

/// Takes connections until the server stops. No error ends the loop: a lack of file descriptors passes.
fn accept(shared: &Arc<Shared>, listener: &TcpListener, local_addr: SocketAddr) {
    let mut failing = false;
    while !shared.stopping.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, peer)) => {
                failing = false;
                // Beyond the limits the connection is closed without an answer.
                let Some(place) = shared.connections.take(peer.ip()) else {
                    continue;
                };
                let shared = Arc::clone(shared);
                let spawned = std::thread::Builder::new()
                    .name("launcher-client".into())
                    .spawn(move || {
                        let _place = place;
                        if let Err(error) = serve(&shared, &stream, peer, local_addr) {
                            tracing::debug!(%peer, %error, "launcher request ended early");
                        }
                    });
                if let Err(error) = spawned {
                    tracing::warn!(%error, "no thread for a launcher request");
                }
            }
            Err(error) if error.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(ACCEPT_PERIOD);
            }
            Err(error) => {
                if !std::mem::replace(&mut failing, true) {
                    tracing::warn!(%error, "launcher HTTP cannot accept connections, trying again");
                }
                std::thread::sleep(ACCEPT_PERIOD);
            }
        }
    }
}

struct RequestHead {
    method: String,
    path: String,
    host: Option<String>,
}

impl RequestHead {
    fn parse(head: &[u8]) -> Option<Self> {
        let text = String::from_utf8_lossy(head);
        let mut lines = text.split("\r\n");
        let words: Vec<_> = lines.next()?.split(' ').collect();
        let [method, target, version] = words[..] else {
            return None;
        };
        if !version.starts_with("HTTP/1.") || !target.starts_with('/') {
            return None;
        }
        let host = lines
            .filter_map(|line| line.split_once(':'))
            .find(|(name, _)| name.eq_ignore_ascii_case("Host"))
            .map(|(_, value)| value.trim().to_owned());
        Some(Self {
            method: method.to_owned(),
            path: target.split('?').next().unwrap_or("").to_owned(),
            host,
        })
    }

    /// Host and port for `download_url`: the request `Host` header, otherwise the socket address.
    fn host(&self, local_addr: SocketAddr) -> String {
        self.host
            .clone()
            .filter(|host| {
                !host.is_empty()
                    && host.chars().all(|c| {
                        c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']')
                    })
            })
            .unwrap_or_else(|| local_addr.to_string())
    }
}

/// Reads up to the empty line. The time limit covers the whole request, not one read.
fn read_head(mut stream: &TcpStream, limit: Duration) -> std::io::Result<Vec<u8>> {
    let deadline = Instant::now() + limit;
    let mut head = Vec::new();
    let mut buffer = [0; 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        stream.set_read_timeout(Some(left))?;
        let read = stream.read(&mut buffer)?;
        if read == 0 {
            return Err(ErrorKind::UnexpectedEof.into());
        }
        head.extend_from_slice(&buffer[..read]);
        if let Some(end) = head.windows(4).position(|window| window == b"\r\n\r\n") {
            head.truncate(end);
            return Ok(head);
        }
        if head.len() > MAX_REQUEST_HEAD {
            return Err(std::io::Error::other("the request is too long"));
        }
    }
}

/// Answers the one request of a connection and closes it.
fn serve(
    shared: &Shared,
    stream: &TcpStream,
    peer: SocketAddr,
    local_addr: SocketAddr,
) -> std::io::Result<()> {
    stream.set_nonblocking(false)?;
    stream.set_write_timeout(Some(WRITE_STALL))?;
    let head = read_head(stream, REQUEST_TIME)?;
    match RequestHead::parse(&head) {
        Some(request) => answer(shared, stream, &request, peer, local_addr)?,
        None => respond(stream, false, "400 Bad Request", "", b"Bad Request")?,
    }
    // Closing with unread input resets the connection and may lose the end of the response.
    stream.shutdown(Shutdown::Write)?;
    let deadline = Instant::now() + CLOSE_TIME;
    let mut rest = [0; 1024];
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Ok(());
        }
        stream.set_read_timeout(Some(left))?;
        if !matches!((&mut &*stream).read(&mut rest), Ok(read) if read > 0) {
            return Ok(());
        }
    }
}

fn answer(
    shared: &Shared,
    stream: &TcpStream,
    request: &RequestHead,
    peer: SocketAddr,
    local_addr: SocketAddr,
) -> std::io::Result<()> {
    const JSON: &str = "Content-Type: application/json\r\nAccess-Control-Allow-Origin: *\r\n";
    const TEXT: &str = "Content-Type: text/plain\r\n";
    let head_only = request.method == "HEAD";
    if !head_only && request.method != "GET" {
        let body = b"Method Not Allowed";
        return respond(
            stream,
            false,
            "405 Method Not Allowed",
            "Allow: GET, HEAD\r\n",
            body,
        );
    }
    match request.path.as_str() {
        "/status" => {
            let body = shared.status_json().to_string();
            respond(stream, head_only, "200 OK", JSON, body.as_bytes())
        }
        "/info" => {
            let body = shared.info_json(&request.host(local_addr)).to_string();
            respond(stream, head_only, "200 OK", JSON, body.as_bytes())
        }
        ZIP_PATH => {
            let Some(_place) = shared.downloads.take(peer.ip()) else {
                let retry = "Retry-After: 30\r\n";
                let body = b"Service Unavailable";
                return respond(stream, head_only, "503 Service Unavailable", retry, body);
            };
            let started = Instant::now();
            let result = send_zip(shared, stream, head_only);
            let seconds = started.elapsed().as_secs_f32();
            match result {
                Ok(bytes) => {
                    tracing::info!(%peer, bytes, seconds, "content zip served to the launcher");
                    Ok(())
                }
                Err(error) => {
                    tracing::info!(%peer, %error, seconds, "content zip download aborted");
                    Err(error)
                }
            }
        }
        _ => respond(stream, head_only, "404 Not Found", TEXT, b"Not Found"),
    }
}

/// Sends a whole response. `headers` are complete lines.
fn respond(
    mut stream: &TcpStream,
    head_only: bool,
    status: &str,
    headers: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let length = body.len();
    let mut response = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {length}\r\nConnection: close\r\n\r\n"
    )
    .into_bytes();
    if !head_only {
        response.extend_from_slice(body);
    }
    stream.write_all(&response)
}

/// The response to `GET`/`HEAD /client.zip`. Returns the number of body bytes.
fn send_zip(shared: &Shared, mut stream: &TcpStream, head_only: bool) -> std::io::Result<u64> {
    let mut file = File::open(&shared.config.client_zip)?;
    let length = file.metadata()?.len();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {length}\r\n\
         Access-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"
    )?;
    if head_only {
        return Ok(0);
    }
    stream.set_write_timeout(Some(ZIP_STALL))?;
    let started = Instant::now();
    let mut sent = 0;
    let mut buffer = vec![0; ZIP_CHUNK];
    loop {
        let read = file.read(&mut buffer)?;
        if read == 0 {
            return Ok(sent);
        }
        let mut chunk = &buffer[..read];
        while !chunk.is_empty() {
            let written = match stream.write(chunk) {
                Ok(0) => return Err(ErrorKind::WriteZero.into()),
                Ok(written) => written,
                Err(error) if error.kind() == ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            };
            chunk = &chunk[written..];
            sent += written as u64;
            if shared.stopping.load(Ordering::Acquire) {
                return Err(std::io::Error::other("the server is stopping"));
            }
            if too_slow(sent, started.elapsed()) {
                return Err(std::io::Error::other("the client reads too slowly"));
            }
        }
    }
}

fn too_slow(sent: u64, elapsed: Duration) -> bool {
    elapsed > SPEED_GRACE && (sent as f64) < elapsed.as_secs_f64() * LOWEST_SPEED
}
#[cfg(test)]
mod tests {
    use super::*;

    fn zip_fixture(bytes: &[u8]) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "crucible-launcher-{}-{}.zip",
            std::process::id(),
            bytes.len()
        ));
        std::fs::write(&path, bytes).expect("build file");
        path
    }

    fn start(bytes: &[u8]) -> LauncherHttp {
        LauncherHttp::start(
            "127.0.0.1:0".parse().unwrap(),
            LauncherConfig::new(zip_fixture(bytes)),
            ServerIdentity {
                name: "Crucible field".into(),
                preset: "StationExpanded".into(),
                soft_max_players: 16,
            },
        )
        .expect("launcher HTTP")
    }

    /// Raw HTTP/1.0 request: response headers and body.
    fn request(addr: SocketAddr, method: &str, path: &str) -> (String, Vec<u8>) {
        let mut stream = TcpStream::connect(addr).expect("TCP");
        write!(
            stream,
            "{method} {path} HTTP/1.0\r\nHost: example.test:1212\r\n\r\n"
        )
        .unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).unwrap();
        let split = raw
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
            .expect("end of headers");
        let head = String::from_utf8(raw[..split].to_vec()).unwrap();
        (head, raw[split + 4..].to_vec())
    }

    fn has_header(head: &str, name: &str, value: &str) -> bool {
        head.lines().any(|line| {
            line.split_once(':').is_some_and(|(key, rest)| {
                key.eq_ignore_ascii_case(name) && rest.trim().eq_ignore_ascii_case(value)
            })
        })
    }

    #[test]
    fn status_reports_players_phase_and_preset() {
        let http = start(b"status fixture");
        http.set_status(StatusSnapshot {
            players: 4,
            run_level: 1,
            round_id: 7,
        });
        let (head, body) = request(http.local_addr(), "GET", "/status");
        assert!(
            head.starts_with("HTTP/1.0 200") || head.starts_with("HTTP/1.1 200"),
            "{head}"
        );
        assert!(
            has_header(&head, "Content-Type", "application/json"),
            "{head}"
        );
        assert!(
            has_header(&head, "Access-Control-Allow-Origin", "*"),
            "{head}"
        );
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["name"], "Crucible field");
        assert_eq!(json["players"], 4);
        assert_eq!(json["soft_max_players"], 16);
        assert_eq!(json["run_level"], 1);
        assert_eq!(json["round_id"], 7);
        assert_eq!(json["preset"], "StationExpanded");
        assert_eq!(json["panic_bunker"], false);
        assert!(json["tags"].as_array().unwrap().is_empty());
        assert!(json["map"].is_null());
    }

    #[test]
    fn info_describes_the_build_and_the_download_matches_its_hash() {
        let bytes = b"content zip fixture for the launcher".repeat(1000);
        let http = start(&bytes);
        let (head, body) = request(http.local_addr(), "GET", "/info");
        assert!(
            has_header(&head, "Content-Type", "application/json"),
            "{head}"
        );
        let json: Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["connect_address"], "");
        assert_eq!(json["auth"]["mode"], "Disabled");
        let build = &json["build"];
        assert_eq!(build["engine_version"], DEFAULT_ENGINE_VERSION);
        assert_eq!(build["fork_id"], DEFAULT_FORK_ID);
        assert_eq!(build["acz"], false);
        assert_eq!(build["download_url"], "http://example.test:1212/client.zip");
        let hash = build["hash"].as_str().unwrap();
        assert_eq!(hash.len(), 64);
        assert!(
            hash.chars()
                .all(|c| c.is_ascii_digit() || c.is_ascii_uppercase())
        );
        assert_eq!(build["version"], &hash[..16]);

        let (head, zip) = request(http.local_addr(), "GET", "/client.zip");
        assert!(
            has_header(&head, "Content-Type", "application/zip"),
            "{head}"
        );
        assert!(
            has_header(&head, "Content-Length", &bytes.len().to_string()),
            "{head}"
        );
        assert_eq!(zip, bytes);
        let digest: String = Sha256::digest(&zip)
            .iter()
            .map(|byte| format!("{byte:02X}"))
            .collect();
        assert_eq!(digest, hash);
    }

    #[test]
    fn unknown_path_is_not_found_and_head_has_no_body() {
        let http = start(b"head fixture");
        let (head, body) = request(http.local_addr(), "GET", "/nonexistent");
        assert!(head.contains(" 404"), "{head}");
        assert_eq!(body, b"Not Found");
        let (head, body) = request(http.local_addr(), "HEAD", "/status");
        assert!(head.contains(" 200"), "{head}");
        assert!(body.is_empty());
    }

    #[test]
    fn status_answers_while_a_zip_download_is_stalled() {
        // The client started downloading a big zip and does not read: the download thread blocks on the socket.
        let bytes = vec![7u8; 48 * 1024 * 1024];
        let http = start(&bytes);
        let mut stalled = TcpStream::connect(http.local_addr()).expect("TCP");
        write!(
            stalled,
            "GET /client.zip HTTP/1.1\r\nHost: example.test:1212\r\n\r\n"
        )
        .unwrap();
        let mut first = [0u8; 16];
        stalled.read_exact(&mut first).unwrap();
        assert_eq!(&first, b"HTTP/1.1 200 OK\r");

        let started = Instant::now();
        let (head, body) = request(http.local_addr(), "GET", "/status");
        assert!(head.contains(" 200"), "{head}");
        assert!(serde_json::from_slice::<Value>(&body).is_ok());
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "/status waited for a download: {:?}",
            started.elapsed()
        );
        drop(stalled);
    }

    #[test]
    fn one_address_cannot_take_every_place() {
        let places = Places::new(8, 3);
        let take = |address: &str| places.take(address.parse().unwrap());
        let mut held: Vec<_> = (0..3)
            .map(|_| take("192.0.2.1").expect("a free place"))
            .collect();
        assert!(take("192.0.2.1").is_none());
        assert!(take("::ffff:192.0.2.1").is_none());
        held.extend((1..=3).map(|host| take(&format!("2001:db8::{host}")).expect("a free place")));
        assert!(take("2001:db8::4").is_none(), "one /64 is one owner");
        held.push(take("192.0.2.2").expect("a free place"));
        held.push(take("192.0.2.3").expect("a free place"));
        assert!(take("192.0.2.4").is_none(), "all places are taken");
        held.clear();
        assert!(take("192.0.2.1").is_some());
    }

    #[test]
    fn silent_connections_neither_block_nor_end_the_listener() {
        let http = start(b"silent connections");
        let silent: Vec<_> = (0..200)
            .map(|_| TcpStream::connect(http.local_addr()).expect("TCP"))
            .collect();
        // The address has no free connection now. The listener must survive that and serve it later.
        drop(silent);
        let ask = || -> std::io::Result<String> {
            let mut stream = TcpStream::connect(http.local_addr())?;
            stream.write_all(b"GET /status HTTP/1.1\r\n\r\n")?;
            let mut answer = String::new();
            stream.read_to_string(&mut answer)?;
            Ok(answer)
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ask().is_ok_and(|answer| answer.contains(" 200")) {
            assert!(Instant::now() < deadline, "no answer after the flood");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
    #[test]
    fn a_second_request_during_a_download_blocks_neither_others_nor_the_stop() {
        let bytes = vec![7u8; 46 * 1024 * 1024];
        let http = start(&bytes);
        let mut stalled = TcpStream::connect(http.local_addr()).expect("TCP");
        let one = |path: &str| format!("GET {path} HTTP/1.1\r\nHost: example.test:1212\r\n\r\n");
        write!(stalled, "{}{}", one("/client.zip"), one("/status")).unwrap();
        let mut first = [0u8; 16];
        stalled.read_exact(&mut first).unwrap();
        let started = Instant::now();
        let (head, _) = request(http.local_addr(), "GET", "/status");
        assert!(head.contains(" 200"), "{head}");
        drop(http);
        assert!(started.elapsed() < Duration::from_secs(5));
        drop(stalled);
    }

    #[test]
    fn downloads_beyond_the_limit_of_an_address_are_asked_to_wait() {
        let bytes = vec![7u8; 47 * 1024 * 1024];
        let http = start(&bytes);
        let stalled: Vec<_> = (0..http.shared.config.downloads_per_address)
            .map(|_| {
                let mut stream = TcpStream::connect(http.local_addr()).expect("TCP");
                write!(stream, "GET /client.zip HTTP/1.1\r\n\r\n").unwrap();
                stream.read_exact(&mut [0u8; 16]).unwrap();
                stream
            })
            .collect();
        let (head, _) = request(http.local_addr(), "GET", "/client.zip");
        assert!(head.contains(" 503"), "{head}");
        assert!(has_header(&head, "Retry-After", "30"), "{head}");
        drop(stalled);
    }

    #[test]
    fn a_request_has_a_time_limit_and_a_size_limit() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let pair = || {
            let client = TcpStream::connect(listener.local_addr().unwrap()).unwrap();
            (client, listener.accept().unwrap().0)
        };
        let (mut client, server) = pair();
        write!(client, "GET /status HTTP/1.1\r\n").unwrap();
        let started = Instant::now();
        assert!(read_head(&server, Duration::from_millis(200)).is_err());
        assert!(started.elapsed() < Duration::from_secs(5));
        let (mut client, server) = pair();
        client.write_all(&[b'a'; 2 * MAX_REQUEST_HEAD]).unwrap();
        assert!(read_head(&server, Duration::from_secs(5)).is_err());
    }

    #[test]
    fn a_wrong_request_gets_an_answer() {
        let http = start(b"wrong requests");
        let (head, _) = request(http.local_addr(), "POST", "/status");
        assert!(head.contains(" 405"), "{head}");
        let (head, _) = request(http.local_addr(), "GET", "status");
        assert!(head.contains(" 400"), "{head}");
    }

    #[test]
    fn a_trickling_download_is_too_slow_only_after_the_grace_time() {
        assert!(!too_slow(0, SPEED_GRACE));
        assert!(too_slow(512 * 1024, Duration::from_secs(120)));
        assert!(!too_slow(2 * 1024 * 1024, Duration::from_secs(120)));
    }
    #[test]
    fn head_of_the_zip_has_length_and_no_body() {
        let bytes = b"head of the zip".repeat(100);
        let http = start(&bytes);
        let (head, body) = request(http.local_addr(), "HEAD", "/client.zip");
        assert!(head.contains(" 200"), "{head}");
        assert!(
            has_header(&head, "Content-Length", &bytes.len().to_string()),
            "{head}"
        );
        assert!(body.is_empty());
    }

    #[test]
    fn run_level_follows_the_round_phase() {
        assert_eq!(run_level(RoundPhase::Lobby), 0);
        assert_eq!(run_level(RoundPhase::PreRound), 0);
        assert_eq!(run_level(RoundPhase::InRound), 1);
        assert_eq!(run_level(RoundPhase::PostRound), 2);
    }

    #[test]
    fn missing_zip_stops_the_start() {
        let error = LauncherHttp::start(
            "127.0.0.1:0".parse().unwrap(),
            LauncherConfig::new(PathBuf::from("/nonexistent/client.zip")),
            ServerIdentity {
                name: String::new(),
                preset: String::new(),
                soft_max_players: 0,
            },
        )
        .err()
        .expect("no file, no start");
        assert!(error.contains("content zip"), "{error}");
    }
}
