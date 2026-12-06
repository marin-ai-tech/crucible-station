//! Closed StationExpanded diagnostic using two normally admitted officers and their role kits.

use super::*;
use crucible_agent_gateway::service_protocol::ObservationDto;
use crucible_ecs::EntityUid;
use crucible_interaction::active_hand_item;
use ext_station::expanded_security::restraints_of;
use std::path::{Path, PathBuf};

const JOB: &str = "SecurityOfficer";
const RELEASE: &str = "station.release_restraint";
const END_REASON: &str = "security restraint replay";

fn open_round(
    config: ReplayConfig,
    jobs: BTreeMap<u8, String>,
    token: Option<&Path>,
    path: PathBuf,
    expected: Option<crate::agent_replay::ReplayJournal>,
) -> (Stand, Arc<Mutex<AgentGame>>) {
    let mut launch = ext_station::config_for_preset(EXPANDED);
    launch.loop_config.seed = Some(config.seed);
    launch.loop_config.tick_rate = config.tick_rate;
    launch.rounds.round_duration = Some(
        crucible_loop::SimTime::new(config.tick_rate).ticks_to_duration(config.round_limit_ticks),
    );
    let mut stand = Stand::with_config(EXPANDED, launch);
    let layout = SeatLayout {
        llm: 2,
        scripted: 0,
    };
    assert!(
        expected
            .as_ref()
            .is_none_or(|journal| journal.layout() == layout)
    );
    AgentRound::new(layout, Box::new(StationPlacement), true, false)
        .with_llm_jobs(jobs)
        .set(&mut stand.runtime, true, Some(layout.llm))
        .unwrap();
    let settings = AgentGameSettings {
        hint: HintMode::Off,
        allow_ooc: false,
        extension: ext_station::ID.into(),
        catalogue: Some(stand.catalogue()),
        preset: EXPANDED.into(),
        requested_llm: layout.llm,
        round_seconds: 900,
        offers_per_seat: None,
        seed: config.seed,
    };
    let game = Arc::new(Mutex::new(
        AgentGame::open(
            token.map(|path| ((Ipv4Addr::LOCALHOST, 0).into(), path)),
            settings,
            Some(Recording::new(config, Some(path), expected)),
        )
        .unwrap(),
    ));
    let phase = Arc::clone(&game);
    stand
        .runtime
        .game_mut()
        .add_phase(TickPhase::Replication, "agent_gateway", move |world, _| {
            phase.lock().unwrap().tick(world)
        });
    (stand, game)
}

fn position(world: &World, body: EntityUid) -> Vec2 {
    world.get::<Transform>(body).unwrap().local_position()
}

fn near(point: Vec2, goal: Vec2, radius: f32) -> bool {
    (point - goal).length_squared() <= radius.powi(2)
}

struct Scene {
    officer: EntityUid,
    partner: EntityUid,
    cuffs: EntityUid,
    cuff_approach: Vec2,
    officer_destination: Vec2,
    partner_destination: Vec2,
}

impl Scene {
    fn read(stand: &Stand) -> Self {
        let world = stand.runtime.world();
        assert_eq!(stand.job(&llm(1)).as_deref(), Some(JOB));
        assert_eq!(stand.job(&llm(2)).as_deref(), Some(JOB));
        let (officer, partner) = (stand.body(&llm(1)), stand.body(&llm(2)));
        assert_ne!(officer, partner);
        let grid = world.get::<Transform>(officer).unwrap().grid_uid().unwrap();
        assert_eq!(
            world.get::<Transform>(partner).unwrap().grid_uid(),
            Some(grid)
        );
        let a = position(world, officer);
        let b = position(world, partner);
        assert_eq!(a.y, 18.5);
        assert_eq!(b.y, 18.5);
        assert!(
            (a.x == 22.5 && b.x == 25.5) || (a.x == 25.5 && b.x == 22.5),
            "expected two canonical Security job spawns, got {a:?} and {b:?}"
        );
        assert_eq!(active_hand_item(world, officer), Ok(None));
        assert_eq!(active_hand_item(world, partner), Ok(None));
        assert_eq!(restraints_of(world, partner), None);
        let bag = crucible_items::equipped_item(world, officer, "back").unwrap();
        let cuffs: Vec<_> = world
            .entities()
            .into_iter()
            .filter(|&item| {
                world.entity_meta(item).and_then(|meta| meta.prototype()) == Some("Handcuffs")
                    && matches!(crucible_items::item_location(world, item),
                        Some(crucible_items::ItemLocation::Storage(location)) if location.owner == bag)
            })
            .collect();
        assert_eq!(
            cuffs.len(),
            1,
            "one pair of cuffs from the admitted officer's kit"
        );
        let toward_partner = (b.x - a.x).signum();
        let scene = Self {
            officer,
            partner,
            cuffs: cuffs[0],
            cuff_approach: Vec2::new(b.x - toward_partner, b.y),
            officer_destination: Vec2::new(b.x - toward_partner, b.y - 1.0),
            partner_destination: Vec2::new(b.x + toward_partner, b.y - 1.0),
        };
        for point in [
            scene.cuff_approach,
            scene.officer_destination,
            scene.partner_destination,
        ] {
            let cell = crucible_map::MapGrid::tile_indices(point);
            assert_eq!(room_at(world, cell), Some("security"));
            assert!(crucible_map::get_tile(world, grid, cell).is_some_and(|tile| !tile.is_empty()));
        }
        scene
    }

