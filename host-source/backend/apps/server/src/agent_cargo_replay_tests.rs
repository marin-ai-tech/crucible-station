//! Diagnostic closed-round Cargo record/replay without humans or a live model.
use super::*;
use crate::agent_seats::AgentSeat;
use crucible_ecs::EntityUid;
use crucible_ext::SpawnExt;
use std::path::{Path, PathBuf};

fn place_fixture(stand: &mut Stand) -> (EntityUid, EntityUid, EntityUid) {
    let actor = stand.body(&llm(1));
    let recipient_user = AgentSeat::scripted(0).user();
    let recipient = stand.body(&recipient_user);
    stand.place(&llm(1), Vec2::new(18.5, 8.5));
    stand.place(&recipient_user, Vec2::new(20.5, 8.5));
    let grid = stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .parent()
        .unwrap();
    let item = stand.world().spawn_prototype("SheetSteel10").unwrap();
    crucible_map::place(stand.world(), item, Some(grid), Vec2::new(19.5, 8.5), 0.0).unwrap();
    (actor, recipient, item)
}

#[test]
fn explicit_cargo_job_records_and_replays_delivery() {
    let path = std::env::temp_dir().join(format!(
        "crucible-cargo-replay-{}-{}.json",
        std::process::id(),
        NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    let layout = SeatLayout {
        llm: 1,
        scripted: 1,
    };
    let jobs = BTreeMap::from([(1, "CargoTechnician".to_owned())]);
    let mut stand = Stand::new(EXPANDED);
    let mut seats = AgentRound::new(layout, Box::new(StationPlacement), true, false)
        .with_llm_jobs(jobs.clone());
    seats.set(&mut stand.runtime, true, Some(1)).unwrap();
    let token = TokenFile::new();
    let settings = AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: EXPANDED.into(),
        requested_llm: 1,
        round_seconds: 900,
        offers_per_seat: None,
        seed: 7,
    };
    let recording = Recording::new(
        ReplayConfig {
            seed: 7,
            tick_rate: 30,
            round_limit_ticks: 27_000,
        },
        Some(path.clone()),
        None,
    );
    let game = AgentGame::open(
        Some(((Ipv4Addr::LOCALHOST, 0).into(), token.0.as_path())),
        settings,
        Some(recording),
    )
    .unwrap();
    let address = game.bridge.as_ref().unwrap().local_addr();
    let game = Arc::new(Mutex::new(game));
    let phase = Arc::clone(&game);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            phase.lock().unwrap().tick(world)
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
    let started = stand.runtime.world().current_tick().0;
    let (actor, recipient, item) = place_fixture(&mut stand);
    let item_net = stand.runtime.world().net_entity(item).unwrap().raw();
    let recipient_net = stand.runtime.world().net_entity(recipient).unwrap().raw();
    let mut sent = false;
    let mut completed = false;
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
                if sent
                    && outcomes
                        .iter()
                        .any(|u| u.outcome == DecisionOutcome::Completed)
                {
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
        "recorded Cargo delivery did not complete"
    );
    assert_eq!(
        crucible_interaction::active_hand_item(stand.runtime.world(), actor),
        Ok(None)
    );
    for _ in 0..5 {
        stand.runtime.tick();
    }
    stand.runtime.rounds_mut().request_end("cargo replay");
    stand.runtime.tick();
    let duration = stand.runtime.world().current_tick().0 - started;
    game.lock()
        .unwrap()
        .finish_if_ready(stand.runtime.world(), stand.runtime.rounds())
        .unwrap();
    assert!(game.lock().unwrap().recording.as_ref().unwrap().finished);
    let journal = crate::agent_replay::ReplayJournal::load(&path).unwrap();
    assert_eq!(journal.llm_jobs().len(), 1);
    drop(service);
    drop(stand);
    drop(game);

    let mut stand = Stand::new(EXPANDED);
    let replay_jobs = journal
        .llm_jobs()
        .into_iter()
        .map(|choice| (choice.seat, choice.job))
        .collect();
    let mut seats = AgentRound::new(journal.layout(), Box::new(StationPlacement), true, false)
        .with_llm_jobs(replay_jobs);
    seats.set(&mut stand.runtime, true, Some(1)).unwrap();
    let settings = AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: EXPANDED.into(),
        requested_llm: 1,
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
    let phase = Arc::clone(&replay);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            phase.lock().unwrap().tick(world)
        });
    stand.start();
    assert_eq!(stand.job(&llm(1)).as_deref(), Some("CargoTechnician"));
    assert_ne!(
        stand.runtime.world().current_tick().0,
        started,
        "fixture must use different lobby durations"
    );
    let (actor, _, item) = place_fixture(&mut stand);
    for _ in 0..duration - 1 {
        stand.runtime.tick();
    }
    assert_eq!(
        crucible_interaction::active_hand_item(stand.runtime.world(), actor),
        Ok(None)
    );
    assert!(crucible_items::item_location(stand.runtime.world(), item).is_none());
    stand.runtime.rounds_mut().request_end("cargo replay");
    stand.runtime.tick();
    replay
        .lock()
        .unwrap()
        .finish_if_ready(stand.runtime.world(), stand.runtime.rounds())
        .unwrap();
    assert!(replay.lock().unwrap().recording.as_ref().unwrap().finished);
    std::fs::remove_file(path).unwrap();
}

