use std::io::Cursor;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use serde_json::{Value, json};
use tiny_http::{Header, Method, Request, Response, Server};

use crate::metric_history::History;
use crate::metric_history::unix_time_ms;
use crate::plugins;

const HTML: &[u8] = include_bytes!("../dashboard/index.html");
const CSS: &[u8] = include_bytes!("../dashboard/dashboard.css");
const JS: &[u8] = include_bytes!("../dashboard/dashboard.js");

pub trait Control: Send + 'static {
    fn status(&mut self) -> Value;
    fn logs(&mut self) -> Result<String, String>;
    fn start(&mut self) -> Result<(), String>;
    fn stop(&mut self) -> Result<(), String>;

    fn plugins(&mut self) -> Result<Value, String> {
        Ok(json!({ "configured": false, "plugins": [] }))
    }

    fn plugin_operation(&mut self, _arguments: &[&str]) -> Result<(), String> {
        Err("Plugin management is disabled.".into())
    }
}

pub struct Dashboard {
    addr: SocketAddr,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Dashboard {
    pub fn start(
        bind: SocketAddr,
        history: History,
        control: impl Control,
    ) -> Result<Self, String> {
        if !bind.ip().is_loopback() {
            return Err("metrics dashboard requires a loopback address".into());
        }
        let server =
            Server::http(bind).map_err(|error| format!("bind dashboard at {bind}: {error}"))?;
        let addr = server.server_addr().to_ip().expect("dashboard uses TCP");
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let worker = thread::Builder::new()
            .name("metrics-dashboard".into())
            .spawn(move || serve(server, history, control, &worker_stop))
            .map_err(|error| format!("start dashboard worker: {error}"))?;
        Ok(Self {
            addr,
            stop,
            worker: Some(worker),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }
}

impl Drop for Dashboard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            tracing::error!("metrics dashboard worker panicked");
        }
    }
}

fn serve(server: Server, history: History, mut control: impl Control, stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        match server.recv_timeout(Duration::from_millis(250)) {
            Ok(Some(mut request)) => {
                let response = dispatch(&mut request, &history, &mut control);
                if let Err(error) = request.respond(response) {
                    tracing::debug!(%error, "could not send dashboard response");
                }
            }
            Ok(None) => {}
            Err(error) => {
                tracing::error!(%error, "metrics dashboard stopped receiving requests");
                break;
            }
        }
    }
}

type Reply = Response<Cursor<Vec<u8>>>;

fn dispatch(request: &mut Request, history: &History, control: &mut impl Control) -> Reply {
    let Some(host) = request_header(request, "Host")
        .filter(|value| loopback_host(value))
        .map(str::to_owned)
    else {
        return json_reply(
            403,
            json!({ "error": "Dashboard requires a loopback Host header." }),
        );
    };
    if request.method() == &Method::Post {
        return dispatch_control(request, &host, history, control);
    }
    if request.method() != &Method::Get {
        return text(405, "Supported methods are GET and POST.")
            .with_header(header("Allow", "GET, POST"));
    }

    match request.url().split_once('?').unwrap_or((request.url(), "")) {
        ("/", "") => reply(200, "text/html; charset=utf-8", HTML),
        ("/dashboard.css", "") => reply(200, "text/css; charset=utf-8", CSS),
        ("/dashboard.js", "") => reply(200, "text/javascript; charset=utf-8", JS),
        ("/api/metrics", query) => match cursor(query) {
            Ok(before) => history_reply(history, before),
            Err(()) => text(400, "Expected a positive integer cursor named before."),
        },
        ("/api/status", "") => status_reply(history, control),
        ("/api/director", "") => director_reply(history, control),
        ("/api/logs", "") => match control.logs() {
            Ok(logs) => json_reply(200, json!({ "logs": logs })),
            Err(error) => json_reply(503, json!({ "error": error })),
        },
        ("/api/plugins", "") => match control.plugins() {
            Ok(inventory) => json_reply(200, inventory),
            Err(error) => json_reply(503, json!({ "error": error })),
        },
        ("/api/start" | "/api/stop" | "/api/director/command", "") => {
            text(405, "Process controls require POST.").with_header(header("Allow", "POST"))
        }
        _ => text(404, "Route not found."),
    }
}

