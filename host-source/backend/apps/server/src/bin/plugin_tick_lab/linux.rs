//! C boundary for the signed test fixture. The verifier owns admission and C owns the library.
#![allow(unsafe_code)]

use std::collections::BTreeSet;
use std::io::{self, Read};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, OnceLock, mpsc};
use std::time::Duration;

#[path = "../../../../../compat/robust/crucible-robust-state/tests/common/mod.rs"]
mod common;
#[path = "../../../../../compat/robust/crucible-robust-state/tests/round/h52_wire.rs"]
mod h52_wire;
#[path = "../../../../../compat/robust/crucible-robust-state/tests/round/k61_wire.rs"]
mod k61_wire;
#[path = "../../../../../compat/robust/crucible-robust-state/tests/round/k62_wire.rs"]
mod k62_wire;
#[path = "../../../../../compat/robust/crucible-robust-state/tests/round/wire_fixture.rs"]
mod wire_fixture;

use crucible_comms::{
    CommsEvent, CommsReject, CommsRequest, MessageKind, SpeechMode, capture_address, drain_events,
    enqueue,
};
use crucible_ecs::EntityUid;
use crucible_ext::{LaunchConfig, ServerRuntime};
use crucible_loop::{RoundPhase, TickPhase};
use crucible_map::Transform;
use crucible_players::{ConnectionId, NetUserId, PlayerManager, Players, RolePriority};
use crucible_power_grid::FixedPowerSource;
use crucible_roles::{ROLE_SLOT_SET_KIND, set_preferences};
use crucible_rounds::map_role_layout;
use crucible_testkit::TestServer;

#[path = "../../../tests/station_cases/a01.rs"]
mod a01;
#[path = "../../../tests/station_cases/a02.rs"]
mod a02;
#[path = "../../../tests/station_cases/a03.rs"]
mod a03;
#[path = "../../../tests/station_cases/a04.rs"]
mod a04;
#[path = "../../../tests/station_cases/a05.rs"]
mod a05;
#[path = "../../../tests/station_cases/a06.rs"]
mod a06;
#[path = "../../../tests/station_cases/b07.rs"]
mod b07;
#[path = "../../../tests/station_cases/b08.rs"]
mod b08;
#[path = "../../../tests/station_cases/b09.rs"]
mod b09;
#[path = "../../../tests/station_cases/b10.rs"]
mod b10;
#[path = "../../../tests/station_cases/b11.rs"]
mod b11;
#[path = "../../../tests/station_cases/b12.rs"]
mod b12;
#[path = "../../../tests/station_cases/c13.rs"]
mod c13;
#[path = "../../../tests/station_cases/c14.rs"]
mod c14;
#[path = "../../../tests/station_cases/c15.rs"]
mod c15;
#[path = "../../../tests/station_cases/c16.rs"]
mod c16;
#[path = "../../../tests/station_cases/c17.rs"]
mod c17;
#[path = "../../../tests/station_cases/c18.rs"]
mod c18;
#[path = "../../../tests/station_cases/c19.rs"]
mod c19;
#[path = "../../../tests/station_cases/c20.rs"]
mod c20;
#[path = "../../../tests/station_cases/cargo_scenario.rs"]
mod cargo_scenario;
#[path = "../../../tests/station_cases/classic_harness.rs"]
#[allow(dead_code)] // The built-in scenarios use the rest of these Testkit controls.
mod classic_harness;
#[path = "../../../tests/station_cases/d21.rs"]
mod d21;
#[path = "../../../tests/station_cases/d22.rs"]
mod d22;
#[path = "../../../tests/station_cases/d23.rs"]
mod d23;
#[path = "../../../tests/station_cases/d24.rs"]
mod d24;
#[path = "../../../tests/station_cases/d25.rs"]
mod d25;
#[path = "../../../tests/station_cases/d26.rs"]
mod d26;
#[path = "../../../tests/station_cases/e27.rs"]
mod e27;
#[path = "../../../tests/station_cases/e28.rs"]
mod e28;
#[path = "../../../tests/station_cases/e29.rs"]
mod e29;
#[path = "../../../tests/station_cases/e30.rs"]
mod e30;
#[path = "../../../tests/station_cases/grand_medbay.rs"]
mod grand_medbay;
#[path = "../../../tests/station_cases/shift_modes.rs"]
mod shift_modes;
#[path = "../../../tests/station_cases/shift_round.rs"]
mod shift_round;
use crate::station_package_runtime::station_cryogenics::{
    freezer as cryo_freezer, treatment as cryo_treatment,
};
use crate::station_package_runtime::{
    station_grand_antagonists, station_grand_armory, station_grand_bounty, station_grand_brig,
    station_grand_construction_yard, station_grand_disposal, station_grand_forensics,
    station_grand_freight, station_grand_guest_role, station_grand_mindshield,
    station_grand_salvage, station_grand_security_records, station_grand_shift,
};
#[path = "../../../tests/station_cases/e31.rs"]
mod e31;
#[path = "../../../tests/station_cases/e32.rs"]
mod e32;
#[path = "../../../tests/station_cases/e33.rs"]
mod e33;
#[path = "../../../tests/station_cases/e34.rs"]
mod e34;
#[path = "../../../tests/station_cases/f36.rs"]
mod f36;
#[path = "../../../tests/station_cases/f37.rs"]
mod f37;
#[path = "../../../tests/station_cases/f38.rs"]
mod f38;
#[path = "../../../tests/station_cases/g40.rs"]
mod g40;
#[path = "../../../tests/station_cases/g44.rs"]
mod g44;
#[path = "../../../tests/station_cases/grand_power_inputs.rs"]
mod grand_power_inputs;
#[path = "../../../tests/station_cases/hydroponics.rs"]
mod hydroponics;
#[path = "../../../tests/station_cases/i53.rs"]
mod i53;
#[path = "../../../tests/station_cases/i54.rs"]
mod i54;
#[path = "../../../tests/station_cases/i55.rs"]
mod i55;
#[path = "../../../tests/station_cases/i58.rs"]
mod i58;
#[path = "../../../tests/station_cases/l68.rs"]
mod l68;
use crate::station_package_runtime::{
    station_arena_deathmatch, station_classic_dynamic, station_grand_changeling,
    station_grand_dragon, station_grand_revenant, station_grand_revolution, station_grand_thief,
    station_grand_wizard, station_grand_xenoborgs, station_grand_zombie,
    station_grand_zombie as zombie,
};
#[path = "../../../tests/station_cases/l69.rs"]
mod l69;
#[path = "../../../tests/station_cases/l70.rs"]
mod l70;
#[path = "../../../tests/station_cases/l72.rs"]
mod l72;
#[path = "../../../tests/station_cases/m84.rs"]
mod m84;
use crate::station_package_runtime::{
    SUPPORTING_GRID_NAMES, SupportingGrids, grand_pressure_alarm_probe, grand_pressure_fixture,
    grand_silicon_fixture, select_grand_anomaly, select_grand_butchery, select_grand_parcel,
    select_grand_research, select_grand_xenoarch, station_exhaust, station_fire,
    station_grand_anomaly, station_grand_bar, station_grand_butchery, station_grand_chemistry,
    station_grand_cloning, station_grand_exposure, station_grand_hydroponics, station_grand_mail,
    station_grand_microwave, station_grand_research, station_grand_xenoarch, station_healing,
    station_medication, station_pipeline,
};
#[path = "../../../tests/station_cases/map_witness.rs"]
mod map_witness;
use map_witness::MapWitness;

