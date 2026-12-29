//! `crucible-server`: the Crucible server.
//!
//! Assembles the active extension (by default Station) with the core modules from its manifest
//! and the Robust protocol adapter (`crucible-robust-state`), listens on UDP (port 1212, like SS14) and runs
//! the game loop in real time. Between loop iterations the adapter turns transport events into
//! core player sessions.
//!
//! ```text
//! crucible-server [--protocol robust] [--bind <address:port> | --port <port>] [--extension <id>]
//!                 [--profiles <file|:memory:>] [--campaign-db <file>] [--campaign-admin read|write]
//!                 [--auth-mode disabled|optional|required] [--hostname <name>]
//!                 [--max-connections N] [--max-ip-connections N] [--max-rapid-connections N]
//!                 [--rapid-connection-window <s>] [--connection-timeout <s>] [--handshake-timeout <s>]
//!                 [--lobby-duration <s>] [--round-duration <s>] [--sim-seed <u64>]
//!                 [--log-level error|warn|info|debug|trace]
//!                 [--launcher-client-zip <file> [--launcher-engine-version <version>]
//!                  [--launcher-fork-id <name>] [--launcher-description <text>]]
//! ```
//!
//! `--launcher-client-zip` opens HTTP for the official SS14 launcher on the same TCP port number:
//! `/status`, `/info` and the content zip itself, `/client.zip` (module `launcher`).
//!
//! `--sim-seed` sets the simulation seed (`SimRng`) of a regular round in advance: without it the seed is taken
//! at random on start. The seed is written to the log on start ("simulation random seed") and in the lines of
//! the StationExpanded incident plan. A closed LLM round runs with seed 42, and replay with the
//! journal seed, so the flag is not set with them.
//!
//! Client connection: `Content.Client --connect --connect-address 127.0.0.1:1212 --username <name>`.
//! Stop with the line `quit` on standard input or a signal. Exit codes: 0 is a clean stop,
//! 1 is a startup error, 2 is an invalid configuration (including an authentication mode).

use std::io::BufRead;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::str::FromStr;
use std::sync::Arc;
#[cfg(feature = "builtin-station")]
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::Duration;
#[cfg(feature = "builtin-station")]
use std::time::Instant;

use crucible_admin::collector::{Collector, EngineMetadata, ExtensionInfo};
use crucible_players::{ProfileStore, SqliteProfileStore};
#[cfg(feature = "builtin-station")]
use crucible_robust_state::{AgentLobbyNotice, AgentOocQueue};
use crucible_robust_state::{RobustConfig, RobustServer, StartError};
use tracing::Level;

#[cfg(feature = "builtin-station")]
mod agent_game;
#[cfg(feature = "builtin-station")]
mod agent_metrics;
#[cfg(feature = "builtin-station")]
mod agent_replay;
#[cfg(feature = "builtin-station")]
mod agent_round;
#[cfg(feature = "builtin-station")]
mod agent_seats;
#[cfg(feature = "builtin-station")]
mod agent_watchdog;
mod campaign;
#[cfg(feature = "builtin-station")]
mod incident_console;
mod launcher;
#[cfg(all(
    feature = "plugin-tick-lab",
    target_os = "linux",
    target_arch = "x86_64"
))]
mod round_recovery_witness;
#[cfg(all(
    feature = "plugin-tick-lab",
    target_os = "linux",
    target_arch = "x86_64"
))]
mod signed_station_status;
#[cfg(all(
    feature = "plugin-tick-lab",
    target_os = "linux",
    target_arch = "x86_64"
))]
#[path = "bin/plugin_tick_lab/linux.rs"]
mod signed_station_worker;
#[cfg(feature = "builtin-station")]
mod station_agents;
#[cfg(feature = "builtin-station")]
mod station_cargo;
#[cfg(feature = "builtin-station")]
pub mod station_janitor;
#[cfg(feature = "builtin-station")]
pub mod station_medic;
#[cfg(all(
    feature = "plugin-tick-lab",
    target_os = "linux",
    target_arch = "x86_64"
))]
mod station_package_runtime;
#[cfg(feature = "builtin-station")]
pub mod station_security_agent;

const USAGE: &str = "usage: crucible-server [--protocol robust] [--bind <address:port> | --port <port>] [--extension <id>] \
[--profiles <file|:memory:>] [--campaign-db <file>] [--campaign-admin read|write] \
[--auth-mode disabled|optional|required] [--hostname <name>] \
[--max-connections N] [--max-ip-connections N] [--max-rapid-connections N] \
[--rapid-connection-window <s>] [--connection-timeout <s>] [--handshake-timeout <s>] \
[--lobby-duration <s>] [--round-duration <s>] [--sim-seed <u64>] [--log-level error|warn|info|debug|trace] \
[--metrics-db <SQLite file>] \
[--launcher-client-zip <file> [--launcher-engine-version <version>] [--launcher-fork-id <name>] [--launcher-description <text>]]";

#[cfg(feature = "builtin-station")]
const STATION_USAGE: &str = "[--agent-bridge <loopback:port> --agent-token-file <file>] [--llm-hint off|stall|always] \
[--llm-closed-round [--llm-round-config <JSON> | --llm-preset <ID> | --llm-seats N | --llm-scripted-seats N | --llm-offers-per-seat N | --llm-humans] \
[--llm-journal <file> | --llm-replay <file>] [--llm-round-preflight]]";

#[cfg(feature = "builtin-station")]
const CLOSED_ROUND_SEED: u64 = 42;
#[cfg(feature = "builtin-station")]
const CLOSED_ROUND_DURATION: Duration = Duration::from_secs(45);

