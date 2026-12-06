//! Decisions of an LLM seat on the live game path: checking the `core.move_to` point against the issued
//! offer ([`allowed_plan`]), a Station engineer who answers over the local gateway
//! with the decision from the hint of every offer, the same engineer
//! without the hint, using only what the model request has (the reference, goals with the tool
//! place, the goal route, visible cells), a point into a wall refused with `cell_not_visible`, a step from the
//! opening of an open door into the corridor, a goal without a route, and the `stall` hint mode,
//! the hybrid scheme: an engineer restores S1, S3 and S4 with one
//! `station.pursue_goal` decision, the watchdog does not drop a seat during a long goal, the refusals
//! `unknown_goal`, `no_tool`, `access_denied`, `no_route`, a locked door, and goal interruption.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::net::{Ipv4Addr, Shutdown, TcpStream};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, mpsc};
use std::thread;

use crucible_access::set_door_locked;
use crucible_agent_gateway::service_protocol::{EntityDto, ToolPlaceDto, read_frame, write_frame};
use crucible_loop::TickPhase;
use crucible_map::{Transform, Vec2, Vector2i};
use crucible_replication::{ButtonState, InputControl, InputReceipt, PlayerInput};
use ext_station::expanded::{room_at, rooms, sector_powered};
use ext_station::expanded_incidents::{IncidentKind, IncidentState, incidents, start_incident};
use serde_json::{Value, json};

use super::*;
use crate::agent_round::AgentRound;
use crate::agent_seats::StationPlacement;
use crate::station_agents::tests::{
    Agent, ENGINEERING_DOOR, EXPANDED, Stand, beside_panel, hinted_decision, llm,
};

#[path = "agent_cargo_replay_tests.rs"]
mod cargo_replay_tests;
#[path = "agent_janitor_replay_tests.rs"]
mod janitor_replay_tests;
#[path = "agent_security_replay_tests.rs"]
mod security_replay_tests;

