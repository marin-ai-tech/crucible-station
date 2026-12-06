//! Closed-round Janitor record and replay on the real station gateway.
use super::*;
fn denial_participants(stand: &Stand, gate: Cell) -> (EntityUid, EntityUid) {
    let actor = stand.body(&llm(1));
    let target = ext_station::expanded::interior_doors(stand.runtime.world())
        .into_iter()
        .find(|(cell, _)| (cell.x, cell.y) == gate)
        .expect("Cargo door")
        .1;
    (actor, target)
}

fn begin_door_denial_observation(stand: &mut Stand, gate: Cell) {
    let (actor, target) = denial_participants(stand, gate);
    ext_station::observe_door_access_denial(stand.runtime.world_mut(), actor, target);
    assert!(
        ext_station::observed_door_access_denial(stand.runtime.world(), actor, target).is_none()
    );
}

fn assert_recorded_door_denial(stand: &Stand, gate: Cell) {
    let (actor, target) = denial_participants(stand, gate);
    assert!(
        ext_station::observed_door_access_denial(stand.runtime.world(), actor, target).is_some(),
        "no AccessDenied for {actor:?} and {target:?}"
    );
}

const JANITOR_REPLAY_SEED: u64 = 7;
// The gateway projects the first offer after one second at 30 Hz.
const CARGO_SPILL_TICK: u32 = 60;

fn janitor_settings(stand: &Stand, requested_llm: u8) -> AgentGameSettings {
    AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: EXPANDED.into(),
        requested_llm,
        round_seconds: 900,
        offers_per_seat: None,
        seed: JANITOR_REPLAY_SEED,
    }
}

fn install_gateway(stand: &mut Stand, game: AgentGame) -> Arc<Mutex<AgentGame>> {
    let game = Arc::new(Mutex::new(game));
    let phase = Arc::clone(&game);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            phase.lock().unwrap().tick(world)
        });
    game
}

fn start_spill(stand: &mut Stand) -> (usize, crucible_ecs::EntityUid) {
    stand.start();
    assert_eq!(stand.job(&llm(1)).as_deref(), Some("Janitor"));
    // Each half places the admitted actor near the same map-authored incident.
    // The replay journal captures decisions and outcomes, not this test setup.
    stand.place(&llm(1), Vec2::new(26.5, 4.5));
    authored_cargo_spill(stand)
}

fn authored_cargo_spill(stand: &mut Stand) -> (usize, EntityUid) {
    let index = start_incident(stand.world(), IncidentKind::Spill, "cargo").unwrap();
    let incident = &incidents(stand.runtime.world())[index];
    assert_eq!(incident.state, IncidentState::Active);
    assert_eq!(incident.entities.len(), 1);
    (index, incident.entities[0])
}

fn finish_recorded_round(stand: &mut Stand, game: &Arc<Mutex<AgentGame>>) {
    stand.runtime.rounds_mut().request_end("janitor replay");
    stand.runtime.tick();
    assert_eq!(stand.runtime.rounds().phase(), RoundPhase::PostRound);
    let mut game = game.lock().unwrap();
    game.finish_if_ready(stand.runtime.world(), stand.runtime.rounds())
        .unwrap();
    assert!(game.recording.as_ref().unwrap().finished);
}

fn janitor_jobs(cooperative: bool) -> BTreeMap<u8, String> {
    let mut jobs = BTreeMap::from([(1, "Janitor".to_owned())]);
    if cooperative {
        jobs.insert(2, "CargoTechnician".to_owned());
    }
    jobs
}