use crate::station_package_runtime::{
    GRAND_GREENSHIFT, MapAdmission, SignedRoundMap, SignedStationProfile, apc, command_console,
    door, grand_handling_fixture, grand_kitchen_fixture, id_console, launch_station, machine,
    medical, security, station_grand_antagonists::Antagonists,
};

type TickCallback = unsafe extern "C" fn(u64, *mut u64) -> i32;
const MAX_ROUND_PRESET: u32 = 4096;
const MAX_GRAND_MAP: u64 = 1024 * 1024;
const MAX_GRAND_PROTOTYPES: u64 = 512 * 1024;
const MAX_SUPPORTING_GRID: u64 = 64 * 1024;

#[repr(C)]
struct TickResults {
    first: u64,
    second: u64,
    status: i32,
    map_sha256: [u8; 32],
}

type Serve = dyn Fn(&mut ServerRuntime) -> Result<(), String> + Send + Sync;
struct LiveServer {
    config: LaunchConfig,
    profile: SignedStationProfile,
    antagonists: Antagonists,
    serve: Box<Serve>,
}

static SERVER: OnceLock<LiveServer> = OnceLock::new();
static STATION_CASE: OnceLock<StationCaseRun> = OnceLock::new();

struct StationCaseRun {
    case: StationCase,
    evidence: PathBuf,
    /// Run an ordinary Grand scenario among all sites of the shift profile.
    shift_sites: bool,
}

#[derive(Clone, Copy)]
#[allow(dead_code)] // The smoke-test executable does not accept canonical case arguments.
pub(crate) enum StationCase {
    A01,
    A02,
    A03,
    A04,
    A05,
    A06,
    B07,
    B08,
    B09,
    B10,
    B11,
    B12,
    C13,
    C14,
    C15,
    C16,
    C17,
    C18,
    C19,
    C20,
    D21,
    D22,
    D23,
    D24,
    D25,
    D26,
    E27,
    E28,
    E29,
    E30,
    E31,
    E32,
    E33,
    E34,
    F35,
    F36,
    F37,
    F38,
    F39,
    G40,
    G41,
    G42,
    G43,
    G44,
    H46,
    H47,
    H48,
    H49,
    H50,
    H52,
    I53,
    I54,
    I55,
    I57,
    I58,
    J59,
    J60,
    K61,
    K62,
    K64,
    L67,
    L68,
    L69,
    L69Blocked,
    L70,
    L71,
    L72,
    M73,
    M74,
    M75,
    M76,
    M77,
    M78,
    M84,
    M85,
    /// Seven departments, the automatic shuttle and the next round in one ordinary shift.
    Shift,
    /// The start and the results of every antagonist mode of the ordinary shift.
    ShiftModes,
}

impl StationCase {
    fn lobby_duration(self) -> Duration {
        match self {
            Self::B08 | Self::C19 => Duration::ZERO,
            Self::H52 | Self::K61 | Self::K62 => Duration::from_secs(600),
            _ => Duration::from_secs(90),
        }
    }

    fn seed(self) -> u64 {
        match self {
            Self::A01 => a01::SEED,
            Self::A02 => a02::SEED,
            Self::A03 => a03::SEED,
            Self::A04 => a04::SEED,
            Self::A05 => a05::SEED,
            Self::A06 => a06::SEED,
            Self::B07 => b07::SEED,
            Self::B08 => b08::SEED,
            Self::B09 => b09::SEED,
            Self::B10 => b10::SEED,
            Self::B11 => b11::SEED,
            Self::B12 => b12::SEED,
            Self::C13 => c13::SEED,
            Self::C14 => c14::SEED,
            Self::C15 => c15::SEED,
            Self::C16 => c16::SEED,
            Self::C17 => c17::SEED,
            Self::C18 => c18::SEED,
            Self::C19 => c19::SEED,
            Self::C20 => c20::SEED,
            Self::D21 => d21::SEED,
            Self::D22 => d22::SEED,
            Self::D23 => d23::SEED,
            Self::D24 => d24::SEED,
            Self::D25 => d25::SEED,
            Self::D26 => d26::SEED,
            Self::E27 => e27::SEED,
            Self::E28 => e28::SEED,
            Self::E29 => e29::SEED,
            Self::E30 => e30::SEED,
            Self::E31 => e31::SEED,
            Self::E32 => e32::SEED,
            Self::E33 => e33::SEED,
            Self::E34 => e34::SEED,
            Self::F35 | Self::F39 => hydroponics::ROUND_SEED,
            Self::F36 => f36::SEED,
            Self::F37 => f37::SEED,
            Self::F38 => f38::SEED,
            Self::G40 => g40::SEED,
            Self::G41 => station_grand_freight::SEED,
            Self::G42 => station_grand_bounty::SEED,
            Self::G43 => station_grand_salvage::SEED,
            Self::G44 => g44::SEED,
            Self::H46 => station_grand_brig::SEED,
            Self::H47 => station_grand_security_records::SEED,
            Self::H48 => station_grand_forensics::SEED,
            Self::H49 => station_grand_armory::SEED,
            Self::H50 => station_grand_mindshield::SEED,
            Self::H52 => h52_wire::SEED,
            Self::I53 => i53::SEED,
            Self::I54 => i54::SEED,
            Self::I55 => i55::SEED,
            Self::I57 => station_grand_construction_yard::SEED,
            Self::I58 => i58::SEED,
            Self::J59 => crate::station_package_runtime::station_grand_janitor::SEED,
            Self::J60 => station_grand_disposal::SEED,
            Self::K61 => k61_wire::SEED,
            Self::K62 => k62_wire::SEED,
            Self::K64 => crate::station_package_runtime::station_grand_pda::SEED,
            Self::L67 => station_grand_revolution::SEED,
            Self::L68 => l68::SEED,
            Self::L69 | Self::L69Blocked => l69::SEED,
            Self::L70 => l70::SEED,
            Self::L71 => station_grand_guest_role::SEED,
            Self::L72 => l72::SEED,
            Self::M73 => station_grand_changeling::SEED,
            Self::M74 => station_grand_thief::SEED,
            Self::M75 => station_grand_wizard::SEED,
            Self::M76 => station_grand_xenoborgs::SEED,
            Self::M77 => station_grand_dragon::SEED,
            Self::M78 => station_grand_revenant::SEED,
            Self::M84 => m84::SEED,
            Self::M85 => station_arena_deathmatch::SEED,
            Self::Shift => shift_round::SEED,
            Self::ShiftModes => shift_modes::SEED,
        }
    }
}