/// Locate the single authored sheet in the admitted engineer's backpack. No entity is
/// created or moved by the test. The service must still discover it in its offer.
fn admitted_engineer_sheet(stand: &Stand, engineer: EntityUid) -> EntityUid {
    let world = stand.runtime.world();
    let bag = crucible_items::equipped_item(world, engineer, "back").unwrap();
    let matches: Vec<_> = world.entities().into_iter().filter(|&uid| {
        world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some("SheetSteel10")
            && matches!(crucible_items::item_location(world, uid), Some(crucible_items::ItemLocation::Storage(location)) if location.owner == bag)
    }).collect();
    assert_eq!(matches.len(), 1, "one sheet from the admitted engineer kit");
    matches[0]
}

/// The same authoritative predicate is used for record and replay. It checks
/// current floor state, not only an empty hand or a task's terminal message.
fn assert_floor_delivery(stand: &Stand, actor: EntityUid, recipient: EntityUid, item: EntityUid) {
    let world = stand.runtime.world();
    assert!(!world.terminating_or_deleted(item));
    assert_eq!(
        world.entity_meta(item).and_then(|meta| meta.prototype()),
        Some("SheetSteel10")
    );
    assert_eq!(
        crucible_interaction::active_hand_item(world, actor),
        Ok(None)
    );
    assert!(
        crucible_items::item_location(world, item).is_none(),
        "item must be free on the floor"
    );
    let item_transform = world.get::<Transform>(item).unwrap();
    let recipient_transform = world.get::<Transform>(recipient).unwrap();
    let grid = item_transform.grid_uid().expect("item belongs to a grid");
    assert_eq!(item_transform.parent(), Some(grid));
    assert_eq!(recipient_transform.grid_uid(), Some(grid));
    assert_eq!(item_transform.map_uid(), recipient_transform.map_uid());
    let delta = item_transform.world_position() - recipient_transform.world_position();
    assert!(
        delta.x.is_finite() && delta.y.is_finite() && delta.length_squared() <= 1.5_f32.powi(2),
        "item is not beside the current recipient"
    );
    let tile = crucible_map::MapGrid::tile_indices(item_transform.local_position());
    assert!(
        crucible_map::get_tile(world, grid, tile).is_some_and(|tile| !tile.is_empty()),
        "item must rest above a real floor tile"
    );
}

fn observed_waypoint(
    observation: &crucible_agent_gateway::service_protocol::ObservationDto,
    point: [f32; 2],
) -> bool {
    let (x, y) = (point[0].floor() as i32, point[1].floor() as i32);
    observation
        .tiles
        .iter()
        .any(|tile| tile.x == x && tile.y == y && tile.type_id != 0)
        || observation.entities.iter().any(|entity| {
            entity.door.is_some()
                && entity
                    .position
                    .is_some_and(|p| p[0].floor() as i32 == x && p[1].floor() as i32 == y)
        })
}

fn near_waypoint(position: Option<[f32; 2]>, target: [f32; 2]) -> bool {
    position
        .is_some_and(|p| (p[0] - target[0]).powi(2) + (p[1] - target[1]).powi(2) <= 0.6_f32.powi(2))
}

fn natural_cargo_stand(config: ReplayConfig) -> Stand {
    let mut launch = ext_station::config_for_preset(EXPANDED);
    // The journal seed alone does not seed the Station incident director.
    launch.loop_config.seed = Some(config.seed);
    launch.loop_config.tick_rate = config.tick_rate;
    launch.rounds.round_duration = Some(
        crucible_loop::SimTime::new(config.tick_rate).ticks_to_duration(config.round_limit_ticks),
    );
    Stand::with_config(EXPANDED, launch)
}