#[test]
fn llm_feed_only_accepts_public_station_incident_authority() {
    use crucible_comms::{
        AnnouncementProvider, publish_announcement, register_announcement_provider,
        set_announcement_provider,
    };
    use ext_station::expanded_incidents::SOURCE;

    struct SameLabel(&'static str);

    impl AnnouncementProvider for SameLabel {
        fn authorize(&self, _: &World, source: &str, _: AnnouncementScope) -> Option<Arc<str>> {
            (source == self.0).then(|| Arc::from("Station control"))
        }

        fn contains_hub(&self, _: &World, _: EntityUid, _: EntityUid) -> bool {
            false
        }
    }

    let mut stand = Stand::new(EXPANDED);
    let seat = stand.join(llm(1).as_str(), Some("Janitor"));
    let human = stand.join("observation-witness", Some("CargoTechnician"));
    // Register first so the replacement below can also authorize a claimed Station source.
    let alias = "test-comm-provider";
    register_announcement_provider(stand.world(), alias, SameLabel(alias));
    stand.start();
    let body = stand.body(&seat);
    let world = stand.world();
    let round = world.resource::<CurrentRoundPhase>().unwrap().round;
    let map = world.get::<Transform>(body).unwrap().map_uid().unwrap();
    start_incident(world, IncidentKind::Spill, "cargo").unwrap();
    publish_announcement(world, round, alias, AnnouncementScope::Round, "other feed").unwrap();
    register_announcement_provider(world, SOURCE, SameLabel(SOURCE));
    publish_announcement(
        world,
        round,
        SOURCE,
        AnnouncementScope::Map(map),
        "map feed",
    )
    .unwrap();
    register_announcement_provider(world, alias, SameLabel(SOURCE));
    publish_announcement(
        world,
        round,
        SOURCE,
        AnnouncementScope::Round,
        "claimed source",
    )
    .unwrap();
    set_announcement_provider(world, SameLabel(SOURCE));
    publish_announcement(
        world,
        round,
        SOURCE,
        AnnouncementScope::Round,
        "unnamed provider",
    )
    .unwrap();

    let mut witnessed = Vec::new();
    let _ = drain_events_for_filtered(world, &human, |delivery, origin| {
        witnessed.push((Arc::clone(&delivery.text), origin.cloned()));
        true
    });
    for (text, provider, source, scope) in [
        ("other feed", alias, alias, AnnouncementScope::Round),
        ("map feed", SOURCE, SOURCE, AnnouncementScope::Map(map)),
        ("claimed source", alias, SOURCE, AnnouncementScope::Round),
        ("unnamed provider", "", SOURCE, AnnouncementScope::Round),
    ] {
        assert!(witnessed.iter().any(|(message, origin)| {
            message.as_ref() == text
                && origin
                    .as_ref()
                    .is_some_and(|origin| origin.is_from(provider, source, scope))
        }));
    }
    let llm_feed = drain_seat_comms(world, &seat, SeatPolicy::Llm);
    assert!(matches!(
        llm_feed.as_slice(),
        [CommsEvent::Delivery(delivery)]
            if delivery.kind == MessageKind::Announcement
                && delivery.text.starts_with("Toxic chemical spill in Cargo bay.")
    ));
}

/// The cell from the door of the engineering bay into the ring corridor.
const DOOR_CELL: (i32, i32) = (8, 24);
const ENGINEERING: &str = "engineering";

fn move_to(x: f32, y: f32) -> ActionPlan {
    ActionPlan::MoveTo(MoveTarget::Position([x, y]))
}

fn center((x, y): (i32, i32)) -> ActionPlan {
    move_to(x as f32 + 0.5, y as f32 + 0.5)
}

/// Seat observation after `ticks` steps: new entities arrive in frames over several ticks.
fn settle(agent: &mut Agent, stand: &mut Stand, ticks: u32) -> Observation {
    for _ in 1..ticks {
        agent.observe(stand);
    }
    agent.observe(stand).0
}

/// Scenario "A point in the cell of a closed door is valid": the door cell is not visible as a tile, but
/// the closed unlocked door in it is visible both in the issued offer and in the current observation.
/// An invisible ordinary cell, a locked door and a door outside the issued offer are rejected,
/// and an open door is a visible tile.
#[test]
fn move_to_a_visible_closed_door_cell_is_allowed() {
    let mut stand = Stand::new(EXPANDED);
    let engineer = stand.join("agent-engineer", Some("StationEngineer"));
    stand.start();
    let inside = [(8, 23), (8, 25), (7, 24), (9, 24)]
        .into_iter()
        .find(|&(x, y)| room_at(stand.runtime.world(), Vector2i::new(x, y)) == Some(ENGINEERING))
        .expect("the engineering bay cell by the door");
    stand.place(
        &engineer,
        Vec2::new(inside.0 as f32 + 0.5, inside.1 as f32 + 0.5),
    );
    let mut agent = Agent::new(&stand, &engineer);
    let view = settle(&mut agent, &mut stand, 10);
    let door = *view
        .closed_doors()
        .get(&DOOR_CELL)
        .expect("the visible closed bay door");
    assert!(
        !view.tiles.contains_key(&DOOR_CELL),
        "the door cell is not visible"
    );
    let issued = ObservationDto::project(&view);
    assert!(!issued.has_tile(DOOR_CELL.0, DOOR_CELL.1));
    assert!(issued.can_target(door));

    // The door cell and a visible ordinary cell are valid.
    assert_eq!(allowed_plan(&center(DOOR_CELL), &issued, &view), Ok(()));
    assert_eq!(
        allowed_plan(
            &move_to(ENGINEERING_DOOR[0] as f32, ENGINEERING_DOOR[1] as f32),
            &issued,
            &view
        ),
        Ok(())
    );
    assert_eq!(allowed_plan(&center(inside), &issued, &view), Ok(()));
    // A door that is not in the issued offer does not open its cell.
    let mut without_door = issued.clone();
    without_door
        .entities
        .retain(|entity| entity.entity != door.raw());
    assert_eq!(
        allowed_plan(&center(DOOR_CELL), &without_door, &view),
        Err(DecisionRejection::CellNotVisible)
    );
    // An invisible ordinary cell of another room is rejected as an invisible cell.
    let doors = view.closed_doors();
    let hidden = rooms(stand.runtime.world())
        .iter()
        .filter(|area| area.room != ENGINEERING)
        .flat_map(|area| area.cells().collect::<Vec<_>>())
        .map(|cell| (cell.x, cell.y))
        .find(|cell| !view.tiles.contains_key(cell) && !doors.contains_key(cell))
        .expect("invisible cell");
    assert_eq!(
        allowed_plan(&center(hidden), &issued, &view),
        Err(DecisionRejection::CellNotVisible)
    );

    // A locked door is not passable: its cell is rejected as a stale observation both by the earlier
    // offer and by the new one, since the model saw the door cell.
    let door_uid = stand.runtime.world().entity_by_net(door).unwrap();
    assert!(set_door_locked(stand.world(), door_uid, true));
    let locked = settle(&mut agent, &mut stand, 3);
    assert!(!locked.walkable(DOOR_CELL));
    assert_eq!(
        allowed_plan(&center(DOOR_CELL), &issued, &locked),
        Err(DecisionRejection::StaleObservation)
    );
    assert_eq!(
        allowed_plan(
            &center(DOOR_CELL),
            &ObservationDto::project(&locked),
            &locked
        ),
        Err(DecisionRejection::StaleObservation)
    );
    assert!(set_door_locked(stand.world(), door_uid, false));

    // An open door is an ordinary visible tile.
    let outcome = agent.decide(&mut stand, "core.interact", json!({ "target": door.raw() }));
    assert!(
        matches!(
            outcome,
            DecisionOutcome::InProgress | DecisionOutcome::Dispatched
        ),
        "{outcome:?}"
    );
    let open = settle(&mut agent, &mut stand, 5);
    assert!(
        !open.closed_doors().contains_key(&DOOR_CELL),
        "the door is open"
    );
    assert!(
        open.tiles.contains_key(&DOOR_CELL),
        "the open door cell is visible"
    );
    let reissued = ObservationDto::project(&open);
    assert!(reissued.has_tile(DOOR_CELL.0, DOOR_CELL.1));
    assert_eq!(allowed_plan(&center(DOOR_CELL), &reissued, &open), Ok(()));
}

// -- Service on the local gateway -------------------------------------------------------------

const TEST_TOKEN: &str = "agent-game-test-token";
static NEXT_FILE: AtomicU64 = AtomicU64::new(1);

struct TokenFile(PathBuf);

impl TokenFile {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "crucible-agent-game-test-{}-{}",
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

/// The agent service on the gateway socket: the server frames are read by a separate thread.
struct Service {
    stream: TcpStream,
    inbox: mpsc::Receiver<ServerMessage>,
}

impl Service {
    fn connect(address: SocketAddr) -> Self {
        let mut stream = TcpStream::connect(address).unwrap();
        write_frame(
            &mut stream,
            &ClientMessage::Hello {
                token: TEST_TOKEN.into(),
            },
        )
        .unwrap();
        let mut reader = stream.try_clone().unwrap();
        let (sender, inbox) = mpsc::channel();
        thread::spawn(move || {
            while let Ok(message) = read_frame::<ServerMessage>(&mut reader) {
                if sender.send(message).is_err() {
                    break;
                }
            }
        });
        Self { stream, inbox }
    }

    fn send(&mut self, message: &ClientMessage) {
        write_frame(&mut self.stream, message).unwrap();
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// Ticks to restore a panel from the engineer's appearance.
const REPAIR_TICKS: u32 = 20_000;

/// A StationExpanded round with one StationEngineer LLM seat on the local gateway and a switch-off of
/// sector `sector`.
struct EngineerRound {
    stand: Stand,
    service: Service,
    seat: NetUserId,
    sector: &'static str,
    incident: usize,
    _token: TokenFile,
    /// The round gateway: checks shift its wall clock.
    game: Arc<Mutex<AgentGame>>,
    /// Gateway wall seconds per round second: 1 is like the field server (a tick is 1/30 s).
    clock_scale: u32,
    /// How much has passed on the gateway clock since the run started.
    clock: Duration,
}

#[test]
fn classic_doctor_receives_a_gateway_offer_with_observation() {
    let mut stand = Stand::new("StationClassic");
    let requested = SeatLayout {
        llm: 1,
        scripted: 0,
    };
    let mut round = AgentRound::new(requested, Box::new(StationPlacement), false, false);
    round.set(&mut stand.runtime, true, None).unwrap();
    let token = TokenFile::new();
    let settings = AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: String::new(),
        requested_llm: 1,
        round_seconds: 900,
        offers_per_seat: None,
        seed: 7,
    };
    let game = AgentGame::open(
        Some(((Ipv4Addr::LOCALHOST, 0).into(), token.0.as_path())),
        settings,
        None,
    )
    .unwrap();
    let address = game.bridge.as_ref().unwrap().local_addr();
    let game = Arc::new(Mutex::new(game));
    let tick_game = Arc::clone(&game);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            tick_game.lock().unwrap().tick(world)
        });
    let mut service = Service::connect(address);
    for _ in 0..3_000 {
        stand.runtime.tick();
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::SeatRequest { requested, .. } = message {
                assert_eq!(requested, 1);
                service.send(&ClientMessage::SeatPlan {
                    seats: 1,
                    interval_ms: 10_000,
                });
            }
        }
        if game.lock().unwrap().confirmed_llm_seats() == Some(1) {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(game.lock().unwrap().confirmed_llm_seats(), Some(1));
    stand.start();
    assert_eq!(stand.job(&llm(1)).as_deref(), Some("MedicalDoctor"));
    // Diagnostic fixture only: place the doctor beside the real map dose to probe projection.
    let world = stand.runtime.world();
    let pack = world
        .entities()
        .into_iter()
        .find(|&uid| world.entity_meta(uid).and_then(|m| m.prototype()) == Some("Brutepack1"))
        .expect("Classic dose");
    let transform = world.get::<Transform>(pack).unwrap();
    let grid = transform.parent().unwrap();
    let at = transform.local_position();
    let body = stand.body(&llm(1));
    crucible_map::set_parent_with(stand.world(), body, grid, Vec2::new(at.x + 1.0, at.y), 0.0)
        .unwrap();
    for tick in 1..=3000 {
        stand.runtime.tick();
        game.lock().unwrap().clock_offset = Duration::from_secs(tick / 30);
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::Offer {
                observation,
                actions,
                ..
            } = message
            {
                assert_eq!(
                    observation
                        .role
                        .as_ref()
                        .and_then(|role| role.job.as_deref()),
                    Some("MedicalDoctor")
                );
                assert!(
                    observation
                        .entities
                        .iter()
                        .any(|entity| entity.entity == observation.actor)
                );
                assert!(
                    actions
                        .iter()
                        .any(|action| action.name == "station.use_tool")
                );
                assert!(
                    observation
                        .entities
                        .iter()
                        .any(|entity| entity.prototype.as_deref() == Some("Brutepack1"))
                );
                return;
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    panic!("StationClassic doctor did not receive a gateway offer");
}

#[test]
fn classic_medic_gateway_treats_selected_visible_patient() {
    use crucible_damage::{DamageAmount, DamageSpecifier, Damageable, apply_damage};
    let mut stand = Stand::new("StationClassic");
    let patient = stand.join("gateway-patient", Some("Passenger"));
    let layout = SeatLayout {
        llm: 1,
        scripted: 0,
    };
    let mut round = AgentRound::new(layout, Box::new(StationPlacement), false, false);
    round.set(&mut stand.runtime, true, None).unwrap();
    let token = TokenFile::new();
    let settings = AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: String::new(),
        requested_llm: 1,
        round_seconds: 900,
        offers_per_seat: None,
        seed: 7,
    };
    let game = AgentGame::open(
        Some(((Ipv4Addr::LOCALHOST, 0).into(), token.0.as_path())),
        settings,
        None,
    )
    .unwrap();
    let address = game.bridge.as_ref().unwrap().local_addr();
    let game = Arc::new(Mutex::new(game));
    let tick_game = Arc::clone(&game);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            tick_game.lock().unwrap().tick(world)
        });
    let mut service = Service::connect(address);
    for _ in 0..3_000 {
        stand.runtime.tick();
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::SeatRequest { requested, .. } = message {
                assert_eq!(requested, 1);
                service.send(&ClientMessage::SeatPlan {
                    seats: 1,
                    interval_ms: 10_000,
                });
            }
        }
        if game.lock().unwrap().confirmed_llm_seats() == Some(1) {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(game.lock().unwrap().confirmed_llm_seats(), Some(1));
    stand.start();
    assert_eq!(stand.job(&llm(1)).as_deref(), Some("MedicalDoctor"));
    let actor = stand.body(&llm(1));
    let patient = stand.body(&patient);
    let world = stand.runtime.world();
    let dose = world
        .entities()
        .into_iter()
        .find(|&uid| world.entity_meta(uid).and_then(|m| m.prototype()) == Some("Brutepack1"))
        .unwrap();
    let transform = world.get::<Transform>(dose).unwrap();
    let grid = transform.parent().unwrap();
    let at = transform.local_position();
    // Diagnostic placement before the first offer; the doctor must walk to the dose.
    let start = Vec2::new(at.x - 2.0, at.y);
    crucible_map::set_parent_with(stand.world(), actor, grid, start, 0.0).unwrap();
    crucible_map::set_parent_with(
        stand.world(),
        patient,
        grid,
        Vec2::new(at.x + 1.0, at.y),
        0.0,
    )
    .unwrap();
    let mut hit = DamageSpecifier::default();
    hit.set("Blunt", DamageAmount::from_raw(450));
    apply_damage(stand.world(), patient, hit).unwrap();
    let patient_net = stand.runtime.world().net_entity(patient).unwrap().raw();
    let dose_net = stand.runtime.world().net_entity(dose).unwrap().raw();
    let mut sent = false;
    let mut completed = false;
    let mut carried_visible = false;
    for tick in 1..=3000 {
        stand.runtime.tick();
        game.lock().unwrap().clock_offset = Duration::from_secs(tick / 30);
        if crucible_interaction::active_hand_item(stand.runtime.world(), actor) == Ok(Some(dose)) {
            let guard = game.lock().unwrap();
            if let Some(view) = guard.models.first().and_then(|model| model.view.as_ref()) {
                let dose_entity = stand.runtime.world().net_entity(dose).unwrap();
                if view.tick == stand.runtime.world().current_tick()
                    && view.can_target(dose_entity)
                    && view
                        .own_inventory
                        .slots
                        .values()
                        .any(|item| *item == Some(dose_entity))
                {
                    carried_visible = true;
                }
            }
        }
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::Offer {
                lease,
                observation,
                outcomes,
                actions,
                ..
            } = message
            {
                if sent
                    && outcomes
                        .iter()
                        .any(|update| update.outcome == DecisionOutcome::Completed)
                {
                    completed = true;
                    break;
                }
                if !sent {
                    assert!(
                        actions
                            .iter()
                            .any(|action| action.name == "station.treat_patient")
                    );
                    assert!(observation.entities.iter().any(|e| e.entity == patient_net));
                    assert!(observation.entities.iter().any(|e| e.entity == dose_net));
                    service.send(&ClientMessage::Decision {
                        offer_id: lease.offer_id,
                        decision_id: lease.decision_id,
                        request: ActionRequest {
                            name: "station.treat_patient".into(),
                            arguments: serde_json::from_value(
                                json!({"patient":patient_net,"dose":dose_net}),
                            )
                            .unwrap(),
                        },
                    });
                    sent = true;
                }
            }
        }
        if completed {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(
        sent && completed,
        "selected treatment did not complete through the gateway"
    );
    assert!(
        carried_visible,
        "the selected dose must remain observable in the doctor's own hand"
    );
    let end = stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .local_position();
    assert!(
        (end - start).length_squared() > 0.25,
        "the doctor must move"
    );
    assert!(!stand.runtime.world().exists(dose));
    assert_eq!(
        stand
            .runtime
            .world()
            .get::<Damageable>(patient)
            .unwrap()
            .damage()
            .amount("Blunt")
            .raw(),
        0
    );
}

#[test]
fn security_gateway_releases_selected_observed_person() {
    use crucible_ext::SpawnExt;
    let mut stand = Stand::new(EXPANDED);
    for (role, count) in [("MedicalDoctor", 2), ("StationEngineer", 2)] {
        for n in 0..count {
            stand.join(&format!("occupy-{role}-{n}"), Some(role));
        }
    }
    let detainer = stand.join("security-detainer", Some("SecurityOfficer"));
    let target = stand.join("security-target", Some("Passenger"));
    let layout = SeatLayout {
        llm: 1,
        scripted: 0,
    };
    let mut round = AgentRound::new(layout, Box::new(StationPlacement), false, false);
    round.set(&mut stand.runtime, true, None).unwrap();
    let token = TokenFile::new();
    let settings = AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: String::new(),
        requested_llm: 1,
        round_seconds: 900,
        offers_per_seat: None,
        seed: 7,
    };
    let game = AgentGame::open(
        Some(((Ipv4Addr::LOCALHOST, 0).into(), token.0.as_path())),
        settings,
        None,
    )
    .unwrap();
    let address = game.bridge.as_ref().unwrap().local_addr();
    let game = Arc::new(Mutex::new(game));
    let tick_game = Arc::clone(&game);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            tick_game.lock().unwrap().tick(world)
        });
    let mut service = Service::connect(address);
    for _ in 0..3_000 {
        stand.runtime.tick();
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::SeatRequest { requested, .. } = message {
                assert_eq!(requested, 1);
                service.send(&ClientMessage::SeatPlan {
                    seats: 1,
                    interval_ms: 10_000,
                });
            }
        }
        if game.lock().unwrap().confirmed_llm_seats() == Some(1) {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(game.lock().unwrap().confirmed_llm_seats(), Some(1));
    stand.start();
    assert_eq!(stand.job(&llm(1)).as_deref(), Some("SecurityOfficer"));
    let officer = stand.body(&llm(1));
    let detainer_body = stand.body(&detainer);
    let target_body = stand.body(&target);
    // Diagnostic fixture preparation precedes the first offer.
    stand.place(&llm(1), Vec2::new(18.5, 8.5));
    stand.place(&detainer, Vec2::new(20.5, 9.5));
    stand.place(&target, Vec2::new(20.5, 8.5));
    let slot = stand
        .runtime
        .world()
        .get::<crucible_interaction::Hands>(detainer_body)
        .unwrap()
        .active_slot()
        .to_owned();
    let cuffs = stand.world().spawn_prototype("Handcuffs").unwrap();
    crucible_items::move_to_slot(stand.world(), cuffs, None, detainer_body, &slot).unwrap();
    if stand.runtime.world().has::<Transform>(cuffs) {
        crucible_map::set_parent_with(stand.world(), cuffs, detainer_body, Vec2::ZERO, 0.0)
            .unwrap();
    } else {
        crucible_map::place(stand.world(), cuffs, Some(detainer_body), Vec2::ZERO, 0.0).unwrap();
    }
    stand
        .world()
        .dirty::<crucible_interaction::Hands>(detainer_body);
    let target_net = stand.runtime.world().net_entity(target_body).unwrap().raw();
    let mut holder = Agent::new(&stand, &detainer);
    assert_eq!(
        holder.decide(
            &mut stand,
            "station.use_tool",
            json!({"target": target_net})
        ),
        DecisionOutcome::InProgress
    );
    for _ in 0..150 {
        holder.observe(&mut stand);
        if ext_station::expanded_security::restraints_of(stand.runtime.world(), target_body)
            .is_some()
        {
            break;
        }
    }
    assert!(
        ext_station::expanded_security::restraints_of(stand.runtime.world(), target_body).is_some()
    );
    let start = stand
        .runtime
        .world()
        .get::<Transform>(officer)
        .unwrap()
        .local_position();
    let mut sent = false;
    let mut completed = false;
    for tick in 1..=3000 {
        stand.runtime.tick();
        game.lock().unwrap().clock_offset = Duration::from_secs(tick / 30);
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::Offer {
                lease,
                observation,
                outcomes,
                actions,
                ..
            } = message
            {
                if sent
                    && outcomes
                        .iter()
                        .any(|update| update.outcome == DecisionOutcome::Completed)
                {
                    completed = true;
                    break;
                }
                if !sent {
                    assert!(
                        actions
                            .iter()
                            .any(|action| action.name == "station.release_restraint")
                    );
                    assert!(
                        observation
                            .entities
                            .iter()
                            .any(|entity| entity.entity == target_net)
                    );
                    service.send(&ClientMessage::Decision {
                        offer_id: lease.offer_id,
                        decision_id: lease.decision_id,
                        request: ActionRequest {
                            name: "station.release_restraint".into(),
                            arguments: serde_json::from_value(json!({"target": target_net}))
                                .unwrap(),
                        },
                    });
                    sent = true;
                }
            }
        }
        if completed {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(
        sent && completed,
        "selected release did not complete through the gateway"
    );
    assert!(
        ext_station::expanded_security::restraints_of(stand.runtime.world(), target_body).is_none()
    );
    let end = stand
        .runtime
        .world()
        .get::<Transform>(officer)
        .unwrap()
        .local_position();
    assert!(
        (end - start).length_squared() > 0.25,
        "the officer must move"
    );
}

#[test]
fn janitor_gateway_cleans_selected_observed_spill() {
    use crucible_ext::SpawnExt;
    let mut stand = Stand::new(EXPANDED);
    for (role, count) in [
        ("MedicalDoctor", 2),
        ("StationEngineer", 2),
        ("SecurityOfficer", 2),
        ("Chemist", 1),
        ("AtmosphericTechnician", 1),
        ("CargoTechnician", 2),
    ] {
        for n in 0..count {
            stand.join(&format!("gateway-{role}-{n}"), Some(role));
        }
    }
    let mut round = AgentRound::new(
        SeatLayout {
            llm: 1,
            scripted: 0,
        },
        Box::new(StationPlacement),
        false,
        false,
    );
    round.set(&mut stand.runtime, true, None).unwrap();
    let token = TokenFile::new();
    let settings = AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: String::new(),
        requested_llm: 1,
        round_seconds: 900,
        offers_per_seat: None,
        seed: 7,
    };
    let game = AgentGame::open(
        Some(((Ipv4Addr::LOCALHOST, 0).into(), token.0.as_path())),
        settings,
        None,
    )
    .unwrap();
    let address = game.bridge.as_ref().unwrap().local_addr();
    let game = Arc::new(Mutex::new(game));
    let tick_game = Arc::clone(&game);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            tick_game.lock().unwrap().tick(world)
        });
    let mut service = Service::connect(address);
    for _ in 0..3000 {
        stand.runtime.tick();
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::SeatRequest { .. } = message {
                service.send(&ClientMessage::SeatPlan {
                    seats: 1,
                    interval_ms: 10_000,
                });
            }
        }
        if game.lock().unwrap().confirmed_llm_seats() == Some(1) {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(game.lock().unwrap().confirmed_llm_seats(), Some(1));
    stand.start();
    assert_eq!(stand.job(&llm(1)).as_deref(), Some("Janitor"));
    stand.place(&llm(1), Vec2::new(18.5, 8.5));
    let actor = stand.body(&llm(1));
    let grid = stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .parent()
        .unwrap();
    let puddle = stand.world().spawn_prototype("PuddleSmear").unwrap();
    crucible_map::place(stand.world(), puddle, Some(grid), Vec2::new(20.5, 8.5), 0.0).unwrap();
    let puddle_net = stand.runtime.world().net_entity(puddle).unwrap().raw();
    let start = stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .local_position();
    let mut state = 0;
    for tick in 1..=5000 {
        stand.runtime.tick();
        game.lock().unwrap().clock_offset = Duration::from_secs(tick / 30);
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::Offer {
                lease,
                observation,
                outcomes,
                actions,
                ..
            } = message
            {
                if state == 2
                    && outcomes
                        .iter()
                        .any(|u| u.outcome == DecisionOutcome::Completed)
                {
                    state = 3;
                    break;
                }
                let request = if state == 0 {
                    assert!(actions.iter().any(|a| a.name == "station.clean_spill"));
                    state = 1;
                    Some(ActionRequest {
                        name: "core.toggle_storage".into(),
                        arguments: serde_json::from_value(json!({"slot":"back"})).unwrap(),
                    })
                } else if state == 1 {
                    let mop = observation
                        .inventory
                        .storages
                        .iter()
                        .filter(|s| s.open)
                        .flat_map(|s| s.items.iter())
                        .find(|item| {
                            observation.entities.iter().any(|e| {
                                e.entity == item.entity && e.prototype.as_deref() == Some("MopItem")
                            })
                        })
                        .map(|item| item.entity);
                    mop.map(|mop| {
                        assert!(observation.entities.iter().any(|e| e.entity == puddle_net));
                        state = 2;
                        ActionRequest {
                            name: "station.clean_spill".into(),
                            arguments: serde_json::from_value(
                                json!({"puddle":puddle_net,"mop":mop}),
                            )
                            .unwrap(),
                        }
                    })
                } else {
                    None
                };
                if let Some(request) = request {
                    service.send(&ClientMessage::Decision {
                        offer_id: lease.offer_id,
                        decision_id: lease.decision_id,
                        request,
                    });
                }
            }
        }
        if state == 3 {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(state, 3, "gateway cleaning must complete");
    assert!(!stand.runtime.world().exists(puddle));
    let end = stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .local_position();
    assert!((end - start).length_squared() > 0.25, "janitor must move");
}

#[test]
fn cargo_gateway_delivers_selected_observed_item() {
    run_cargo_gateway(false);
}

#[test]
fn cargo_gateway_does_not_confirm_competing_drop() {
    run_cargo_gateway(true);
}

fn run_cargo_gateway(competing: bool) {
    use crucible_ext::SpawnExt;
    let mut stand = Stand::new(EXPANDED);
    for (role, count) in [
        ("MedicalDoctor", 2),
        ("StationEngineer", 2),
        ("SecurityOfficer", 2),
        ("Chemist", 1),
        ("AtmosphericTechnician", 1),
    ] {
        for n in 0..count {
            stand.join(&format!("cargo-gateway-{role}-{n}"), Some(role));
        }
    }
    let recipient = stand.join("cargo-gateway-recipient", Some("Passenger"));
    let mut round = AgentRound::new(
        SeatLayout {
            llm: 1,
            scripted: 0,
        },
        Box::new(StationPlacement),
        false,
        false,
    );
    round.set(&mut stand.runtime, true, None).unwrap();
    let token = TokenFile::new();
    let settings = AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: String::new(),
        requested_llm: 1,
        round_seconds: 900,
        offers_per_seat: None,
        seed: 7,
    };
    let game = AgentGame::open(
        Some(((Ipv4Addr::LOCALHOST, 0).into(), token.0.as_path())),
        settings,
        None,
    )
    .unwrap();
    let address = game.bridge.as_ref().unwrap().local_addr();
    let game = Arc::new(Mutex::new(game));
    let tick_game = Arc::clone(&game);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            tick_game.lock().unwrap().tick(world)
        });
    let mut service = Service::connect(address);
    for _ in 0..3000 {
        stand.runtime.tick();
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::SeatRequest { .. } = message {
                service.send(&ClientMessage::SeatPlan {
                    seats: 1,
                    interval_ms: 10_000,
                });
            }
        }
        if game.lock().unwrap().confirmed_llm_seats() == Some(1) {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(game.lock().unwrap().confirmed_llm_seats(), Some(1));
    stand.start();
    assert_eq!(stand.job(&llm(1)).as_deref(), Some("CargoTechnician"));
    stand.place(&llm(1), Vec2::new(18.5, 8.5));
    stand.place(&recipient, Vec2::new(20.5, 8.5));
    let actor = stand.body(&llm(1));
    let recipient_body = stand.body(&recipient);
    let start = stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .local_position();
    let grid = stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .parent()
        .unwrap();
    let item = stand.world().spawn_prototype("SheetSteel10").unwrap();
    crucible_map::place(stand.world(), item, Some(grid), Vec2::new(19.5, 8.5), 0.0).unwrap();
    let item_net = stand.runtime.world().net_entity(item).unwrap().raw();
    let recipient_net = stand
        .runtime
        .world()
        .net_entity(recipient_body)
        .unwrap()
        .raw();
    let mut sent = false;
    let mut completed = false;
    let mut foreign_queued = false;
    let mut foreign_applied = false;
    let mut reacquired = false;
    for tick in 1..=5000 {
        stand.runtime.tick();
        let held = crucible_interaction::active_hand_item(stand.runtime.world(), actor).unwrap();
        if competing && sent && !foreign_queued && held == Some(item) {
            let world = stand.runtime.world();
            let user = llm(1);
            let session = world
                .resource::<crucible_players::Players>()
                .unwrap()
                .session(&user)
                .unwrap();
            let control = crucible_replication::InputControl {
                entity: actor,
                generation: session.control_generation(),
                round: world
                    .resource::<crucible_loop::CurrentRoundPhase>()
                    .unwrap()
                    .round,
                track_held: false,
            };
            let replication = world
                .resource::<crucible_replication::ReplicationState>()
                .unwrap()
                .clone();
            let mut replication = replication.lock();
            let sequence = replication.inputs().last_processed(&user) + 100;
            let input = crucible_replication::PlayerInput {
                client_tick: crucible_ecs::Tick(world.current_tick().0 + 1),
                sub_tick: 0,
                sequence,
                payload: crucible_agent_gateway::registry::command(
                    "Drop",
                    crucible_replication::ButtonState::Down,
                    None,
                ),
            };
            assert_eq!(
                replication.receive_bound_input(&user, input, control),
                crucible_replication::InputReceipt::Queued
            );
            foreign_queued = true;
        } else if foreign_queued && !foreign_applied && held.is_none() {
            foreign_applied = true;
        } else if foreign_applied && held == Some(item) {
            reacquired = true;
        }
        game.lock().unwrap().clock_offset = Duration::from_secs(tick / 30);
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::Offer {
                lease,
                observation,
                outcomes,
                actions,
                ..
            } = message
            {
                if sent
                    && outcomes
                        .iter()
                        .any(|u| u.outcome == DecisionOutcome::Completed)
                {
                    assert!(
                        !competing || (foreign_applied && reacquired),
                        "foreign Drop must not be confirmed as task success"
                    );
                    completed = true;
                    break;
                }
                if !sent
                    && observation.entities.iter().any(|e| e.entity == item_net)
                    && observation
                        .entities
                        .iter()
                        .any(|e| e.entity == recipient_net)
                {
                    assert!(actions.iter().any(|a| a.name == "station.deliver_item"));
                    sent = true;
                    service.send(&ClientMessage::Decision {
                        offer_id: lease.offer_id,
                        decision_id: lease.decision_id,
                        request: ActionRequest {
                            name: "station.deliver_item".into(),
                            arguments: serde_json::from_value(
                                json!({"recipient":recipient_net,"item":item_net}),
                            )
                            .unwrap(),
                        },
                    });
                }
            }
        }
        if completed {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(
        sent && completed,
        "cargo delivery must complete through the gateway"
    );
    assert!(!competing || (foreign_queued && foreign_applied && reacquired));
    assert_eq!(
        crucible_interaction::active_hand_item(stand.runtime.world(), actor),
        Ok(None)
    );
    assert!(crucible_items::item_location(stand.runtime.world(), item).is_none());
    let end = stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .local_position();
    assert!(
        (end - start).length_squared() > 0.25,
        "delivery must navigate toward recipient"
    );
}

fn engineer_round(hint: HintMode) -> EngineerRound {
    engineer_round_in(hint, "S3")
}

fn engineer_round_in(hint: HintMode, sector: &'static str) -> EngineerRound {
    role_round_mode(hint, sector, None, false, false)
}

fn role_round_mode(
    hint: HintMode,
    sector: &'static str,
    journal: Option<(PathBuf, SeatLayout)>,
    atmospheric: bool,
    another_engineer: bool,
) -> EngineerRound {
    let expected_plans_mode = if journal.is_some() {
        ProvenPlansMode::Off
    } else {
        ProvenPlansMode::Allowed
    };
    let mut stand = Stand::new(EXPANDED);
    // Both MedicalDoctor vacancies are taken: the first LLM seat is StationEngineer.
    if journal.is_none() {
        stand.join("human-doctor-a", Some("MedicalDoctor"));
        stand.join("human-doctor-b", Some("MedicalDoctor"));
        if another_engineer {
            stand.join("human-engineer-a", Some("StationEngineer"));
        }
        if atmospheric {
            stand.join("human-engineer-a", Some("StationEngineer"));
            stand.join("human-engineer-b", Some("StationEngineer"));
            stand.join("human-security-a", Some("SecurityOfficer"));
            stand.join("human-security-b", Some("SecurityOfficer"));
            stand.join("human-chemist", Some("Chemist"));
        }
    }
    let requested = journal
        .as_ref()
        .map(|(_, layout)| *layout)
        .unwrap_or(SeatLayout {
            llm: 1,
            scripted: 0,
        });
    let closed = requested.scripted != 0;
    let mut round = AgentRound::new(requested, Box::new(StationPlacement), closed, false);
    round.set(&mut stand.runtime, true, None).unwrap();

    let token = TokenFile::new();
    let settings = AgentGameSettings {
        hint,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: if journal.is_some() {
            EXPANDED.into()
        } else {
            String::new()
        },
        requested_llm: requested.llm,
        round_seconds: 900,
        offers_per_seat: None,
        seed: 7,
    };
    let game = AgentGame::open(
        Some(((Ipv4Addr::LOCALHOST, 0).into(), token.0.as_path())),
        settings,
        journal.map(|(path, _)| {
            Recording::new(
                ReplayConfig {
                    seed: 7,
                    tick_rate: 30,
                    round_limit_ticks: 27_000,
                },
                Some(path),
                None,
            )
        }),
    )
    .unwrap();
    let address = game.bridge.as_ref().unwrap().local_addr();
    let game = Arc::new(Mutex::new(game));
    let tick_game = Arc::clone(&game);
    // As in `main`: the gateway is a step of the server tick replication phase.
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            tick_game.lock().unwrap().tick(world)
        });
    let mut service = Service::connect(address);
    let mut planned = false;
    for _ in 0..3_000 {
        stand.runtime.tick();
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::SeatRequest {
                requested,
                proven_plans,
                ..
            } = message
            {
                assert_eq!(proven_plans, expected_plans_mode);
                assert_eq!(requested, game.lock().unwrap().settings.requested_llm);
                service.send(&ClientMessage::SeatPlan {
                    seats: requested,
                    interval_ms: 10_000,
                });
                planned = true;
            }
        }
        if planned && game.lock().unwrap().confirmed_llm_seats() == Some(requested.llm) {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(
        game.lock().unwrap().confirmed_llm_seats(),
        Some(requested.llm)
    );

    stand.start();
    let seat = llm(if requested.llm == 3 { 3 } else { 1 });
    assert_eq!(
        stand.job(&seat).as_deref(),
        Some(if atmospheric {
            "AtmosphericTechnician"
        } else {
            "StationEngineer"
        })
    );
    let incident = start_incident(stand.world(), IncidentKind::Outage, sector).unwrap();
    assert_eq!(sector_powered(stand.runtime.world(), sector), Some(false));
    EngineerRound {
        stand,
        service,
        seat,
        sector,
        incident,
        _token: token,
        game,
        clock_scale: 1,
        clock: Duration::ZERO,
    }
}