unsafe extern "C" {
    fn crucible_lab_run_host() -> i32;
    fn crucible_lab_serve_ready(port: u16) -> i32;
    fn crucible_lab_stop_requested() -> i32;
}

pub fn run() -> ExitCode {
    // The C lab owns the descriptor protocol, admission handoff and library lifetime.
    let status = unsafe { crucible_lab_run_host() };
    ExitCode::from(u8::try_from(status).unwrap_or(1))
}

#[allow(dead_code)] // The smoke-test executable shares this module without a listener.
pub(crate) fn run_server(
    config: LaunchConfig,
    profile: SignedStationProfile,
    antagonists: Antagonists,
    serve: impl Fn(&mut ServerRuntime) -> Result<(), String> + Send + Sync + 'static,
) -> ExitCode {
    let server = LiveServer {
        config,
        profile,
        antagonists,
        serve: Box::new(serve),
    };
    if SERVER.set(server).is_err() {
        return ExitCode::FAILURE;
    }
    run()
}

#[allow(dead_code)]
pub(crate) fn run_case(case: StationCase, evidence: PathBuf, shift_sites: bool) -> ExitCode {
    let selected = StationCaseRun {
        case,
        evidence,
        shift_sites,
    };
    if STATION_CASE.set(selected).is_err() {
        return ExitCode::FAILURE;
    }
    run()
}

#[allow(dead_code)]
pub(crate) fn ready(port: u16) -> Result<(), String> {
    // C only sends on the verifier's private channel after server startup.
    (unsafe { crucible_lab_serve_ready(port) } == 0)
        .then_some(())
        .ok_or_else(|| "failed to report the signed Station listener".into())
}

#[allow(dead_code)]
pub(crate) fn stop_requested() -> bool {
    // A stop message or verifier disconnect closes the worker.
    unsafe { crucible_lab_stop_requested() != 0 }
}