fn request_header<'a>(request: &'a Request, name: &'static str) -> Option<&'a str> {
    request
        .headers()
        .iter()
        .find(|header| header.field.equiv(name))
        .map(|header| header.value.as_str())
}

fn dispatch_control(
    request: &mut Request,
    host: &str,
    history: &History,
    control: &mut impl Control,
) -> Reply {
    let operation = plugins::operation(request.url());
    if !matches!(
        request.url(),
        "/api/start" | "/api/stop" | "/api/director/command"
    ) && operation.is_none()
    {
        return text(404, "Route not found.");
    }
    let origin = format!("http://{host}");
    if request_header(request, "Origin") != Some(origin.as_str())
        || request_header(request, "X-Crucible-Admin") != Some("1")
    {
        return json_reply(
            403,
            json!({ "error": "Open the local admin dashboard to control the server." }),
        );
    }
    if request.url() == "/api/director/command" {
        return director_command_reply(request, history, control);
    }
    let result = match request.url() {
        "/api/start" => control.start(),
        "/api/stop" => control.stop(),
        _ => control.plugin_operation(operation.as_deref().expect("known plugin operation")),
    };
    match result {
        Ok(()) => json_reply(200, json!({ "ok": true })),
        Err(error) => json_reply(409, json!({ "error": error })),
    }
}

fn director_command_reply(
    request: &mut Request,
    history: &History,
    control: &mut impl Control,
) -> Reply {
    use std::io::Read;
    let mut body = Vec::new();
    if request
        .as_reader()
        .take(4097)
        .read_to_end(&mut body)
        .is_err()
        || body.len() > 4096
    {
        return json_reply(400, json!({ "error": "Invalid command body." }));
    }
    let Ok(value) = serde_json::from_slice::<Value>(&body) else {
        return json_reply(400, json!({ "error": "Invalid command body." }));
    };
    let (Some(id), Some(kind)) = (value["id"].as_str(), value["kind"].as_str()) else {
        return json_reply(400, json!({ "error": "Command id and kind are required." }));
    };
    let rule = value["rule"].as_str();
    if id.is_empty()
        || id.len() > 64
        || !id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        || !matches!(kind, "pause" | "resume" | "skip" | "force")
        || (kind == "force" && rule.is_none_or(|rule| rule.is_empty() || rule.len() > 128))
        || (kind != "force" && !value["rule"].is_null())
    {
        return json_reply(400, json!({ "error": "Invalid director command." }));
    }
    match history.director_command(id) {
        Ok(Some(existing)) => return json_reply(200, json!(existing)),
        Ok(None) => {}
        Err(error) => {
            return json_reply(
                503,
                json!({ "error": format!("Command journal unavailable: {error}") }),
            );
        }
    }
    let running = control.status()["running"].as_bool() == Some(true);
    let active = history
        .director_state()
        .ok()
        .flatten()
        .and_then(|saved| serde_json::from_str::<Value>(&saved).ok())
        .is_some_and(|state| {
            state["active"] == true
                && state["updated_at_ms"]
                    .as_i64()
                    .is_some_and(|at| unix_time_ms().saturating_sub(at) <= 10_000)
        });
    let command = match history.submit_director_command(id, kind, rule) {
        Ok(command) => command,
        Err(error) => {
            return json_reply(
                503,
                json!({ "error": format!("Command journal unavailable: {error}") }),
            );
        }
    };
    if !running || !active {
        if let Err(error) = history.reject_director_command(id, "inactive") {
            return json_reply(
                503,
                json!({ "error": format!("Command journal unavailable: {error}") }),
            );
        }
        return json_reply(
            409,
            json!({ "error": "Director is inactive.", "command": history.director_command(id).ok().flatten() }),
        );
    }
    json_reply(202, json!(command))
}

fn loopback_host(host: &str) -> bool {
    if let Ok(addr) = host.parse::<SocketAddr>() {
        return addr.ip().is_loopback();
    }
    let literal = host
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(host);
    if let Ok(ip) = literal.parse::<IpAddr>() {
        return ip.is_loopback();
    }
    host.eq_ignore_ascii_case("localhost")
        || host.split_once(':').is_some_and(|(name, port)| {
            name.eq_ignore_ascii_case("localhost")
                && port.bytes().all(|byte| byte.is_ascii_digit())
                && port.parse::<u16>().is_ok()
        })
}