/// The service response to an offer.
enum Step {
    Decide(String, Value),
    Health(ServiceFailure),
    /// End the run.
    Stop,
}

struct Played {
    results: Vec<(String, DecisionOutcome)>,
    restored: bool,
    ticks: u32,
}

/// Drives the round until the round sector is restored and all decisions have an answer, `reply` returns
/// [`Step::Stop`], or [`REPAIR_TICKS`] pass. Each offer (JSON) is appended to the file
/// `CRUCIBLE_DUMP_OFFERS` if it is set: it is used to compute the size of the model request.
fn play(round: &mut EngineerRound, mut reply: impl FnMut(&ServerMessage) -> Step) -> Played {
    let dump = std::env::var_os("CRUCIBLE_DUMP_OFFERS");
    let measure_ticks = std::env::var_os("CRUCIBLE_HTN_TICK_METRICS").is_some();
    let mut tick_times = Vec::new();
    let mut pending: BTreeMap<u64, String> = BTreeMap::new();
    let mut results = Vec::new();
    let (mut restored, mut ticks, mut stop) = (false, 0, false);
    while ticks < REPAIR_TICKS && !stop {
        ticks += 1;
        let started = measure_ticks.then(Instant::now);
        round.stand.runtime.tick();
        if let Some(started) = started
            && ticks > 100
        {
            tick_times.push(started.elapsed().as_nanos());
        }
        // The gateway clock runs with the round ticks, as on the field server.
        round.clock += Duration::from_secs(u64::from(round.clock_scale)) / 30;
        round.game.lock().unwrap().clock_offset = round.clock;
        while let Ok(message) = round.service.inbox.try_recv() {
            match &message {
                ServerMessage::Offer { lease, .. } => {
                    if let Some(path) = &dump {
                        let mut file = OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(path)
                            .unwrap();
                        writeln!(file, "{}", serde_json::to_string(&message).unwrap()).unwrap();
                    }
                    let (offer_id, decision_id) = (lease.offer_id, lease.decision_id.clone());
                    match reply(&message) {
                        Step::Decide(name, arguments) => {
                            round.service.send(&ClientMessage::Decision {
                                offer_id,
                                decision_id,
                                request: ActionRequest {
                                    name: name.clone(),
                                    arguments: serde_json::from_value(arguments).unwrap(),
                                },
                            });
                            pending.insert(offer_id, name);
                        }
                        Step::Health(reason) => round.service.send(&ClientMessage::Health {
                            offer_id,
                            decision_id,
                            reason,
                        }),
                        Step::Stop => stop = true,
                    }
                }
                ServerMessage::Result {
                    offer_id, outcome, ..
                } => {
                    let name = pending.remove(offer_id).expect("response to a decision");
                    results.push((name, *outcome));
                }
                _ => {}
            }
        }
        let world = round.stand.runtime.world();
        restored = sector_powered(world, round.sector) == Some(true)
            && incidents(world)[round.incident].state == IncidentState::Resolved;
        if restored && pending.is_empty() {
            break;
        }
        if !pending.is_empty() {
            // The service response goes over the socket: ticks do not outrun it for long, as in a live game.
            thread::sleep(Duration::from_millis(1));
        }
    }
    if !tick_times.is_empty() {
        tick_times.sort_unstable();
        let percentile =
            |p: usize| tick_times[(tick_times.len() * p).div_ceil(100).saturating_sub(1)];
        println!(
            "runtime_tick_ns warmup=100 samples={} p50={} p95={} p99={} max={}",
            tick_times.len(),
            percentile(50),
            percentile(95),
            percentile(99),
            tick_times[tick_times.len() - 1]
        );
    }
    Played {
        results,
        restored,
        ticks,
    }
}