#[unsafe(no_mangle)]
extern "C" fn crucible_lab_run_ticks(
    callback: TickCallback,
    preset: *const u8,
    preset_length: u32,
    has_map: i32,
) -> TickResults {
    let mut results = TickResults {
        first: 0,
        second: 0,
        status: 1,
        map_sha256: [0; 32],
    };
    if preset_length > MAX_ROUND_PRESET || preset.is_null() {
        return results;
    }
    // The C caller owns a live buffer of MAX_ROUND_PRESET bytes and has checked
    // the supplied length. Rust borrows it only while building this runtime.
    let yaml = unsafe { std::slice::from_raw_parts(preset, preset_length as usize) };
    let Ok(yaml) = std::str::from_utf8(yaml) else {
        return results;
    };
    let package = match has_map {
        0 => None,
        3 if SERVER.get().is_none() => return results,
        4 if STATION_CASE.get().is_none() => return results,
        1..=4 if !yaml.is_empty() => match read_package_data(has_map != 1) {
            Some(data) => Some(data),
            None => return results,
        },
        _ => return results,
    };
    let (map, prototypes, admission) = if let Some(data) = package {
        let (reported, admission) = mpsc::channel();
        let map = SignedRoundMap {
            yaml: Arc::from(data.map),
            supporting: data.supporting,
            reported,
        };
        (Some(map), data.prototypes, Some(admission))
    } else {
        (None, String::new(), None)
    };
    let server = SERVER.get().filter(|_| has_map == 3);
    let station_case = STATION_CASE.get().filter(|_| has_map == 4);
    let case_config = station_case.map(|run| {
        let mut config = LaunchConfig::for_extension("station");
        config.loop_config.seed = Some(run.case.seed());
        config.rounds.lobby_duration = run.case.lobby_duration();
        config.rounds.round_duration = Some(Duration::from_secs(match run.case {
            StationCase::H52 | StationCase::K61 | StationCase::K62 => 600,
            StationCase::L68 => 300,
            StationCase::L69 | StationCase::L69Blocked => 150,
            StationCase::L70 => 145,
            StationCase::M73 | StationCase::M74 => 35,
            StationCase::M75 => 55,
            StationCase::M76 => 120,
            StationCase::M77 | StationCase::M78 => 90,
            StationCase::M84 => 135,
            StationCase::Shift => shift_round::ROUND_SECONDS,
            StationCase::ShiftModes => shift_modes::ROUND_SECONDS,
            _ => 30 * 60,
        }));
        if matches!(
            run.case,
            StationCase::B11
                | StationCase::E32
                | StationCase::F35
                | StationCase::F39
                | StationCase::H46
                | StationCase::H47
                | StationCase::H48
                | StationCase::H49
                | StationCase::H50
                | StationCase::I53
                | StationCase::I54
                | StationCase::I55
                | StationCase::I57
                | StationCase::J60
                | StationCase::K64
                | StationCase::L67
                | StationCase::L69
                | StationCase::L69Blocked
                | StationCase::L70
                | StationCase::L71
                | StationCase::M74
                | StationCase::M77
                | StationCase::M78
                | StationCase::M84
                | StationCase::M85
                | StationCase::ShiftModes
        ) {
            config.rounds.post_round_duration = Duration::from_secs(1);
        }
        config
    });
    let default_preset = server.map_or(GRAND_GREENSHIFT, |server| server.profile.preset());
    let preset_id = station_case.map_or(default_preset, |run| match run.case {
        StationCase::A01 | StationCase::A02 => a01::PRESET,
        StationCase::A03 => a03::PRESET,
        StationCase::A04 => a04::PRESET,
        StationCase::A05 => a05::PRESET,
        StationCase::A06 => a06::PRESET,
        StationCase::B07 => b07::PRESET,
        StationCase::B08 => b08::PRESET,
        StationCase::B09 => b09::PRESET,
        StationCase::B10 => b10::PRESET,
        StationCase::B11 => b11::PRESET,
        StationCase::B12 => b12::PRESET,
        StationCase::C13 => c13::PRESET,
        StationCase::C14 => c14::PRESET,
        StationCase::C15 => c15::PRESET,
        StationCase::C16 => c16::PRESET,
        StationCase::C17 => c17::PRESET,
        StationCase::C18 => c18::PRESET,
        StationCase::C19 => c19::PRESET,
        StationCase::C20 => c20::PRESET,
        StationCase::D21 => d21::PRESET,
        StationCase::D22 => d22::PLASMA_PRESET,
        StationCase::D23 => d23::PRESET,
        StationCase::D24 => d24::PRESET,
        StationCase::D25 => station_exhaust::PRESET,
        StationCase::D26 => d26::PRESET,
        StationCase::E27 => e27::PRESET,
        StationCase::E28 => e28::PRESET,
        StationCase::E29 => e29::PRESET,
        StationCase::E30 => e30::PRESET,
        StationCase::E31 => e31::PRESET,
        StationCase::E32 => e32::PRESET,
        StationCase::E33 => e33::PRESET,
        StationCase::E34 => e34::PRESET,
        StationCase::F35 | StationCase::F39 => hydroponics::PRESET,
        StationCase::F36 => f36::PRESET,
        StationCase::F37 => f37::PRESET,
        StationCase::F38 => f38::PRESET,
        StationCase::G40 => g40::PRESET,
        StationCase::G41 => station_grand_freight::PRESET,
        StationCase::G42 => station_grand_bounty::PRESET,
        StationCase::G43 => station_grand_salvage::PRESET,
        StationCase::G44 => g44::PRESET,
        StationCase::H46 => station_grand_brig::PRESET,
        StationCase::H47 => station_grand_security_records::PRESET,
        StationCase::H48 => station_grand_forensics::PRESET,
        StationCase::H49 => station_grand_armory::PRESET,
        StationCase::H50 => station_grand_mindshield::PRESET,
        StationCase::H52 => h52_wire::PRESET,
        StationCase::I53 => i53::PRESET,
        StationCase::I54 => i54::PRESET,
        StationCase::I55 => i55::PRESET,
        StationCase::I57 => station_grand_construction_yard::PRESET,
        StationCase::I58 => i58::PRESET,
        StationCase::J59 => crate::station_package_runtime::station_grand_janitor::PRESET,
        StationCase::J60 => station_grand_disposal::PRESET,
        StationCase::K61 => k61_wire::PRESET,
        StationCase::K62 => k62_wire::PRESET,
        StationCase::K64 => crate::station_package_runtime::station_grand_pda::PRESET,
        StationCase::L67 => station_grand_revolution::PRESET,
        StationCase::L68 => l68::PRESET,
        StationCase::L69 | StationCase::L69Blocked => l69::PRESET,
        StationCase::L70 => l70::PRESET,
        StationCase::L71 => station_grand_guest_role::PRESET,
        StationCase::L72 => l72::PRESET,
        StationCase::M73 => station_grand_changeling::PRESET,
        StationCase::M74 => station_grand_thief::PRESET,
        StationCase::M75 => station_grand_wizard::PRESET,
        StationCase::M76 => station_grand_xenoborgs::PRESET,
        StationCase::M77 => station_grand_dragon::PRESET,
        StationCase::M78 => station_grand_revenant::PRESET,
        StationCase::M84 => m84::PRESET,
        StationCase::M85 => station_arena_deathmatch::PRESET,
        StationCase::Shift => shift_round::PRESET,
        StationCase::ShiftModes => shift_modes::PRESET,
    });
    let config = server.map(|server| &server.config).or(case_config.as_ref());
    if station_case.is_some_and(|run| run.shift_sites) && preset_id != station_grand_shift::PRESET {
        eprintln!("{preset_id} scenarios have no shift sites");
        return results;
    }
    let observer = station_case
        .and_then(|run| match run.case {
            StationCase::D23 if run.shift_sites => Some(
                (|ctx| {
                    station_grand_shift::select(ctx);
                    d23::register(ctx);
                }) as CaseObserver,
            ),
            StationCase::E28 if run.shift_sites => Some(
                (|ctx| {
                    station_grand_shift::select(ctx);
                    e28::register(ctx);
                }) as CaseObserver,
            ),
            StationCase::I58 if run.shift_sites => Some(
                (|ctx| {
                    station_grand_shift::select(ctx);
                    i58::register(ctx);
                }) as CaseObserver,
            ),
            StationCase::Shift | StationCase::ShiftModes => {
                Some(station_grand_shift::select as CaseObserver)
            }
            _ if run.shift_sites => Some(station_grand_shift::select as CaseObserver),
            StationCase::D22 => Some(d22::register as CaseObserver),
            StationCase::D23 => Some(d23::register as CaseObserver),
            StationCase::E28 => Some(e28::register as CaseObserver),
            StationCase::F37 => Some(select_grand_butchery as CaseObserver),
            StationCase::G42 => Some(station_grand_bounty::select_dispatch as CaseObserver),
            StationCase::G43 => Some(station_grand_salvage::select_recovery as CaseObserver),
            StationCase::G44 => Some(select_grand_parcel as CaseObserver),
            StationCase::H46 => Some(station_grand_brig::select as CaseObserver),
            StationCase::H50 => Some(station_grand_mindshield::select as CaseObserver),
            StationCase::I53 => Some(select_grand_research as CaseObserver),
            StationCase::I54 => Some(select_grand_xenoarch as CaseObserver),
            StationCase::I55 => Some(select_grand_anomaly as CaseObserver),
            StationCase::I58 => Some(i58::register as CaseObserver),
            StationCase::J60 => Some(station_grand_disposal::select as CaseObserver),
            StationCase::L71 => Some(station_grand_guest_role::select as CaseObserver),
            _ => None,
        })
        .or_else(|| server.and_then(|server| server.profile.registration()));
    if let (Some(run), Some(admission)) = (station_case, admission.as_ref())
        && matches!(run.case, StationCase::L67 | StationCase::M84)
    {
        return run_two_world_case(
            || launch(preset_id, yaml, &prototypes, map.clone(), config, observer),
            callback,
            run,
            admission,
            results,
        );
    }
    let Some(mut runtime) = launch(preset_id, yaml, &prototypes, map, config, observer) else {
        return results;
    };
    if let (Some(run), Some(config), Some(admission)) =
        (station_case, case_config, admission.as_ref())
    {
        return run_installed_case(runtime, callback, run, &config, admission, results);
    }
    if let Some(server) = server {
        if let Err(error) = server.profile.validate(&runtime) {
            eprintln!("signed Station startup failed: {error}");
            runtime.shutdown();
            return results;
        }
        runtime.world_mut().insert_resource(server.antagonists);
        serve_installed_round(
            &mut runtime,
            server.serve.as_ref(),
            server.profile,
            callback,
            admission,
            &mut results,
        );
        runtime.shutdown();
        return results;
    }
    if let Some(admission) = admission
        && !start_signed_round(&mut runtime, &admission, &mut results)
    {
        runtime.shutdown();
        return results;
    }
    let observed = register_tick_callback(&mut runtime, callback);
    let values = read_tick_outputs(&mut runtime, &observed).filter(|_| {
        verify_radio_fixture(&mut runtime)
            && machine::verify_fixture(&mut runtime)
            && door::verify_fixture(&mut runtime)
            && apc::verify_fixture(&mut runtime)
            && security::verify_fixture(&mut runtime)
            && medical::verify_fixture(&mut runtime)
            && id_console::verify_fixture(&mut runtime)
    });
    let verified = values.and_then(|values| {
        command_console::verify_fixture(&mut runtime).map(|walked| (values, walked))
    });
    runtime.shutdown();
    if let Some(([first, second], captain_walked)) = verified {
        results.first = first;
        results.second = second;
        results.status = if captain_walked { 3 } else { 0 };
    }
    results
}