fn recording_janitor(
    path: &std::path::Path,
    cooperative: bool,
) -> (Stand, Arc<Mutex<AgentGame>>, Service) {
    let jobs = janitor_jobs(cooperative);
    let llm = u8::try_from(jobs.len()).unwrap();
    let layout = SeatLayout { llm, scripted: 0 };
    let mut stand = Stand::new(EXPANDED);
    let mut seats =
        AgentRound::new(layout, Box::new(StationPlacement), true, false).with_llm_jobs(jobs);
    seats.set(&mut stand.runtime, true, Some(llm)).unwrap();
    let token = TokenFile::new();
    let game = AgentGame::open(
        Some(((Ipv4Addr::LOCALHOST, 0).into(), token.0.as_path())),
        janitor_settings(&stand, llm),
        Some(Recording::new(
            ReplayConfig {
                seed: JANITOR_REPLAY_SEED,
                tick_rate: 30,
                round_limit_ticks: 27_000,
            },
            Some(path.to_owned()),
            None,
        )),
    )
    .unwrap();
    let address = game.bridge.as_ref().unwrap().local_addr();
    let game = install_gateway(&mut stand, game);
    let mut service = Service::connect(address);
    for _ in 0..3_000 {
        stand.runtime.tick();
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::SeatRequest { .. } = message {
                service.send(&ClientMessage::SeatPlan {
                    seats: llm,
                    interval_ms: 10_000,
                });
            }
        }
        if game.lock().unwrap().confirmed_llm_seats() == Some(llm) {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(game.lock().unwrap().confirmed_llm_seats(), Some(llm));

    (stand, game, service)
}

fn replay_janitor(
    journal: crate::agent_replay::ReplayJournal,
    cooperative: bool,
) -> (Stand, Arc<Mutex<AgentGame>>) {
    let jobs: BTreeMap<_, _> = journal
        .llm_jobs()
        .into_iter()
        .map(|job| (job.seat, job.job))
        .collect();
    assert_eq!(jobs, janitor_jobs(cooperative));
    let llm = journal.layout().llm;
    let mut stand = Stand::new(EXPANDED);
    let mut seats = AgentRound::new(journal.layout(), Box::new(StationPlacement), true, false)
        .with_llm_jobs(jobs);
    seats.set(&mut stand.runtime, true, Some(llm)).unwrap();
    let config = journal.config();
    let game = AgentGame::open(
        None,
        janitor_settings(&stand, llm),
        Some(Recording::new(config, None, Some(journal))),
    )
    .unwrap();
    assert!(game.bridge.is_none());
    let replay = install_gateway(&mut stand, game);
    (stand, replay)
}

#[test]
fn recorded_janitor_spill_replays_without_service() {
    let output = std::env::var_os("CRUCIBLE_JANITOR_REPLAY_OUTPUT");
    let path = output.as_ref().map(PathBuf::from).unwrap_or_else(|| {
        std::env::temp_dir().join(format!(
            "crucible-janitor-replay-{}-{}.json",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ))
    });
    assert!(!path.exists(), "replay path must be new");
    let (mut stand, game, mut service) = recording_janitor(&path, false);

    let (incident, puddle) = start_spill(&mut stand);
    let round_start = stand.runtime.world().current_tick().0;
    let actor = stand.body(&llm(1));
    let position = |stand: &Stand| {
        stand
            .runtime
            .world()
            .get::<Transform>(actor)
            .unwrap()
            .local_position()
    };
    let start = position(&stand);
    let puddle_net = stand.runtime.world().net_entity(puddle).unwrap().raw();
    let mut opened = false;
    let mut clean_id: Option<String> = None;
    let mut completed = false;
    for tick in 1..=5_000 {
        stand.runtime.tick();
        game.lock().unwrap().clock_offset = Duration::from_secs(tick / 30);
        while let Ok(message) = service.inbox.try_recv() {
            let ServerMessage::Offer {
                lease,
                observation,
                outcomes,
                actions,
                ..
            } = message
            else {
                continue;
            };
            if clean_id.as_ref().is_some_and(|id| {
                outcomes
                    .iter()
                    .any(|update| &update.id == id && update.outcome == DecisionOutcome::Completed)
            }) {
                completed = true;
                break;
            }
            let (name, arguments) = if !opened {
                opened = true;
                ("core.toggle_storage", json!({"slot":"back"}))
            } else if clean_id.is_none()
                && observation.entities.iter().any(|e| e.entity == puddle_net)
            {
                let Some(mop) = observation
                    .inventory
                    .storages
                    .iter()
                    .filter(|storage| storage.open)
                    .flat_map(|storage| &storage.items)
                    .find(|item| {
                        observation.entities.iter().any(|e| {
                            e.entity == item.entity && e.prototype.as_deref() == Some("MopItem")
                        })
                    })
                else {
                    continue;
                };
                assert!(
                    actions
                        .iter()
                        .any(|action| action.name == "station.clean_spill")
                );
                clean_id = Some(lease.decision_id.clone());
                (
                    "station.clean_spill",
                    json!({"puddle":puddle_net,"mop":mop.entity}),
                )
            } else {
                continue;
            };
            service.send(&ClientMessage::Decision {
                offer_id: lease.offer_id,
                decision_id: lease.decision_id,
                request: ActionRequest {
                    name: name.into(),
                    arguments: serde_json::from_value(arguments).unwrap(),
                },
            });
        }
        if completed {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(completed, "the recorded cleaning decision must complete");
    assert!((position(&stand) - start).length_squared() > 0.25);
    assert!(!stand.runtime.world().exists(puddle));
    assert_eq!(
        incidents(stand.runtime.world())[incident].state,
        IncidentState::Resolved
    );
    for _ in 0..5 {
        stand.runtime.tick();
    }
    finish_recorded_round(&mut stand, &game);
    let duration = stand.runtime.world().current_tick().0 - round_start;
    let journal = crate::agent_replay::ReplayJournal::load(&path).unwrap();
    drop(service);
    drop(stand);
    drop(game);

    let (mut stand, replay) = replay_janitor(journal, false);
    let (incident, puddle) = start_spill(&mut stand);
    assert_ne!(stand.runtime.world().current_tick().0, round_start);
    for _ in 0..duration - 1 {
        stand.runtime.tick();
    }
    assert!(!stand.runtime.world().exists(puddle));
    assert_eq!(
        incidents(stand.runtime.world())[incident].state,
        IncidentState::Resolved
    );
    finish_recorded_round(&mut stand, &replay);
    if output.is_none() {
        fs::remove_file(path).unwrap();
    }
}

type Cell = (i32, i32);

fn start_natural_round(stand: &mut Stand) {
    stand
        .world()
        .insert_resource(crucible_loop::SimRng::new(JANITOR_REPLAY_SEED));
    stand.start();
    let user = llm(1);
    assert_eq!(stand.job(&user).as_deref(), Some("Janitor"));
    let actor = stand.body(&user);
    let (x, y) = cell_at(janitor_position(stand));
    let spawn = Vector2i::new(x, y);
    assert_eq!(room_at(stand.runtime.world(), spawn), Some("janitor"));

    for room in ["cargo", "chemistry"] {
        assert!(
            ext_station::expanded::find_route(stand.world(), actor, spawn, room, &BTreeSet::new(),)
                .is_none(),
            "Janitor has an unexpected authorized route to {room}"
        );
    }
}

fn advance_natural_round(stand: &mut Stand, elapsed: u32, spill: &mut Option<(usize, EntityUid)>) {
    stand.runtime.tick();
    if elapsed == CARGO_SPILL_TICK {
        *spill = Some(authored_cargo_spill(stand));
    }
}

fn announced_cargo_spill(view: &ObservationDto) -> bool {
    view.chat.iter().any(|message| {
        message.kind == crucible_agent_gateway::service_protocol::ChatKind::Announcement
            && message
                .text
                .starts_with("Toxic chemical spill in Cargo bay.")
    })
}

fn note_first_offer(first: &mut Option<u32>, started: u32, lease: &Lease, view: &ObservationDto) {
    if first.is_none() {
        let elapsed = lease.observed_tick.saturating_sub(started);
        *first = Some(elapsed);
        let spill = announced_cargo_spill(view);
        println!(
            "Janitor fixture first offer: seat={}, tick={elapsed}, position={:?}, tiles={}, spill={spill}",
            lease.seat,
            view.position,
            view.tiles.len()
        );
        assert!(elapsed < CARGO_SPILL_TICK && !spill);
    }
}

fn janitor_position(stand: &Stand) -> [f32; 2] {
    let actor = stand.body(&llm(1));
    let p = stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .local_position();
    [p.x, p.y]
}

/// One authored itinerary derived from the map's named rooms and two door cells.
fn cargo_route(map: &MapDto, access: &[String]) -> [Cell; 6] {
    let hallway = "hallway-ring";
    let door = |room: &str| {
        map.doors
            .iter()
            .find(|door| {
                door.rooms.iter().any(|name| name == room)
                    && door.rooms.iter().any(|name| name == hallway)
            })
            .unwrap()
    };
    let permitted = |door: &crucible_agent_gateway::service_protocol::MapDoorDto| {
        door.access.is_empty()
            || door
                .access
                .iter()
                .any(|required| required.iter().all(|tag| access.contains(tag)))
    };
    let home = door("janitor");
    let cargo = door("cargo");
    assert!(permitted(home));
    assert!(!permitted(cargo));

    let [home_x, home_y] = home.cell;
    let [cargo_x, cargo_y] = cargo.cell;
    let exit = (home_x + 1, home_y);
    let approach = (cargo_x, cargo_y + 1);
    let lane = map
        .rooms
        .iter()
        .find(|room| {
            room.id == hallway
                && (room.min[0]..=room.max[0]).contains(&approach.0)
                && (room.min[1]..=room.max[1]).contains(&approach.1)
        })
        .unwrap()
        .max[1];
    [
        (home_x, home_y),
        exit,
        (exit.0, lane),
        (cargo_x, lane),
        approach,
        (cargo_x, cargo_y),
    ]
}

fn visible_step(observation: &ObservationDto, map: &MapDto, from: Cell, to: Cell) -> Option<Cell> {
    let prompt = Prompt::of(observation, map);
    let open_for_motion = |cell| {
        prompt.cells.contains(&cell)
            || prompt.entities.iter().any(|entity| {
                entity.grid == observation.grid
                    && entity.position.map(cell_at) == Some(cell)
                    && entity.door.is_some_and(|door| !door.locked)
            })
    };
    assert!(
        from.0 == to.0 || from.1 == to.1,
        "route segment from {from:?} to {to:?}"
    );
    let direction = ((to.0 - from.0).signum(), (to.1 - from.1).signum());
    let mut end = from;
    while end != to {
        let next = (end.0 + direction.0, end.1 + direction.1);
        if !open_for_motion(next) {
            break;
        }
        end = next;
    }
    (end != from).then_some(end)
}

fn assert_cargo_door_barrier(stand: &mut Stand, gate: Cell, incident: usize, puddle: EntityUid) {
    let position = janitor_position(stand);
    assert_eq!(cell_at(position), (gate.0, gate.1 + 1), "{position:?}");
    let actor = stand.body(&llm(1));
    let door = ext_station::expanded::interior_doors(stand.runtime.world())
        .into_iter()
        .find(|(cell, _)| (cell.x, cell.y) == gate)
        .unwrap()
        .1;
    assert!(!crucible_access::check_access(stand.world(), actor, door));
    assert!(
        !stand
            .runtime
            .world()
            .get::<crucible_access::AccessDoor>(door)
            .unwrap()
            .is_open()
    );
    assert!(stand.runtime.world().exists(puddle));
    assert_eq!(
        incidents(stand.runtime.world())[incident].state,
        IncidentState::Active
    );
}

#[test]
fn recorded_janitor_natural_route_replays_cargo_access_barrier() {
    let output = std::env::var_os("CRUCIBLE_JANITOR_ROUTE_REPLAY_OUTPUT");
    let path = output.as_ref().map(PathBuf::from).unwrap_or_else(|| {
        std::env::temp_dir().join(format!(
            "crucible-janitor-route-{}-{}.json",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ))
    });
    assert!(!path.exists(), "replay path must be new");

    let (mut stand, game, mut service) = recording_janitor(&path, false);
    start_natural_round(&mut stand);
    let round_start = stand.runtime.world().current_tick().0;
    let start = janitor_position(&stand);
    let mut spill = None;
    let mut first_offer = None;
    let mut route: Option<[Cell; 6]> = None;
    let mut index = 0;
    let mut pending: Option<(String, Option<Cell>)> = None;
    let mut moves = Vec::new();
    let mut stopped = None;
    for tick in 1..=6_000 {
        advance_natural_round(&mut stand, tick, &mut spill);
        game.lock().unwrap().clock_offset = Duration::from_secs(u64::from(tick / 30));
        while let Ok(message) = service.inbox.try_recv() {
            let ServerMessage::Offer {
                lease,
                map,
                persona,
                observation,
                outcomes,
                ..
            } = message
            else {
                continue;
            };
            note_first_offer(&mut first_offer, round_start, &lease, &observation);
            if let Some((id, cell)) = &pending {
                let Some(update) = outcomes.iter().find(|update| {
                    &update.id == id && update.outcome != DecisionOutcome::InProgress
                }) else {
                    continue;
                };
                if let Some(cell) = *cell {
                    let gate = route.unwrap()[5];
                    moves.push((cell, update.outcome));
                    if cell == gate {
                        assert_eq!(
                            update.outcome,
                            DecisionOutcome::Interrupted(DecisionInterruption::PathBlocked),
                            "Cargo threshold {gate:?}: {moves:?}"
                        );
                        stopped = Some(gate);
                        break;
                    }
                    assert_eq!(update.outcome, DecisionOutcome::Completed, "{moves:?}");
                }
            }

            assert!(
                !observation
                    .entities
                    .iter()
                    .any(|shown| { shown.prototype.as_deref() == Some("PuddleSmear") }),
                "the closed Cargo bay exposed the puddle"
            );
            let map = map.as_deref().expect("public StationExpanded map");
            if route.is_none() && announced_cargo_spill(&observation) {
                println!("Janitor observed the Cargo Spill at tick {tick}");
                let persona = persona.as_deref().expect("Janitor persona");
                assert_eq!(persona.job, "Janitor");
                route = Some(cargo_route(map, &persona.access));
            }
            let waypoint = route.and_then(|route| {
                let from = cell_at(observation.position.expect("controlled body position"));
                while route.get(index) == Some(&from) {
                    index += 1;
                }
                let target = *route
                    .get(index)
                    .expect("the Janitor entered the restricted Cargo bay");
                visible_step(&observation, map, from, target)
            });
            let (name, arguments) = if let Some((x, y)) = waypoint {
                (
                    "core.move_to",
                    json!({"position": [x as f32 + 0.5, y as f32 + 0.5]}),
                )
            } else {
                ("core.wait", json!({"ticks": 1}))
            };
            pending = Some((lease.decision_id.clone(), waypoint));
            service.send(&ClientMessage::Decision {
                offer_id: lease.offer_id,
                decision_id: lease.decision_id,
                request: ActionRequest {
                    name: name.into(),
                    arguments: serde_json::from_value(arguments).unwrap(),
                },
            });
        }
        if stopped.is_some() {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    let gate = stopped.unwrap_or_else(|| panic!(
        "natural route did not reach Cargo threshold: first_offer={first_offer:?}, route={route:?}, index={index}, moves={moves:?}, at={:?}",
        janitor_position(&stand)
    ));
    assert!(moves.len() >= 5, "{moves:?}");
    let end = janitor_position(&stand);
    assert!((Vec2::new(end[0], end[1]) - Vec2::new(start[0], start[1])).length_squared() > 100.0);
    let (incident, puddle) = spill.expect("scheduled Cargo Spill");
    assert_cargo_door_barrier(&mut stand, gate, incident, puddle);
    println!("Janitor route from {start:?} to {end:?}, Cargo gate {gate:?}: {moves:?}");
    finish_recorded_round(&mut stand, &game);
    let duration = stand.runtime.world().current_tick().0 - round_start;
    let journal = crate::agent_replay::ReplayJournal::load(&path).unwrap();
    drop(service);
    drop(stand);
    drop(game);

    let (mut stand, replay) = replay_janitor(journal, false);
    start_natural_round(&mut stand);
    assert_eq!(janitor_position(&stand), start);
    assert_ne!(stand.runtime.world().current_tick().0, round_start);
    let mut replayed_spill = None;
    for tick in 1..duration {
        advance_natural_round(&mut stand, tick, &mut replayed_spill);
    }
    let (incident, puddle) = replayed_spill.expect("scheduled Cargo Spill on replay");
    assert_eq!(janitor_position(&stand), end);
    assert_cargo_door_barrier(&mut stand, gate, incident, puddle);
    finish_recorded_round(&mut stand, &replay);
    if output.is_none() {
        fs::remove_file(path).unwrap();
    }
}

fn public_cargo_gate(map: &MapDto) -> Cell {
    let [x, y] = map
        .doors
        .iter()
        .find(|door| {
            door.rooms.iter().any(|room| room == "cargo")
                && door.rooms.iter().any(|room| room == "hallway-ring")
        })
        .expect("public Cargo doorway")
        .cell;
    (x, y)
}

fn seen_cargo_door(view: &ObservationDto, gate: Cell) -> Option<&EntityDto> {
    view.entities.iter().find(|entity| {
        entity.grid == view.grid
            && entity.door.is_some()
            && entity.position.map(cell_at) == Some(gate)
    })
}

fn send_leg(service: &mut Service, lease: Lease, name: &str, arguments: Value) {
    service.send(&ClientMessage::Decision {
        offer_id: lease.offer_id,
        decision_id: lease.decision_id,
        request: ActionRequest {
            name: name.into(),
            arguments: serde_json::from_value(arguments).unwrap(),
        },
    });
}

fn send_wait(service: &mut Service, lease: Lease) {
    send_leg(service, lease, "core.wait", json!({"ticks": 1}));
}

fn cell_center((x, y): Cell) -> [f32; 2] {
    [x as f32 + 0.5, y as f32 + 0.5]
}

fn cargo_inside_approach(view: &ObservationDto, map: &MapDto, gate: Cell) -> Option<[f32; 2]> {
    let from = cell_at(view.position?);
    let side = (gate.0 + 1, gate.1 - 1);
    let goal = if from.0 == side.0 {
        side
    } else {
        (side.0, from.1)
    };
    let step = if from == side && view.has_tile(side.0, side.1) {
        Some(side)
    } else {
        visible_step(view, map, from, goal)
    };
    step.map(|step| {
        if step == side {
            // Leave the entry lane clear while keeping sight of the doorway from Cargo.
            [side.0 as f32 + 0.25, side.1 as f32 + 0.5]
        } else {
            cell_center(step)
        }
    })
}

fn approach_inside_cargo(view: &ObservationDto, map: &MapDto, from: Cell) -> Option<Cell> {
    let room = map.rooms.iter().find(|room| room.id == "cargo")?;
    let center = (
        (room.min[0] + room.max[0]) / 2,
        (room.min[1] + room.max[1]) / 2,
    );
    let goal = if from.0 == center.0 {
        center
    } else {
        (center.0, from.1)
    };
    visible_step(view, map, from, goal)
}

fn start_cooperative_round(stand: &mut Stand) {
    start_natural_round(stand);
    let helper = llm(2);
    assert_eq!(stand.job(&helper).as_deref(), Some("CargoTechnician"));
    let position = stand
        .runtime
        .world()
        .get::<Transform>(stand.body(&helper))
        .unwrap()
        .local_position();
    let cell = Vector2i::new(position.x.floor() as i32, position.y.floor() as i32);
    assert_eq!(room_at(stand.runtime.world(), cell), Some("cargo"));
}

struct HeldDoorOffer {
    lease: Lease,
    target: u32,
    renew_at: u32,
}

struct JanitorDoorOffer {
    lease: Lease,
    open_from: u32,
    renew_at: u32,
}

fn handoff_renew_at(now: u32, lease: &Lease) -> u32 {
    // The gateway's real clock advances alongside the fixture's simulated clock.
    let ticks = u32::try_from(lease.expires_in_ms.saturating_sub(3_500) * 30 / 1000).unwrap();
    now.saturating_add(ticks)
}

#[derive(Debug, Default, PartialEq, Eq)]
struct PassageTicks {
    opened: Option<u32>,
    entered: Option<u32>,
}

impl PassageTicks {
    fn sample(&mut self, stand: &Stand, gate: Cell, start: u32) {
        let world = stand.runtime.world();
        let relative = world.current_tick().0 - start;
        if self.opened.is_none() {
            let door = ext_station::expanded::interior_doors(world)
                .into_iter()
                .find(|(cell, _)| (cell.x, cell.y) == gate)
                .unwrap()
                .1;
            if world
                .get::<crucible_access::AccessDoor>(door)
                .unwrap()
                .is_open()
            {
                self.opened = Some(relative);
            }
        }
        if self.entered.is_none() && cell_at(janitor_position(stand)).1 < gate.1 {
            self.entered = Some(relative);
        }
    }
}

#[test]
fn recorded_janitor_cargo_handoff_cleans_and_replays() {
    recorded_janitor_cargo_handoff(CargoHandoff::CrossInTime);
}

#[test]
fn recorded_janitor_late_cargo_handoff_is_blocked_and_replays() {
    recorded_janitor_cargo_handoff(CargoHandoff::MissWindow);
}

#[test]
fn recorded_janitor_unauthorized_use_stays_blocked_and_replays() {
    recorded_janitor_cargo_handoff(CargoHandoff::UnauthorizedJanitor);
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CargoHandoff {
    CrossInTime,
    MissWindow,
    UnauthorizedJanitor,
}

fn assert_handoff_spill(
    handoff: CargoHandoff,
    stand: &mut Stand,
    gate: Cell,
    incident: usize,
    puddle: EntityUid,
) {
    match handoff {
        CargoHandoff::CrossInTime => {
            assert!(!stand.runtime.world().exists(puddle));
            assert_eq!(
                incidents(stand.runtime.world())[incident].state,
                IncidentState::Resolved
            );
        }
        CargoHandoff::MissWindow | CargoHandoff::UnauthorizedJanitor => {
            assert_cargo_door_barrier(stand, gate, incident, puddle)
        }
    }
}

fn recorded_janitor_cargo_handoff(handoff: CargoHandoff) {
    let output = std::env::var_os(match handoff {
        CargoHandoff::CrossInTime => "CRUCIBLE_JANITOR_COOP_REPLAY_OUTPUT",
        CargoHandoff::MissWindow => "CRUCIBLE_JANITOR_LATE_REPLAY_OUTPUT",
        CargoHandoff::UnauthorizedJanitor => "CRUCIBLE_JANITOR_UNAUTHORIZED_REPLAY_OUTPUT",
    });
    let path = output.as_ref().map(PathBuf::from).unwrap_or_else(|| {
        std::env::temp_dir().join(format!(
            "crucible-janitor-coop-{}-{}.json",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ))
    });
    assert!(!path.exists(), "replay path must be new");
    let (mut stand, game, mut service) = recording_janitor(&path, true);
    start_cooperative_round(&mut stand);
    let started = stand.runtime.world().current_tick().0;
    let interval_ticks = game.lock().unwrap().offer_interval_seconds() * 30;
    let mut spill = None;
    let mut first_offers = [None; 2];
    let mut heard = [false; 2];
    let mut route_index = 0;
    let mut gate = None;
    let mut open_storage = false;
    let mut helper = None::<HeldDoorOffer>;
    let mut hall_offer = None::<JanitorDoorOffer>;
    let mut applied = None;
    let mut opener_id = None::<String>;
    let mut release_after = None;
    let mut helper_position = None;
    let mut helper_step = None::<(String, [f32; 2])>;
    let mut crossing = None;
    let mut skipped_open_offer = None;
    let mut closed_offer = None;
    let mut cleaning = None::<String>;
    let mut unauthorized_use = None::<String>;
    let mut unauthorized_sent_tick = None::<u32>;
    let mut unauthorized_dispatched = false;
    let mut completed = false;
    let mut evidence = PassageTicks::default();

    for tick in 1..=interval_ticks * 32 {
        advance_natural_round(&mut stand, tick, &mut spill);
        game.lock().unwrap().clock_offset = Duration::from_secs(u64::from(tick / 30));
        let now = stand.runtime.world().current_tick().0;
        if let Some(gate) = gate {
            evidence.sample(&stand, gate, started);
        }
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::Result {
                decision_id,
                outcome,
                ..
            } = &message
                && unauthorized_use.as_ref() == Some(decision_id)
            {
                assert!(
                    accepted(*outcome),
                    "ordinary Use was not dispatched: {outcome:?}"
                );
                unauthorized_dispatched = true;
            }
            if let ServerMessage::Result {
                decision_id,
                outcome,
                ..
            } = &message
                && opener_id.as_ref() == Some(decision_id)
            {
                assert!(
                    accepted(*outcome),
                    "authorized helper input failed: {outcome:?}"
                );
                // Ordinary Use is queued through the controller and input phase. Keep the
                // hall offer briefly so its replacement can observe the changed door state.
                release_after = Some(now + 4);
            }
            let ServerMessage::Offer {
                lease,
                map,
                persona,
                observation,
                outcomes,
                actions,
                ..
            } = message
            else {
                continue;
            };
            let seat = usize::from(lease.seat) - 1;
            assert!(seat < 2);
            note_first_offer(&mut first_offers[seat], started, &lease, &observation);
            if !heard[seat] && announced_cargo_spill(&observation) {
                heard[seat] = true;
                println!(
                    "Seat {} observed the Cargo Spill at tick {tick}",
                    lease.seat
                );
            }
            if !heard[seat] {
                send_wait(&mut service, lease);
                continue;
            }
            let map = map.as_deref().expect("public StationExpanded map");
            let doorway = public_cargo_gate(map);
            assert_eq!(*gate.get_or_insert(doorway), doorway);
            let persona = persona.as_deref().expect("admitted role persona");
            let from = cell_at(observation.position.expect("controlled body position"));

            if seat == 1 {
                assert_eq!(persona.job, "CargoTechnician");
                assert!(persona.access.iter().any(|tag| tag == "Cargo"));
                if handoff == CargoHandoff::UnauthorizedJanitor {
                    // A second normally admitted agent exists but never opens the gate.
                    send_wait(&mut service, lease);
                    continue;
                }
                helper_position = observation.position;
                if let Some((id, position)) = &helper_step {
                    let outcome = outcomes
                        .iter()
                        .find(|update| &update.id == id)
                        .map(|update| update.outcome);
                    assert_eq!(
                        outcome,
                        Some(DecisionOutcome::Completed),
                        "CargoTechnician approach to {position:?}, observed {helper_position:?}"
                    );
                    helper_step = None;
                }
                if applied.is_some() {
                    send_wait(&mut service, lease);
                } else if from == (doorway.0 + 1, doorway.1 - 1)
                    && let Some(door) = seen_cargo_door(&observation, doorway)
                    && door
                        .door
                        .is_some_and(|door| door.powered && !door.locked && !door.open)
                {
                    let renew_at = handoff_renew_at(now, &lease);
                    println!(
                        "CargoTechnician ready at tick {tick}, position={helper_position:?}, renew at {}",
                        renew_at - started
                    );
                    helper = Some(HeldDoorOffer {
                        lease,
                        target: door.entity,
                        renew_at,
                    });
                } else if let Some(position) = cargo_inside_approach(&observation, map, doorway) {
                    helper_step = Some((lease.decision_id.clone(), position));
                    println!(
                        "CargoTechnician approach at tick {tick}, from={helper_position:?}, to={position:?}"
                    );
                    send_leg(
                        &mut service,
                        lease,
                        "core.move_to",
                        json!({"position": position}),
                    );
                } else {
                    println!(
                        "CargoTechnician waiting at tick {tick}, position={helper_position:?}"
                    );
                    send_wait(&mut service, lease);
                }
                continue;
            }

            assert_eq!(persona.job, "Janitor");
            if handoff == CargoHandoff::UnauthorizedJanitor
                && route_index >= 5
                && from.1 >= doorway.1
            {
                let door = seen_cargo_door(&observation, doorway)
                    .expect("visible Cargo door on unauthorized approach");
                let state = door.door.expect("door state");
                assert!(state.powered && !state.locked && !state.open);
                if unauthorized_use.is_none() {
                    begin_door_denial_observation(&mut stand, doorway);
                    unauthorized_sent_tick = Some(now - started);
                    unauthorized_use = Some(lease.decision_id.clone());
                    send_leg(
                        &mut service,
                        lease,
                        "core.interact",
                        json!({"target":door.entity}),
                    );
                    continue;
                }
                if !unauthorized_dispatched {
                    send_wait(&mut service, lease);
                    continue;
                }
                if let Some(id) = &crossing {
                    if let Some(result) = outcomes.iter().find(|update| {
                        &update.id == id && update.outcome != DecisionOutcome::InProgress
                    }) {
                        assert_eq!(
                            result.outcome,
                            DecisionOutcome::Interrupted(DecisionInterruption::PathBlocked)
                        );
                        completed = true;
                        break;
                    }
                    continue;
                }
                assert_eq!(
                    visible_step(&observation, map, from, doorway),
                    Some(doorway)
                );
                crossing = Some(lease.decision_id.clone());
                send_leg(
                    &mut service,
                    lease,
                    "core.move_to",
                    json!({"position":cell_center(doorway)}),
                );
                continue;
            }
            if let Some(open_seen) = skipped_open_offer {
                assert_eq!(from, (doorway.0, doorway.1 + 1));
                if let Some(id) = &crossing {
                    if let Some(result) = outcomes.iter().find(|update| {
                        &update.id == id && update.outcome != DecisionOutcome::InProgress
                    }) {
                        assert_eq!(
                            result.outcome,
                            DecisionOutcome::Interrupted(DecisionInterruption::PathBlocked)
                        );
                        completed = true;
                        break;
                    }
                    continue;
                }
                let door = seen_cargo_door(&observation, doorway)
                    .and_then(|shown| shown.door)
                    .expect("visible Cargo door after the skipped open offer");
                let observed = lease.observed_tick - started;
                assert!(observed > open_seen && !door.open && door.powered && !door.locked);
                assert_eq!(
                    visible_step(&observation, map, from, doorway),
                    Some(doorway)
                );
                closed_offer = Some(observed);
                crossing = Some(lease.decision_id.clone());
                send_leg(
                    &mut service,
                    lease,
                    "core.move_to",
                    json!({"position": cell_center(doorway)}),
                );
                continue;
            }
            if let Some(id) = &cleaning {
                if let Some(result) = outcomes.iter().find(|update| {
                    &update.id == id && update.outcome != DecisionOutcome::InProgress
                }) {
                    assert_eq!(result.outcome, DecisionOutcome::Completed, "mop receipt");
                    completed = true;
                    break;
                }
                continue;
            }
            if !open_storage {
                send_leg(
                    &mut service,
                    lease,
                    "core.toggle_storage",
                    json!({"slot": "back"}),
                );
                open_storage = true;
                continue;
            }
            let route = cargo_route(map, &persona.access);
            while route_index < 5 && route[route_index] == from {
                route_index += 1;
            }
            if route_index < 5 {
                let step = visible_step(&observation, map, from, route[route_index])
                    .unwrap_or_else(|| {
                        panic!(
                            "no observed Janitor route {from:?} -> {:?}",
                            route[route_index]
                        )
                    });
                send_leg(
                    &mut service,
                    lease,
                    "core.move_to",
                    json!({"position": cell_center(step)}),
                );
                continue;
            }

            if from.1 >= doorway.1 {
                if let Some(door) = seen_cargo_door(&observation, doorway)
                    && door.door.is_some_and(|door| door.open)
                {
                    assert!(
                        applied.is_some(),
                        "Cargo gate opened without the helper handoff"
                    );
                    if handoff == CargoHandoff::MissWindow {
                        // The next ordinary Offer is paced beyond the airlock's open window.
                        skipped_open_offer = Some(lease.observed_tick - started);
                        send_wait(&mut service, lease);
                        continue;
                    }
                    let landing = (doorway.0, doorway.1 - 1);
                    assert_eq!(
                        visible_step(&observation, map, from, landing),
                        Some(landing)
                    );
                    crossing = Some(lease.decision_id.clone());
                    send_leg(
                        &mut service,
                        lease,
                        "core.move_to",
                        json!({"position": cell_center(landing)}),
                    );
                } else {
                    if let Some(id) = &crossing {
                        panic!(
                            "open-door crossing did not enter Cargo: {id} {outcomes:?} at {from:?}"
                        );
                    }
                    assert!(
                        applied.is_none(),
                        "fresh Janitor offer still shows Cargo closed at tick {tick}"
                    );
                    let renew_at = handoff_renew_at(now, &lease);
                    // Receipt is an upper bound on when the gateway created this offer.
                    // Reserve the last two seconds before the next eligible offer for Use.
                    let open_from = now + interval_ticks.saturating_sub(60);
                    println!(
                        "Janitor at Cargo at tick {tick}, handoff from {}, renew at {}",
                        open_from - started,
                        renew_at - started
                    );
                    hall_offer = Some(JanitorDoorOffer {
                        lease,
                        open_from,
                        renew_at,
                    });
                }
                continue;
            }

            let puddle = observation.entities.iter().find(|entity| {
                entity.grid == observation.grid
                    && entity.prototype.as_deref() == Some("PuddleSmear")
            });
            if let Some(puddle) = puddle {
                let [x, y] = observation.position.unwrap();
                let [puddle_x, puddle_y] = puddle.position.expect("visible puddle position");
                if (x - puddle_x).hypot(y - puddle_y) > 1.35 {
                    let (spill_x, spill_y) = cell_at([puddle_x, puddle_y]);
                    let target = if from.1 != spill_y {
                        (from.0, spill_y)
                    } else {
                        (spill_x, from.1)
                    };
                    let step = visible_step(&observation, map, from, target)
                        .or((from == target && observation.has_tile(from.0, from.1))
                            .then_some(from))
                        .expect("visible approach to the spill within mop reach");
                    send_leg(
                        &mut service,
                        lease,
                        "core.move_to",
                        json!({"position": cell_center(step)}),
                    );
                    continue;
                }
                let mop = observation
                    .inventory
                    .storages
                    .iter()
                    .filter(|storage| storage.open)
                    .flat_map(|storage| &storage.items)
                    .find(|item| {
                        observation.entities.iter().any(|entity| {
                            entity.entity == item.entity
                                && entity.prototype.as_deref() == Some("MopItem")
                        })
                    })
                    .expect("visible own mop");
                assert!(
                    actions
                        .iter()
                        .any(|action| action.name == "station.clean_spill")
                );
                assert!(
                    crossing.is_some(),
                    "Janitor entered without a visible open-door crossing"
                );
                cleaning = Some(lease.decision_id.clone());
                send_leg(
                    &mut service,
                    lease,
                    "station.clean_spill",
                    json!({"puddle": puddle.entity, "mop": mop.entity}),
                );
            } else if let Some(step) = approach_inside_cargo(&observation, map, from) {
                send_leg(
                    &mut service,
                    lease,
                    "core.move_to",
                    json!({"position": cell_center(step)}),
                );
            } else {
                send_wait(&mut service, lease);
            }
        }
        if completed {
            break;
        }
        if let Some(offer) = helper.take() {
            if now >= offer.renew_at {
                send_wait(&mut service, offer.lease);
            } else if hall_offer
                .as_ref()
                .is_some_and(|hall| now >= hall.open_from && now + 15 < hall.renew_at)
            {
                applied = Some(now - started);
                opener_id = Some(offer.lease.decision_id.clone());
                send_leg(
                    &mut service,
                    offer.lease,
                    "core.interact",
                    json!({"target": offer.target}),
                );
            } else {
                helper = Some(offer);
            }
        }
        if let Some(hall) = hall_offer.take() {
            if release_after.is_some_and(|release| now >= release) {
                send_wait(&mut service, hall.lease);
            } else if now >= hall.renew_at {
                assert!(
                    applied.is_none(),
                    "Cargo Use did not return before the Janitor lease had to be renewed"
                );
                send_wait(&mut service, hall.lease);
            } else {
                hall_offer = Some(hall);
            }
        }
        thread::sleep(Duration::from_millis(1));
    }

    assert!(
        completed,
        "handoff failed: first_offers={first_offers:?}, heard={heard:?}, route={route_index}, helper_position={helper_position:?}, helper_sent={applied:?}, {evidence:?}, crossing={crossing:?}, cleaning={cleaning:?}, at={:?}",
        janitor_position(&stand)
    );
    let gate = gate.unwrap();
    let end = janitor_position(&stand);
    match handoff {
        CargoHandoff::CrossInTime => {
            assert!(release_after.is_some(), "missing authorized helper result");
            let opened = evidence.opened.unwrap();
            assert!(applied.unwrap() <= opened);
            let entered = evidence.entered.unwrap();
            assert!(opened < entered && entered - opened < 5 * 30);
            println!(
                "Janitor Cargo handoff sent={applied:?} opened={opened} entered={entered} end={end:?}"
            );
        }
        CargoHandoff::MissWindow => {
            assert!(release_after.is_some(), "missing authorized helper result");
            let opened = evidence.opened.unwrap();
            assert!(applied.unwrap() <= opened);
            let open_seen = skipped_open_offer.unwrap();
            let closed_seen = closed_offer.unwrap();
            assert!((opened..opened + 5 * 30).contains(&open_seen));
            assert!(closed_seen >= opened + 5 * 30);
            assert!(evidence.entered.is_none() && cleaning.is_none());
            println!(
                "Janitor Cargo handoff opened={opened}, skipped offer={open_seen}, PathBlocked after closed offer={closed_seen}, end={end:?}"
            );
        }
        CargoHandoff::UnauthorizedJanitor => {
            assert!(unauthorized_use.is_some() && unauthorized_dispatched);
            assert!(crossing.is_some() && cleaning.is_none());
            assert!(evidence.opened.is_none() && evidence.entered.is_none());
            assert!(applied.is_none() && opener_id.is_none());
        }
    }
    let (incident, puddle) = spill.expect("scheduled Cargo Spill");
    assert_handoff_spill(handoff, &mut stand, gate, incident, puddle);
    if handoff == CargoHandoff::UnauthorizedJanitor {
        assert_recorded_door_denial(&stand, gate);
        let (_, target) = denial_participants(&stand, gate);
        let other_actor = stand.body(&llm(2));
        assert!(
            ext_station::observed_door_access_denial(stand.runtime.world(), other_actor, target)
                .is_none()
        );
    }
    finish_recorded_round(&mut stand, &game);
    let duration = stand.runtime.world().current_tick().0 - started;
    let journal = crate::agent_replay::ReplayJournal::load(&path).unwrap();
    drop(service);
    drop(stand);
    drop(game);

    let (mut stand, replay) = replay_janitor(journal, true);
    start_cooperative_round(&mut stand);
    let restarted = stand.runtime.world().current_tick().0;
    assert_ne!(restarted, started);
    let mut replayed = PassageTicks::default();
    let mut replayed_spill = None;
    for tick in 1..duration {
        if handoff == CargoHandoff::UnauthorizedJanitor && unauthorized_sent_tick == Some(tick - 1)
        {
            begin_door_denial_observation(&mut stand, gate);
        }
        advance_natural_round(&mut stand, tick, &mut replayed_spill);
        replayed.sample(&stand, gate, restarted);
    }
    assert_eq!(replayed, evidence);
    assert_eq!(janitor_position(&stand), end);
    let (incident, puddle) = replayed_spill.expect("scheduled Cargo Spill on replay");
    assert_handoff_spill(handoff, &mut stand, gate, incident, puddle);
    if handoff == CargoHandoff::UnauthorizedJanitor {
        assert_recorded_door_denial(&stand, gate);
    }
    finish_recorded_round(&mut stand, &replay);
    if output.is_none() {
        fs::remove_file(path).unwrap();
    }
}