    fn assert_released(&self, world: &World) {
        assert!(world.exists(self.cuffs));
        assert_eq!(restraints_of(world, self.partner), None);
        assert_eq!(active_hand_item(world, self.officer), Ok(None));
        assert!(crucible_items::item_location(world, self.cuffs).is_none());
        let cuffs = world.get::<Transform>(self.cuffs).unwrap();
        let partner = world.get::<Transform>(self.partner).unwrap();
        let grid = partner.grid_uid().unwrap();
        assert_eq!(cuffs.parent(), Some(grid));
        assert!(near(cuffs.local_position(), partner.local_position(), 0.15));
        let cell = crucible_map::MapGrid::tile_indices(cuffs.local_position());
        assert!(crucible_map::get_tile(world, grid, cell).is_some_and(|tile| !tile.is_empty()));
    }
}

#[derive(Debug, Default, PartialEq, Eq, serde::Serialize)]
struct Witness {
    held: Option<u32>,
    cuffed: Option<u32>,
    escorted: Option<u32>,
    released: Option<u32>,
}

impl Witness {
    fn sample(&mut self, world: &World, scene: &Scene, start: u32) {
        let tick = world.current_tick().0 - start;
        if active_hand_item(world, scene.officer) == Ok(Some(scene.cuffs)) {
            self.held.get_or_insert(tick);
        }
        if let Some(cuffs) = restraints_of(world, scene.partner) {
            assert_eq!(cuffs, scene.cuffs);
            assert!(self.held.is_some());
            assert!(
                self.released.is_none(),
                "the released target was restrained again"
            );
            assert_eq!(active_hand_item(world, scene.officer), Ok(None));
            assert_eq!(
                world.get::<Transform>(cuffs).unwrap().parent(),
                Some(scene.partner)
            );
            self.cuffed.get_or_insert(tick);
            let officer = position(world, scene.officer);
            let partner = position(world, scene.partner);
            assert!(
                near(officer, partner, 3.4),
                "the escorted partner got separated"
            );
            if self.escorted.is_none()
                && near(officer, scene.officer_destination, 0.35)
                && near(partner, scene.partner_destination, 0.35)
            {
                assert!(
                    !near(officer, partner, 1.3),
                    "the tree must approach for release"
                );
                self.escorted = Some(tick);
            }
        } else if self.cuffed.is_some() && self.released.is_none() {
            assert!(
                self.escorted.is_some(),
                "the restraint disappeared before the escort"
            );
            scene.assert_released(world);
            self.released = Some(tick);
        }
    }

    fn assert_sequence(&self) {
        assert!(self.held.unwrap() < self.cuffed.unwrap());
        assert!(self.cuffed.unwrap() < self.escorted.unwrap());
        assert!(self.escorted.unwrap() < self.released.unwrap());
        assert!(self.released.unwrap() - self.cuffed.unwrap() < 20_000);
    }
}

fn visible_tile(observation: &ObservationDto, point: Vec2) -> bool {
    let cell = crucible_map::MapGrid::tile_indices(point);
    observation
        .tiles
        .iter()
        .any(|tile| tile.x == cell.x && tile.y == cell.y && tile.type_id != 0)
}