fn witnessed_map(
    world: &crucible_ecs::World,
    admission: &mpsc::Receiver<([u8; 32], MapAdmission)>,
) -> ([u8; 32], MapWitness) {
    let (digest, MapAdmission::Loaded { root, entities }) =
        admission.try_recv().expect("signed Station map admitted")
    else {
        panic!("installed Station map rejected");
    };
    assert!(world.has::<crucible_map::Map>(root));
    let sha256 = digest
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<String>();
    let source = match crucible_rounds::active_preset(world) {
        Some(m84::PRESET) => "classic",
        Some(station_arena_deathmatch::PRESET) => "arena",
        _ => "grand",
    };
    let version = format!("{source}@{}", &sha256[..12]);
    (
        digest,
        MapWitness {
            sha256,
            version,
            entities,
        },
    )
}

fn run_two_world_case(
    mut launch: impl FnMut() -> Option<ServerRuntime>,
    callback: TickCallback,
    run: &StationCaseRun,
    admission: &mpsc::Receiver<([u8; 32], MapAdmission)>,
    results: TickResults,
) -> TickResults {
    let Some(mut first) = launch() else {
        return results;
    };
    let Some(mut second) = launch() else {
        first.shutdown();
        return results;
    };
    let observed = register_tick_callback(&mut first, callback);
    let observed_second = register_tick_callback(&mut second, callback);
    let mut first = TestServer::from_runtime(first);
    let mut second = TestServer::from_runtime(second);
    let mut digest = None;
    let passed = catch_unwind(AssertUnwindSafe(|| {
        let map_version = |world: &crucible_ecs::World| {
            let (actual, witness) = witnessed_map(world, admission);
            assert_eq!(*digest.get_or_insert(actual), actual);
            witness.version
        };
        match run.case {
            StationCase::L67 => station_grand_revolution::run(
                &mut first,
                &mut second,
                Some(&run.evidence),
                map_version,
            ),
            StationCase::M84 => m84::run(
                &mut first,
                &mut second,
                &run.evidence,
                map_version,
                station_classic_dynamic::active_breach,
            ),
            _ => unreachable!("only two-world scenarios use this fixture"),
        }
    }))
    .is_ok();
    let mut second = second.into_runtime();
    let passed = passed && read_tick_outputs(&mut second, &observed_second) == Some([4, 10]);
    second.shutdown();
    finish_installed_case(
        first.into_runtime(),
        observed,
        passed,
        digest.unwrap_or_default(),
        results,
    )
}