fn cursor(query: &str) -> Result<Option<i64>, ()> {
    if query.is_empty() {
        return Ok(None);
    }
    let value = query.strip_prefix("before=").ok_or(())?;
    if !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(());
    }
    value
        .parse::<i64>()
        .ok()
        .filter(|&id| id > 0)
        .map(Some)
        .ok_or(())
}

fn history_reply(history: &History, before: Option<i64>) -> Reply {
    let page = match history.page(before) {
        Ok(page) => page,
        Err(error) => {
            tracing::warn!(%error, "could not read tick history");
            return text(503, "Tick history is temporarily unavailable.");
        }
    };
    match serde_json::to_vec(&page) {
        Ok(body) => reply(200, "application/json", body),
        Err(error) => {
            tracing::error!(%error, "could not encode tick history");
            text(500, "Could not encode tick history.")
        }
    }
}

fn status_reply(history: &History, control: &mut impl Control) -> Reply {
    let engine = match history.runtime_state() {
        Ok(Some(state)) => match serde_json::from_str::<Value>(&state) {
            Ok(value) => value,
            Err(error) => {
                tracing::warn!(%error, "could not decode recorded engine status");
                Value::Null
            }
        },
        Ok(None) => Value::Null,
        Err(error) => {
            tracing::warn!(%error, "could not read recorded engine status");
            Value::Null
        }
    };
    json_reply(
        200,
        json!({ "process": control.status(), "engine": engine }),
    )
}

fn director_reply(history: &History, control: &mut impl Control) -> Reply {
    let saved = match history.director_state() {
        Ok(Some(saved)) => saved,
        // Nothing recorded yet: the host never published director state.
        Ok(None) => {
            return json_reply(
                200,
                json!({ "active": false, "state": "absent", "commands": [] }),
            );
        }
        Err(error) => {
            tracing::warn!(%error, "could not read director state");
            return json_reply(503, json!({ "error": "Director data is unavailable." }));
        }
    };
    let mut director = match serde_json::from_str::<Value>(&saved) {
        Ok(value) if valid_director(&value) => value,
        _ => return json_reply(503, json!({ "error": "Director data is invalid." })),
    };
    let running = control.status()["running"].as_bool() == Some(true);
    let active = director["active"].as_bool() == Some(true);
    let updated = director["updated_at_ms"].as_i64();
    // Only an active director publishes a heartbeat; a host without one stays inactive.
    let stale =
        running && active && updated.is_none_or(|at| unix_time_ms().saturating_sub(at) > 10_000);
    let state = if active && !running {
        // The last saved state of a host that is no longer running; commands would be rejected.
        "stopped"
    } else if stale {
        "stale"
    } else if !active {
        "inactive"
    } else if director["history"]
        .as_array()
        .is_some_and(|events| !events.is_empty())
    {
        "history"
    } else {
        "waiting"
    };
    director["state"] = json!(state);
    match history.director_commands() {
        Ok(commands) => director["commands"] = json!(commands),
        Err(error) => {
            tracing::warn!(%error, "could not read director commands");
            return json_reply(
                503,
                json!({ "error": "Director command journal is unavailable." }),
            );
        }
    }
    json_reply(200, director)
}

fn valid_director(value: &Value) -> bool {
    let Some(active) = value["active"].as_bool() else {
        return false;
    };
    if value["updated_at_ms"].as_i64().is_none() {
        return false;
    }
    if !active {
        return true;
    }
    value["preset"].is_string()
        && value["round"].is_u64()
        && value["budget"].is_u64()
        && value["spent"].is_u64()
        && value["remaining"].is_u64()
        && (value["next_tick"].is_null() || value["next_tick"].is_u64())
        && value["history"].as_array().is_some_and(|events| {
            events.iter().all(|event| {
                event["tick"].is_u64()
                    && event["event"].is_string()
                    && event["cost"].is_u64()
                    && event["remaining"].is_u64()
                    && event["outcome"].is_string()
            })
        })
        && value["candidates"].as_array().is_some_and(|candidates| {
            candidates.iter().all(|candidate| {
                candidate["event"].is_string()
                    && candidate["cost"].is_u64()
                    && candidate["available"].is_boolean()
                    && (candidate["reason"].is_null() || candidate["reason"].is_string())
            })
        })
}

fn json_reply(code: u16, body: Value) -> Reply {
    reply(code, "application/json", body.to_string().into_bytes())
}