/// Extensions built into the server.
const EXTENSIONS: &[&str] = &[
    #[cfg(feature = "builtin-station")]
    ext_station::ID,
    #[cfg(feature = "campaign-testbed")]
    ext_testbed::ID,
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Protocol {
    Robust,
}

struct Args {
    config: RobustConfig,
    protocol: Protocol,
    /// The address is set explicitly: no IPv4 fallback.
    bind_explicit: bool,
    extension: String,
    profiles: String,
    campaign_db: Option<PathBuf>,
    campaign_admin: campaign::ConsoleAccess,
    #[cfg(feature = "builtin-station")]
    agent_bridge: Option<SocketAddr>,
    #[cfg(feature = "builtin-station")]
    agent_token_file: Option<PathBuf>,
    /// Mode of the next-step hint for LLM seats (default `stall`).
    #[cfg(feature = "builtin-station")]
    llm_hint: agent_game::HintMode,
    #[cfg(feature = "builtin-station")]
    llm_closed_round: bool,
    #[cfg(feature = "builtin-station")]
    llm_round_preflight: bool,
    /// Closed round configuration file (JSON); the flags below override it.
    #[cfg(feature = "builtin-station")]
    llm_round_config: Option<PathBuf>,
    #[cfg(feature = "builtin-station")]
    llm_overrides: agent_seats::ClosedRoundOverrides,
    #[cfg(feature = "builtin-station")]
    llm_journal: Option<PathBuf>,
    #[cfg(feature = "builtin-station")]
    llm_replay: Option<PathBuf>,
    metrics_db: Option<PathBuf>,
    log_level: Level,
    /// Lobby timer before the round starts (default: the core's, 60 s).
    lobby_duration: Option<Duration>,
    /// Round duration (default: the Station's).
    round_duration: Option<Duration>,
    /// Simulation seed of a regular round; without it, random at startup.
    sim_seed: Option<u64>,
    /// HTTP for the official SS14 launcher (`--launcher-client-zip`).
    launcher: Option<launcher::LauncherConfig>,
    /// The `--launcher-*` keys other than the build file: applied after all arguments are parsed.
    launcher_extra: Vec<(String, String)>,
}

fn parse<T: FromStr>(flag: &str, value: Option<String>) -> Result<T, String> {
    let value = value.ok_or_else(|| format!("{flag} needs a value"))?;
    value
        .parse()
        .map_err(|_| format!("{flag}: invalid value \"{value}\""))
}

fn seconds(flag: &str, value: Option<String>) -> Result<Duration, String> {
    let secs: f64 = parse(flag, value)?;
    Duration::try_from_secs_f64(secs).map_err(|_| format!("{flag}: invalid duration"))
}

fn parse_args(args: impl IntoIterator<Item = String>) -> Result<Option<Args>, String> {
    let mut parsed = Args {
        config: RobustConfig::default(),
        protocol: Protocol::Robust,
        bind_explicit: false,
        extension: EXTENSIONS.first().copied().unwrap_or("station").to_owned(),
        profiles: "crucible-profiles.sqlite".to_owned(),
        campaign_db: None,
        campaign_admin: campaign::ConsoleAccess::Disabled,
        #[cfg(feature = "builtin-station")]
        agent_bridge: None,
        #[cfg(feature = "builtin-station")]
        agent_token_file: None,
        #[cfg(feature = "builtin-station")]
        llm_hint: agent_game::HintMode::default(),
        #[cfg(feature = "builtin-station")]
        llm_closed_round: false,
        #[cfg(feature = "builtin-station")]
        llm_round_preflight: false,
        #[cfg(feature = "builtin-station")]
        llm_round_config: None,
        #[cfg(feature = "builtin-station")]
        llm_overrides: agent_seats::ClosedRoundOverrides::default(),
        #[cfg(feature = "builtin-station")]
        llm_journal: None,
        #[cfg(feature = "builtin-station")]
        llm_replay: None,
        metrics_db: std::env::var_os("CRUCIBLE_METRICS_DB").map(PathBuf::from),
        log_level: Level::INFO,
        lobby_duration: None,
        round_duration: None,
        sim_seed: None,
        launcher: None,
        launcher_extra: Vec::new(),
    };
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        let config = &mut parsed.config;
        match arg.as_str() {
            "--protocol" => {
                parsed.protocol = match args.next().as_deref() {
                    Some("robust") => Protocol::Robust,
                    _ => return Err("--protocol must name a protocol of this server".to_owned()),
                };
            }
            "--bind" => {
                config.bind = parse::<SocketAddr>(&arg, args.next())?;
                parsed.bind_explicit = true;
            }
            "--port" => config.bind.set_port(parse(&arg, args.next())?),
            "--extension" => parsed.extension = parse(&arg, args.next())?,
            "--profiles" => parsed.profiles = parse(&arg, args.next())?,
            "--campaign-db" => parsed.campaign_db = Some(parse(&arg, args.next())?),
            "--campaign-admin" => parsed.campaign_admin = parse(&arg, args.next())?,
            #[cfg(feature = "builtin-station")]
            "--agent-bridge" => parsed.agent_bridge = Some(parse(&arg, args.next())?),
            #[cfg(feature = "builtin-station")]
            "--agent-token-file" => parsed.agent_token_file = Some(parse(&arg, args.next())?),
            #[cfg(feature = "builtin-station")]
            "--llm-hint" => parsed.llm_hint = parse(&arg, args.next())?,
            #[cfg(feature = "builtin-station")]
            "--llm-closed-round" => parsed.llm_closed_round = true,
            #[cfg(feature = "builtin-station")]
            "--llm-round-preflight" => parsed.llm_round_preflight = true,
            #[cfg(feature = "builtin-station")]
            "--llm-round-config" => parsed.llm_round_config = Some(parse(&arg, args.next())?),
            #[cfg(feature = "builtin-station")]
            "--llm-preset" => parsed.llm_overrides.preset = Some(parse(&arg, args.next())?),
            #[cfg(feature = "builtin-station")]
            "--llm-seats" => parsed.llm_overrides.llm_seats = Some(parse(&arg, args.next())?),
            #[cfg(feature = "builtin-station")]
            "--llm-scripted-seats" => {
                parsed.llm_overrides.scripted_seats = Some(parse(&arg, args.next())?);
            }
            #[cfg(feature = "builtin-station")]
            "--llm-offers-per-seat" => {
                parsed.llm_overrides.offers_per_seat = Some(parse(&arg, args.next())?);
            }
            #[cfg(feature = "builtin-station")]
            "--llm-humans" => parsed.llm_overrides.humans = true,
            #[cfg(feature = "builtin-station")]
            "--llm-journal" => parsed.llm_journal = Some(parse(&arg, args.next())?),
            #[cfg(feature = "builtin-station")]
            "--llm-replay" => parsed.llm_replay = Some(parse(&arg, args.next())?),
            "--metrics-db" => parsed.metrics_db = Some(parse(&arg, args.next())?),
            "--auth-mode" => {
                let value: String = parse(&arg, args.next())?;
                config.auth_mode = value.parse()?;
            }
            "--hostname" => config.hostname = parse(&arg, args.next())?,
            "--max-connections" => config.max_connections = parse(&arg, args.next())?,
            "--max-ip-connections" => config.max_ip_connections = parse(&arg, args.next())?,
            "--max-rapid-connections" => config.max_rapid_connections = parse(&arg, args.next())?,
            "--rapid-connection-window" => {
                config.rapid_connection_window = seconds(&arg, args.next())?;
            }
            "--connection-timeout" => config.connection_timeout = seconds(&arg, args.next())?,
            "--handshake-timeout" => config.handshake_timeout = seconds(&arg, args.next())?,
            "--log-level" => parsed.log_level = parse(&arg, args.next())?,
            "--lobby-duration" => parsed.lobby_duration = Some(seconds(&arg, args.next())?),
            "--round-duration" => parsed.round_duration = Some(seconds(&arg, args.next())?),
            "--sim-seed" => parsed.sim_seed = Some(parse(&arg, args.next())?),
            "--launcher-client-zip" => {
                parsed.launcher = Some(launcher::LauncherConfig::new(parse(&arg, args.next())?));
            }
            "--launcher-engine-version" | "--launcher-fork-id" | "--launcher-description" => {
                let value: String = parse(&arg, args.next())?;
                parsed.launcher_extra.push((arg, value));
            }
            "-h" | "--help" => return Ok(None),
            other => return Err(format!("unknown argument \"{other}\"")),
        }
    }
    if let Some(path) = &parsed.metrics_db
        && (path.as_os_str().is_empty()
            || path.as_os_str() == ":memory:"
            || path.to_string_lossy().starts_with("file:"))
    {
        return Err("--metrics-db requires an on-disk SQLite file path".into());
    }
    for (flag, value) in std::mem::take(&mut parsed.launcher_extra) {
        let Some(config) = parsed.launcher.as_mut() else {
            return Err(format!("{flag} is set together with --launcher-client-zip"));
        };
        match flag.as_str() {
            "--launcher-engine-version" => config.engine_version = value,
            "--launcher-fork-id" => config.fork_id = value,
            _ => config.description = value,
        }
    }
    if parsed.launcher.is_some() && parsed.protocol != Protocol::Robust {
        return Err("--launcher-client-zip is available only with the robust protocol".into());
    }
    #[cfg(feature = "builtin-station")]
    if parsed.sim_seed.is_some() && (parsed.llm_closed_round || parsed.llm_replay.is_some()) {
        return Err(
            "--sim-seed sets the seed of a regular round: a closed round takes its seed from JSON \
                    (default 42), and replay takes it from the journal"
                .into(),
        );
    }
    Ok(Some(parsed))
}