fn run_installed_case(
    mut runtime: ServerRuntime,
    callback: TickCallback,
    run: &StationCaseRun,
    config: &LaunchConfig,
    admission: &mpsc::Receiver<([u8; 32], MapAdmission)>,
    results: TickResults,
) -> TickResults {
    let observed = register_tick_callback(&mut runtime, callback);
    let mut digest = [0; 32];
    let mut witness = |world: &crucible_ecs::World| {
        let (actual, witness) = witnessed_map(world, admission);
        digest = actual;
        witness
    };
    if matches!(
        run.case,
        StationCase::H52 | StationCase::K61 | StationCase::K62
    ) {
        let socket = crucible_players::SqliteProfileStore::open_in_memory()
            .map_err(|error| error.to_string())
            .and_then(|profiles| {
                crucible_robust_state::RobustServer::start(common::config(), Box::new(profiles))
                    .map_err(|error| error.to_string())
            });
        let socket = match socket {
            Ok(socket) => socket,
            Err(error) => {
                eprintln!("cannot start the Station wire fixture: {error}");
                runtime.shutdown();
                return results;
            }
        };
        let mut stand = wire_fixture::Stand::attach(runtime, socket);
        let passed = catch_unwind(AssertUnwindSafe(|| {
            let map_witness = |world: &crucible_ecs::World| {
                let map = witness(world);
                serde_json::json!({"sha256": map.sha256, "version": map.version, "entities": map.entities})
            };
            match run.case {
                StationCase::H52 => h52_wire::run(&mut stand, &run.evidence, map_witness),
                StationCase::K61 => k61_wire::run(&mut stand, &run.evidence, map_witness),
                StationCase::K62 => k62_wire::run(&mut stand, Some(&run.evidence), map_witness),
                _ => unreachable!("only wire scenarios use the Robust fixture"),
            }
        }))
        .is_ok();
        return finish_installed_case(stand.runtime, observed, passed, digest, results);
    }
    if matches!(run.case, StationCase::Shift | StationCase::ShiftModes)
        && let Some(duration) = config.rounds.round_duration
        && let Err(error) = station_grand_shift::plan_shuttle(runtime.world_mut(), duration)
    {
        eprintln!("cannot plan the shift: {error}");
        runtime.shutdown();
        return results;
    }
    let mut server = TestServer::from_runtime(runtime);
    let round_duration = config
        .rounds
        .round_duration
        .map(|duration| duration.as_secs());
    let passed = catch_unwind(AssertUnwindSafe(|| match run.case {
        StationCase::A01 => a01::run(&mut server, &run.evidence, round_duration, witness),
        StationCase::A02 => a02::run(&mut server, Some(&run.evidence), witness),
        StationCase::A03 => a03::run(
            &mut server,
            &run.evidence,
            round_duration,
            grand_handling_fixture::enable_grand_body_handling_fixture,
            witness,
        ),
        StationCase::A04 => a04::run(
            &mut server,
            Some(&run.evidence),
            grand_kitchen_fixture::enable_grand_kitchen_fixture,
            witness,
        ),
        StationCase::A05 => a05::run(&mut server, &run.evidence, witness),
        StationCase::A06 => a06::run(&mut server, &run.evidence, witness),
        StationCase::B07 => b07::run(&mut server, &run.evidence, round_duration, witness),
        StationCase::B08 => b08::run(&mut server, Some(&run.evidence), witness),
        StationCase::B09 => b09::run(&mut server, &run.evidence, round_duration, witness),
        StationCase::B10 => {
            crate::station_package_runtime::grand_wiring_fixture::enable_grand_wire_fixture(
                server.runtime_mut().world_mut(),
            );
            b10::run(&mut server, &run.evidence, witness);
        }
        StationCase::B11 => {
            grand_silicon_fixture::enable_in_world(server.runtime_mut().world_mut());
            b11::run(&mut server, Some(&run.evidence), |world| {
                Some(witness(world))
            });
        }
        StationCase::B12 => b12::run(
            &mut server,
            &run.evidence,
            grand_pressure_fixture::enable_grand_pressure_window_fixture,
            witness,
        ),
        StationCase::C13 => c13::run(&mut server, &run.evidence, witness),
        StationCase::C14 => c14::run(&mut server, &run.evidence, witness),
        StationCase::C15 => c15::run(&mut server, &run.evidence, witness),
        StationCase::C16 => c16::run(&mut server, &run.evidence, witness),
        StationCase::C17 => c17::run(&mut server, &run.evidence, witness),
        StationCase::C18 => c18::run(&mut server, Some(&run.evidence), witness),
        StationCase::C19 => c19::run(&mut server, Some(&run.evidence), witness),
        StationCase::C20 => c20::run(&mut server, &run.evidence, witness),
        StationCase::D21 => d21::run(&mut server, Some(&run.evidence), witness),
        StationCase::D22 => d22::run(
            &mut server,
            d22::PLASMA_PRESET,
            d22::PLASMA,
            d22::TRACER,
            14_071_200_000,
            Some(&run.evidence),
            |server, _, emitter| {
                let site = server
                    .runtime()
                    .world()
                    .resource::<crate::station_package_runtime::station_plasma::Site>()
                    .expect("the signed Grand preset prepares its atmosphere response site");
                assert_eq!(site.emitter, emitter);
                d22::Apparatus {
                    setup_action: "verify_authored_apparatus_and_clean_room",
                    vent: site.vent,
                    scrubber: site.scrubber,
                    waste: site.waste,
                    supply: site.supply,
                    feeder: site.feeder,
                    wrong_feeder: None,
                    main: site.main,
                    room_cable: site.room_cable,
                    cells: site.cells,
                    alarm: site.alarm,
                    witness: site.witness,
                    tool: site.tool,
                }
            },
            witness,
        ),
        StationCase::D23 => d23::run(&mut server, Some(&run.evidence), witness),
        StationCase::D24 => d24::run(&mut server, Some(&run.evidence), witness),
        StationCase::D25 => d25::run(&mut server, Some(&run.evidence), witness),
        StationCase::D26 => d26::run(
            &mut server,
            Some(&run.evidence),
            grand_pressure_fixture::enable_grand_pressure_window_fixture,
            witness,
        ),
        StationCase::E27 => e27::run(&mut server, &run.evidence, witness),
        StationCase::E28 => e28::run(&mut server, Some(&run.evidence), witness),
        StationCase::E29 => e29::run(&mut server, &run.evidence, witness),
        StationCase::E30 => e30::run(&mut server, &run.evidence, witness),
        StationCase::E31 => e31::run(&mut server, &run.evidence, witness),
        StationCase::E32 => e32::run(&mut server, Some(&run.evidence), witness),
        StationCase::E33 => e33::run(&mut server, &run.evidence, witness),
        StationCase::E34 => e34::run(&mut server, Some(&run.evidence), witness),
        StationCase::F35 => hydroponics::run_lumen(&mut server, Some(&run.evidence), witness),
        StationCase::F36 => f36::run(&mut server, Some(&run.evidence), witness),
        StationCase::F37 => f37::run(&mut server, Some(&run.evidence), witness),
        StationCase::F38 => f38::run(&mut server, Some(&run.evidence), witness),
        StationCase::F39 => hydroponics::run_prism(&mut server, Some(&run.evidence), witness),
        StationCase::G40 => g40::run(&mut server, &run.evidence, witness),
        StationCase::G41 => station_grand_freight::run(&mut server, &run.evidence, |world| {
            let map = witness(world);
            (map.sha256, map.version)
        }),
        StationCase::G42 => station_grand_bounty::run(&mut server, &run.evidence, |world| {
            let map = witness(world);
            (map.sha256, map.version)
        }),
        StationCase::G43 => station_grand_salvage::run(&mut server, &run.evidence, |world| {
            let map = witness(world);
            (map.sha256, map.version)
        }),
        StationCase::G44 => g44::run(&mut server, Some(&run.evidence), witness),
        StationCase::H46 => station_grand_brig::run(&mut server, &run.evidence, |world| {
            Some(witness(world).sha256)
        }),
        StationCase::H47 => {
            station_grand_security_records::run(&mut server, &run.evidence, |world| {
                witness(world).sha256
            })
        }
        StationCase::H48 => {
            station_grand_forensics::run(&mut server, &run.evidence, |world| witness(world).sha256)
        }
        StationCase::H49 => {
            station_grand_armory::run(&mut server, &run.evidence, |world| witness(world).sha256)
        }
        StationCase::H50 => {
            station_grand_mindshield::run(&mut server, &run.evidence, |world| witness(world).sha256)
        }
        StationCase::H52 | StationCase::K61 | StationCase::K62 => {
            unreachable!("wire scenario already dispatched")
        }
        StationCase::I53 => i53::run(&mut server, Some(&run.evidence), witness),
        StationCase::I54 => i54::run(&mut server, Some(&run.evidence), witness),
        StationCase::I55 => i55::run(&mut server, Some(&run.evidence), witness),
        StationCase::J59 => crate::station_package_runtime::station_grand_janitor::run(
            &mut server,
            &run.evidence,
            |world| {
                let map = witness(world);
                (map.sha256, map.version, map.entities)
            },
        ),
        StationCase::J60 => {
            station_grand_disposal::run(&mut server, &run.evidence, |world| witness(world).sha256)
        }
        StationCase::K64 => crate::station_package_runtime::station_grand_pda::run(
            &mut server,
            &run.evidence,
            |world| {
                let map = witness(world);
                (map.sha256, map.version)
            },
        ),
        StationCase::L67 | StationCase::M84 => {
            unreachable!("this scenario runs two independent signed simulations")
        }
        StationCase::L68 => l68::run(&mut server, Some(&run.evidence), |world| {
            witness(world).version
        }),
        StationCase::L69 | StationCase::L69Blocked => {
            let blocked = matches!(run.case, StationCase::L69Blocked);
            let obstruction = blocked.then(|| {
                crate::station_package_runtime::evacuation_shuttle(server.runtime().world())
                    .expect("the signed package contains the original shuttle map")
                    .clone()
            });
            l69::run(
                &mut server,
                (!blocked).then_some(run.evidence.as_path()),
                obstruction.as_deref(),
                |world| witness(world).version,
            );
        }
        StationCase::L70 => l70::run(&mut server, &run.evidence, |world| witness(world).version),
        StationCase::L71 => station_grand_guest_role::run(&mut server, &run.evidence, |world| {
            witness(world).version
        }),
        StationCase::L72 => l72::run(&mut server, &run.evidence, |world| {
            let map = witness(world);
            (map.sha256, map.version, map.entities)
        }),
        StationCase::M73 => station_grand_changeling::run(&mut server, &run.evidence, |world| {
            witness(world).version
        }),
        StationCase::M74 => {
            station_grand_thief::run(&mut server, Some(run.evidence.clone()), |world| {
                witness(world).version
            })
        }
        StationCase::M75 => {
            station_grand_wizard::run(&mut server, &run.evidence, |world| witness(world).version)
        }
        StationCase::M76 => {
            station_grand_xenoborgs::run(&mut server, &run.evidence, |world| witness(world).version)
        }
        StationCase::M77 => {
            station_grand_dragon::run(&mut server, &run.evidence, |world| witness(world).version)
        }
        StationCase::M78 => {
            station_grand_revenant::run(&mut server, &run.evidence, |world| witness(world).version)
        }
        StationCase::M85 => station_arena_deathmatch::run(&mut server, &run.evidence, |world| {
            witness(world);
        }),
        StationCase::I58 => i58::run(&mut server, &run.evidence, |world| {
            let map = witness(world);
            (map.sha256, map.version, map.entities)
        }),
        StationCase::Shift => shift_round::run(&mut server, &run.evidence, witness),
        StationCase::ShiftModes => shift_modes::run(&mut server, &run.evidence, witness),
        StationCase::I57 => {
            station_grand_construction_yard::run(&mut server, &run.evidence, |world| {
                witness(world).sha256
            })
        }
    }))
    .is_ok();
    finish_installed_case(server.into_runtime(), observed, passed, digest, results)
}

