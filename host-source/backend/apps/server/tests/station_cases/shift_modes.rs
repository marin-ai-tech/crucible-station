//! Every antagonist mode of the ordinary shift, from its choice in the lobby to the results.
//!
//! One server plays one round per mode with the same twenty players. Players walk and act through
//! bound input. The test only supplies deaths, and the report names each of them.

use std::{fs, path::Path};

use crucible_combat::{COMBAT_INPUT_EVENT, restraints_of};
use crucible_damage::{DamageAmount, DamageSpecifier, Damageable, apply_damage};
use crucible_ecs::{EntityUid, World};
use crucible_interaction::SELECT_CONTEXT_ACTION;
use crucible_loop::{RoundEndSource, RoundPhase};
use crucible_map::{MapGrid, Vec2, Vector2i};
use crucible_replication::{ClientEvent, InputPayload, NeutralValue as N};
use crucible_roles::{
    AdmissionContext, AdmissionRequest, AdmissionSelection, LobbyRoleConsentAvailable, RoleHub,
    character_info, enqueue_admission,
};
use crucible_rounds::evacuation_countdown;
use crucible_status::{Actions, ActiveAction, PERFORM_ACTION_EVENT};
use crucible_testkit::TestServer;
use crucible_vitals::{VitalState, Vitals};
use serde_json::{Value, json};

use super::{
    classic_harness::{
        body, consent_to_hidden_role, context, entities_of, entity_at, grid_of, join, prototype,
        start,
    },
    map_witness::MapWitness,
    shift_round::{self, GANGWAY, ROLES, Shift},
    station_grand_antagonists::{self, Antagonists, Mode},
    station_grand_shift,
    station_grand_zombie::{ZombieCondition, zombie_condition, zombie_outbreak},
};

pub(crate) const PRESET: &str = station_grand_shift::PRESET;
pub(crate) const SEED: u64 = 88_040;
/// The shuttle is called three minutes before the end, so a side has one minute to win earlier.
pub(crate) const ROUND_SECONDS: u64 = 240;

const CREW: usize = 20;
const OBSERVER: usize = CREW;
const VOLUNTEER: usize = 10;
const NEIGHBOUR: usize = 11;
const HEADS: [usize; 4] = [
    shift_round::ENGINEER,
    shift_round::QUARTERMASTER,
    shift_round::RESEARCHER,
    shift_round::CAPTAIN,
];
const DOCK: Vec2 = Vec2::new(110.5, 73.5);

fn set(server: &mut TestServer, setting: Antagonists) {
    server.runtime_mut().world_mut().insert_resource(setting);
}

/// Starts one round from the lobby and returns its station.
fn start_round(
    server: &mut TestServer,
    setting: Antagonists,
    ready: usize,
    volunteer: bool,
) -> EntityUid {
    for _ in 0..60 * 30 {
        if server.runtime().rounds().phase() == RoundPhase::Lobby {
            break;
        }
        server.step(1);
    }
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::Lobby);
    set(server, setting);
    server.step(2);
    for seat in 0..CREW {
        server.set_ready(seat, seat < ready);
    }
    if volunteer {
        consent_to_hidden_role(server, VOLUNTEER);
    }
    start(server);
    server.step(1);
    grid_of(server.runtime().world(), body(server, shift_round::CAPTAIN))
}

/// Starts the next round and tells which mode it got.
fn begin(shift: &mut Shift, setting: Antagonists, ready: usize, volunteer: bool) -> Option<Mode> {
    shift.station = start_round(shift.server, setting, ready, volunteer);
    station_grand_antagonists::mode(shift.world())
}

fn die(shift: &mut Shift, seat: usize) {
    let target = body(shift.server, seat);
    let mut wound = DamageSpecifier::default();
    wound.set("Blunt", DamageAmount::from_raw(200_000));
    apply_damage(shift.server.runtime_mut().world_mut(), target, wound).unwrap();
    shift.server.step(1);
    assert_eq!(state(shift.world(), target), VitalState::Dead);
}