fn main() -> ExitCode {
    let mut argv = std::env::args().skip(1).peekable();
    #[cfg(all(
        feature = "plugin-tick-lab",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    if argv
        .peek()
        .is_some_and(|arg| arg == "--signed-station-compatibility")
    {
        argv.next();
        if argv.next().is_some() {
            return ExitCode::from(2);
        }
        println!(
            "{}",
            serde_json::json!({
                "core_version": env!("CARGO_PKG_VERSION"),
                "schema_sha256": crucible_schema::Schema::client_artifact_sha256(),
                "abi": 1,
                "os": "linux",
                "arch": "x86_64",
            })
        );
        return ExitCode::SUCCESS;
    }
    #[cfg(all(
        feature = "plugin-tick-lab",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    if argv.peek().is_some_and(|arg| arg == "--signed-station-a01") {
        argv.next();
        return match (argv.next(), argv.next()) {
            (Some(path), None) => signed_station_worker::run_case(
                signed_station_worker::StationCase::A01,
                PathBuf::from(path),
                false,
            ),
            _ => ExitCode::from(2),
        };
    }
    #[cfg(all(
        feature = "plugin-tick-lab",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    if argv
        .peek()
        .is_some_and(|arg| arg == "--signed-station-case")
    {
        argv.next();
        let case = match argv.next().as_deref() {
            Some("A-01") => signed_station_worker::StationCase::A01,
            Some("A-02") => signed_station_worker::StationCase::A02,
            Some("A-03") => signed_station_worker::StationCase::A03,
            Some("A-04") => signed_station_worker::StationCase::A04,
            Some("A-05") => signed_station_worker::StationCase::A05,
            Some("A-06") => signed_station_worker::StationCase::A06,
            Some("B-07") => signed_station_worker::StationCase::B07,
            Some("B-08") => signed_station_worker::StationCase::B08,
            Some("B-09") => signed_station_worker::StationCase::B09,
            Some("B-10") => signed_station_worker::StationCase::B10,
            Some("B-11") => signed_station_worker::StationCase::B11,
            Some("B-12") => signed_station_worker::StationCase::B12,
            Some("C-13") => signed_station_worker::StationCase::C13,
            Some("C-14") => signed_station_worker::StationCase::C14,
            Some("C-15") => signed_station_worker::StationCase::C15,
            Some("C-16") => signed_station_worker::StationCase::C16,
            Some("C-17") => signed_station_worker::StationCase::C17,
            Some("C-18") => signed_station_worker::StationCase::C18,
            Some("C-19") => signed_station_worker::StationCase::C19,
            Some("C-20") => signed_station_worker::StationCase::C20,
            Some("D-21") => signed_station_worker::StationCase::D21,
            Some("D-22") => signed_station_worker::StationCase::D22,
            Some("D-23") => signed_station_worker::StationCase::D23,
            Some("D-24") => signed_station_worker::StationCase::D24,
            Some("D-25") => signed_station_worker::StationCase::D25,
            Some("D-26") => signed_station_worker::StationCase::D26,
            Some("E-27") => signed_station_worker::StationCase::E27,
            Some("E-28") => signed_station_worker::StationCase::E28,
            Some("E-29") => signed_station_worker::StationCase::E29,
            Some("E-30") => signed_station_worker::StationCase::E30,
            Some("E-31") => signed_station_worker::StationCase::E31,
            Some("E-32") => signed_station_worker::StationCase::E32,
            Some("E-33") => signed_station_worker::StationCase::E33,
            Some("E-34") => signed_station_worker::StationCase::E34,
            Some("F-35") => signed_station_worker::StationCase::F35,
            Some("F-36") => signed_station_worker::StationCase::F36,
            Some("F-37") => signed_station_worker::StationCase::F37,
            Some("F-38") => signed_station_worker::StationCase::F38,
            Some("F-39") => signed_station_worker::StationCase::F39,
            Some("G-40") => signed_station_worker::StationCase::G40,
            Some("G-41") => signed_station_worker::StationCase::G41,
            Some("G-42") => signed_station_worker::StationCase::G42,
            Some("G-43") => signed_station_worker::StationCase::G43,
            Some("G-44") => signed_station_worker::StationCase::G44,
            Some("H-46") => signed_station_worker::StationCase::H46,
            Some("H-47") => signed_station_worker::StationCase::H47,
            Some("H-48") => signed_station_worker::StationCase::H48,
            Some("H-49") => signed_station_worker::StationCase::H49,
            Some("H-50") => signed_station_worker::StationCase::H50,
            Some("H-52") => signed_station_worker::StationCase::H52,
            Some("I-53") => signed_station_worker::StationCase::I53,
            Some("I-54") => signed_station_worker::StationCase::I54,
            Some("I-55") => signed_station_worker::StationCase::I55,
            Some("I-57") => signed_station_worker::StationCase::I57,
            Some("I-58") => signed_station_worker::StationCase::I58,
            Some("J-59") => signed_station_worker::StationCase::J59,
            Some("J-60") => signed_station_worker::StationCase::J60,
            Some("K-61") => signed_station_worker::StationCase::K61,
            Some("K-62") => signed_station_worker::StationCase::K62,
            Some("K-64") => signed_station_worker::StationCase::K64,
            Some("L-67") => signed_station_worker::StationCase::L67,
            Some("L-68") => signed_station_worker::StationCase::L68,
            Some("L-69") => signed_station_worker::StationCase::L69,
            Some("L-69-blocked") => signed_station_worker::StationCase::L69Blocked,
            Some("L-70") => signed_station_worker::StationCase::L70,
            Some("L-71") => signed_station_worker::StationCase::L71,
            Some("L-72") => signed_station_worker::StationCase::L72,
            Some("M-73") => signed_station_worker::StationCase::M73,
            Some("M-74") => signed_station_worker::StationCase::M74,
            Some("M-75") => signed_station_worker::StationCase::M75,
            Some("M-76") => signed_station_worker::StationCase::M76,
            Some("M-77") => signed_station_worker::StationCase::M77,
            Some("M-78") => signed_station_worker::StationCase::M78,
            Some("M-84") => signed_station_worker::StationCase::M84,
            Some("M-85") => signed_station_worker::StationCase::M85,
            Some("shift") => signed_station_worker::StationCase::Shift,
            Some("shift-modes") => signed_station_worker::StationCase::ShiftModes,
            _ => return ExitCode::from(2),
        };
        let path = argv.next().map(PathBuf::from);
        return match (path, argv.next().as_deref(), argv.next()) {
            (Some(path), None, None) => signed_station_worker::run_case(case, path, false),
            (Some(path), Some("--shift-sites"), None) => {
                signed_station_worker::run_case(case, path, true)
            }
            _ => ExitCode::from(2),
        };
    }
    #[cfg(all(
        feature = "plugin-tick-lab",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    if argv
        .peek()
        .is_some_and(|arg| arg == "--signed-station-worker")
    {
        argv.next();
        return match signed_station_args(&mut argv) {
            Ok(options) => {
                let SignedStationOptions {
                    args,
                    profile,
                    antagonists,
                    recovery_witness,
                    admission_replay,
                    plugin_status,
                    logging,
                } = options;
                if logging {
                    // The worker has no standard output; the operator reads the log on standard error.
                    use tracing_subscriber::{layer::SubscriberExt, util::SubscriberInitExt};
                    // The schema reports its hash on every use, about thirty lines a second.
                    let levels = tracing_subscriber::filter::Targets::new()
                        .with_default(args.log_level)
                        .with_target("crucible_schema", args.log_level.min(Level::WARN));
                    tracing_subscriber::fmt()
                        .with_max_level(args.log_level)
                        .with_target(false)
                        .with_ansi(false)
                        .with_writer(std::io::stderr)
                        .finish()
                        .with(levels)
                        .init();
                }
                if let Err(error) = args.config.validate() {
                    eprintln!("crucible-server: {error}");
                    return ExitCode::from(2);
                }
                let mut config = crucible_ext::LaunchConfig::for_extension(&args.extension);
                config.loop_config.seed = Some(args.sim_seed.unwrap_or(42));
                if let Some(duration) = args.lobby_duration {
                    config.rounds.lobby_duration = duration;
                }
                if let Some(duration) = args.round_duration {
                    config.rounds.round_duration = Some(duration);
                }
                signed_station_worker::run_server(config, profile, antagonists, move |runtime| {
                    serve_signed_station(
                        runtime,
                        &args,
                        profile.preset(),
                        recovery_witness.as_deref(),
                        admission_replay.as_deref(),
                        plugin_status.as_ref().map(|(path, identity)| {
                            signed_station_status::PluginStatus::new(path.clone(), identity.clone())
                        }),
                    )
                })
            }
            Err(error) => {
                eprintln!("crucible-server: {error}");
                ExitCode::from(2)
            }
        };
    }
    let args = match parse_args(&mut argv) {
        Ok(Some(args)) => args,
        Ok(None) => {
            println!("{USAGE}");
            #[cfg(feature = "builtin-station")]
            println!("{STATION_USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(message) => {
            eprintln!("crucible-server: {message}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    tracing_subscriber::fmt()
        .with_max_level(args.log_level)
        .with_target(false)
        .init();
    // The configuration is checked before data loads: an authentication mode is a startup refusal
    // (requirement "Authentication is out of scope").
    if let Err(e) = args.config.validate() {
        tracing::error!("{e}");
        eprintln!("crucible-server: {e}");
        return ExitCode::from(2);
    }
    if !EXTENSIONS.contains(&args.extension.as_str()) {
        eprintln!(
            "crucible-server: extension \"{}\" is not built into the server (available: {})",
            args.extension,
            EXTENSIONS.join(", ")
        );
        return ExitCode::from(2);
    }
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            tracing::error!("{message}");
            eprintln!("crucible-server: {message}");
            ExitCode::from(1)
        }
    }
}

fn open_profiles(path: &str) -> Result<Box<dyn ProfileStore>, String> {
    let store = if path == ":memory:" {
        SqliteProfileStore::open_in_memory()
    } else {
        SqliteProfileStore::open(PathBuf::from(path))
    }
    .map_err(|e| format!("player profiles ({path}): {e}"))?;
    Ok(Box::new(store))
}

fn start_adapter(args: &Args) -> Result<RobustServer, String> {
    match RobustServer::start(args.config.clone(), open_profiles(&args.profiles)?) {
        Ok(server) => Ok(server),
        // No IPv6: the same port on IPv4.
        Err(StartError::Io(e)) if !args.bind_explicit && args.config.bind.is_ipv6() => {
            tracing::warn!(error = %e, "dual stack unavailable, listening on IPv4 only");
            let config = RobustConfig {
                bind: SocketAddr::from(([0, 0, 0, 0], args.config.bind.port())),
                ..args.config.clone()
            };
            RobustServer::start(config, open_profiles(&args.profiles)?).map_err(|e| e.to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

fn run(args: Args) -> Result<(), String> {
    #[cfg(feature = "builtin-station")]
    let with_bridge = args.agent_bridge.is_some();
    #[cfg(feature = "builtin-station")]
    let with_agent = with_bridge || args.llm_replay.is_some();
    #[cfg(feature = "builtin-station")]
    if with_bridge != args.agent_token_file.is_some() {
        return Err("--agent-bridge and --agent-token-file are set together".into());
    }
    #[cfg(feature = "builtin-station")]
    if (with_agent || args.llm_closed_round) && args.extension != ext_station::ID {
        return Err("the LLM M2 profile is available on the Station".into());
    }
    #[cfg(feature = "builtin-station")]
    if args.llm_round_preflight {
        println!("{}", llm_round_preflight(&args)?);
        return Ok(());
    }
    #[cfg(feature = "builtin-station")]
    if args.llm_closed_round && !with_agent {
        return Err("--llm-closed-round requires a local agent gateway".into());
    }
    #[cfg(feature = "builtin-station")]
    if (args.llm_journal.is_some() || args.llm_replay.is_some()) && !args.llm_closed_round {
        return Err("recording and replay are available in a closed scenario".into());
    }
    #[cfg(feature = "builtin-station")]
    if args.llm_replay.is_some() && (with_bridge || args.llm_journal.is_some()) {
        return Err("replay opens separately from the model process and recording".into());
    }
    #[cfg(feature = "builtin-station")]
    let replay = args
        .llm_replay
        .as_deref()
        .map(agent_replay::ReplayJournal::load)
        .transpose()
        .map_err(|error| error.to_string())?;
    #[cfg(feature = "builtin-station")]
    let closed = closed_round_config(&args, replay.as_ref())?;
    let launch = || -> Result<(crucible_ext::Launcher, crucible_ext::LaunchConfig), String> {
        match args.extension.as_str() {
            #[cfg(feature = "builtin-station")]
            ext_station::ID if closed.is_some() => Ok((
                ext_station::launcher_with_round_preset(
                    closed
                        .as_ref()
                        .map_or_else(String::new, |closed| closed.preset.clone()),
                ),
                ext_station::config(),
            )),
            #[cfg(feature = "builtin-station")]
            ext_station::ID => Ok((ext_station::launcher(), ext_station::config())),
            #[cfg(feature = "campaign-testbed")]
            ext_testbed::ID => Ok((ext_testbed::campaign_launcher(), ext_testbed::config())),
            other => Err(format!("unknown extension \"{other}\"")),
        }
    };
    let (launcher, mut config) = launch()?;
    #[cfg(feature = "builtin-station")]
    if let Some(closed) = &closed {
        config.loop_config.seed = Some(closed.seed.unwrap_or(CLOSED_ROUND_SEED));
        config.rounds.round_duration = Some(CLOSED_ROUND_DURATION);
    }
    #[cfg(feature = "builtin-station")]
    if let Some(journal) = replay.as_ref() {
        let expected = journal.config();
        config.loop_config.seed = Some(expected.seed);
        config.loop_config.tick_rate = expected.tick_rate;
        config.rounds.round_duration = Some(
            crucible_loop::SimTime::new(expected.tick_rate)
                .ticks_to_duration(expected.round_limit_ticks),
        );
    }
    if let Some(seed) = args.sim_seed {
        config.loop_config.seed = Some(seed);
    }
    if let Some(lobby) = args.lobby_duration {
        config.rounds.lobby_duration = lobby;
    }
    if let Some(round) = args.round_duration {
        config.rounds.round_duration = Some(round);
    }
    #[cfg(feature = "builtin-station")]
    let recording = if args.llm_journal.is_some() || replay.is_some() {
        let tick_rate = config.loop_config.tick_rate;
        let recording_config = agent_replay::ReplayConfig {
            seed: config.loop_config.seed.unwrap_or(42),
            tick_rate,
            round_limit_ticks: crucible_loop::SimTime::new(tick_rate).duration_to_ticks(
                config
                    .rounds
                    .round_duration
                    .ok_or("the scenario needs a round timer")?,
            ),
        };
        Some(agent_game::Recording::new(
            recording_config,
            args.llm_journal.clone(),
            replay,
        ))
    } else {
        None
    };
    let tick_rate = config.loop_config.tick_rate;
    #[cfg(feature = "builtin-station")]
    let seed = config.loop_config.seed.unwrap_or(42);
    #[cfg(feature = "builtin-station")]
    let round_seconds = config.rounds.round_duration.map_or(0, |duration| {
        u32::try_from(duration.as_secs()).unwrap_or(u32::MAX)
    });
    // An unregistered preset stops the launch before the lobby: the rounds module checks it
    // on load, and the local gateway is not open yet.
    let mut runtime = launcher.launch(config).map_err(|e| {
        #[cfg(feature = "builtin-station")]
        if let Some(closed) = &closed {
            return format!(
                "launching the extension with closed round preset \"{}\": {e}",
                closed.preset
            );
        }
        format!("launching the extension: {e}")
    })?;

    let campaign = campaign::attach(&args, &mut runtime)?;
    #[cfg(feature = "builtin-station")]
    if args.extension == ext_station::ID {
        runtime
            .world_mut()
            .insert_resource(AgentLobbyNotice { llm_allowed: false });
        runtime
            .world_mut()
            .insert_resource(crucible_robust_state::LlmHiddenRolesSource(
                ext_station::llm_crew::llm_hidden_roles,
            ));
    }
    #[cfg(feature = "builtin-station")]
    let requested = closed.as_ref().map_or(
        agent_seats::SeatLayout {
            llm: agent_seats::DEFAULT_LLM_SEATS,
            scripted: 0,
        },
        |closed| agent_seats::SeatLayout {
            llm: closed.llm_seats,
            scripted: closed.scripted_seats,
        },
    );
    #[cfg(feature = "builtin-station")]
    let agent_game = if with_agent {
        let bridge = args.agent_bridge.zip(args.agent_token_file.as_deref());
        let allow_ooc = !args.llm_closed_round && args.protocol == Protocol::Robust;
        if allow_ooc {
            runtime
                .world_mut()
                .insert_resource(AgentOocQueue::default());
        }
        let offers_per_seat = closed
            .as_ref()
            .map_or(agent_seats::DEFAULT_OFFERS_PER_SEAT, |closed| {
                closed.offers_per_seat
            });
        // Personas and reply catalogs are checked before the gateway opens: an error stops the launch.
        let catalogue = ext_station::llm_crew::LlmCrewCatalogue::from_world(runtime.world())
            .map_err(|error| format!("LLM player personas of the Station: {error}"))?;
        let settings = agent_game::AgentGameSettings {
            hint: args.llm_hint,
            allow_ooc,
            extension: args.extension.clone(),
            catalogue: Some(Arc::new(catalogue)),
            preset: closed
                .as_ref()
                .map_or_else(String::new, |closed| closed.preset.clone()),
            requested_llm: requested.llm,
            round_seconds,
            offers_per_seat: (offers_per_seat != 0).then_some(offers_per_seat),
            seed,
        };
        let game = Arc::new(Mutex::new(agent_game::AgentGame::open(
            bridge, settings, recording,
        )?));
        let tick_game = Arc::clone(&game);
        runtime.game_mut().add_phase(
            crucible_loop::TickPhase::Replication,
            "agent_gateway",
            move |world, _| tick_game.lock().expect("gateway state").tick(world),
        );
        Some(game)
    } else {
        None
    };
    let monitoring = start_monitoring(args.metrics_db.as_deref(), tick_rate, &runtime)?;
    #[cfg(feature = "builtin-station")]
    let agent_round = agent_game.is_some().then(|| {
        let preset = closed
            .as_ref()
            .map_or_else(ext_station::configured_preset, |closed| {
                closed.preset.clone()
            });
        agent_round::AgentRound::new(
            requested,
            agent_seats::placement_for(&preset),
            args.llm_closed_round,
            closed
                .as_ref()
                .is_some_and(|closed| closed.hidden_role_consent),
        )
        .with_llm_jobs(closed.as_ref().map_or_else(Default::default, |closed| {
            closed
                .llm_jobs
                .iter()
                .map(|choice| (choice.seat, choice.job.clone()))
                .collect()
        }))
    });
    let mut console = Console::start(
        campaign,
        args.campaign_admin,
        #[cfg(feature = "builtin-station")]
        agent_game,
        #[cfg(feature = "builtin-station")]
        agent_round,
        monitoring,
    );
    if let Some(monitoring) = &console.monitoring {
        let observations = monitoring.observations();
        runtime
            .game_mut()
            .set_work_observer(move |phase, name, work| {
                observations.work(phase, name, work);
            });
        tracing::info!("metrics collection enabled");
    }
    console.refresh_tick_observer(&mut runtime);
    #[cfg(feature = "builtin-station")]
    let humans = closed.as_ref().is_some_and(|closed| closed.humans);
    #[cfg(feature = "builtin-station")]
    if humans {
        tracing::info!("closed agent round ready with player listener");
    }
    #[cfg(feature = "builtin-station")]
    let closed_without_humans = args.llm_closed_round && !humans;
    #[cfg(not(feature = "builtin-station"))]
    let closed_without_humans = false;
    let result = if closed_without_humans {
        tracing::info!("closed agent round ready");
        run_loop(&mut runtime, &mut console, |_, _| Ok(()))
    } else {
        match args.protocol {
            Protocol::Robust => {
                #[cfg(feature = "builtin-station")]
                let station_preset = (args.extension == ext_station::ID).then(|| {
                    closed
                        .as_ref()
                        .map_or_else(ext_station::configured_preset, |closed| {
                            closed.preset.clone()
                        })
                });
                #[cfg(feature = "builtin-station")]
                let preset = station_preset.as_deref().unwrap_or(&args.extension);
                #[cfg(not(feature = "builtin-station"))]
                let preset = args.extension.as_str();
                run_robust(&args, preset, &mut runtime, &mut console)
            }
        }
    };
    if let Some(monitoring) = console.monitoring.take() {
        monitoring.finish(runtime.game().metrics());
    }
    runtime.shutdown();
    result
}

fn start_monitoring(
    path: Option<&Path>,
    tick_rate: u32,
    runtime: &crucible_ext::ServerRuntime,
) -> Result<Option<Collector>, String> {
    path.map(|path| {
        Collector::start(
            path,
            EngineMetadata {
                core_version: crucible_ext::CORE_VERSION.into(),
                tick_rate,
                extension: ExtensionInfo {
                    id: runtime.manifest().id.clone(),
                    version: runtime.manifest().version.to_string(),
                },
                modules: runtime.modules().into_iter().map(str::to_owned).collect(),
            },
            runtime.game().metrics(),
        )
    })
    .transpose()
}

struct Console {
    stop: Arc<AtomicBool>,
    commands: Receiver<String>,
    campaign: Option<campaign::CampaignRuntime>,
    access: campaign::ConsoleAccess,
    #[cfg(feature = "builtin-station")]
    agent_round: Option<agent_round::AgentRound>,
    #[cfg(feature = "builtin-station")]
    agent_game: Option<Arc<Mutex<agent_game::AgentGame>>>,
    #[cfg(feature = "builtin-station")]
    agent_metrics: Option<agent_metrics::AgentTickMetrics>,
    monitoring: Option<Collector>,
    #[cfg(all(
        feature = "plugin-tick-lab",
        target_os = "linux",
        target_arch = "x86_64"
    ))]
    plugin_status: Option<signed_station_status::PluginStatus>,
}

impl Console {
    fn start(
        campaign: Option<campaign::CampaignRuntime>,
        access: campaign::ConsoleAccess,
        #[cfg(feature = "builtin-station")] agent_game: Option<Arc<Mutex<agent_game::AgentGame>>>,
        #[cfg(feature = "builtin-station")] agent_round: Option<agent_round::AgentRound>,
        monitoring: Option<Collector>,
    ) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let reader_stop = Arc::clone(&stop);
        let (sender, commands) = sync_channel(16);
        // Console: `quit`/`stop` is a clean stop; end of input (launch in the background) does nothing.
        let _ = std::thread::Builder::new()
            .name("console".into())
            .spawn(move || {
                for line in std::io::stdin().lock().lines() {
                    let Ok(line) = line else { break };
                    let line = line.trim();
                    if matches!(line, "quit" | "stop" | "exit") {
                        reader_stop.store(true, Ordering::Relaxed);
                        break;
                    }
                    if console_command(line) && sender.try_send(line.to_owned()).is_err() {
                        eprintln!("console error: the command queue is full");
                    }
                }
            });
        Self {
            stop,
            commands,
            campaign,
            access,
            #[cfg(feature = "builtin-station")]
            agent_round,
            #[cfg(feature = "builtin-station")]
            agent_game,
            #[cfg(feature = "builtin-station")]
            agent_metrics: None,
            monitoring,
            #[cfg(all(
                feature = "plugin-tick-lab",
                target_os = "linux",
                target_arch = "x86_64"
            ))]
            plugin_status: None,
        }
    }

    fn pump(&mut self, runtime: &mut crucible_ext::ServerRuntime) {
        #[cfg(feature = "builtin-station")]
        {
            let confirmed = self.confirmed_llm_seats();
            if let Some(round) = self.agent_round.as_mut()
                && let Some(message) = round.prepare_lobby(runtime, confirmed)
            {
                println!("{message}");
            }
        }
        if let Ok(command) = self.commands.try_recv() {
            #[cfg(feature = "builtin-station")]
            if command.split_whitespace().next() == Some("llm") {
                self.handle_agent_command(runtime, &command);
                return;
            }
            #[cfg(feature = "builtin-station")]
            if command.split_whitespace().next() == Some(incident_console::COMMAND) {
                match incident_console::run(runtime.world_mut(), &command) {
                    Ok(message) => println!("{message}"),
                    Err(error) => eprintln!("incident error: {error}"),
                }
                return;
            }
            // `round end`: the administrator ends the running round on the next tick, like the
            // round flow's administrator command; the results follow as for any other end.
            if command.split_whitespace().next() == Some("round") {
                if command.split_whitespace().collect::<Vec<_>>() != ["round", "end"] {
                    eprintln!("round error: command: round end");
                } else if runtime.rounds().phase() == crucible_loop::RoundPhase::InRound {
                    runtime.rounds_mut().request_end("server console");
                    tracing::info!(
                        round = runtime.rounds().round(),
                        "round end requested from the server console"
                    );
                    println!("round end requested: {}", runtime.rounds().round());
                } else {
                    eprintln!("round error: no round is running");
                }
                return;
            }
            match campaign::run_command(
                self.campaign.as_ref(),
                self.access,
                runtime.rounds().phase(),
                &command,
            ) {
                Ok(message) => println!("{message}"),
                Err(message) => eprintln!("campaign error: {message}"),
            }
        }
    }

    #[cfg(feature = "builtin-station")]
    fn confirmed_llm_seats(&self) -> Option<u8> {
        self.agent_game
            .as_ref()
            .and_then(|game| game.lock().expect("gateway state").confirmed_llm_seats())
    }

    #[cfg(feature = "builtin-station")]
    fn handle_agent_command(&mut self, runtime: &mut crucible_ext::ServerRuntime, command: &str) {
        let confirmed = self.confirmed_llm_seats();
        let Some(round) = self.agent_round.as_mut() else {
            eprintln!("llm error: the local gateway is off");
            return;
        };
        if let Some(arguments) = command.strip_prefix("llm metrics ") {
            if let Err(error) = self.handle_metrics_command(runtime, arguments) {
                eprintln!("llm error: {error}");
            }
            return;
        }
        let result = match command {
            "llm allow" => round.set(runtime, true, confirmed),
            "llm deny" => round.set(runtime, false, confirmed),
            "llm status" => Ok(if round.allowed_round().is_some() {
                "LLM players: allowed".to_owned()
            } else {
                "LLM players: disabled".to_owned()
            }),
            "llm hidden-roles allow" | "llm hidden-roles deny" => {
                let allow = command.ends_with("allow");
                ext_station::llm_crew::set_llm_hidden_roles(runtime.world_mut(), allow)
                    .map(|()| hidden_roles_message(allow))
                    .map_err(str::to_owned)
            }
            "llm hidden-roles status" => Ok(hidden_roles_message(
                ext_station::llm_crew::llm_hidden_roles(runtime.world()),
            )),
            _ => Err(
                "commands: llm allow, llm deny, llm status, llm hidden-roles allow|deny|status"
                    .into(),
            ),
        };
        match result {
            Ok(message) => println!("{message}"),
            Err(error) => eprintln!("llm error: {error}"),
        }
    }

    #[cfg(feature = "builtin-station")]
    fn handle_metrics_command(
        &mut self,
        runtime: &mut crucible_ext::ServerRuntime,
        arguments: &str,
    ) -> Result<(), String> {
        if arguments == "finish" {
            let metrics = self.agent_metrics.take().ok_or("no measurement window")?;
            if let Some(game) = &self.agent_game {
                game.lock().expect("gateway state").set_metrics(None);
            }
            self.refresh_tick_observer(runtime);
            let summary = metrics
                .finish(Instant::now(), runtime.game().metrics())
                .ok_or("no window samples")?;
            println!("{summary}");
            return Ok(());
        }
        let window = match arguments {
            "start baseline" => agent_metrics::TickWindow::Baseline,
            "start delay" => agent_metrics::TickWindow::Delay10s,
            "start offline" => agent_metrics::TickWindow::Offline,
            _ => {
                return Err(
                    "llm metrics start baseline|delay|offline or llm metrics finish".into(),
                );
            }
        };
        if self.agent_metrics.is_some() {
            return Err("a measurement window is already open".into());
        }
        let rate = runtime
            .world()
            .resource::<crucible_loop::SimTime>()
            .ok_or("no simulation time")?
            .tick_rate();
        let metrics = agent_metrics::AgentTickMetrics::new(rate);
        if !metrics.begin(window, Instant::now(), runtime.game().metrics()) {
            return Err("failed to start a measurement window".into());
        }
        if let Some(game) = &self.agent_game {
            game.lock()
                .expect("gateway state")
                .set_metrics(Some(metrics.clone()));
        }
        self.agent_metrics = Some(metrics);
        self.refresh_tick_observer(runtime);
        println!("agent metrics window started");
        Ok(())
    }

    fn refresh_tick_observer(&self, runtime: &mut crucible_ext::ServerRuntime) {
        let history = self.monitoring.as_ref().map(Collector::observations);
        #[cfg(feature = "builtin-station")]
        let agent = self.agent_metrics.clone();
        #[cfg(feature = "builtin-station")]
        let observe_agent = agent.is_some();
        #[cfg(not(feature = "builtin-station"))]
        let observe_agent = false;
        if history.is_none() && !observe_agent {
            runtime.game_mut().clear_tick_observer();
        } else {
            runtime.game_mut().set_tick_observer(move |_tick, work| {
                if let Some(history) = &history {
                    history.tick(work);
                }
                #[cfg(feature = "builtin-station")]
                if let Some(agent) = &agent {
                    agent.observe(_tick, work);
                }
            });
        }
    }
}