fn finish_installed_case(
    mut runtime: ServerRuntime,
    observed: mpsc::Receiver<(u32, u64, i32)>,
    passed: bool,
    digest: [u8; 32],
    mut results: TickResults,
) -> TickResults {
    if passed && read_tick_outputs(&mut runtime, &observed) == Some([4, 10]) {
        results.first = 4;
        results.second = 10;
        results.status = 8;
        results.map_sha256 = digest;
    }
    runtime.shutdown();
    results
}

fn serve_installed_round(
    runtime: &mut ServerRuntime,
    serve: &Serve,
    profile: SignedStationProfile,
    callback: TickCallback,
    admission: Option<mpsc::Receiver<([u8; 32], MapAdmission)>>,
    results: &mut TickResults,
) {
    let observed = register_tick_callback(runtime, callback);
    if let Err(error) = serve(runtime) {
        eprintln!("signed Station listener failed: {error}");
        return;
    }
    if !observed.try_iter().eq([(3, 4, 0), (9, 10, 0)]) {
        eprintln!("signed Station live tick callback did not complete");
        return;
    }
    results.first = 4;
    results.second = 10;
    results.status = 4;

    let Some((digest, MapAdmission::Loaded { root, .. })) =
        admission.and_then(|reports| reports.try_iter().last())
    else {
        return;
    };
    let rounds = runtime.rounds();
    let world = runtime.world();
    let seats = rounds.participants();
    if rounds.maps() != [root]
        || !matches!(rounds.phase(), RoundPhase::InRound | RoundPhase::PostRound)
        || crucible_rounds::active_preset(world) != Some(profile.preset())
        || seats.len() < 2
        || !seats.iter().all(|seat| {
            !seat.role.is_empty()
                && seat
                    .entity
                    .and_then(|entity| world.get::<Transform>(entity))
                    .and_then(Transform::map_uid)
                    == Some(root)
        })
    {
        return;
    }
    results.map_sha256 = digest;
    results.status = 5;
    if rounds.phase() == RoundPhase::PostRound
        && rounds
            .last_summary()
            .is_some_and(|summary| summary.round == rounds.round() && summary.participants == seats)
    {
        let evacuated = crucible_rounds::evacuation_snapshot(world)
            .is_some_and(|snapshot| snapshot.round == rounds.round());
        results.status = if evacuated { 7 } else { 6 };
    }
}

fn register_tick_callback(
    runtime: &mut ServerRuntime,
    callback: TickCallback,
) -> mpsc::Receiver<(u32, u64, i32)> {
    let (sent, observed) = mpsc::channel();
    runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "signed_fixture", move |world, _| {
            let tick = world.current_tick().0;
            if !matches!(tick, 3 | 9) {
                return;
            }
            let mut value = 0;
            // The C caller retains the library until shutdown returns. The
            // output belongs to the host and is valid for this call only.
            let status = unsafe { callback(u64::from(tick), &raw mut value) };
            let _ = sent.send((tick, value, status));
        });
    observed
}

struct PackageData {
    map: String,
    prototypes: String,
    supporting: SupportingGrids,
}

fn read_package_data(bundled: bool) -> Option<PackageData> {
    let mut input = io::stdin().lock();
    if !bundled {
        let mut map = String::new();
        input
            .take(MAX_GRAND_MAP + 1)
            .read_to_string(&mut map)
            .ok()?;
        return (map.len() as u64 <= MAX_GRAND_MAP).then_some(PackageData {
            map,
            prototypes: String::new(),
            supporting: SupportingGrids::default(),
        });
    }
    fn document_size(input: &mut impl Read, limit: u64) -> Option<usize> {
        let mut size = [0; 4];
        input.read_exact(&mut size).ok()?;
        let size = u32::from_le_bytes(size);
        (size > 0 && u64::from(size) <= limit).then_some(size as usize)
    }
    let map_size = document_size(&mut input, MAX_GRAND_MAP)?;
    let prototypes_size = document_size(&mut input, MAX_GRAND_PROTOTYPES)?;
    let mut map = vec![0; map_size];
    let mut prototypes = vec![0; prototypes_size];
    input.read_exact(&mut map).ok()?;
    input.read_exact(&mut prototypes).ok()?;
    let mut header = [0; 5];
    let mut supporting = SupportingGrids::default();
    // Bundles issued before supporting grids end immediately after the prototypes.
    if input.read(&mut header[..1]).ok()? != 0 {
        input.read_exact(&mut header[1..]).ok()?;
        let mask = header[4];
        let known_grids = (1u8 << SUPPORTING_GRID_NAMES.len()) - 1;
        if &header[..4] != b"SGR1" || mask == 0 || mask & !known_grids != 0 {
            return None;
        }
        for (index, (name, slot)) in SUPPORTING_GRID_NAMES
            .into_iter()
            .zip(&mut supporting.0)
            .enumerate()
        {
            if mask & (1 << index) == 0 {
                continue;
            }
            let size = document_size(&mut input, MAX_SUPPORTING_GRID)?;
            let mut yaml = vec![0; size];
            input.read_exact(&mut yaml).ok()?;
            let yaml = std::str::from_utf8(&yaml).ok()?;
            crucible_map::ParsedMap::parse_with_source(name, yaml)
                .map_err(|error| eprintln!("signed supporting grid rejected: {error}"))
                .ok()?;
            *slot = Some(Arc::from(yaml));
        }
        if input.read(&mut [0]).ok()? != 0 {
            return None;
        }
    }
    Some(PackageData {
        map: String::from_utf8(map).ok()?,
        prototypes: String::from_utf8(prototypes).ok()?,
        supporting,
    })
}