fn accepted(outcome: DecisionOutcome) -> bool {
    matches!(
        outcome,
        DecisionOutcome::InProgress | DecisionOutcome::Dispatched
    )
}

fn seat_alive(round: &EngineerRound) -> bool {
    let world = round.stand.runtime.world();
    crate::agent_watchdog::AgentBinding::capture(world, &round.seat)
        .is_some_and(|binding| binding.is_alive(world))
}

/// Scenario "An engineer agent restores S3 through the bay door from gateway offers"
/// (`--llm-hint always`): the LLM seat of the round admission receives [`AgentGame`] offers over
/// the local gateway, and the service replies with exactly the decision from the hint in `persona.duties`. Each
/// decision passes [`apply_decision`] (the form, the targets of the issued offer, [`allowed_plan`]) and
/// is accepted.
#[test]
fn engineer_seat_restores_s3_through_the_door_by_offered_hints() {
    let mut round = engineer_round(HintMode::Always);
    let mut points: Vec<Value> = Vec::new();
    let started = Instant::now();
    let played = play(&mut round, |message| {
        let ServerMessage::Offer {
            lease,
            observation,
            persona,
            ..
        } = message
        else {
            unreachable!()
        };
        let duties = &persona.as_ref().expect("engineer persona").duties;
        let Some((name, arguments)) = hinted_decision(duties) else {
            return Step::Decide("core.wait".into(), json!({ "ticks": 30 }));
        };
        // The named entities are targets of the issued offer.
        for field in ["target", "storage", "item"] {
            if let Some(id) = arguments.get(field).and_then(Value::as_u64) {
                let net = NetEntity::from_raw(u32::try_from(id).unwrap());
                assert!(observation.can_target(net), "{duties}: no target {id}");
            }
        }
        if name == "core.move_to" {
            points.push(arguments["position"].clone());
        }
        eprintln!(
            "offer {} ({} tiles, truncated {}): {duties}",
            lease.offer_id,
            observation.tiles.len(),
            observation.truncated
        );
        Step::Decide(name, arguments)
    });
    let results = &played.results;
    eprintln!(
        "{} ticks, {:?}: {results:?}",
        played.ticks,
        started.elapsed()
    );
    assert!(played.restored, "{results:?} {points:?}");
    assert!(
        results.iter().all(|(_, outcome)| accepted(*outcome)),
        "the hint decision was rejected: {results:?}"
    );
    let names: Vec<_> = results.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names[..2],
        ["core.toggle_storage", "core.take_stored"],
        "{names:?}"
    );
    assert!(
        names.contains(&crate::station_agents::USE_TOOL),
        "{names:?}"
    );
    assert!(
        points.contains(&json!(ENGINEERING_DOOR)),
        "through the bay door: {points:?}"
    );
    // The watchdog did not disable the seat: the engineer body is alive and under the seat's control.
    assert!(seat_alive(&round), "the engineer seat is disabled");
}

// -- A plan from the reference, goals and the map without a hint ------------------------------

/// The map cell that holds the point.
fn cell_at([x, y]: [f32; 2]) -> (i32, i32) {
    (x.floor() as i32, y.floor() as i32)
}

/// What the model sees in the service request (`crucible_agents.model_input`): the item in the active hand and
/// open storage, visible floor cells in the map rooms and the cells of its doors, frame entities
/// outside what is worn. The contents of closed storage and tiles outside the map rooms do not enter the request.
struct Prompt<'a> {
    position: Option<[f32; 2]>,
    /// Open storage and its items.
    open: Vec<(u32, Vec<u32>)>,
    held: Option<u32>,
    cells: BTreeSet<(i32, i32)>,
    entities: Vec<&'a EntityDto>,
}

impl<'a> Prompt<'a> {
    fn of(view: &'a ObservationDto, map: &'a MapDto) -> Self {
        let inventory = &view.inventory;
        let held = inventory
            .slots
            .iter()
            .find(|slot| inventory.active_hand.as_ref() == Some(&slot.slot))
            .and_then(|slot| slot.item);
        let open: Vec<(u32, Vec<u32>)> = inventory
            .storages
            .iter()
            .filter(|storage| storage.open)
            .map(|storage| {
                (
                    storage.entity,
                    storage.items.iter().map(|item| item.entity).collect(),
                )
            })
            .collect();
        // Like `_visible_floor` of the service: the cells of the map rooms and the cells of its doors (an open door is
        // a visible tile between rooms).
        let cells = view
            .tiles
            .iter()
            .map(|tile| (tile.x, tile.y))
            .filter(|&cell| {
                in_map_rooms(map, cell)
                    || map.doors.iter().any(|door| door.cell == [cell.0, cell.1])
            })
            .collect();
        let owned: BTreeSet<u32> = held
            .into_iter()
            .chain(
                open.iter()
                    .flat_map(|(storage, items)| std::iter::once(*storage).chain(items.clone())),
            )
            .collect();
        // The service removes what is worn: own items and everything standing at the character's point (to hundredths).
        let rounded = |[x, y]: [f32; 2]| ((x * 100.0).round() as i64, (y * 100.0).round() as i64);
        let here = view.position.map(rounded);
        let entities = view
            .entities
            .iter()
            .filter(|entity| {
                entity.entity == view.actor
                    || (!owned.contains(&entity.entity) && entity.position.map(rounded) != here)
            })
            .collect();
        Self {
            position: view.position,
            open,
            held,
            cells,
            entities,
        }
    }

    /// An entity is visible to the model: in the entity line, in the active hand or in open storage.
    fn shows(&self, entity: u32) -> bool {
        self.held == Some(entity)
            || self.entities.iter().any(|shown| shown.entity == entity)
            || self
                .open
                .iter()
                .any(|(storage, items)| *storage == entity || items.contains(&entity))
    }
}

/// A cell inside a map room rectangle.
fn in_map_rooms(map: &MapDto, (x, y): (i32, i32)) -> bool {
    map.rooms.iter().any(|room| {
        (room.min[0]..=room.max[0]).contains(&x) && (room.min[1]..=room.max[1]).contains(&y)
    })
}

// -- The hybrid scheme: the model chooses a goal, the Station executor drives its steps -------

/// A deterministic "model" of the hybrid scheme: it knows only the request (the offer goals, the reference,
/// the outcomes) and answers only `station.pursue_goal` for the first goal. While a goal is executing, a repeat
/// of the same goal gets `busy`: execution does not start over.
#[derive(Default)]
struct Pursuer {
    /// Sent decisions: the decision identifier and the goal.
    sent: BTreeMap<String, String>,
    /// The tool place of the first goal in the first offer.
    first_tool: Option<ToolPlaceDto>,
}

impl Pursuer {
    fn reply(&mut self, message: &ServerMessage) -> Step {
        let ServerMessage::Offer {
            lease,
            observation,
            persona,
            handbook,
            goals,
            map,
            outcomes,
            ..
        } = message
        else {
            unreachable!()
        };
        let persona = persona.as_ref().expect("engineer persona");
        assert!(
            !persona.duties.contains(crate::station_agents::NEXT_STEP),
            "mode off: {}",
            persona.duties
        );
        for update in outcomes {
            assert!(
                self.sent.contains_key(&update.id),
                "foreign outcome {update:?}"
            );
        }
        assert!(
            handbook
                .iter()
                .any(|entry| entry.action == crate::station_agents::PURSUE_GOAL),
            "pursue_goal in the reference"
        );
        let Some(goal) = goals.first() else {
            return Step::Stop;
        };
        if self.first_tool.is_none() {
            let tool = goal.tools.first().expect("goal tool");
            let prompt = Prompt::of(observation, map.as_deref().expect("round map"));
            if tool.place == ToolPlaceDto::ClosedStorage {
                assert!(
                    !prompt.shows(tool.item),
                    "the closed backpack is not visible"
                );
            }
            self.first_tool = Some(tool.place);
        }
        eprintln!(
            "offer {} at {:?}: pursue {} {outcomes:?}",
            lease.offer_id, observation.position, goal.id
        );
        self.sent.insert(lease.decision_id.clone(), goal.id.clone());
        Step::Decide(
            crate::station_agents::PURSUE_GOAL.into(),
            json!({ "goal": goal.id }),
        )
    }
}

/// Ticks the round to the next offer and returns it without a reply.
fn next_offer(round: &mut EngineerRound) -> ServerMessage {
    for _ in 0..2_000 {
        round.stand.runtime.tick();
        while let Ok(message) = round.service.inbox.try_recv() {
            if matches!(message, ServerMessage::Offer { .. }) {
                return message;
            }
        }
    }
    panic!("no offer");
}