/// A standard input line that the console passes to the command queue: `campaign ...`,
/// `llm ...` and `incident ...`.
fn console_command(line: &str) -> bool {
    match line.split_whitespace().next() {
        Some("campaign" | "round") => true,
        #[cfg(feature = "builtin-station")]
        Some("llm" | incident_console::COMMAND) => true,
        _ => false,
    }
}

/// Console line of the lobby parameter "LLM players may take hidden roles".
#[cfg(feature = "builtin-station")]
fn hidden_roles_message(allowed: bool) -> String {
    format!(
        "LLM hidden roles: {}",
        if allowed { "allowed" } else { "disabled" }
    )
}

/// Configuration summary before reading the token, starting the simulation and negotiating the number of seats.
#[cfg(feature = "builtin-station")]
fn llm_round_preflight(args: &Args) -> Result<serde_json::Value, String> {
    if !args.llm_closed_round || args.llm_replay.is_some() {
        return Err(
            "--llm-round-preflight requires --llm-closed-round without --llm-replay".into(),
        );
    }
    if args
        .agent_bridge
        .is_some_and(|address| !address.ip().is_loopback())
    {
        return Err("the local agent gateway requires a loopback address".into());
    }
    let mut config = closed_round_config(args, None)?.expect("--llm-closed-round was checked");
    config.llm_jobs.sort_unstable_by_key(|choice| choice.seat);
    let requested = agent_seats::SeatLayout {
        llm: config.llm_seats,
        scripted: config.scripted_seats,
    };
    let maximum = agent_seats::SeatLayout::effective(requested.llm, requested.scripted, None);
    let has_job = |job| config.llm_jobs.iter().any(|choice| choice.job == job);
    let cooperative_pair = config.preset == "StationExpanded"
        && requested.llm == 2
        && requested.scripted == 0
        && has_job("Janitor")
        && has_job("CargoTechnician");
    Ok(serde_json::json!({
        "scope": "closed_round_config",
        "preset": config.preset,
        "requested_seats": requested,
        "maximum_before_service_confirmation": maximum,
        "requested_jobs": config.llm_jobs,
        "cargo_janitor_pair_requested": cooperative_pair,
        "humans": config.humans,
        "hidden_role_consent": config.hidden_role_consent,
        "hint": args.llm_hint.code(),
        "offers_per_seat": (config.offers_per_seat != 0).then_some(config.offers_per_seat),
        "seed": config.seed.unwrap_or(CLOSED_ROUND_SEED),
        "round_seconds": args.round_duration.unwrap_or(CLOSED_ROUND_DURATION).as_secs_f64(),
        "bridge_configured": args.agent_bridge.is_some(),
        "recording_allowed": !config.humans,
        "journal_requested": args.llm_journal.is_some(),
    }))
}