fn move_to(observation: &ObservationDto, point: Vec2) -> (&'static str, Value) {
    assert!(
        visible_tile(observation, point),
        "authored waypoint {point:?} is outside the current view"
    );
    ("core.move_to", json!({"position":[point.x, point.y]}))
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Stage {
    #[default]
    OpenBag,
    TakeCuffs,
    Approach,
    Cuff,
    Escort,
    Release,
    Repeat,
    Done,
}

#[derive(Clone, Copy, Debug)]
enum Expected {
    Ordinary,
    Release,
    Repeat,
}

#[derive(Default)]
struct Driver {
    stage: Stage,
    partner_walk: bool,
    pending: [Option<(String, Expected)>; 2],
}

impl Driver {
    fn next(
        &mut self,
        seat: usize,
        observation: &ObservationDto,
        scene: &Scene,
        witness: &Witness,
        target: u32,
        cuffs: u32,
    ) -> ((&'static str, Value), Expected) {
        let ordinary = |request| (request, Expected::Ordinary);
        let wait = || ordinary(("core.wait", json!({"ticks":30})));
        if seat == 1 {
            if self.partner_walk || witness.cuffed.is_none() {
                return wait();
            }
            self.partner_walk = true;
            return ordinary(move_to(observation, scene.partner_destination));
        }
        let sees_target = observation
            .entities
            .iter()
            .any(|entity| entity.entity == target);
        match self.stage {
            Stage::OpenBag => {
                self.stage = Stage::TakeCuffs;
                ordinary(("core.toggle_storage", json!({"slot":"back"})))
            }
            Stage::TakeCuffs => {
                let container = observation.inventory.storages.iter().find(|storage| {
                    storage.open && storage.items.iter().any(|item| item.entity == cuffs)
                });
                let known_cuffs = observation.entities.iter().any(|entity| {
                    entity.entity == cuffs && entity.prototype.as_deref() == Some("Handcuffs")
                });
                let Some(container) = container.filter(|_| known_cuffs) else {
                    return wait();
                };
                self.stage = Stage::Approach;
                ordinary((
                    "core.take_stored",
                    json!({"storage":container.entity,"item":cuffs}),
                ))
            }
            Stage::Approach if witness.held.is_some() => {
                self.stage = Stage::Cuff;
                ordinary(move_to(observation, scene.cuff_approach))
            }
            Stage::Cuff if sees_target => {
                self.stage = Stage::Escort;
                ordinary(("station.use_tool", json!({"target":target})))
            }
            Stage::Escort if witness.cuffed.is_some() => {
                self.stage = Stage::Release;
                ordinary(move_to(observation, scene.officer_destination))
            }
            Stage::Release if sees_target && witness.escorted.is_some() => {
                self.stage = Stage::Repeat;
                ((RELEASE, json!({"target":target})), Expected::Release)
            }
            Stage::Repeat if sees_target && witness.released.is_some() => {
                self.stage = Stage::Done;
                ((RELEASE, json!({"target":target})), Expected::Repeat)
            }
            _ => wait(),
        }
    }
}

fn finish(stand: &mut Stand, game: &Mutex<AgentGame>) {
    stand.runtime.rounds_mut().request_end(END_REASON);
    stand.runtime.tick();
    let mut game = game.lock().unwrap();
    game.finish_if_ready(stand.runtime.world(), stand.runtime.rounds())
        .unwrap();
    assert!(game.recording.as_ref().unwrap().finished);
}

#[test]
#[ignore = "closed synthetic security acceptance with record and offline replay"]
fn closed_security_escort_and_release_replays_without_service() {
    let supplied = std::env::var_os("CRUCIBLE_SECURITY_REPLAY_OUTPUT");
    let journal_path = supplied.as_ref().map(PathBuf::from).unwrap_or_else(|| {
        std::env::temp_dir().join(format!(
            "crucible-security-replay-{}-{}.jsonl",
            std::process::id(),
            NEXT_FILE.fetch_add(1, Ordering::Relaxed)
        ))
    });
    let replay_path = journal_path.with_extension("replayed.jsonl");
    assert!(!journal_path.exists() && !replay_path.exists());
    let config = ReplayConfig {
        seed: 7,
        tick_rate: 30,
        round_limit_ticks: 27_000,
    };
    let jobs = BTreeMap::from([(1, JOB.to_owned()), (2, JOB.to_owned())]);
    let token = TokenFile::new();
    let (mut stand, game) = open_round(config, jobs, Some(&token.0), journal_path.clone(), None);
    let address = game.lock().unwrap().bridge.as_ref().unwrap().local_addr();
    let mut service = Service::connect(address);
    for _ in 0..3_000 {
        stand.runtime.tick();
        while let Ok(message) = service.inbox.try_recv() {
            if let ServerMessage::SeatRequest { requested, .. } = message {
                assert_eq!(requested, 2);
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
    let start = stand.runtime.world().current_tick().0;
    let scene = Scene::read(&stand);
    let target = stand
        .runtime
        .world()
        .net_entity(scene.partner)
        .unwrap()
        .raw();
    let cuffs = stand.runtime.world().net_entity(scene.cuffs).unwrap().raw();
    let mut driver = Driver::default();
    let mut witness = Witness::default();
    let mut finished = false;
    for tick in 1..=6_000 {
        game.lock().unwrap().clock_offset = Duration::from_secs(tick / 30);
        stand.runtime.tick();
        witness.sample(stand.runtime.world(), &scene, start);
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
            assert!((1..=2).contains(&lease.seat));
            let seat = usize::from(lease.seat) - 1;
            if let Some((id, expected)) = driver.pending[seat].as_ref() {
                let Some(result) = outcomes.iter().find(|result| &result.id == id) else {
                    continue;
                };
                if result.outcome == DecisionOutcome::InProgress {
                    continue;
                }
                match expected {
                    Expected::Ordinary => assert!(
                        matches!(
                            result.outcome,
                            DecisionOutcome::Completed | DecisionOutcome::Dispatched
                        ),
                        "seat {} step {:?} failed: {:?}",
                        lease.seat,
                        driver.stage,
                        result.outcome
                    ),
                    Expected::Release => {
                        assert_eq!(result.outcome, DecisionOutcome::Completed);
                        scene.assert_released(stand.runtime.world());
                    }
                    Expected::Repeat => {
                        assert!(
                            matches!(result.outcome, DecisionOutcome::Interrupted(_)),
                            "the already released target did not interrupt a repeated release: {:?}",
                            result.outcome
                        );
                        finished = true;
                        break;
                    }
                }
                driver.pending[seat] = None;
            }
            let ((action, arguments), expected) =
                driver.next(seat, &observation, &scene, &witness, target, cuffs);
            assert!(actions.iter().any(|form| form.name == action));
            driver.pending[seat] = Some((lease.decision_id.clone(), expected));
            service.send(&ClientMessage::Decision {
                offer_id: lease.offer_id,
                decision_id: lease.decision_id,
                request: ActionRequest {
                    name: action.into(),
                    arguments: serde_json::from_value(arguments).unwrap(),
                },
            });
        }
        if finished {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(
        finished,
        "security fixture did not finish: stage={:?}, {witness:?}",
        driver.stage
    );
    witness.assert_sequence();
    scene.assert_released(stand.runtime.world());
    finish(&mut stand, &game);
    let duration = stand.runtime.world().current_tick().0 - start;
    let journal = crate::agent_replay::ReplayJournal::load(&journal_path).unwrap();
    let jobs = journal
        .llm_jobs()
        .into_iter()
        .map(|choice| (choice.seat, choice.job))
        .collect();
    drop(service);
    drop(stand);
    drop(game);

    let (mut stand, replay) = open_round(
        journal.config(),
        jobs,
        None,
        replay_path.clone(),
        Some(journal),
    );
    assert!(replay.lock().unwrap().bridge.is_none());
    stand.start();
    let replay_start = stand.runtime.world().current_tick().0;
    assert_ne!(
        replay_start, start,
        "recording and replay must use different lobby durations"
    );
    let scene = Scene::read(&stand);
    let mut replay_witness = Witness::default();
    for _ in 0..duration - 1 {
        stand.runtime.tick();
        replay_witness.sample(stand.runtime.world(), &scene, replay_start);
    }
    scene.assert_released(stand.runtime.world());
    assert_eq!(witness, replay_witness);
    finish(&mut stand, &replay);
    println!(
        "SECURITY_REPLAY {}",
        serde_json::to_string(&witness).unwrap()
    );
    if supplied.is_none() {
        std::fs::remove_file(journal_path).unwrap();
        std::fs::remove_file(replay_path).unwrap();
    }
}
