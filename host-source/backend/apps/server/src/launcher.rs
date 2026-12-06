//! HTTP endpoints for the official SS14 launcher.
//!
//! The launcher at the address `ss14://host:port` reads `GET /status` and `GET /info` over TCP on the same port
//! number as the game UDP, then downloads the content zip from `build.download_url` and checks its
//! SHA-256 against `build.hash`. It fetches the engine itself by `build.engine_version`. The format is described in
//! `docs/research/launcher-endpoints.md` (clean room: public documentation and responses of live
//! servers). Only the zip download mode is implemented, without a manifest or ACZ.

use std::fs::File;
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crucible_ecs::World;
use crucible_loop::RoundPhase;
use crucible_players::{Players, SessionStatus};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tiny_http::{Header, Method, Request, Response, Server, StatusCode};

/// Engine version of the pinned client: an SS14 fork on an unmodified RobustToolbox v294.0.3.
pub(crate) const DEFAULT_ENGINE_VERSION: &str = "294.0.3";
pub(crate) const DEFAULT_FORK_ID: &str = "crucible";
const ZIP_PATH: &str = "/client.zip";
/// How often the server loop refreshes the status snapshot.
const STATUS_PERIOD: Duration = Duration::from_secs(1);
/// Concurrent content zip downloads; beyond that, `503` with `Retry-After`.
const MAX_DOWNLOADS: usize = 8;
/// The zip write chunk to the socket. `tiny_http` buffers a response in 1 KB pieces, and `Response::from_file` went
/// onto the network in 1 KB chunks (about 0.2-0.4 MB/s on a link where SSH gives 4-5 MB/s). A write larger than
/// the buffer goes to the socket directly.
const ZIP_CHUNK: usize = 256 * 1024;

/// Settings from the `--launcher-*` keys.
#[derive(Clone, Debug)]
pub(crate) struct LauncherConfig {
    pub(crate) client_zip: PathBuf,
    pub(crate) engine_version: String,
    pub(crate) fork_id: String,
    pub(crate) description: String,
}

impl LauncherConfig {
    pub(crate) fn new(client_zip: PathBuf) -> Self {
        Self {
            client_zip,
            engine_version: DEFAULT_ENGINE_VERSION.to_owned(),
            fork_id: DEFAULT_FORK_ID.to_owned(),
            description: String::new(),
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
    /// Zip downloads currently running on their own threads.
    downloads: AtomicUsize,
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

/// The launcher HTTP server on a separate thread. Stopped on `drop`.
pub(crate) struct LauncherHttp {
    shared: Arc<Shared>,
    server: Arc<Server>,
    thread: Option<JoinHandle<()>>,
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
        let server =
            Server::http(bind).map_err(|error| format!("launcher HTTP on TCP {bind}: {error}"))?;
        let local_addr = server
            .server_addr()
            .to_ip()
            .ok_or("launcher HTTP is not listening on TCP")?;
        let server = Arc::new(server);
        let shared = Arc::new(Shared {
            identity,
            config,
            hash,
            status: Mutex::new(StatusSnapshot::default()),
            downloads: AtomicUsize::new(0),
        });
        let thread = {
            let server = Arc::clone(&server);
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("launcher-http".into())
                .spawn(move || {
                    // `recv` returns an error after `unblock` on shutdown.
                    while let Ok(request) = server.recv() {
                        handle(&shared, request, local_addr);
                    }
                })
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
            server,
            thread: Some(thread),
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
        self.server.unblock();
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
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

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("ASCII header")
}

fn json_response(body: &Value) -> Response<std::io::Cursor<Vec<u8>>> {
    Response::from_data(body.to_string().into_bytes())
        .with_header(header("Content-Type", "application/json"))
        .with_header(header("Access-Control-Allow-Origin", "*"))
}

/// Host and port for `download_url`: the request `Host` header, otherwise the socket address.
fn request_host(request: &Request, local_addr: SocketAddr) -> String {
    request
        .headers()
        .iter()
        .find(|header| header.field.equiv("Host"))
        .map(|header| header.value.as_str().trim().to_owned())
        .filter(|host| {
            !host.is_empty()
                && host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '[' | ']'))
        })
        .unwrap_or_else(|| local_addr.to_string())
}

/// Clears the download mark when the download thread ends by any path.
struct DownloadSlot(Arc<Shared>);

impl Drop for DownloadSlot {
    fn drop(&mut self) {
        self.0.downloads.fetch_sub(1, Ordering::AcqRel);
    }
}

/// Serves the zip on its own thread so that `/status` and `/info` do not wait for a long download.
fn start_download(shared: &Arc<Shared>, request: Request) -> std::io::Result<()> {
    if shared.downloads.fetch_add(1, Ordering::AcqRel) >= MAX_DOWNLOADS {
        shared.downloads.fetch_sub(1, Ordering::AcqRel);
        return request.respond(
            Response::from_string("Service Unavailable")
                .with_status_code(StatusCode(503))
                .with_header(header("Retry-After", "30")),
        );
    }
    let slot = DownloadSlot(Arc::clone(shared));
    std::thread::Builder::new()
        .name("launcher-zip".into())
        .spawn(move || {
            let peer = request.remote_addr().copied();
            let started = Instant::now();
            match send_zip(&slot.0.config.client_zip, request) {
                Ok(bytes) => tracing::info!(
                    peer = ?peer,
                    bytes,
                    seconds = started.elapsed().as_secs_f32(),
                    "content zip served to the launcher"
                ),
                Err(error) => tracing::info!(
                    peer = ?peer,
                    %error,
                    seconds = started.elapsed().as_secs_f32(),
                    "content zip download aborted"
                ),
            }
        })
        .map(|_| ())
}

/// The response to `GET`/`HEAD /client.zip`, written by hand in large chunks. Returns the number of body bytes.
fn send_zip(path: &Path, request: Request) -> std::io::Result<u64> {
    let head = *request.method() == Method::Head;
    let mut file = File::open(path)?;
    let length = file.metadata()?.len();
    let mut writer = request.into_writer();
    write!(
        writer,
        "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {length}\r\n\
         Access-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n"
    )?;
    let mut sent = 0;
    if !head {
        let mut buffer = vec![0; ZIP_CHUNK];
        loop {
            let read = file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            writer.write_all(&buffer[..read])?;
            sent += read as u64;
        }
    }
    writer.flush()?;
    Ok(sent)
}

fn handle(shared: &Arc<Shared>, request: Request, local_addr: SocketAddr) {
    if !matches!(request.method(), Method::Get | Method::Head) {
        let response = Response::from_string("Method Not Allowed")
            .with_status_code(StatusCode(405))
            .with_header(header("Allow", "GET, HEAD"));
        let _ = request.respond(response);
        return;
    }
    let path = request.url().split('?').next().unwrap_or("").to_owned();
    let result = match path.as_str() {
        "/status" => request.respond(json_response(&shared.status_json())),
        "/info" => {
            let host = request_host(&request, local_addr);
            request.respond(json_response(&shared.info_json(&host)))
        }
        ZIP_PATH => start_download(shared, request),
        _ => request.respond(
            Response::from_string("Not Found")
                .with_status_code(StatusCode(404))
                .with_header(header("Content-Type", "text/plain")),
        ),
    };
    if let Err(error) = result {
        tracing::debug!(%error, %path, "response to the launcher was not sent");
    }
}

#[cfg(test)]
mod tests {
    use std::io::{Read, Write};
    use std::net::TcpStream;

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