/// Closed round configuration. `replay` takes the preset and seats from the journal.
#[cfg(feature = "builtin-station")]
fn closed_round_config(
    args: &Args,
    replay: Option<&agent_replay::ReplayJournal>,
) -> Result<Option<agent_seats::ClosedRoundConfig>, String> {
    let configured = args.llm_round_config.is_some() || !args.llm_overrides.is_empty();
    if !args.llm_closed_round {
        if configured {
            return Err("closed round parameters are set together with --llm-closed-round".into());
        }
        return Ok(None);
    }
    let mut config = agent_seats::ClosedRoundConfig::resolve(
        args.llm_round_config.as_deref(),
        &args.llm_overrides,
    )?;
    if let Some(journal) = replay {
        let overrides = &args.llm_overrides;
        if args.llm_round_config.is_some()
            || overrides.preset.is_some()
            || overrides.llm_seats.is_some()
            || overrides.scripted_seats.is_some()
        {
            return Err("replay takes the preset and seats from the journal".into());
        }
        let layout = journal.layout();
        config.preset = journal.preset().to_owned();
        config.llm_seats = layout.llm;
        config.scripted_seats = layout.scripted;
        config.llm_jobs = journal.llm_jobs();
    }
    if config.humans && (args.llm_journal.is_some() || replay.is_some()) {
        return Err("recording and replay of a closed round are available without humans".into());
    }
    config.validate()?;
    Ok(Some(config))
}