fn wait_for_projection(round: &mut EngineerRound) -> ProjectionStamp {
    for _ in 0..500 {
        round.stand.runtime.tick();
        if let Some(pending) = &round.game.lock().unwrap().models[0].pending {
            return pending.stamp.clone();
        }
    }
    panic!("the LLM seat did not queue a snapshot");
}

fn address_feedback(round: &mut EngineerRound, text: &'static str) {
    use crucible_interaction::INTERACTION_FEEDBACK;
    use crucible_replication::{EventTarget, NeutralValue, send_network_event};

    send_network_event(
        round.stand.world(),
        EventTarget::Player(round.seat.clone()),
        INTERACTION_FEEDBACK,
        NeutralValue::str(text),
    );
}

#[test]
fn live_wait_projects_current_view_only_for_a_fresh_decision() {
    use crate::agent_metrics::{AgentTickMetrics, TickWindow};

    fn next_result(round: &mut EngineerRound, id: &str) -> DecisionOutcome {
        for _ in 0..300 {
            round.stand.runtime.tick();
            while let Ok(message) = round.service.inbox.try_recv() {
                if let ServerMessage::Result {
                    decision_id,
                    outcome,
                    ..
                } = message
                {
                    assert_eq!(decision_id, id);
                    return outcome;
                }
            }
            thread::sleep(Duration::from_millis(1));
        }
        panic!("no result of decision {id}");
    }

    let mut round = engineer_round(HintMode::Off);
    let ServerMessage::Offer { lease, .. } = next_offer(&mut round) else {
        unreachable!()
    };
    let metrics = AgentTickMetrics::new(30);
    assert!(metrics.begin(
        TickWindow::Baseline,
        Instant::now(),
        round.stand.runtime.game().metrics(),
    ));
    round
        .game
        .lock()
        .unwrap()
        .set_metrics(Some(metrics.clone()));
    let observer = metrics.clone();
    round
        .stand
        .runtime
        .game_mut()
        .set_tick_observer(move |tick, elapsed| observer.observe(tick, elapsed));

    let before = round.game.lock().unwrap().models[0].events.through();
    address_feedback(&mut round, "arrived while waiting");
    for _ in 0..12 {
        round.stand.runtime.tick();
        assert!(round.game.lock().unwrap().models[0].view.is_none());
    }
    assert_ne!(
        round.game.lock().unwrap().models[0].events.through(),
        before
    );

    let message = |decision_id: &str| ClientMessage::Decision {
        offer_id: lease.offer_id,
        decision_id: decision_id.to_owned(),
        request: ActionRequest {
            name: "core.wait".into(),
            arguments: serde_json::from_value(json!({"ticks": 3})).unwrap(),
        },
    };
    round.service.send(&message("wrong-id"));
    assert_eq!(
        next_result(&mut round, "wrong-id"),
        DecisionOutcome::Rejected(DecisionRejection::StaleAssignment),
    );
    round.service.send(&message(&lease.decision_id));
    assert_eq!(
        next_result(&mut round, &lease.decision_id),
        DecisionOutcome::InProgress
    );
    for _ in 0..4 {
        round.stand.runtime.tick();
    }
    round.service.send(&message(&lease.decision_id));
    assert_eq!(
        next_result(&mut round, &lease.decision_id),
        DecisionOutcome::Completed
    );

    round.game.lock().unwrap().set_metrics(None);
    round.stand.runtime.game_mut().clear_tick_observer();
    let summary = metrics
        .finish(Instant::now(), round.stand.runtime.game().metrics())
        .unwrap();
    assert!(summary.gateway_complete);
    assert!(summary.model_observations.waiting_skipped >= 12);
    assert_eq!(summary.model_observations.decision_projected, 1);
    assert_eq!(summary.model_observations.decision_missing, 0);
}

#[test]
fn live_offer_retains_addressed_events_until_the_service_acknowledges() {
    let mut round = engineer_round(HintMode::Off);
    let (projector, mut worker) = OfferProjector::controlled();
    round.game.lock().unwrap().projector = Some(projector);
    address_feedback(&mut round, "captured before first offer");
    let first = wait_for_projection(&mut round);

    address_feedback(&mut round, "arrived during backpressure");
    for _ in 0..5 {
        round.stand.runtime.tick();
    }
    {
        let game = round.game.lock().unwrap();
        assert_eq!(game.models[0].pending.as_ref().unwrap().stamp, first);
        assert!(game.models[0].outstanding.is_none());
    }
    assert_eq!(worker.finish(), Some(first.clone()));
    let ServerMessage::Offer {
        lease, observation, ..
    } = next_offer(&mut round)
    else {
        unreachable!()
    };
    assert_eq!(lease.observed_tick, first.tick.0);
    assert_eq!(observation.feedback, ["captured before first offer"]);
    round.service.send(&ClientMessage::Health {
        offer_id: lease.offer_id,
        decision_id: lease.decision_id,
        reason: ServiceFailure::InvalidDecision,
    });
    let second = wait_for_projection(&mut round);
    worker.discard_basis();
    assert_eq!(worker.finish(), Some(second.clone()));
    round.stand.runtime.tick();
    {
        let game = round.game.lock().unwrap();
        assert!(game.models[0].pending.is_none());
        assert!(game.models[0].outstanding.is_none());
    }
    let retry = wait_for_projection(&mut round);
    assert!(retry.tick > second.tick);
    assert_eq!(retry.binding, second.binding);
    assert_eq!(worker.finish(), Some(retry.clone()));
    let ServerMessage::Offer {
        lease, observation, ..
    } = next_offer(&mut round)
    else {
        unreachable!()
    };
    assert_eq!(lease.observed_tick, retry.tick.0);
    assert_eq!(observation.feedback, ["arrived during backpressure"]);
}

#[test]
fn live_offer_discards_pending_projection_on_same_body_reconnect() {
    use crucible_players::{ConnectionId, PlayerManager};

    let mut round = engineer_round(HintMode::Off);
    let (projector, mut worker) = OfferProjector::controlled();
    round.game.lock().unwrap().projector = Some(projector);
    address_feedback(&mut round, "old assignment only");
    let old = wait_for_projection(&mut round);

    let connection = ConnectionId(42);
    let user = round.seat.clone();
    let world = round.stand.world();
    PlayerManager::begin_connect(
        world,
        &user,
        "reconnected agent",
        connection,
        Duration::ZERO,
    );
    PlayerManager::finish_connect(world, &user).unwrap();
    address_feedback(&mut round, "new assignment only");
    assert_eq!(worker.finish(), Some(old.clone()));

    let new = wait_for_projection(&mut round);
    assert_eq!(old.binding.actor, new.binding.actor);
    assert_eq!(new.binding.connection, connection);
    assert_ne!(old.binding.generation, new.binding.generation);
    assert_eq!(worker.finish(), Some(new.clone()));
    let ServerMessage::Offer {
        lease, observation, ..
    } = next_offer(&mut round)
    else {
        unreachable!()
    };
    assert_eq!(lease.generation, new.binding.generation);
    assert_eq!(lease.observed_tick, new.tick.0);
    assert_eq!(observation.feedback, ["new assignment only"]);
}

#[test]
fn live_offer_discards_pending_projection_after_the_round_ends() {
    let mut round = engineer_round(HintMode::Off);
    let (projector, mut worker) = OfferProjector::controlled();
    round.game.lock().unwrap().projector = Some(projector);
    let stamp = wait_for_projection(&mut round);
    round
        .stand
        .runtime
        .rounds_mut()
        .request_end("projection discard");
    assert_eq!(worker.finish(), Some(stamp));
    round.stand.runtime.tick();
    assert_eq!(round.stand.runtime.rounds().phase(), RoundPhase::PostRound);
    let mut game = round.game.lock().unwrap();
    assert!(game.models[0].pending.is_none());
    assert!(game.models[0].outstanding.is_none());
    assert!(matches!(
        game.projector.as_mut().unwrap().receive(),
        Err(TryRecvError::Empty)
    ));
}

#[test]
fn live_offer_worker_failure_closes_new_llm_admissions() {
    let mut round = engineer_round(HintMode::Off);
    let (projector, worker) = OfferProjector::controlled();
    round.game.lock().unwrap().projector = Some(projector);
    wait_for_projection(&mut round);
    drop(worker);

    round.stand.runtime.tick();
    let game = round.game.lock().unwrap();
    assert!(
        game.failure.is_none(),
        "worker loss must leave the game running"
    );
    assert_eq!(game.confirmed_llm_seats(), Some(0));
    assert!(game.models[0].pending.is_none());
    assert!(game.models[0].outstanding.is_none());
}

fn ready_to_restore(round: &mut EngineerRound, user: &NetUserId, at: Vec2) {
    use crucible_ext::SpawnExt;
    use crucible_interaction::Hands;
    use crucible_items::move_to_slot;

    round.stand.place(user, at);
    let actor = round.stand.body(user);
    let world = round.stand.world();
    let slot = world.get::<Hands>(actor).unwrap().active_slot().to_owned();
    let tool = world.spawn_prototype("Screwdriver").unwrap();
    move_to_slot(world, tool, None, actor, &slot).unwrap();
    if world.has::<Transform>(tool) {
        crucible_map::set_parent_with(world, tool, actor, Vec2::ZERO, 0.0).unwrap();
    } else {
        crucible_map::place(world, tool, Some(actor), Vec2::ZERO, 0.0).unwrap();
    }
    world.dirty::<Hands>(actor);
}