fn verify_radio_fixture(runtime: &mut ServerRuntime) -> bool {
    let world = runtime.world();
    let source = world
        .query::<FixedPowerSource>()
        .into_snapshot()
        .into_iter()
        .find(|&entity| {
            world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some("LabRadioFeeder")
        });
    let Some(source) = source else {
        return true;
    };
    let sender = NetUserId::new("signed-map-player-1");
    let recipient = NetUserId::new("signed-map-player-2");
    let Some(address) = capture_address(world, &sender, ConnectionId(1)) else {
        return false;
    };
    let submit = |runtime: &mut ServerRuntime, text: &str| {
        enqueue(
            runtime.world_mut(),
            CommsRequest {
                source: address.clone(),
                mode: SpeechMode::Channel("Engineering".to_owned()),
                text: text.to_owned(),
            },
        )?;
        runtime.tick();
        Ok::<_, CommsReject>(drain_events(runtime.world_mut()))
    };
    let Ok(deliveries) = submit(runtime, "powered relay") else {
        return false;
    };
    if !deliveries.iter().any(|event| {
        matches!(event, CommsEvent::Delivery(delivery)
        if delivery.recipient.user == recipient && delivery.text.as_ref() == "powered relay"
            && delivery.kind == MessageKind::Channel("Engineering".to_owned()))
    }) {
        return false;
    }
    let Some(feeder) = runtime.world_mut().get_mut::<FixedPowerSource>(source) else {
        return false;
    };
    feeder.available = 0;
    runtime.tick();
    submit(runtime, "unpowered relay").is_ok_and(|events| {
        matches!(events.as_slice(), [CommsEvent::Rejected { recipient, reason: CommsReject::NoRoute }]
            if recipient.user == sender)
    })
}

fn start_signed_round(
    runtime: &mut ServerRuntime,
    admission: &mpsc::Receiver<([u8; 32], MapAdmission)>,
    results: &mut TickResults,
) -> bool {
    let Some(expected_roles) = ready_role_fixture(runtime) else {
        eprintln!("signed round role preferences could not be prepared");
        return false;
    };
    runtime.rounds_mut().request_start();
    runtime.tick();
    let Ok((digest, outcome)) = admission.try_recv() else {
        eprintln!("signed round preparation did not report map admission");
        return false;
    };
    results.map_sha256 = digest;
    let rounds = runtime.rounds();
    match outcome {
        MapAdmission::Loaded { root, .. } => {
            let admitted = rounds.phase() == RoundPhase::InRound
                && rounds.maps() == [root]
                && crucible_rounds::active_preset(runtime.world()) == Some(GRAND_GREENSHIFT)
                && expected_roles_admitted(runtime, root, &expected_roles);
            if !admitted {
                eprintln!(
                    "signed round after map load: phase={:?} participants={:?}",
                    rounds.phase(),
                    rounds.participants()
                );
            }
            admitted
        }
        MapAdmission::Rejected {
            diagnostics,
            missing,
        } if rounds.phase() == RoundPhase::Lobby && rounds.maps().is_empty() => {
            results.status = 2;
            results.first = diagnostics;
            results.second = missing;
            false
        }
        MapAdmission::Rejected { .. } => false,
    }
}

fn ready_role_fixture(runtime: &mut ServerRuntime) -> Option<Vec<(NetUserId, String)>> {
    let Some(layout) = map_role_layout(runtime.world()) else {
        return Some(Vec::new());
    };
    let prototypes = runtime.prototypes();
    let slots = prototypes
        .get(ROLE_SLOT_SET_KIND, &layout.slot_set)?
        .field("slots")?
        .as_seq()?;
    let mut expected_roles = Vec::new();
    for (index, role) in slots
        .iter()
        .filter_map(|slot| slot.get("role")?.as_str())
        .take(2)
        .enumerate()
    {
        let user = NetUserId::new(format!("signed-map-player-{}", index + 1));
        let world = runtime.world_mut();
        PlayerManager::begin_connect(
            world,
            &user,
            user.as_str(),
            ConnectionId(index as u64 + 1),
            std::time::Duration::ZERO,
        );
        PlayerManager::finish_connect(world, &user).ok()?;
        set_preferences(world, &user, [(role.to_owned(), RolePriority::High)].into());
        runtime.rounds_mut().add_player(user.clone());
        runtime.rounds_mut().set_ready(user.clone(), true);
        expected_roles.push((user, role.to_owned()));
    }
    (expected_roles.len() == 2).then_some(expected_roles)
}

fn expected_roles_admitted(
    runtime: &ServerRuntime,
    root: EntityUid,
    expected: &[(NetUserId, String)],
) -> bool {
    let world = runtime.world();
    let participants = runtime.rounds().participants();
    let mut bodies = BTreeSet::new();
    participants.len() == expected.len()
        && expected.iter().all(|(user, role)| {
            let Some(body) = world
                .resource::<Players>()
                .and_then(|players| players.session(user))
                .and_then(|session| session.entity())
            else {
                return false;
            };
            bodies.insert(body)
                && world.get::<Transform>(body).and_then(Transform::map_uid) == Some(root)
                && participants.iter().any(|participant| {
                    participant.player == *user
                        && participant.role == *role
                        && participant.entity == Some(body)
                })
        })
}

type CaseObserver = fn(&mut crucible_ext::RegisterContext<'_>);

fn launch(
    preset_id: &str,
    yaml: &str,
    prototypes: &str,
    map: Option<SignedRoundMap>,
    config: Option<&LaunchConfig>,
    observer: Option<CaseObserver>,
) -> Option<ServerRuntime> {
    if yaml.is_empty() {
        let mut config = ext_testbed::config();
        config.loop_config.seed = Some(42);
        return ext_testbed::launcher().launch(config).ok();
    }
    let config = config.cloned().unwrap_or_else(|| {
        let mut config = LaunchConfig::for_extension("station");
        config.loop_config.seed = Some(42);
        config
    });
    launch_station(preset_id, yaml, prototypes, map, config, observer)
        .map_err(|error| {
            eprintln!("signed Station startup failed: {error}");
        })
        .ok()
}

fn read_tick_outputs(
    runtime: &mut crucible_ext::ServerRuntime,
    observed: &mpsc::Receiver<(u32, u64, i32)>,
) -> Option<[u64; 2]> {
    let mut outputs = [0; 2];
    let mut completed_tick = runtime.world().current_tick().0;
    for (expected, output) in [3, 9].into_iter().zip(&mut outputs) {
        while completed_tick < expected {
            completed_tick = runtime.tick().0;
        }
        let (tick, value, status) = observed.try_recv().ok()?;
        if tick != expected || status != 0 {
            return None;
        }
        *output = value;
    }
    Some(outputs)
}