/// Controlled synthetic service; both seats use ordinary admission, observation,
/// inventory and movement. This does not claim a live model or human replay.
#[test]
fn natural_cargo_record_replay_uses_engineer_kit_and_floor_delivery() {
    let output = std::env::var_os("CRUCIBLE_CARGO_NATURAL_REPLAY_OUTPUT");
    let path = output.as_ref().map(PathBuf::from).unwrap_or_else(|| {
        std::env::temp_dir().join(format!(
            "crucible-cargo-natural-{}-{}.json",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ))
    });
    assert!(!path.exists(), "replay path must be new");
    let replayed_path = path.with_extension("replayed.jsonl");
    assert!(!replayed_path.exists(), "actual replay path must be new");
    let config = ReplayConfig {
        seed: 7,
        tick_rate: 30,
        round_limit_ticks: 27_000,
    };
    let layout = SeatLayout {
        llm: 2,
        scripted: 0,
    };
    let jobs = BTreeMap::from([
        (1, "CargoTechnician".to_owned()),
        (2, "StationEngineer".to_owned()),
    ]);
    let mut stand = natural_cargo_stand(config);
    let mut seats =
        AgentRound::new(layout, Box::new(StationPlacement), true, false).with_llm_jobs(jobs);
    seats.set(&mut stand.runtime, true, Some(2)).unwrap();
    let token = TokenFile::new();
    let settings = AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: EXPANDED.into(),
        requested_llm: 2,
        round_seconds: 900,
        offers_per_seat: None,
        seed: config.seed,
    };
    let recording = Recording::new(config, Some(path.clone()), None);
    let game = AgentGame::open(
        Some(((Ipv4Addr::LOCALHOST, 0).into(), token.0.as_path())),
        settings,
        Some(recording),
    )
    .unwrap();
    let address = game.bridge.as_ref().unwrap().local_addr();
    let game = Arc::new(Mutex::new(game));
    let phase = Arc::clone(&game);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            phase.lock().unwrap().tick(world)
        });
    let mut service = Service::connect(address);
    for _ in 0..3000 {
        stand.runtime.tick();
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::SeatRequest { .. } = message {
                service.send(&ClientMessage::SeatPlan {
                    seats: 2,
                    interval_ms: 10_000,
                });
            }
        }
        if game.lock().unwrap().confirmed_llm_seats() == Some(2) {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(game.lock().unwrap().confirmed_llm_seats(), Some(2));
    stand.start();
    assert_eq!(stand.job(&llm(1)).as_deref(), Some("CargoTechnician"));
    assert_eq!(stand.job(&llm(2)).as_deref(), Some("StationEngineer"));
    let started = stand.runtime.world().current_tick().0;
    let actor = stand.body(&llm(1));
    let recipient = stand.body(&llm(2));
    let item = admitted_engineer_sheet(&stand, recipient);
    let actor_start = stand
        .runtime
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .local_position();
    let recipient_start = stand
        .runtime
        .world()
        .get::<Transform>(recipient)
        .unwrap()
        .local_position();
    let item_net = stand.runtime.world().net_entity(item).unwrap().raw();
    let recipient_net = stand.runtime.world().net_entity(recipient).unwrap().raw();
    let engineering_path = [[8.5, 25.5], [8.5, 24.5], [8.5, 23.5]];
    let cargo_path = [
        [25.5, 6.5],
        [25.5, 7.5],
        [25.5, 8.5],
        [9.5, 8.5],
        [8.5, 18.5],
        [8.5, 23.5],
    ];
    let mut engineer_stage = 0_u8; // open, take, navigate, drop, idle
    let mut engineer_waypoint = 0_usize;
    let mut cargo_waypoint = 0_usize;
    let mut dropped = false;
    let mut delivery_id: Option<String> = None;
    let mut pending: [Option<String>; 3] = [None, None, None];
    let mut completed = false;
    let mut engineer_held = false;
    let mut cargo_held = false;
    for tick in 1..=12_000 {
        stand.runtime.tick();
        engineer_held |= crucible_interaction::active_hand_item(stand.runtime.world(), recipient)
            == Ok(Some(item));
        cargo_held |=
            crucible_interaction::active_hand_item(stand.runtime.world(), actor) == Ok(Some(item));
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
            let seat = usize::from(lease.seat);
            assert!((1..=2).contains(&seat));
            if let Some(id) = pending[seat].as_deref() {
                let Some(result) = outcomes.iter().find(|result| result.id == id) else {
                    continue;
                };
                match result.outcome {
                    DecisionOutcome::InProgress => continue,
                    DecisionOutcome::Rejected(_) | DecisionOutcome::Interrupted(_) => {
                        panic!("seat {seat} decision {id} failed: {:?}", result.outcome)
                    }
                    DecisionOutcome::Completed | DecisionOutcome::Dispatched => {}
                }
                if seat == 1 && delivery_id.as_deref() == Some(id) {
                    assert_eq!(result.outcome, DecisionOutcome::Completed);
                    completed = true;
                    break;
                }
                pending[seat] = None;
            }
            let request = if seat == 2 {
                let holding = observation
                    .inventory
                    .active_hand
                    .as_ref()
                    .is_some_and(|hand| {
                        observation
                            .inventory
                            .slots
                            .iter()
                            .any(|slot| &slot.slot == hand && slot.item == Some(item_net))
                    });
                match engineer_stage {
                    0 => {
                        engineer_stage = 1;
                        ("core.toggle_storage", json!({"slot":"back"}))
                    }
                    1 => {
                        let found = observation
                            .inventory
                            .storages
                            .iter()
                            .filter(|storage| storage.open)
                            .flat_map(|storage| {
                                storage
                                    .items
                                    .iter()
                                    .map(move |item| (storage.entity, item.entity))
                            })
                            .find(|(_, id)| {
                                *id == item_net
                                    && observation.entities.iter().any(|entity| {
                                        entity.entity == *id
                                            && entity.prototype.as_deref() == Some("SheetSteel10")
                                    })
                            });
                        if let Some((storage, item)) = found {
                            engineer_stage = 2;
                            ("core.take_stored", json!({"storage":storage,"item":item}))
                        } else {
                            ("core.wait", json!({"ticks":30}))
                        }
                    }
                    2 if holding => {
                        while engineer_waypoint < engineering_path.len()
                            && near_waypoint(
                                observation.position,
                                engineering_path[engineer_waypoint],
                            )
                        {
                            engineer_waypoint += 1;
                        }
                        if engineer_waypoint == engineering_path.len() {
                            engineer_stage = 3;
                            ("core.drop", json!({}))
                        } else if observed_waypoint(
                            &observation,
                            engineering_path[engineer_waypoint],
                        ) {
                            (
                                "core.move_to",
                                json!({"position":engineering_path[engineer_waypoint]}),
                            )
                        } else {
                            ("core.wait", json!({"ticks":30}))
                        }
                    }
                    3 if !holding => {
                        dropped = true;
                        ("core.wait", json!({"ticks":30}))
                    }
                    _ => ("core.wait", json!({"ticks":30})),
                }
            } else if delivery_id.is_none()
                && dropped
                && observation.entities.iter().any(|e| e.entity == item_net)
                && observation
                    .entities
                    .iter()
                    .any(|e| e.entity == recipient_net)
            {
                assert!(actions.iter().any(|a| a.name == "station.deliver_item"));
                delivery_id = Some(lease.decision_id.clone());
                (
                    "station.deliver_item",
                    json!({"recipient":recipient_net,"item":item_net}),
                )
            } else if delivery_id.is_none() {
                while cargo_waypoint < cargo_path.len()
                    && near_waypoint(observation.position, cargo_path[cargo_waypoint])
                {
                    cargo_waypoint += 1;
                }
                if cargo_waypoint < cargo_path.len()
                    && observed_waypoint(&observation, cargo_path[cargo_waypoint])
                {
                    (
                        "core.move_to",
                        json!({"position":cargo_path[cargo_waypoint]}),
                    )
                } else {
                    ("core.wait", json!({"ticks":30}))
                }
            } else {
                continue;
            };
            pending[seat] = Some(lease.decision_id.clone());
            service.send(&ClientMessage::Decision {
                offer_id: lease.offer_id,
                decision_id: lease.decision_id,
                request: ActionRequest {
                    name: request.0.into(),
                    arguments: serde_json::from_value(request.1).unwrap(),
                },
            });
        }
        if completed {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(
        completed,
        "natural Cargo delivery did not complete: engineer_stage={engineer_stage}, engineer_waypoint={engineer_waypoint}, cargo_waypoint={cargo_waypoint}, dropped={dropped}, delivery_id={delivery_id:?}, pending={pending:?}"
    );
    assert!(
        engineer_held && cargo_held,
        "both ordinary pickups must occur"
    );
    assert_floor_delivery(&stand, actor, recipient, item);
    assert!(
        (stand
            .runtime
            .world()
            .get::<Transform>(actor)
            .unwrap()
            .local_position()
            - actor_start)
            .length_squared()
            > 1.0
    );
    assert!(
        (stand
            .runtime
            .world()
            .get::<Transform>(recipient)
            .unwrap()
            .local_position()
            - recipient_start)
            .length_squared()
            > 1.0
    );
    for _ in 0..5 {
        stand.runtime.tick();
    }
    stand
        .runtime
        .rounds_mut()
        .request_end("natural cargo replay");
    stand.runtime.tick();
    let duration = stand.runtime.world().current_tick().0 - started;
    game.lock()
        .unwrap()
        .finish_if_ready(stand.runtime.world(), stand.runtime.rounds())
        .unwrap();
    assert!(game.lock().unwrap().recording.as_ref().unwrap().finished);
    let journal = crate::agent_replay::ReplayJournal::load(&path).unwrap();
    assert_eq!(journal.llm_jobs().len(), 2);
    drop(service);
    drop(stand);
    drop(game);

    let config = journal.config();
    let mut stand = natural_cargo_stand(config);
    let replay_jobs = journal
        .llm_jobs()
        .into_iter()
        .map(|choice| (choice.seat, choice.job))
        .collect();
    let mut seats = AgentRound::new(journal.layout(), Box::new(StationPlacement), true, false)
        .with_llm_jobs(replay_jobs);
    seats.set(&mut stand.runtime, true, Some(2)).unwrap();
    let settings = AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: EXPANDED.into(),
        requested_llm: 2,
        round_seconds: 900,
        offers_per_seat: None,
        seed: config.seed,
    };
    let replay = Arc::new(Mutex::new(
        AgentGame::open(
            None,
            settings,
            Some(Recording::new(
                config,
                Some(replayed_path.clone()),
                Some(journal),
            )),
        )
        .unwrap(),
    ));
    let phase = Arc::clone(&replay);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            phase.lock().unwrap().tick(world)
        });
    stand.start();
    assert_eq!(stand.job(&llm(1)).as_deref(), Some("CargoTechnician"));
    assert_eq!(stand.job(&llm(2)).as_deref(), Some("StationEngineer"));
    let replay_started = stand.runtime.world().current_tick().0;
    assert_ne!(
        replay_started, started,
        "replay uses a different lobby duration"
    );
    let actor = stand.body(&llm(1));
    let recipient = stand.body(&llm(2));
    let item = admitted_engineer_sheet(&stand, recipient);
    let mut engineer_held = false;
    let mut cargo_held = false;
    for _ in 0..duration - 1 {
        stand.runtime.tick();
        engineer_held |= crucible_interaction::active_hand_item(stand.runtime.world(), recipient)
            == Ok(Some(item));
        cargo_held |=
            crucible_interaction::active_hand_item(stand.runtime.world(), actor) == Ok(Some(item));
    }
    assert!(
        engineer_held && cargo_held,
        "replay must reproduce both ordinary pickups"
    );
    assert_floor_delivery(&stand, actor, recipient, item);
    stand
        .runtime
        .rounds_mut()
        .request_end("natural cargo replay");
    stand.runtime.tick();
    let result = replay
        .lock()
        .unwrap()
        .finish_if_ready(stand.runtime.world(), stand.runtime.rounds());
    if let Err(error) = result {
        let outcome = |file: &Path| -> Option<Value> {
            let journal: Value = serde_json::from_reader(fs::File::open(file).ok()?).ok()?;
            journal.get("outcome").cloned()
        };
        panic!(
            "{error}\nseed={} record_start={started} replay_start={replay_started} elapsed_ticks={duration}\nexpected {path:?}: {:#?}\nactual {replayed_path:?}: {:#?}",
            config.seed,
            outcome(&path),
            outcome(&replayed_path),
        );
    }
    assert!(replay.lock().unwrap().recording.as_ref().unwrap().finished);
    if output.is_none() {
        std::fs::remove_file(path).unwrap();
        std::fs::remove_file(replayed_path).unwrap();
    }
}