fn direct_restore(
    round: &mut EngineerRound,
    before_input: impl FnOnce(&mut EngineerRound, u32),
) -> (Lease, Vec<ServerMessage>) {
    let ServerMessage::Offer {
        lease,
        goals,
        observation,
        persona,
        ..
    } = next_offer(round)
    else {
        unreachable!()
    };
    assert!(hinted_decision(&persona.unwrap().duties).is_none());
    let goal = goals
        .iter()
        .find(|goal| goal.id == "restore-panel:S3")
        .unwrap();
    assert_eq!(goal.state, GoalState::Open);
    assert_eq!(goal.tools[0].place, ToolPlaceDto::ActiveHand);
    let target = goal.target.unwrap();
    assert!(observation.can_target(NetEntity::from_raw(target)));
    before_input(round, target);
    round.service.send(&ClientMessage::Decision {
        offer_id: lease.offer_id,
        decision_id: lease.decision_id.clone(),
        request: ActionRequest {
            name: crate::station_agents::USE_TOOL.into(),
            arguments: BTreeMap::from([("target".into(), json!(target))]),
        },
    });
    let mut powered_ticks = 0;
    let mut successes = Vec::new();
    for _ in 0..300 {
        round.stand.runtime.tick();
        successes.extend(
            round
                .service
                .inbox
                .try_iter()
                .filter(|item| matches!(item, ServerMessage::Success { .. })),
        );
        if sector_powered(round.stand.runtime.world(), "S3") == Some(true) {
            powered_ticks += 1;
            if powered_ticks >= 20 {
                break;
            }
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(powered_ticks >= 20, "S3 is not restored");
    let game = round.game.lock().unwrap();
    let (_, outcome) = game.models[0].receipts.get(&lease.offer_id).unwrap();
    assert_eq!(*outcome, DecisionOutcome::Dispatched);
    (lease, successes)
}

#[test]
fn proven_plan_success_matches_the_issued_decision_and_is_once_per_goal() {
    let mut round = engineer_round(HintMode::Off);
    let (_, at) = beside_panel(&round.stand, "S3");
    let seat = round.seat.clone();
    ready_to_restore(&mut round, &seat, at);
    let (lease, successes) = direct_restore(&mut round, |_, _| {});
    assert_eq!(
        successes,
        [ServerMessage::Success {
            seat: lease.seat,
            round: lease.round,
            goal: "restore-panel:S3".into(),
            evidence: SuccessEvidence::MechanicCompleted,
            decision_id: lease.decision_id,
            map_version: "expanded@d1d0db785806".into(),
        }]
    );
    assert_eq!(
        incidents(round.stand.runtime.world())[round.incident].state,
        IncidentState::Resolved
    );
    assert!(ext_station::expanded::set_sector_powered(
        round.stand.world(),
        "S3",
        false
    ));
    assert_eq!(
        sector_powered(round.stand.runtime.world(), "S3"),
        Some(false)
    );
    let (_, repeated) = direct_restore(&mut round, |_, _| {});
    assert!(repeated.is_empty(), "{repeated:?}");
}

#[test]
fn proven_plan_success_is_not_attributed_to_a_competing_seat() {
    let mut round = role_round_mode(HintMode::Off, "S3", None, false, true);
    let (_, at) = beside_panel(&round.stand, "S3");
    let seat = round.seat.clone();
    let human = NetUserId::new("human-engineer-a");
    assert_eq!(round.stand.job(&human).as_deref(), Some("StationEngineer"));
    ready_to_restore(&mut round, &seat, at);
    ready_to_restore(&mut round, &human, Vec2::new(at.x - 0.55, at.y));
    let (_, successes) = direct_restore(&mut round, |round, target| {
        let world = round.stand.runtime.world();
        let binding = AgentBinding::capture(world, &human).unwrap();
        let input = PlayerInput {
            client_tick: crucible_ecs::Tick(world.current_tick().0 + 1),
            sub_tick: 0,
            sequence: 1,
            payload: crucible_agent_gateway::registry::command(
                "Use",
                ButtonState::Down,
                Some(NetEntity::from_raw(target)),
            ),
        };
        let control = InputControl {
            entity: binding.actor,
            generation: binding.generation,
            round: binding.round,
            track_held: false,
        };
        {
            let mut replication = world.resource::<ReplicationState>().unwrap().lock();
            replication.set_input_connection(&human, binding.connection);
            assert_eq!(
                replication.receive_bound_input(&human, input, control),
                InputReceipt::Queued
            );
        }
        round.stand.runtime.tick();
        assert_eq!(
            sector_powered(round.stand.runtime.world(), "S3"),
            Some(false)
        );
    });
    assert!(successes.is_empty(), "{successes:?}");
    assert_eq!(
        incidents(round.stand.runtime.world())[round.incident].state,
        IncidentState::Resolved
    );
}

/// An engineer agent from the engineering bay with a closed backpack restores the panel of sector
/// `sector` with one `station.pursue_goal` decision: the goal executor opens the backpack, takes
/// the screwdriver, passes the bay door along the authoritative route, restores the panel and waits for the end of
/// the work, all as regular body input. Repeats of the same goal are `busy`; the goal outcome in the next
/// offer is `completed`.
fn engineer_restores_by_pursuing(
    sector: &'static str,
    clock_scale: u32,
) -> (EngineerRound, Played) {
    let mut round = engineer_round_in(HintMode::Off, sector);
    round.clock_scale = clock_scale;
    let world = round.stand.runtime.world();
    let body = round.stand.body(&round.seat);
    let start = world.get::<Transform>(body).unwrap().local_position();
    let start = Vector2i::new(start.x.floor() as i32, start.y.floor() as i32);
    assert_eq!(room_at(world, start), Some(ENGINEERING), "{start:?}");
    let mut pursuer = Pursuer::default();
    let played = play(&mut round, |message| pursuer.reply(message));
    let results = &played.results;
    eprintln!("{sector}: {} ticks, {results:?}", played.ticks);
    assert!(played.restored, "{results:?}");
    assert_eq!(pursuer.first_tool, Some(ToolPlaceDto::ClosedStorage));
    assert!(
        results
            .iter()
            .all(|(name, _)| name == crate::station_agents::PURSUE_GOAL),
        "{results:?}"
    );
    assert_eq!(results[0].1, DecisionOutcome::InProgress, "{results:?}");
    assert!(
        results[1..]
            .iter()
            .all(|(_, outcome)| *outcome == DecisionOutcome::Rejected(DecisionRejection::Busy)),
        "a repeat of the goal during execution is busy: {results:?}"
    );
    // The body stands at the panel within the mechanics range (1.5 m): on the cell by the target.
    let (panel, _) = crate::station_agents::tests::beside_panel(&round.stand, sector);
    let world = round.stand.runtime.world();
    let position = |entity| world.get::<Transform>(entity).unwrap().local_position();
    let (at, panel_at) = (position(round.stand.body(&round.seat)), position(panel));
    assert!((at - panel_at).length() <= 1.3, "{at:?} {panel_at:?}");
    let ServerMessage::Offer {
        outcomes, goals, ..
    } = next_offer(&mut round)
    else {
        unreachable!()
    };
    assert!(goals.is_empty(), "{goals:?}");
    let first = pursuer.sent.keys().next().cloned();
    assert!(
        outcomes
            .iter()
            .any(|update| Some(&update.id) == first.as_ref()
                && update.outcome == DecisionOutcome::Completed),
        "{outcomes:?}"
    );
    assert!(seat_alive(&round), "the engineer seat is disabled");
    (round, played)
}

/// Scenario "An engineer agent restores S1 by executing a goal".
#[test]
fn engineer_seat_restores_s1_by_pursuing_its_goal() {
    engineer_restores_by_pursuing("S1", 1);
}

/// Scenario "An engineer agent restores S3 by executing a goal".
#[test]
fn engineer_seat_restores_s3_by_pursuing_its_goal() {
    engineer_restores_by_pursuing("S3", 1);
}

#[test]
fn atmospheric_technician_is_assigned_and_restores_s2_by_goal() {
    let mut round = role_round_mode(HintMode::Off, "S2", None, true, false);
    let world = round.stand.runtime.world();
    let actor = round.stand.body(&round.seat);
    let start = world.get::<Transform>(actor).unwrap().world_position();
    let id = crucible_items::equipped_item(world, actor, "id").unwrap();
    assert!(
        world
            .get::<crucible_access::AccessCredential>(id)
            .unwrap()
            .tags()
            .contains("Engineering")
    );
    let bag = crucible_items::equipped_item(world, actor, "back").unwrap();
    assert!(
        world
            .get::<crucible_items::StorageContainer>(bag)
            .unwrap()
            .grid()
            .items()
            .any(|(item, _)| {
                world.entity_meta(item).and_then(|meta| meta.prototype()) == Some("Screwdriver")
            })
    );
    let mut pursuer = Pursuer::default();
    let played = play(&mut round, |message| pursuer.reply(message));
    assert!(played.restored, "{:?}", played.results);
    assert_eq!(pursuer.first_tool, Some(ToolPlaceDto::ClosedStorage));
    assert!(played.results.iter().any(|(action, outcome)| action
        == crate::station_agents::PURSUE_GOAL
        && *outcome == DecisionOutcome::InProgress));
    let end = round
        .stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .world_position();
    assert!(
        (end - start).length_squared() > 1.0,
        "the agent must travel to the panel"
    );
    let ServerMessage::Offer {
        outcomes, goals, ..
    } = next_offer(&mut round)
    else {
        unreachable!()
    };
    assert!(goals.is_empty());
    let first = pursuer.sent.keys().next().unwrap();
    assert!(
        outcomes
            .iter()
            .any(|update| &update.id == first && update.outcome == DecisionOutcome::Completed)
    );
    assert!(seat_alive(&round));
}

#[test]
fn recorded_htn_repair_replays_without_service() {
    recorded_htn_repair(SeatLayout {
        llm: 3,
        scripted: 0,
    });
}

#[test]
#[ignore = "development-server release sample with 16 participating seats"]
fn recorded_htn_repair_replays_with_sixteen_seats() {
    recorded_htn_repair(SeatLayout {
        llm: 3,
        scripted: 13,
    });
}

fn recorded_htn_repair(requested: SeatLayout) {
    let keep = std::env::var_os("CRUCIBLE_HTN_REPLAY_OUTPUT");
    let path = keep.as_ref().map(PathBuf::from).unwrap_or_else(|| {
        std::env::temp_dir().join(format!(
            "crucible-htn-replay-{}-{}.json",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ))
    });
    assert!(
        !path.exists(),
        "repair journal must start with a fresh path"
    );
    let mut recorded = role_round_mode(
        HintMode::Off,
        "S3",
        Some((path.clone(), requested)),
        false,
        false,
    );
    for seat in requested.seats() {
        assert!(
            recorded.stand.job(&seat.user()).is_some(),
            "missing recorded seat {}",
            seat.label()
        );
    }
    let started = recorded.stand.runtime.world().current_tick().0;
    let played = play(&mut recorded, |message| {
        let ServerMessage::Offer { goals, .. } = message else {
            unreachable!()
        };
        match goals.first() {
            Some(goal) => Step::Decide(
                crate::station_agents::PURSUE_GOAL.into(),
                json!({"goal": goal.id}),
            ),
            None => Step::Decide("core.wait".into(), json!({"ticks": 30})),
        }
    });
    assert!(played.restored, "{:?}", played.results);
    for _ in 0..5 {
        recorded.stand.runtime.tick();
    }
    recorded
        .stand
        .runtime
        .rounds_mut()
        .request_end("htn replay");
    recorded.stand.runtime.tick();
    assert_eq!(
        recorded.stand.runtime.rounds().phase(),
        RoundPhase::PostRound
    );
    let duration = recorded.stand.runtime.world().current_tick().0 - started;
    recorded
        .game
        .lock()
        .unwrap()
        .finish_if_ready(
            recorded.stand.runtime.world(),
            recorded.stand.runtime.rounds(),
        )
        .unwrap();
    assert!(
        recorded
            .game
            .lock()
            .unwrap()
            .recording
            .as_ref()
            .unwrap()
            .finished
    );
    let journal = crate::agent_replay::ReplayJournal::load(&path).unwrap();
    assert_eq!(journal.layout(), requested);
    drop(recorded);

    let mut stand = Stand::new(EXPANDED);
    let mut seats = AgentRound::new(
        requested,
        Box::new(StationPlacement),
        requested.scripted != 0,
        false,
    );
    seats
        .set(&mut stand.runtime, true, Some(requested.llm))
        .unwrap();
    let settings = AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: EXPANDED.into(),
        requested_llm: requested.llm,
        round_seconds: 900,
        offers_per_seat: None,
        seed: 7,
    };
    let config = journal.config();
    let replay = Arc::new(Mutex::new(
        AgentGame::open(
            None,
            settings,
            Some(Recording::new(config, None, Some(journal))),
        )
        .unwrap(),
    ));
    {
        let replay = replay.lock().unwrap();
        assert_eq!(
            proven_plans_mode(replay.recording.as_ref()),
            ProvenPlansMode::Off
        );
        assert!(replay.bridge.is_none());
    }
    let phase = Arc::clone(&replay);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            phase.lock().unwrap().tick(world)
        });
    stand.start();
    for seat in requested.seats() {
        assert!(
            stand.job(&seat.user()).is_some(),
            "missing replayed seat {}",
            seat.label()
        );
    }
    assert_eq!(stand.job(&llm(3)).as_deref(), Some("StationEngineer"));
    let incident = start_incident(stand.world(), IncidentKind::Outage, "S3").unwrap();
    for _ in 0..duration - 1 {
        stand.runtime.tick();
    }
    assert_eq!(sector_powered(stand.runtime.world(), "S3"), Some(true));
    assert_eq!(
        incidents(stand.runtime.world())[incident].state,
        IncidentState::Resolved
    );
    stand.runtime.rounds_mut().request_end("htn replay");
    stand.runtime.tick();
    assert_eq!(stand.runtime.rounds().phase(), RoundPhase::PostRound);
    replay
        .lock()
        .unwrap()
        .finish_if_ready(stand.runtime.world(), stand.runtime.rounds())
        .unwrap();
    assert!(replay.lock().unwrap().recording.as_ref().unwrap().finished);
    if keep.is_none() {
        fs::remove_file(path).unwrap();
    }
}

/// Scenario "An engineer agent restores S4 by executing a goal" (the upper strip of the ring).
#[test]
fn engineer_seat_restores_s4_by_pursuing_its_goal() {
    engineer_restores_by_pursuing("S4", 1);
}

/// Scenario "The watchdog does not drop a seat during a long goal": the gateway clock runs 8 times faster than
/// the round, and executing the S4 goal (from the first offer 1 s into the round to restoration) takes
/// longer than 60 s on it (`FAILURE_TIMEOUT`), while decisions after the first are `busy` and do not touch the watchdog.
/// The seat is alive: an executing decision extends the watchdog deadline.
#[test]
fn watchdog_keeps_the_seat_while_a_long_goal_runs() {
    const SCALE: u32 = 8;
    let (round, played) = engineer_restores_by_pursuing("S4", SCALE);
    let pursued =
        Duration::from_secs(u64::from(SCALE)) * (played.ticks - FIRST_OFFER_SECONDS * 30) / 30;
    eprintln!("the goal ran {pursued:?} by the gateway clock");
    assert!(
        pursued > crate::agent_watchdog::FAILURE_TIMEOUT,
        "{pursued:?}"
    );
    assert!(played.results.len() >= 2, "{:?}", played.results);
    assert!(seat_alive(&round));
}

/// Scenario "A foreign or stale goal is rejected" on the live game path: S3 is de-energized, and the model
/// asks for the working S2 (a stale goal), an invented sector and a goal of a foreign kind, each time
/// `unknown_goal`; the outcome is visible in the next offer.
#[test]
fn pursuing_a_foreign_or_stale_goal_is_rejected_as_unknown_goal() {
    let mut round = engineer_round(HintMode::Off);
    let asked = ["restore-panel:S2", "restore-panel:S9", "fix-everything:S3"];
    let mut offers = 0;
    let played = play(&mut round, |message| {
        let ServerMessage::Offer {
            goals, outcomes, ..
        } = message
        else {
            unreachable!()
        };
        assert_eq!(goals.len(), 1);
        assert_eq!(goals[0].id, "restore-panel:S3");
        if offers > 0 {
            assert_eq!(
                outcomes.last().map(|update| update.outcome),
                Some(DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)),
                "{outcomes:?}"
            );
        }
        let Some(goal) = asked.get(offers) else {
            return Step::Stop;
        };
        offers += 1;
        Step::Decide(
            crate::station_agents::PURSUE_GOAL.into(),
            json!({ "goal": goal }),
        )
    });
    assert_eq!(offers, asked.len());
    assert!(
        played
            .results
            .iter()
            .all(|(_, outcome)| *outcome
                == DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)),
        "{:?}",
        played.results
    );
    assert_eq!(
        sector_powered(round.stand.runtime.world(), "S3"),
        Some(false)
    );
}