#[cfg(all(
    feature = "plugin-tick-lab",
    target_os = "linux",
    target_arch = "x86_64"
))]
struct SignedStationOptions {
    args: Args,
    profile: station_package_runtime::SignedStationProfile,
    antagonists: station_package_runtime::station_grand_antagonists::Antagonists,
    recovery_witness: Option<PathBuf>,
    admission_replay: Option<PathBuf>,
    plugin_status: Option<(PathBuf, String)>,
    /// Write the server log to standard error. Set by an explicit `--log-level`.
    logging: bool,
}

#[cfg(all(
    feature = "plugin-tick-lab",
    target_os = "linux",
    target_arch = "x86_64"
))]
fn signed_station_args(
    argv: &mut impl Iterator<Item = String>,
) -> Result<SignedStationOptions, String> {
    let mut args = [
        "--extension",
        "station",
        "--bind",
        "127.0.0.1:0",
        "--profiles",
        ":memory:",
    ]
    .map(str::to_owned)
    .to_vec();
    let mut profile = None;
    let mut antagonists = None;
    let mut recovery_witness = None;
    let mut admission_replay = None;
    let mut plugin_status_file = None;
    let mut plugin_identity = None;
    let mut logging = false;
    while let Some(flag) = argv.next() {
        if !matches!(
            flag.as_str(),
            "--metrics-db"
                | "--profiles"
                | "--lobby-duration"
                | "--round-duration"
                | "--station-profile"
                | "--station-antagonists"
                | "--rollback-witness"
                | "--replay-admissions"
                | "--plugin-status-file"
                | "--plugin-identity"
                | "--bind"
                | "--hostname"
                | "--max-connections"
                | "--max-ip-connections"
                | "--max-rapid-connections"
                | "--sim-seed"
                | "--log-level"
                | "--launcher-client-zip"
                | "--launcher-description"
        ) {
            return Err(format!("unsupported Station worker option: {flag}"));
        }
        let value = argv
            .next()
            .ok_or_else(|| format!("missing value for {flag}"))?;
        if flag == "--station-profile" {
            if profile.is_some() {
                return Err("the signed Station listener takes only one profile".into());
            }
            profile = Some(
                value
                    .parse()
                    .map_err(|reason| format!("Station profile: {reason}"))?,
            );
        } else if flag == "--station-antagonists" {
            let choice = value
                .parse()
                .map_err(|reason| format!("Station antagonists: {reason}"))?;
            if antagonists.replace(choice).is_some() {
                return Err("the signed Station listener takes only one antagonist setting".into());
            }
        } else if flag == "--rollback-witness" {
            if recovery_witness.replace(PathBuf::from(value)).is_some() {
                return Err(
                    "the signed Station listener takes only one rollback witness path".into(),
                );
            }
        } else if flag == "--replay-admissions" {
            if admission_replay.replace(PathBuf::from(value)).is_some() {
                return Err(
                    "the signed Station listener takes only one admission replay path".into(),
                );
            }
        } else if flag == "--plugin-status-file" {
            let path = PathBuf::from(value);
            if !path.is_absolute() || plugin_status_file.replace(path).is_some() {
                return Err("the signed listener needs one absolute plugin status path".into());
            }
        } else if flag == "--plugin-identity" {
            if plugin_identity.replace(value).is_some() {
                return Err("the signed listener takes only one plugin identity".into());
            }
        } else {
            logging |= flag == "--log-level";
            args.extend([flag, value]);
        }
    }
    let args = parse_args(args)?.ok_or("missing Station listener configuration")?;
    if plugin_status_file.is_some() != plugin_identity.is_some() {
        return Err("plugin status path and identity must be supplied together".into());
    }
    let profile = profile.unwrap_or_default();
    if antagonists.is_some()
        && !matches!(
            profile,
            station_package_runtime::SignedStationProfile::Shift
        )
    {
        return Err("only the shift profile takes an antagonist setting".into());
    }
    Ok(SignedStationOptions {
        args,
        profile,
        antagonists: antagonists.unwrap_or_default(),
        recovery_witness,
        admission_replay,
        plugin_status: plugin_status_file.zip(plugin_identity),
        logging,
    })
}