fn state(world: &World, entity: EntityUid) -> VitalState {
    world.get::<Vitals>(entity).unwrap().state()
}

fn harm(shift: &Shift, entity: EntityUid) -> i32 {
    shift
        .world()
        .get::<Damageable>(entity)
        .unwrap()
        .total()
        .raw()
}

/// Players who were told about a hidden role.
fn informed(shift: &Shift) -> Vec<usize> {
    (0..CREW)
        .filter(|&seat| {
            let session = shift.server.session(seat).unwrap();
            session.entity().is_some_and(|actor| {
                character_info(shift.world(), &context(shift.server, seat), actor)
                    .is_ok_and(|info| !info.private_roles.is_empty())
            })
        })
        .collect()
}

fn beside(shift: &mut Shift, seat: usize, target: EntityUid) {
    let at = shift.point(target);
    shift.go(seat, at, 1.1);
}

/// Walks up to a thing on the floor and picks it up.
fn fetch(shift: &mut Shift, seat: usize, id: &str, cell: Vector2i) -> EntityUid {
    let item = entity_at(shift.world(), id, shift_round::center(cell));
    beside(shift, seat, item);
    shift.take(seat, item);
    item
}

fn event(shift: &mut Shift, seat: usize, name: &str, fields: Vec<(&'static str, N)>) {
    let fields = fields
        .into_iter()
        .map(|(key, value)| (key.into(), value))
        .collect();
    shift.send(
        seat,
        InputPayload::Event(ClientEvent {
            name: name.into(),
            value: N::Struct(fields),
        }),
    );
}

fn net(shift: &Shift, entity: EntityUid) -> N {
    N::Entity(shift.world().net_entity(entity).unwrap())
}

fn connection(shift: &Shift, seat: usize) -> N {
    N::UInt(shift.server.session(seat).unwrap().connection().0)
}

fn choose_own_action(shift: &mut Shift, seat: usize, label: &str) {
    let actor = net(shift, body(shift.server, seat));
    event(
        shift,
        seat,
        SELECT_CONTEXT_ACTION,
        vec![("target", actor), ("text", N::str(label))],
    );
}

fn combat_mode(shift: &mut Shift, seat: usize) {
    let actor = body(shift.server, seat);
    let world = shift.world();
    let toggle = world
        .get::<Actions>(actor)
        .expect("a fighter has actions")
        .iter()
        .find(|&action| {
            world
                .get::<ActiveAction>(action)
                .is_some_and(|action| action.definition_id() == "StationToggleCombat")
        })
        .expect("a fighter can enter combat mode");
    let fields = vec![
        ("actor", net(shift, actor)),
        ("action", net(shift, toggle)),
        ("connection", connection(shift, seat)),
        ("target", N::Null),
    ];
    event(shift, seat, PERFORM_ACTION_EVENT, fields);
}

/// Strikes with the weapon in hand until the target dies.
fn defeat(shift: &mut Shift, seat: usize, weapon: EntityUid, target: EntityUid) -> usize {
    combat_mode(shift, seat);
    for blow in 1..=60 {
        beside(shift, seat, target);
        let aim = shift.point(target);
        let sequence = shift.sequences.get(&seat).copied().unwrap_or(0) + 1;
        let fields = vec![
            ("actor", net(shift, body(shift.server, seat))),
            ("connection", connection(shift, seat)),
            ("sequence", N::UInt(u64::from(sequence))),
            ("kind", N::str("light")),
            ("weapon", net(shift, weapon)),
            ("frame", net(shift, shift.station)),
            ("position", N::Vec2([aim.x, aim.y])),
            ("target", net(shift, target)),
        ];
        event(shift, seat, COMBAT_INPUT_EVENT, fields);
        if state(shift.world(), target) == VitalState::Dead {
            combat_mode(shift, seat);
            return blow;
        }
        shift.server.step(20);
    }
    panic!("{target:?} survived sixty blows");
}

/// Enters the round as an observer, as a player does from the lobby.
fn observe(shift: &mut Shift) {
    let session = shift.server.session(OBSERVER).unwrap();
    let context =
        AdmissionContext::capture(shift.world(), session.user(), session.connection()).unwrap();
    let hubs = shift.world().query::<RoleHub>().into_snapshot();
    let &[hub] = hubs.as_slice() else {
        panic!("the station has one role hub");
    };
    let request = AdmissionRequest {
        context,
        hub,
        tick: shift.server.tick(),
        selection: AdmissionSelection::Observe,
    };
    enqueue_admission(shift.server.runtime_mut().world_mut(), request).unwrap();
    shift.server.step(1);
}

/// Waits for the shuttle, boards the given players and waits for the results.
fn leave(shift: &mut Shift, seats: &[usize]) {
    for &seat in seats {
        shift.go(seat, DOCK, 0.2);
    }
    let limit = shift.server.tick().0 + (ROUND_SECONDS as u32 + 1) * 30;
    while evacuation_countdown(shift.world()).is_none() {
        assert!(shift.server.tick().0 < limit, "the shuttle was not called");
        shift.server.step(1);
    }
    shift.server.step(180);
    let gate = entity_at(shift.world(), GANGWAY, Vec2::new(111.5, 73.5));
    for &seat in seats {
        shift.use_on(seat, gate);
        assert_ne!(
            grid_of(shift.world(), body(shift.server, seat)),
            shift.station,
            "{} is on board",
            shift_round::role(seat)
        );
        shift.press(seat, crucible_physics::ecs::MOVE_UP, true, None);
        shift.server.step(12);
        shift.press(seat, crucible_physics::ecs::MOVE_UP, false, None);
        shift.server.step(3);
    }
    while shift.server.runtime().rounds().phase() == RoundPhase::InRound {
        assert!(shift.server.tick().0 < limit, "the round did not end");
        shift.server.step(1);
    }
}

/// The reason of the end and every result line except the evacuation of each player.
fn results(shift: &Shift) -> (RoundEndSource, String, Vec<(String, bool)>) {
    let summary = shift.server.runtime().rounds().last_summary().unwrap();
    assert_eq!(
        summary.round,
        shift.server.runtime().rounds().round(),
        "the summary belongs to this round"
    );
    let lines = summary
        .objectives
        .iter()
        .filter(|row| row.objective != "evacuated")
        .map(|row| {
            assert!(row.description.is_some(), "a result line has a text");
            (row.objective.clone(), row.completed)
        })
        .collect();
    (
        summary.end_reason.source,
        summary.end_reason.text.clone(),
        lines,
    )
}

fn ends_with(shift: &mut Shift, mode: &str, reason: &str, lines: &[(&str, bool)], details: Value) {
    let (source, text, found) = results(shift);
    assert_eq!(text, reason, "{mode}");
    let wanted: Vec<_> = lines
        .iter()
        .map(|&(objective, done)| (objective.to_owned(), done))
        .collect();
    assert_eq!(found, wanted, "{mode}");
    let results = json!({
        "source": format!("{source:?}"), "reason": text, "results": found, "details": details,
    });
    shift.note(&format!("{mode}: results"), results);
}

const SHUTTLE: &str = "Evacuation complete";

/// The first round, which `run` starts: its crew is too small for the outbreak in the settings.
const SMALL_CREW: usize = 14;

fn calm(shift: &mut Shift) {
    assert_eq!(station_grand_antagonists::mode(shift.world()), None);
    assert!(informed(shift).is_empty());
    leave(shift, &[]);
    ends_with(shift, "calm", SHUTTLE, &[], json!({"crew": SMALL_CREW}));
}

fn thief(shift: &mut Shift) {
    let mode = begin(shift, Antagonists::Only(Mode::Thief), VOLUNTEER + 1, true);
    assert_eq!(mode, Some(Mode::Thief));
    assert_eq!(informed(shift), [VOLUNTEER]);
    let beacon = shift.hand(VOLUNTEER).expect("the thief holds the beacon");
    assert_eq!(
        prototype(shift.world(), beacon),
        Some("CrucibleThiefExtractionBeacon")
    );
    let display = shift.only("CrucibleThiefExhibit");
    let medal = shift.only("CrucibleStationHistoryMedal");
    shift.go(VOLUNTEER, Vec2::new(28.5, 33.5), 0.3);
    shift.drop(VOLUNTEER);
    assert_eq!(
        MapGrid::tile_indices(shift.point(beacon)),
        Vector2i::new(28, 33)
    );
    beside(shift, VOLUNTEER, display);
    shift.use_on(VOLUNTEER, display);
    assert_eq!(shift.hand(VOLUNTEER), Some(medal));
    beside(shift, VOLUNTEER, beacon);
    shift.use_on(VOLUNTEER, beacon);
    assert_eq!(shift.hand(VOLUNTEER), None, "the beacon took the medal");
    leave(shift, &[VOLUNTEER]);
    let lines = [("station-grand-collection-thief", true)];
    ends_with(shift, "thief", SHUTTLE, &lines, json!({}));
}

fn changeling(shift: &mut Shift) {
    let mode = begin(shift, Antagonists::Only(Mode::Changeling), CREW, true);
    assert_eq!(mode, Some(Mode::Changeling));
    assert_eq!(informed(shift), [VOLUNTEER]);
    let victim = body(shift.server, NEIGHBOUR);
    die(shift, NEIGHBOUR);
    beside(shift, VOLUNTEER, victim);
    shift.use_on(VOLUNTEER, victim);
    shift.server.step(70);
    choose_own_action(shift, VOLUNTEER, "Assume sampled identity (2 chemicals)");
    choose_own_action(
        shift,
        VOLUNTEER,
        "Evolve regenerative surge (2 evolution points)",
    );
    leave(shift, &[]);
    let lines = [("station-grand-changeling", true)];
    let details = json!({"victim": "killed by the test"});
    ends_with(shift, "changeling", SHUTTLE, &lines, details);
}

fn revolution(shift: &mut Shift) {
    let mode = begin(shift, Antagonists::Only(Mode::Revolution), CREW, true);
    assert_eq!(mode, Some(Mode::Revolution));
    assert_eq!(informed(shift), [VOLUNTEER]);
    let flash = shift.hand(VOLUNTEER).expect("the leader holds the flash");
    assert_eq!(
        prototype(shift.world(), flash),
        Some("CrucibleGrandRecruitmentFlash")
    );
    let recruit = body(shift.server, NEIGHBOUR);
    beside(shift, VOLUNTEER, recruit);
    shift.use_on(VOLUNTEER, recruit);
    assert_eq!(informed(shift), [VOLUNTEER, NEIGHBOUR]);
    shift.drop(VOLUNTEER);
    let cuffs = fetch(shift, VOLUNTEER, "Handcuffs", Vector2i::new(30, 19));
    entity_at(
        shift.world(),
        "Stunbaton",
        shift_round::center(Vector2i::new(31, 19)),
    );
    for seat in HEADS {
        if seat != shift_round::CAPTAIN {
            die(shift, seat);
        }
    }
    let captain = body(shift.server, shift_round::CAPTAIN);
    beside(shift, VOLUNTEER, captain);
    shift.use_on(VOLUNTEER, captain);
    for _ in 0..300 {
        if restraints_of(shift.world(), captain).is_some() {
            break;
        }
        shift.server.step(1);
    }
    assert_eq!(restraints_of(shift.world(), captain), Some(cuffs));
    shift.server.step(3);
    assert!(evacuation_countdown(shift.world()).is_none());
    assert_eq!(
        shift.server.runtime().rounds().phase(),
        RoundPhase::PostRound,
        "the victory ends the shift before the shuttle"
    );
    let lines = [
        ("station.revolution.command", true),
        ("station.revolution.crew", false),
    ];
    let details = json!({"captain": "handcuffed", "other_heads": "killed by the test"});
    ends_with(shift, "revolution", "Revolution victory", &lines, details);
}

fn revolution_defeated(shift: &mut Shift) {
    let mode = begin(shift, Antagonists::Only(Mode::Revolution), CREW, true);
    assert_eq!(mode, Some(Mode::Revolution));
    die(shift, VOLUNTEER);
    shift.server.step(3);
    let lines = [
        ("station.revolution.command", false),
        ("station.revolution.crew", true),
    ];
    let details = json!({"leader": "killed by the test"});
    ends_with(shift, "revolution", "Crew victory", &lines, details);
}

/// Waits for the outbreak and returns the seat of the first infected.
fn outbreak(shift: &mut Shift) -> usize {
    let mode = begin(shift, Antagonists::Only(Mode::Zombie), CREW, false);
    assert_eq!(mode, Some(Mode::Zombie));
    assert!(informed(shift).is_empty());
    assert!(zombie_outbreak(shift.world()).is_none());
    shift.server.step(290);
    assert!(zombie_outbreak(shift.world()).is_none(), "it starts later");
    shift.server.step(20);
    let first = zombie_outbreak(shift.world()).expect("the outbreak").first;
    (0..CREW)
        .find(|&seat| body(shift.server, seat) == first)
        .unwrap()
}

fn zombie(shift: &mut Shift) {
    let first = outbreak(shift);
    let others: Vec<_> = (VOLUNTEER..CREW).filter(|&seat| seat != first).collect();
    let (bitten, survivor) = (others[0], others[1]);
    let victim = body(shift.server, bitten);
    combat_mode(shift, first);
    beside(shift, first, victim);
    shift.use_on(first, victim);
    assert!(harm(shift, victim) > 0, "the bite wounds");
    assert!(matches!(
        zombie_condition(shift.world(), victim),
        Some(ZombieCondition::Incubating { .. })
    ));
    shift.server.step(95);
    assert!(matches!(
        zombie_condition(shift.world(), victim),
        Some(ZombieCondition::Turned { .. })
    ));
    leave(shift, &[survivor, bitten]);
    let summary = shift.server.runtime().rounds().last_summary().unwrap();
    let evacuated = |seat| {
        summary
            .objectives
            .iter()
            .find(|row| {
                row.objective == "evacuated" && row.player.as_ref() == Some(shift.server.user(seat))
            })
            .unwrap()
            .completed
    };
    assert!(evacuated(survivor));
    assert!(!evacuated(bitten), "the infected do not count as evacuated");
    let lines = [("station-grand-zombie.survival", true)];
    let details = json!({"first": shift_round::role(first)});
    ends_with(shift, "zombie", SHUTTLE, &lines, details);
}

fn zombie_victory(shift: &mut Shift) {
    let first = outbreak(shift);
    for seat in (0..CREW).filter(|&seat| seat != first) {
        die(shift, seat);
    }
    shift.server.step(3);
    let lines = [("station-grand-zombie.survival", false)];
    let details = json!({"others": "killed by the test"});
    let reason = "Nobody on the station is free of the infection";
    ends_with(shift, "zombie", reason, &lines, details);
}

fn revenant(shift: &mut Shift) {
    let mode = begin(shift, Antagonists::Only(Mode::Revenant), CREW, false);
    assert_eq!(mode, Some(Mode::Revenant));
    let staff = fetch(
        shift,
        VOLUNTEER,
        "CrucibleGrandConsecratedStaff",
        Vector2i::new(107, 14),
    );
    observe(shift);
    let offer = shift.only("CrucibleGrandRevenantOffer");
    shift.use_on(OBSERVER, offer);
    let monster = shift.only("CrucibleGrandRevenant");
    assert_eq!(body(shift.server, OBSERVER), monster);
    let hunter = body(shift.server, VOLUNTEER);
    beside(shift, VOLUNTEER, monster);
    let before = harm(shift, hunter);
    shift.use_on(OBSERVER, hunter);
    assert!(harm(shift, hunter) > before, "the revenant siphons a life");
    let blows = defeat(shift, VOLUNTEER, staff, monster);
    assert_eq!(
        shift.server.runtime().rounds().phase(),
        RoundPhase::InRound,
        "the shift goes on without the revenant"
    );
    leave(shift, &[VOLUNTEER]);
    let lines = [("station-grand-revenant.crew", true)];
    ends_with(shift, "revenant", SHUTTLE, &lines, json!({"blows": blows}));
}

fn dragon(shift: &mut Shift) {
    let mode = begin(shift, Antagonists::Only(Mode::Dragon), CREW, false);
    assert_eq!(mode, Some(Mode::Dragon));
    let pike = fetch(
        shift,
        VOLUNTEER,
        "CrucibleGrandRiftPike",
        Vector2i::new(107, 14),
    );
    observe(shift);
    let offer = shift.only("CrucibleGrandDragonOffer");
    shift.use_on(OBSERVER, offer);
    let monster = shift.only("CrucibleGrandSpaceDragon");
    assert_eq!(body(shift.server, OBSERVER), monster);
    let rift = entity_at(
        shift.world(),
        "CrucibleGrandDragonRift",
        shift_round::center(Vector2i::new(103, 14)),
    );
    // From this cell the pike reaches both the rift and the dragon; the carp blocks the way later.
    shift.go(VOLUNTEER, Vec2::new(104.5, 15.5), 0.3);
    shift.use_on(OBSERVER, rift);
    shift.server.step(35);
    assert!(!entities_of(shift.world(), "CrucibleGrandRiftCarp").is_empty());
    shift.use_on(VOLUNTEER, rift);
    let blows = defeat(shift, VOLUNTEER, pike, monster);
    leave(shift, &[VOLUNTEER]);
    let lines = [("station-grand-dragon.crew", true)];
    ends_with(shift, "dragon", SHUTTLE, &lines, json!({"blows": blows}));
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    for seat in 0..CREW {
        assert_eq!(
            join(server, &format!("modes-{seat}"), shift_round::role(seat)),
            seat
        );
    }
    assert_eq!(server.join_lobby("modes-observer").unwrap(), OBSERVER);
    // The lobby asks for volunteers only when the setting allows a mode that needs one.
    for (setting, asked) in [
        (Antagonists::None, false),
        (Antagonists::Random, true),
        (Antagonists::Only(Mode::Zombie), false),
        (Antagonists::Only(Mode::Thief), true),
    ] {
        set(server, setting);
        server.step(2);
        let world = server.runtime().world();
        assert_eq!(
            world.resource::<LobbyRoleConsentAvailable>().is_some(),
            asked,
            "{setting:?}"
        );
    }
    let setting = Antagonists::Only(Mode::Zombie);
    let station = start_round(server, setting, SMALL_CREW, false);
    let mut shift = Shift::attach(server, station);
    let map = verify_map(shift.world());
    let rounds: [(&str, fn(&mut Shift)); 9] = [
        ("calm", calm),
        ("thief", thief),
        ("changeling", changeling),
        ("revolution", revolution),
        ("revolution defeated", revolution_defeated),
        ("zombie", zombie),
        ("zombie victory", zombie_victory),
        ("revenant", revenant),
        ("dragon", dragon),
    ];
    // A mode that fails does not hide the failures of the others.
    let mut failed = Vec::new();
    for (name, play) in rounds {
        let played =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| play(&mut shift))).is_ok();
        if !played {
            failed.push(name);
            if shift.server.runtime().rounds().phase() == RoundPhase::InRound {
                shift
                    .server
                    .runtime_mut()
                    .rounds_mut()
                    .request_end("the mode failed");
                shift.server.step(2);
            }
        }
    }
    assert!(failed.is_empty(), "modes failed: {failed:?}");
    let report = json!({
        "case": "shift-modes", "preset": PRESET, "seed": SEED, "map": map.version,
        "map_sha256": map.sha256, "round_seconds": ROUND_SECONDS, "crew": CREW,
        "roles": ROLES, "events": shift.log,
    });
    fs::write(
        root.join("shift-modes.json"),
        serde_json::to_string_pretty(&report).unwrap(),
    )
    .unwrap();
}