/// Executes an accepted seat decision to its outcome, for at most `limit` ticks.
fn run_to_end(agent: &mut Agent, stand: &mut Stand, limit: u32) -> DecisionOutcome {
    for _ in 0..limit {
        let (_, finished) = agent.observe(stand);
        if let Some(outcome) = finished.last() {
            return *outcome;
        }
    }
    panic!("the decision did not finish within {limit} ticks");
}

#[test]
fn atmospheric_goal_rechecks_panel_repaired_by_another_actor() {
    let mut stand = Stand::new(EXPANDED);
    let technician = stand.join("atmos-technician", Some("AtmosphericTechnician"));
    stand.start();
    start_incident(stand.world(), IncidentKind::Outage, "S3").unwrap();
    let mut agent = Agent::new(&stand, &technician);
    settle(&mut agent, &mut stand, 3);
    assert_eq!(
        agent.decide(
            &mut stand,
            crate::station_agents::PURSUE_GOAL,
            json!({"goal": "restore-panel:S3"})
        ),
        DecisionOutcome::InProgress
    );
    assert!(ext_station::expanded::set_sector_powered(
        stand.world(),
        "S3",
        true
    ));
    assert_eq!(
        run_to_end(&mut agent, &mut stand, 60),
        DecisionOutcome::Completed
    );
    assert_eq!(sector_powered(stand.runtime.world(), "S3"), Some(true));
    let body = stand.body(&technician);
    let catalogue = stand.catalogue();
    assert!(
        ext_station::expanded_goals::crew_goals(
            stand.world(),
            body,
            "AtmosphericTechnician",
            &catalogue
        )
        .is_empty()
    );
    assert_eq!(
        agent.decide(
            &mut stand,
            crate::station_agents::PURSUE_GOAL,
            json!({"goal": "restore-panel:S3"})
        ),
        DecisionOutcome::Rejected(DecisionRejection::UnknownGoal)
    );
}

/// Scenario "A goal without a tool, access or path is rejected": without a screwdriver, `no_tool`; without an
/// ID, `access_denied` (the panel requires Engineering); from the chemistry lab without Chemistry access,
/// `no_route`. A long action does not start.
#[test]
fn pursuing_a_goal_without_tool_access_or_route_is_rejected() {
    let pursue = |agent: &mut Agent, stand: &mut Stand| {
        agent.decide(
            stand,
            crate::station_agents::PURSUE_GOAL,
            json!({ "goal": "restore-panel:S3" }),
        )
    };
    let round = |job: &str| {
        let mut stand = Stand::new(EXPANDED);
        let engineer = stand.join("agent-engineer", Some(job));
        stand.start();
        start_incident(stand.world(), IncidentKind::Outage, "S3").unwrap();
        let agent = Agent::new(&stand, &engineer);
        (stand, engineer, agent)
    };

    for job in ["StationEngineer", "AtmosphericTechnician"] {
        // From the chemistry lab: the door requires Chemistry, there is no path.
        let (mut stand, engineer, mut agent) = round(job);
        stand.place(&engineer, Vec2::new(35.5, 11.5));
        settle(&mut agent, &mut stand, 3);
        assert_eq!(
            pursue(&mut agent, &mut stand),
            DecisionOutcome::Rejected(DecisionRejection::NoRoute)
        );

        // Without own ID: the character has no Engineering access.
        let (mut stand, engineer, mut agent) = round(job);
        let ids = stand
            .runtime
            .world()
            .query::<crucible_access::AccessCredential>()
            .into_snapshot();
        assert!(!ids.is_empty());
        for id in ids {
            stand.world().delete(id);
        }
        settle(&mut agent, &mut stand, 3);
        let body = stand.body(&engineer);
        assert!(crate::station_agents::own_access(stand.runtime.world(), body).is_empty());
        assert_eq!(
            pursue(&mut agent, &mut stand),
            DecisionOutcome::Rejected(DecisionRejection::AccessDenied)
        );

        // Without a screwdriver: the character has no tool of the panel quality.
        let (mut stand, engineer, mut agent) = round(job);
        let body = stand.body(&engineer);
        let catalogue = stand.catalogue();
        let tools: Vec<_> =
            ext_station::expanded_goals::crew_goals(stand.world(), body, job, &catalogue)[0]
                .tools
                .iter()
                .map(|tool| tool.item)
                .collect();
        assert!(!tools.is_empty());
        for tool in tools {
            stand.world().delete(tool);
        }
        settle(&mut agent, &mut stand, 3);
        assert_eq!(
            pursue(&mut agent, &mut stand),
            DecisionOutcome::Rejected(DecisionRejection::NoTool)
        );
        assert_eq!(sector_powered(stand.runtime.world(), "S3"), Some(false));
    }
}

/// Scenario "A locked door interrupts goal execution": the goal route accounts for ID access but not for
/// the bolt. The bay door is locked: the executor takes the screwdriver, the body hits the door and stands,
/// `interrupted:path_blocked`. While the goal ran, waiting got `busy`, and a catalog reply went
/// near the goal; a new action interrupts the goal with `interrupted:replaced`.
#[test]
fn a_locked_door_blocks_the_goal_and_a_new_decision_replaces_it() {
    let mut stand = Stand::new(EXPANDED);
    let engineer = stand.join("agent-engineer", Some("StationEngineer"));
    stand.start();
    start_incident(stand.world(), IncidentKind::Outage, "S3").unwrap();
    stand.place(&engineer, Vec2::new(8.5, 26.5));
    let mut agent = Agent::new(&stand, &engineer);
    let view = settle(&mut agent, &mut stand, 10);
    let door = *view
        .closed_doors()
        .get(&DOOR_CELL)
        .expect("the visible closed bay door");
    let door_uid = stand.runtime.world().entity_by_net(door).unwrap();
    let goal = json!({ "goal": "restore-panel:S3" });

    // A new decision interrupts the goal; waiting and the same goal get `busy`, the reply goes alongside.
    assert_eq!(
        agent.decide(&mut stand, crate::station_agents::PURSUE_GOAL, goal.clone()),
        DecisionOutcome::InProgress
    );
    for _ in 0..3 {
        agent.observe(&mut stand);
    }
    assert_eq!(
        agent.decide(&mut stand, "core.wait", json!({ "ticks": 30 })),
        DecisionOutcome::Rejected(DecisionRejection::Busy)
    );
    assert_eq!(
        agent.decide(&mut stand, crate::station_agents::PURSUE_GOAL, goal.clone()),
        DecisionOutcome::Rejected(DecisionRejection::Busy)
    );
    assert_eq!(
        agent.decide(&mut stand, "core.say", json!({ "phrase": "common.ready" })),
        DecisionOutcome::Dispatched
    );
    assert_eq!(
        agent.decide(&mut stand, "core.toggle_storage", json!({ "slot": "back" })),
        DecisionOutcome::InProgress
    );
    let (_, finished) = agent.observe(&mut stand);
    assert_eq!(
        finished.first(),
        Some(&DecisionOutcome::Interrupted(
            DecisionInterruption::Replaced
        )),
        "{finished:?}"
    );
    if finished.len() == 1 {
        run_to_end(&mut agent, &mut stand, 30);
    }

    // A locked door: the body hits it and stands.
    assert!(set_door_locked(stand.world(), door_uid, true));
    assert_eq!(
        agent.decide(&mut stand, crate::station_agents::PURSUE_GOAL, goal),
        DecisionOutcome::InProgress
    );
    assert_eq!(
        run_to_end(&mut agent, &mut stand, 900),
        DecisionOutcome::Interrupted(DecisionInterruption::PathBlocked)
    );
    let (view, _) = agent.observe(&mut stand);
    let at = view.self_position().map(cell_at);
    assert_eq!(
        room_at(stand.runtime.world(), Vector2i::new(8, 25)),
        Some(ENGINEERING)
    );
    assert!(
        at.is_some_and(|(x, y)| x == 8 && y >= 25),
        "at the locked door in the bay: {at:?}"
    );
    assert_eq!(sector_powered(stand.runtime.world(), "S3"), Some(false));
}

/// A field run (mode `off`): an engineer stood in the opening of an open bay door
/// (8.62, 24.58) and went back into the bay (8, 25) or into the walls (9, 24), (7, 24), never stepping into the
/// corridor (8, 23). From the opening the corridor cell is visible (an offer tile and a `cells` line), the goal
/// route starts at the door cell and names (8, 23) as the next point, and `core.move_to [8.5, 23.5]`
/// is accepted and takes the character into the corridor.
#[test]
fn move_from_the_open_door_cell_into_the_hallway() {
    const HALLWAY: (i32, i32) = (8, 23);
    let mut stand = Stand::new(EXPANDED);
    let engineer = stand.join("agent-engineer", Some("StationEngineer"));
    stand.start();
    start_incident(stand.world(), IncidentKind::Outage, "S3").unwrap();
    stand.place(&engineer, Vec2::new(8.5, 25.5));
    let mut agent = Agent::new(&stand, &engineer);
    let view = settle(&mut agent, &mut stand, 10);
    let door = *view
        .closed_doors()
        .get(&DOOR_CELL)
        .expect("the visible closed bay door");
    let outcome = agent.decide(&mut stand, "core.interact", json!({ "target": door.raw() }));
    assert!(accepted(outcome), "{outcome:?}");
    settle(&mut agent, &mut stand, 5);
    stand.place(&engineer, Vec2::new(8.62, 24.58));
    let view = settle(&mut agent, &mut stand, 10);
    assert!(
        !view.closed_doors().contains_key(&DOOR_CELL),
        "the door is open"
    );
    assert_eq!(view.self_position().map(cell_at), Some(DOOR_CELL));
    assert!(
        view.tiles.contains_key(&HALLWAY),
        "the corridor cell is visible from the opening"
    );
    let catalogue = stand.catalogue();
    let goals = crate::station_agents::goals(stand.world(), &catalogue, &view);
    let map = crate::station_agents::plan_map(stand.runtime.world()).expect("round map");
    let issued = ObservationDto::project(&view);
    let prompt = Prompt::of(&issued, &map);
    assert!(
        prompt.cells.contains(&HALLWAY),
        "{:?}",
        cell_rows(&prompt.cells)
    );
    let route = goals[0].route.as_ref().expect("goal route");
    eprintln!("route from the doorway: {route:?}");
    assert_eq!(route[..2], [[8, 24], [8, 23]], "{route:?}");
    assert!(issued.has_tile(HALLWAY.0, HALLWAY.1));
    assert_eq!(allowed_plan(&center(HALLWAY), &issued, &view), Ok(()));
    assert_eq!(
        agent.decide(
            &mut stand,
            "core.move_to",
            json!({ "position": [8.5, 23.5] })
        ),
        DecisionOutcome::InProgress
    );
    assert_eq!(agent.finish(&mut stand), DecisionOutcome::Completed);
    let (view, _) = agent.observe(&mut stand);
    assert_eq!(view.self_position().map(cell_at), Some(HALLWAY));
}

/// Scenario "A goal without a route": from the chemistry lab the engineer cannot leave, since its door (32, 11)
/// requires Chemistry access, which his ID lacks; the goal has no route, while from the bay the route to
/// S3 goes through the bay door in three points and ends at the cell by the panel (31, 17).
#[test]
fn goal_behind_a_door_without_access_has_no_route() {
    let mut stand = Stand::new(EXPANDED);
    let engineer = stand.join("agent-engineer", Some("StationEngineer"));
    stand.start();
    start_incident(stand.world(), IncidentKind::Outage, "S3").unwrap();
    let catalogue = stand.catalogue();
    let mut agent = Agent::new(&stand, &engineer);
    stand.place(&engineer, Vec2::new(5.5, 26.5));
    let view = settle(&mut agent, &mut stand, 3);
    let goals = crate::station_agents::goals(stand.world(), &catalogue, &view);
    eprintln!(
        "goal in the engineering bay: {}",
        serde_json::to_string(&goals[0]).unwrap()
    );
    let route = goals[0].route.as_ref().expect("route from the bay");
    assert_eq!(route.first(), Some(&[5, 26]));
    assert!(
        route
            .windows(3)
            .any(|cells| cells == [[8, 25], [8, 24], [8, 23]]),
        "{route:?}"
    );
    assert_eq!(route.last(), Some(&[31, 17]), "{route:?}");

    let body = stand.body(&engineer);
    let access = crate::station_agents::own_access(stand.runtime.world(), body);
    assert!(!access.iter().any(|tag| tag == "Chemistry"), "{access:?}");
    stand.place(&engineer, Vec2::new(35.5, 11.5));
    let view = settle(&mut agent, &mut stand, 3);
    let goals = crate::station_agents::goals(stand.world(), &catalogue, &view);
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0].route, None, "{:?}", goals[0]);
}