fn header(name: &str, value: &str) -> Header {
    Header::from_bytes(name.as_bytes(), value.as_bytes()).expect("static HTTP header is valid")
}

fn text(code: u16, message: &str) -> Reply {
    reply(code, "text/plain; charset=utf-8", message.as_bytes())
}

fn reply(code: u16, mime: &str, body: impl Into<Vec<u8>>) -> Reply {
    Response::from_data(body)
        .with_status_code(code)
        .with_header(header("Content-Type", mime))
        .with_header(header("Cache-Control", "no-store"))
        .with_header(header("X-Content-Type-Options", "nosniff"))
        .with_header(header("Cross-Origin-Resource-Policy", "same-origin"))
        .with_header(header(
            "Content-Security-Policy",
            "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'",
        ))
}

#[cfg(test)]
mod tests {
    use super::{Control, Dashboard};
    use super::{cursor, loopback_host};
    use crate::metric_history::{History, unix_time_ms};
    use serde_json::{Value, json};
    use std::io::{Read, Write};
    use std::net::{SocketAddr, TcpStream};

    struct Running;

    impl Control for Running {
        fn status(&mut self) -> Value {
            json!({ "running": true })
        }
        fn logs(&mut self) -> Result<String, String> {
            Ok(String::new())
        }
        fn start(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn stop(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    struct Stopped;

    impl Control for Stopped {
        fn status(&mut self) -> Value {
            json!({ "running": false })
        }
        fn logs(&mut self) -> Result<String, String> {
            Ok(String::new())
        }
        fn start(&mut self) -> Result<(), String> {
            Ok(())
        }
        fn stop(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn director_route_reports_the_last_active_state_of_a_stopped_host_as_stopped() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("metrics.sqlite");
        let mut writer = History::open(&path).unwrap();
        let dashboard = Dashboard::start(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            History::open_readonly(&path).unwrap(),
            Stopped,
        )
        .unwrap();
        let addr = dashboard.local_addr();
        writer
            .replace_director_state(&active_record(json!([]), unix_time_ms()).to_string())
            .unwrap();
        let stopped = director_get(addr).1;
        assert_eq!(stopped["state"], "stopped");
        assert_eq!(stopped["budget"], 5);
    }

    fn director_get(addr: SocketAddr) -> (u16, Value) {
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .write_all(
                b"GET /api/director HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        let code = head.split_whitespace().nth(1).unwrap().parse().unwrap();
        (code, serde_json::from_str(body).unwrap())
    }

    fn director_post(addr: SocketAddr, body: &str, headers: &str) -> (u16, Value) {
        let mut stream = TcpStream::connect(addr).unwrap();
        let request = format!(
            "POST /api/director/command HTTP/1.1\r\nHost: 127.0.0.1\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len(),
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = String::new();
        stream.read_to_string(&mut response).unwrap();
        let (head, body) = response.split_once("\r\n\r\n").unwrap();
        (
            head.split_whitespace().nth(1).unwrap().parse().unwrap(),
            serde_json::from_str(body).unwrap(),
        )
    }

    fn active_record(history: Value, updated_at_ms: i64) -> Value {
        json!({
            "active": true,
            "preset": "ExampleDynamic",
            "round": 2,
            "budget": 5,
            "spent": 3,
            "remaining": 2,
            "next_tick": 3601,
            "history": history,
            "candidates": [{ "event": "breach", "cost": 2, "available": false, "reason": "prerequisite unavailable" }],
            "updated_at_ms": updated_at_ms,
        })
    }

    #[test]
    fn director_route_reports_inactive_waiting_history_stale_and_error() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("metrics.sqlite");
        let mut writer = History::open(&path).unwrap();
        let dashboard = Dashboard::start(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            History::open_readonly(&path).unwrap(),
            Running,
        )
        .unwrap();
        let addr = dashboard.local_addr();
        let (code, absent) = director_get(addr);
        assert_eq!((code, absent["state"].as_str()), (200, Some("absent")));
        writer
            .replace_director_state(
                &json!({ "active": false, "updated_at_ms": unix_time_ms() }).to_string(),
            )
            .unwrap();
        assert_eq!(director_get(addr).1["state"], "inactive");
        // A host without a director publishes no heartbeat and must not look stale.
        writer
            .replace_director_state(
                &json!({ "active": false, "updated_at_ms": unix_time_ms() - 60_000 }).to_string(),
            )
            .unwrap();
        assert_eq!(director_get(addr).1["state"], "inactive");
        writer
            .replace_director_state(&active_record(json!([]), unix_time_ms()).to_string())
            .unwrap();
        let waiting = director_get(addr).1;
        assert_eq!(waiting["state"], "waiting");
        assert_eq!(waiting["budget"], 5);
        assert_eq!(
            waiting["candidates"][0]["reason"],
            "prerequisite unavailable"
        );
        writer
            .replace_director_state(
                &active_record(json!([{ "event": "breach", "tick": 1801, "cost": 2, "remaining": 3, "outcome": "launched" }]), unix_time_ms()).to_string(),
            )
            .unwrap();
        assert_eq!(director_get(addr).1["state"], "history");
        writer
            .replace_director_state(&active_record(json!([]), unix_time_ms() - 10_001).to_string())
            .unwrap();
        assert_eq!(director_get(addr).1["state"], "stale");
        writer.replace_director_state("{broken").unwrap();
        let (code, body) = director_get(addr);
        assert_eq!(code, 503);
        assert!(body["error"].is_string());
        writer.replace_director_state("{}").unwrap();
        assert_eq!(director_get(addr).0, 503);
    }

    #[test]
    fn director_command_requires_headers_valid_body_and_active_director() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("metrics.sqlite");
        let mut writer = History::open(&path).unwrap();
        let dashboard = Dashboard::start(
            SocketAddr::from(([127, 0, 0, 1], 0)),
            History::open(&path).unwrap(),
            Running,
        )
        .unwrap();
        let addr = dashboard.local_addr();
        let good = "Origin: http://127.0.0.1\r\nX-Crucible-Admin: 1\r\n";
        let body = r#"{"id":"command-1","kind":"pause"}"#;
        assert_eq!(director_post(addr, body, "").0, 403);
        assert_eq!(director_post(addr, body, "X-Crucible-Admin: 1\r\n").0, 403);
        assert!(writer.director_commands().unwrap().is_empty());
        assert_eq!(director_post(addr, "{bad", good).0, 400);
        assert_eq!(
            director_post(addr, r#"{"id":"command-1","kind":"force"}"#, good).0,
            400
        );
        writer
            .replace_director_state(
                &json!({ "active": false, "updated_at_ms": unix_time_ms() }).to_string(),
            )
            .unwrap();
        let (code, rejected) = director_post(addr, body, good);
        assert_eq!(code, 409);
        assert_eq!(rejected["command"]["reason"], "inactive");
        writer
            .replace_director_state(&active_record(json!([]), unix_time_ms()).to_string())
            .unwrap();
        let (code, pending) = director_post(addr, r#"{"id":"command-2","kind":"pause"}"#, good);
        assert_eq!(code, 202);
        assert_eq!(pending["status"], "pending");
        writer
            .complete_director_command("command-2", &Ok(()), 42)
            .unwrap();
        let (code, repeated) = director_post(addr, r#"{"id":"command-2","kind":"pause"}"#, good);
        assert_eq!(code, 200);
        assert_eq!(repeated["applied_tick"], 42);
        assert_eq!(writer.director_commands().unwrap().len(), 2);
        let (_, get) = director_get(addr);
        assert_eq!(get["commands"][0]["status"], "applied");
    }

    #[test]
    fn history_cursor_has_one_positive_integer() {
        assert_eq!(cursor(""), Ok(None));
        assert_eq!(cursor("before=42"), Ok(Some(42)));
        for query in [
            "before=",
            "before=0",
            "before=-1",
            "before=+1",
            "before=4&before=5",
            "from=1",
        ] {
            assert!(cursor(query).is_err(), "{query}");
        }
    }

    #[test]
    fn dashboard_host_check_allows_loopback_forwarding() {
        for host in [
            "localhost",
            "LOCALHOST:9401",
            "127.0.0.1:9401",
            "[::1]",
            "[::1]:9401",
        ] {
            assert!(loopback_host(host), "{host}");
        }
        for host in [
            "example.com",
            "0.0.0.0:9400",
            "[::]:9400",
            "localhost.example:9401",
            "localhost:NaN",
            "localhost:",
            "[::1",
        ] {
            assert!(!loopback_host(host), "{host}");
        }
    }
}