#[cfg(all(
    feature = "plugin-tick-lab",
    target_os = "linux",
    target_arch = "x86_64"
))]
fn serve_signed_station(
    runtime: &mut crucible_ext::ServerRuntime,
    args: &Args,
    preset: &str,
    recovery_witness: Option<&Path>,
    admission_replay: Option<&Path>,
    plugin_status: Option<signed_station_status::PluginStatus>,
) -> Result<(), String> {
    if let Some(path) = admission_replay {
        round_recovery_witness::replay_admissions(runtime, preset, path)?;
    } else if recovery_witness.is_some() {
        crucible_robust_state::RoundAdmissions::start(runtime.world_mut())?;
        crucible_replication::RoundInputs::start(runtime.world_mut())?;
    }
    let tick_rate = runtime
        .world()
        .resource::<crucible_loop::SimTime>()
        .ok_or("Station runtime has no simulation clock")?
        .tick_rate();
    let (_, commands) = sync_channel(1);
    let mut console = Console {
        stop: Arc::new(AtomicBool::new(false)),
        commands,
        campaign: None,
        access: campaign::ConsoleAccess::Disabled,
        #[cfg(feature = "builtin-station")]
        agent_round: None,
        #[cfg(feature = "builtin-station")]
        agent_game: None,
        #[cfg(feature = "builtin-station")]
        agent_metrics: None,
        monitoring: start_monitoring(args.metrics_db.as_deref(), tick_rate, runtime)?,
        plugin_status,
    };
    console.refresh_tick_observer(runtime);
    let stopping = std::cell::Cell::new(false);
    let result = serve_robust(
        args,
        preset,
        runtime,
        &mut console,
        |addr| signed_station_worker::ready(addr.port()),
        |world| {
            // The signed package is checked on ticks 3 and 9; an earlier stop waits for that check.
            stopping.set(stopping.get() || signed_station_worker::stop_requested());
            stopping.get() && world.current_tick().0 >= 10
        },
        |runtime| {
            if let Some(path) = recovery_witness {
                round_recovery_witness::write(runtime, path)?;
            }
            Ok(())
        },
    );
    if let Some(monitoring) = console.monitoring.take() {
        monitoring.finish(runtime.game().metrics());
    }
    result
}