/// Visible floor cells of the request by row, as the service shows them: `{"25": "1-7,9"}`.
fn cell_rows(cells: &BTreeSet<(i32, i32)>) -> BTreeMap<i32, Vec<i32>> {
    let mut rows: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
    for &(x, y) in cells {
        rows.entry(y).or_default().push(x);
    }
    rows
}

/// A field run: an engineer at (7.41, 25.47) sent `core.move_to` five times in a row
/// to (7.5, 24.5), taking cell (7, 24) for the bay door, and each time got
/// `stale_observation`. Cell (7, 24) is the wall between the bay and the corridor (the door is (8, 24)): it is
/// neither among the offer tiles nor among the visible request cells. Such a point is rejected
/// with the reason `cell_not_visible`, and the outcome is visible in the next offer.
#[test]
fn move_to_into_the_wall_is_rejected_as_a_cell_not_visible() {
    const WALL: (i32, i32) = (7, 24);
    let mut round = engineer_round(HintMode::Off);
    round.stand.place(&round.seat, Vec2::new(7.41, 25.47));
    let mut offers = 0;
    let played = play(&mut round, |message| {
        let ServerMessage::Offer {
            observation,
            map,
            outcomes,
            ..
        } = message
        else {
            unreachable!()
        };
        offers += 1;
        let map = map.as_deref().expect("round map");
        let prompt = Prompt::of(observation, map);
        if offers == 1 {
            assert_eq!(prompt.position.map(cell_at), Some((7, 25)));
            eprintln!(
                "position {:?}, cells {:?}",
                prompt.position,
                cell_rows(&prompt.cells)
            );
            assert!(
                !in_map_rooms(map, WALL),
                "the cell is outside the map rooms"
            );
            assert!(map.doors.iter().all(|door| door.cell != [WALL.0, WALL.1]));
            assert!(map.doors.iter().any(|door| door.cell == [8, 24]));
            assert!(
                !observation.has_tile(WALL.0, WALL.1),
                "a wall is not a tile"
            );
            assert!(!prompt.cells.contains(&WALL), "the wall is not in cells");
            assert!(prompt.cells.contains(&(7, 25)), "the own cell is visible");
            return Step::Decide("core.move_to".into(), json!({ "position": [7.5, 24.5] }));
        }
        assert_eq!(
            outcomes.last().map(|update| update.outcome),
            Some(DecisionOutcome::Rejected(DecisionRejection::CellNotVisible)),
            "{outcomes:?}"
        );
        Step::Stop
    });
    assert_eq!(offers, 2);
    assert_eq!(
        played.results,
        [(
            "core.move_to".to_owned(),
            DecisionOutcome::Rejected(DecisionRejection::CellNotVisible)
        )]
    );
}

/// Scenario "A crew agent does not de-energize a working panel" on the live game path (a field run,
/// mode `off`): the LLM seat of an engineer without a hidden role takes the S3 goal screwdriver by the tool place at the working
/// panel S2 and sends `station.use_tool` on S2.
/// The server rejects the decision with the reason `working_equipment`, the long action does not start, S2
/// stays powered, and the next offer carries this outcome last.
#[test]
fn use_tool_on_a_working_panel_is_rejected_as_working_equipment() {
    let mut round = engineer_round(HintMode::Off);
    let (panel, at) = crate::station_agents::tests::beside_panel(&round.stand, "S2");
    round.stand.place(&round.seat, at);
    let working = round.stand.runtime.world().net_entity(panel).unwrap().raw();
    let mut refused = false;
    let played = play(&mut round, |message| {
        let ServerMessage::Offer {
            observation,
            goals,
            outcomes,
            ..
        } = message
        else {
            unreachable!()
        };
        if outcomes.last().map(|update| update.outcome)
            == Some(DecisionOutcome::Rejected(
                DecisionRejection::WorkingEquipment,
            ))
        {
            refused = true;
            return Step::Stop;
        }
        let goal = goals
            .iter()
            .find(|goal| goal.id == "restore-panel:S3")
            .expect("goal S3");
        let tool = goal.tools.first().expect("goal screwdriver");
        match tool.place {
            ToolPlaceDto::ClosedStorage => {
                Step::Decide("core.toggle_storage".into(), json!({ "slot": tool.slot }))
            }
            ToolPlaceDto::OpenStorage => Step::Decide(
                "core.take_stored".into(),
                json!({ "storage": tool.storage, "item": tool.item }),
            ),
            ToolPlaceDto::ActiveHand => {
                assert!(
                    observation.can_target(NetEntity::from_raw(working)),
                    "panel S2 in the offer"
                );
                Step::Decide(
                    crate::station_agents::USE_TOOL.into(),
                    json!({ "target": working }),
                )
            }
            other => panic!("the screwdriver is in the wrong place: {other:?}"),
        }
    });
    assert!(refused, "{:?}", played.results);
    let names: Vec<_> = played
        .results
        .iter()
        .map(|(name, _)| name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "core.toggle_storage",
            "core.take_stored",
            crate::station_agents::USE_TOOL
        ],
        "{:?}",
        played.results
    );
    assert_eq!(
        played.results.last().map(|(_, outcome)| *outcome),
        Some(DecisionOutcome::Rejected(
            DecisionRejection::WorkingEquipment
        ))
    );
    let world = round.stand.runtime.world();
    assert_eq!(sector_powered(world, "S2"), Some(true), "S2 is powered");
    assert_eq!(sector_powered(world, "S3"), Some(false));
}

/// Scenario "A request map with rooms": map rooms carry a sector and cell rectangles,
/// the ring corridor has four strips, and the engineering bay is in sector S2.
#[test]
fn plan_map_rooms_carry_sector_and_the_four_hallway_strips() {
    let mut stand = Stand::new(EXPANDED);
    stand.join("agent-engineer", Some("StationEngineer"));
    stand.start();
    let map = crate::station_agents::plan_map(stand.runtime.world()).expect("round map");
    assert_eq!(map.version, "expanded@d1d0db785806");
    let hallway: Vec<_> = map
        .rooms
        .iter()
        .filter(|room| room.id == "hallway-ring")
        .collect();
    assert_eq!(hallway.len(), 4, "{hallway:?}");
    assert!(hallway.iter().all(|room| room.sector == "S4"));
    let engineering = map
        .rooms
        .iter()
        .find(|room| room.id == ENGINEERING)
        .expect("engineering bay");
    assert_eq!(engineering.sector, "S2");
    // The rectangles match the room markers of the current map.
    let areas = rooms(stand.runtime.world());
    assert_eq!(map.rooms.len(), areas.len());
    for (room, area) in map.rooms.iter().zip(&areas) {
        assert_eq!(
            (room.id.as_str(), room.sector.as_str(), room.min, room.max),
            (
                area.room.as_str(),
                area.sector.as_str(),
                [area.min.x, area.min.y],
                [area.max.x, area.max.y]
            )
        );
    }
}

/// Scenario "A hint in `stall` mode only for a stuck seat": while decisions are accepted and
/// the goal waits less than 150 s, there is no hint; after two consecutive refusals it appears, an accepted
/// decision removes it; an open goal with no work started for longer than 150 s brings it back.
#[test]
fn stall_mode_offers_the_hint_only_after_the_seat_is_stuck() {
    let mut round = engineer_round(HintMode::Stall);
    let mut offers: Vec<(u32, bool)> = Vec::new();
    let limit = STALL_GOAL_SECONDS * 30;
    let played = play(&mut round, |message| {
        let ServerMessage::Offer { lease, persona, .. } = message else {
            unreachable!()
        };
        let duties = &persona.as_ref().expect("engineer persona").duties;
        let hint = hinted_decision(duties);
        let index = offers.len();
        offers.push((lease.observed_tick, hint.is_some()));
        let wait = Step::Decide("core.wait".into(), json!({ "ticks": 30 }));
        match index {
            0 | 1 => wait,
            // A goal outside the observation: the server rejects the decision.
            2 => Step::Decide("core.interact".into(), json!({ "target": 999_999 })),
            3 => Step::Health(ServiceFailure::InvalidDecision),
            4 => {
                let (name, arguments) = hint.expect("a hint after two refusals");
                Step::Decide(name, arguments)
            }
            _ if hint.is_some() => Step::Stop,
            _ => wait,
        }
    });
    let first = offers[0].0;
    eprintln!("{offers:?} {:?}", played.results);
    assert!(offers[..4].iter().all(|(_, hinted)| !hinted), "{offers:?}");
    assert!(offers[4].1, "{offers:?}");
    for &(tick, hinted) in &offers[5..] {
        assert_eq!(hinted, tick - first >= limit, "{offers:?}");
    }
    assert!(
        offers.last().unwrap().1,
        "the goal waits longer than 150 s: {offers:?}"
    );
    assert!(offers.len() > 6, "{offers:?}");
    let outcomes: Vec<_> = played.results.iter().map(|(_, outcome)| *outcome).collect();
    assert!(
        matches!(
            outcomes[2],
            DecisionOutcome::Rejected(DecisionRejection::Form(_))
        ),
        "{outcomes:?}"
    );
    assert!(
        outcomes
            .iter()
            .enumerate()
            .all(|(index, outcome)| index == 2 || accepted(*outcome)),
        "{outcomes:?}"
    );
}

/// The stall rule: two consecutive refusals or an open goal with no work started for 150 s; work
/// on the goal and its disappearance reset the clocks.
#[test]
fn stall_rule_counts_rejections_and_the_waiting_goal() {
    let goal = |state| GoalDto {
        id: "restore-panel:S3".into(),
        text: String::new(),
        target: Some(1),
        cell: Some([31, 16]),
        room: None,
        needs: Vec::new(),
        tools: Vec::new(),
        route: None,
        work_ticks: Some(150),
        state,
    };
    let open = [goal(GoalState::Open)];
    let mut clocks = BTreeMap::new();
    note_goals(&mut clocks, &open, 100);
    assert_eq!(stall_reason(1, &clocks, &open, 100, 30), None);
    assert_eq!(stall_reason(2, &clocks, &open, 100, 30), Some("rejections"));
    note_goals(&mut clocks, &open, 4_599);
    assert_eq!(stall_reason(0, &clocks, &open, 4_599, 30), None);
    assert_eq!(
        stall_reason(0, &clocks, &open, 4_600, 30),
        Some("goal_time")
    );
    note_goals(&mut clocks, &[goal(GoalState::Working)], 4_700);
    note_goals(&mut clocks, &open, 4_800);
    assert_eq!(stall_reason(0, &clocks, &open, 9_199, 30), None);
    note_goals(&mut clocks, &[], 9_200);
    assert!(clocks.is_empty());

    let mut seat = ModelSeat::new(AgentSeat::llm(1), None);
    seat.note_outcome(DecisionOutcome::Rejected(
        DecisionRejection::StaleObservation,
    ));
    seat.note_outcome(DecisionOutcome::Rejected(DecisionRejection::Busy));
    seat.note_outcome(DecisionOutcome::Interrupted(
        crucible_agent_gateway::controller::DecisionInterruption::PathBlocked,
    ));
    assert_eq!(seat.failures_in_row, 2);
    seat.note_outcome(DecisionOutcome::Completed);
    assert_eq!(seat.failures_in_row, 2);
    seat.note_outcome(DecisionOutcome::InProgress);
    assert_eq!(seat.failures_in_row, 0);
}

#[test]
fn gateway_window_records_the_same_ticks_as_the_loop() {
    use crate::agent_metrics::{AgentTickMetrics, TickWindow};

    let mut stand = Stand::new(EXPANDED);
    let settings = AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: None,
        preset: String::new(),
        requested_llm: 0,
        round_seconds: 900,
        offers_per_seat: None,
        seed: 7,
    };
    let game = Arc::new(Mutex::new(AgentGame::open(None, settings, None).unwrap()));
    let tick_game = Arc::clone(&game);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            tick_game.lock().unwrap().tick(world);
        });
    let metrics = AgentTickMetrics::new(30);
    assert!(metrics.begin(
        TickWindow::Baseline,
        Instant::now(),
        stand.runtime.game().metrics()
    ));
    game.lock().unwrap().set_metrics(Some(metrics.clone()));
    let observer = metrics.clone();
    stand
        .runtime
        .game_mut()
        .set_tick_observer(move |tick, elapsed| observer.observe(tick, elapsed));
    for _ in 0..3 {
        stand.runtime.tick();
    }
    game.lock().unwrap().set_metrics(None);
    stand.runtime.game_mut().clear_tick_observer();
    let summary = metrics
        .finish(Instant::now(), stand.runtime.game().metrics())
        .unwrap();
    assert_eq!(summary.ticks, 3);
    assert!(summary.complete);
    assert!(summary.gateway_complete);
    assert_eq!(summary.gateway_recorded, 3);
    assert!(summary.gateway_p95.is_some());
}