fn run_robust(
    args: &Args,
    preset: &str,
    runtime: &mut crucible_ext::ServerRuntime,
    console: &mut Console,
) -> Result<(), String> {
    serve_robust(
        args,
        preset,
        runtime,
        console,
        |_| Ok(()),
        |_| false,
        |_| Ok(()),
    )
}

fn serve_robust(
    args: &Args,
    preset: &str,
    runtime: &mut crucible_ext::ServerRuntime,
    console: &mut Console,
    ready: impl FnOnce(SocketAddr) -> Result<(), String>,
    stop_requested: impl Fn(&crucible_ecs::World) -> bool,
    before_disconnect: impl FnOnce(&crucible_ext::ServerRuntime) -> Result<(), String>,
) -> Result<(), String> {
    let mut server = start_adapter(args)?;
    tracing::info!(
        extension = %args.extension,
        modules = ?runtime.modules(),
        address = %server.local_addr(),
        "player listener ready"
    );
    // The launcher HTTP uses the same address and port number as the adapter UDP, but over TCP.
    let mut launcher = args
        .launcher
        .clone()
        .map(|mut config| {
            config.downloads_per_address =
                usize::try_from(args.config.max_ip_connections).unwrap_or(usize::MAX);
            launcher::LauncherHttp::start(
                server.local_addr(),
                config,
                launcher::ServerIdentity {
                    name: args.config.hostname.clone(),
                    preset: preset.to_owned(),
                    soft_max_players: i64::try_from(args.config.max_connections)
                        .unwrap_or(i64::MAX),
                },
            )
        })
        .transpose()?;
    let stop = Arc::clone(&console.stop);
    let result = ready(server.local_addr())
        .and_then(|()| {
            run_loop(runtime, console, |world, rounds| {
                if stop_requested(world) {
                    stop.store(true, Ordering::Relaxed);
                    return Ok(());
                }
                server.pump_round(world, rounds);
                if let Some(launcher) = launcher.as_mut() {
                    launcher.update(|| {
                        launcher::StatusSnapshot::capture(world, rounds.phase(), rounds.round())
                    });
                }
                Ok(())
            })
        })
        .and_then(|()| before_disconnect(runtime));
    drop(launcher);
    tracing::info!("server stopping");
    server.shutdown(runtime.world_mut());
    result
}

fn run_loop(
    runtime: &mut crucible_ext::ServerRuntime,
    console: &mut Console,
    mut pump: impl FnMut(&mut crucible_ecs::World, &mut crucible_loop::RoundFlow) -> Result<(), String>,
) -> Result<(), String> {
    while !console.stop.load(Ordering::Relaxed) {
        console.pump(runtime);
        runtime.run_iteration();
        if let Some(monitoring) = &console.monitoring {
            monitoring.poll(runtime.game().metrics());
        }
        #[cfg(feature = "builtin-station")]
        if let Some(game) = console.agent_game.as_ref() {
            game.lock()
                .expect("gateway state")
                .finish_if_ready(runtime.world(), runtime.rounds())?;
        }
        let (world, rounds) = runtime.world_and_rounds();
        pump(world, rounds)?;
        #[cfg(all(
            feature = "plugin-tick-lab",
            target_os = "linux",
            target_arch = "x86_64"
        ))]
        if let Some(publisher) = console.plugin_status.as_mut() {
            publisher.update(world, rounds);
        }
        let wait = runtime
            .game()
            .until_next_tick()
            .min(Duration::from_millis(2));
        std::thread::sleep(wait);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crucible_robust_state::AuthMode;

    fn args(list: &[&str]) -> Result<Option<Args>, String> {
        parse_args(list.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn defaults_and_flags() {
        let parsed = args(&[]).unwrap().unwrap();
        assert_eq!(parsed.config.bind.port(), 1212);
        assert_eq!(
            parsed.extension,
            EXTENSIONS.first().copied().unwrap_or("station")
        );
        assert_eq!(parsed.protocol, Protocol::Robust);
        assert!(args(&["--protocol", "unknown"]).is_err());
        let parsed = args(&[
            "--port",
            "1300",
            "--auth-mode",
            "required",
            "--max-connections",
            "4",
            "--connection-timeout",
            "2.5",
        ])
        .unwrap()
        .unwrap();
        assert_eq!(parsed.config.bind.port(), 1300);
        assert_eq!(parsed.config.auth_mode, AuthMode::Required);
        assert_eq!(parsed.config.max_connections, 4);
        assert_eq!(
            parsed.config.connection_timeout,
            Duration::from_millis(2500)
        );
        assert!(args(&["--port"]).is_err());
        assert!(args(&["--bogus"]).is_err());
        assert!(args(&["--help"]).unwrap().is_none());
        let parsed = args(&["--lobby-duration", "5"]).unwrap().unwrap();
        assert_eq!(parsed.lobby_duration, Some(Duration::from_secs(5)));
        #[cfg(feature = "builtin-station")]
        {
            // Next-step hint: by default only for a stuck seat.
            assert_eq!(parsed.llm_hint, agent_game::HintMode::Stall);
            for (value, mode) in [
                ("off", agent_game::HintMode::Off),
                ("stall", agent_game::HintMode::Stall),
                ("always", agent_game::HintMode::Always),
            ] {
                assert_eq!(
                    args(&["--llm-hint", value]).unwrap().unwrap().llm_hint,
                    mode
                );
            }
            assert!(args(&["--llm-hint", "sometimes"]).is_err());
            assert!(args(&["--llm-hint"]).is_err());
        }
    }

    #[test]
    fn sim_seed_is_optional_and_validated() {
        assert_eq!(args(&[]).unwrap().unwrap().sim_seed, None);
        assert_eq!(
            args(&["--sim-seed", "0"]).unwrap().unwrap().sim_seed,
            Some(0)
        );
        assert_eq!(
            args(&["--sim-seed", "18446744073709551615"])
                .unwrap()
                .unwrap()
                .sim_seed,
            Some(u64::MAX)
        );
        for bad in ["-1", "18446744073709551616", "0x10", "abc", "1.5", ""] {
            let error = args(&["--sim-seed", bad]).err().unwrap_or_default();
            assert!(error.contains("--sim-seed"), "\"{bad}\": {error}");
        }
        assert!(
            args(&["--sim-seed"])
                .err()
                .unwrap_or_default()
                .contains("needs a value")
        );
        #[cfg(feature = "builtin-station")]
        for fixed in [
            &["--sim-seed", "7", "--llm-closed-round"][..],
            &[
                "--llm-closed-round",
                "--llm-replay",
                "j.jsonl",
                "--sim-seed",
                "7",
            ][..],
        ] {
            assert!(
                args(fixed)
                    .err()
                    .unwrap_or_default()
                    .contains("closed round"),
                "{fixed:?}"
            );
        }
    }
}
