//! One ordinary shift: ten crew members work in seven departments, then leave on the shuttle.
//!
//! Every participant walks from the ordinary spawn point of the role and acts through bound input.
//! The departments work one after another inside the same round.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    panic::{AssertUnwindSafe, catch_unwind},
    path::Path,
};

use crucible_access::{AccessDoor, check_access};
use crucible_crafting::{CraftingMachine, QUEUE_RECIPE_EVENT};
use crucible_damage::{DamageAmount, DamageSpecifier, Damageable, apply_damage};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_environment::sample;
use crucible_interaction::{DoAfterOutcome, DoAfterProgress, Hands, active_hand_item};
use crucible_items::Item;
use crucible_light::LightState;
use crucible_loop::{RoundEndSource, RoundPhase};
use crucible_map::{MapGrid, Transform, Vec2, Vector2i, get_tile};
use crucible_physics::ecs::{Fixtures, MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP, Physics};
use crucible_power_grid::{
    MeteredPowerSource, metered_source_connected,
    vent_control::{PanicAlarm, panic_alarm_powered},
};
use crucible_replication::{
    ButtonState, ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue as N,
    PlayerInput,
};
use crucible_rounds::{evacuation_countdown, evacuation_snapshot};
use crucible_substances::Solution;
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::{
    classic_harness::{body, entities_of, entity_at, grid_of, join, prototype, start},
    map_witness::MapWitness,
    station_exhaust,
    station_grand_bar::{PRODUCT, current_bar},
    station_grand_chemistry::GrandChemistryLab,
    station_grand_hydroponics::is_current_harvest,
    station_grand_microwave::{self, PANTRY},
    station_grand_research::{self, RECIPE, RESEARCH_BUDGET},
    station_grand_shift,
};

pub(crate) const PRESET: &str = station_grand_shift::PRESET;
pub(crate) const SEED: u64 = 88_030;
pub(crate) const ROUND_SECONDS: u64 = 600;

pub(super) const ENGINEER: usize = 0;
const BARTENDER: usize = 1;
const CHEF: usize = 2;
const BOTANIST: usize = 3;
pub(super) const QUARTERMASTER: usize = 4;
const CHEMIST: usize = 5;
const MEDIC: usize = 6;
pub(super) const RESEARCHER: usize = 7;
const WARDEN: usize = 8;
pub(super) const CAPTAIN: usize = 9;
pub(super) const ROLES: [&str; 10] = [
    "ChiefEngineer",
    "Bartender",
    "Chef",
    "Botanist",
    "Quartermaster",
    "Chemist",
    "MedicalDoctor",
    "ResearchDirector",
    "Warden",
    "Captain",
];
/// The Captain and the Warden stay on duty, so the results must tell them from the others.
const LEAVING: [usize; 8] = [
    ENGINEER,
    BARTENDER,
    CHEF,
    BOTANIST,
    QUARTERMASTER,
    CHEMIST,
    MEDIC,
    RESEARCHER,
];

pub(super) const GANGWAY: &str = "CrucibleGrandEvacuationGangway";
const STATION_LANDING: Vector2i = Vector2i::new(110, 73);
const MEAL: &str = "CrucibleGrandLumenPantryMeal";
const MEDICINE: &str = "StationMedicalSolution";
const DIRECTIONS: [(&str, Vector2i); 4] = [
    (MOVE_RIGHT, Vector2i::new(1, 0)),
    (MOVE_LEFT, Vector2i::new(-1, 0)),
    (MOVE_UP, Vector2i::new(0, 1)),
    (MOVE_DOWN, Vector2i::new(0, -1)),
];

pub(super) struct Shift<'a> {
    pub(super) server: &'a mut TestServer,
    pub(super) sequences: BTreeMap<usize, u32>,
    pub(super) station: EntityUid,
    pub(super) log: Vec<Value>,
}

pub(super) fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

/// Seats after the staff are ordinary passengers.
pub(super) fn role(seat: usize) -> &'static str {
    ROLES.get(seat).copied().unwrap_or("Passenger")
}

impl<'a> Shift<'a> {
    /// Works with a round that is already in progress.
    pub(super) fn attach(server: &'a mut TestServer, station: EntityUid) -> Self {
        Self {
            server,
            sequences: BTreeMap::new(),
            station,
            log: Vec::new(),
        }
    }

    pub(super) fn begin(server: &'a mut TestServer) -> Self {
        for (seat, role) in ROLES.into_iter().enumerate() {
            assert_eq!(join(server, &format!("shift-{role}"), role), seat);
        }
        start(server);
        server.step(1);
        let station = grid_of(server.runtime().world(), body(server, CAPTAIN));
        let mut shift = Self::attach(server, station);
        shift.check_crew();
        shift
    }

    pub(super) fn check_crew(&mut self) {
        let crew: Vec<_> = (0..ROLES.len())
            .map(|seat| {
                let actor = body(self.server, seat);
                assert_eq!(
                    crucible_roles::round_role(self.world(), actor).as_deref(),
                    Some(role(seat))
                );
                let at = self.at(seat);
                json!({"role": role(seat), "spawn": [at.x, at.y]})
            })
            .collect();
        self.note("crew admitted", json!(crew));
    }

    pub(super) fn world(&self) -> &World {
        self.server.runtime().world()
    }

    pub(super) fn at(&self, seat: usize) -> Vec2 {
        self.world()
            .get::<Transform>(body(self.server, seat))
            .unwrap()
            .local_position()
    }

    pub(super) fn hand(&self, seat: usize) -> Option<EntityUid> {
        active_hand_item(self.world(), body(self.server, seat)).unwrap()
    }

    pub(super) fn only(&self, id: &str) -> EntityUid {
        let found = entities_of(self.world(), id);
        let [entity] = found.as_slice() else {
            panic!("expected one {id}, found {found:?}");
        };
        *entity
    }

    pub(super) fn volume(&self, entity: EntityUid) -> u32 {
        self.world().get::<Solution>(entity).unwrap().volume().raw()
    }

    pub(super) fn note(&mut self, event: &str, details: Value) {
        let row = json!({
            "round": self.server.runtime().rounds().round(), "tick": self.server.tick().0,
            "event": event, "details": details,
        });
        println!("shift: {row}");
        self.log.push(row);
    }

    pub(super) fn send(&mut self, seat: usize, payload: InputPayload) {
        let sequence = self.sequences.entry(seat).or_insert(0);
        *sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: *sequence,
            payload,
        };
        assert_eq!(
            self.server.send_bound_input(seat, input),
            InputReceipt::Queued
        );
        self.server.step(1);
    }

    pub(super) fn press(
        &mut self,
        seat: usize,
        function: &str,
        down: bool,
        target: Option<EntityUid>,
    ) {
        let target = target.map(|entity| self.world().net_entity(entity).unwrap());
        self.send(
            seat,
            InputPayload::Command(InputCommand {
                function: function.into(),
                state: if down {
                    ButtonState::Down
                } else {
                    ButtonState::Up
                },
                coordinates: None,
                target,
            }),
        );
    }

    pub(super) fn use_on(&mut self, seat: usize, target: EntityUid) {
        self.press(seat, "Use", true, Some(target));
    }

    pub(super) fn take(&mut self, seat: usize, item: EntityUid) {
        assert_eq!(self.hand(seat), None);
        self.use_on(seat, item);
        assert_eq!(
            self.hand(seat),
            Some(item),
            "{} could not take {:?} from {:?}",
            role(seat),
            prototype(self.world(), item),
            self.at(seat)
        );
    }

    pub(super) fn drop(&mut self, seat: usize) {
        self.press(seat, "Drop", true, None);
        assert_eq!(self.hand(seat), None);
    }

    pub(super) fn walk(&mut self, seat: usize, along_x: bool, goal: f32) {
        let coordinate = |shift: &Self| {
            let at = shift.at(seat);
            if along_x { at.x } else { at.y }
        };
        let delta = goal - coordinate(self);
        if delta.abs() < 0.12 {
            return;
        }
        let function = match (along_x, delta > 0.0) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.press(seat, function, true, None);
        for _ in 0..2_000 {
            if (goal - coordinate(self)) * delta.signum() <= 0.08 {
                self.press(seat, function, false, None);
                self.server.step(2);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "{} could not walk to {goal} from {:?}",
            role(seat),
            self.at(seat)
        );
    }

    /// Closed doors that this player may open with the card they wear.
    pub(super) fn doors(&mut self, seat: usize) -> BTreeMap<(i32, i32), EntityUid> {
        let actor = body(self.server, seat);
        let world = self.world();
        let closed: Vec<_> = world
            .query::<(AccessDoor, Transform)>()
            .into_snapshot()
            .into_iter()
            .filter(|&door| {
                let state = world.get::<AccessDoor>(door).unwrap();
                grid_or_none(world, door) == Some(self.station)
                    && !state.is_open()
                    && !state.is_locked()
            })
            .collect();
        let mut allowed = BTreeMap::new();
        for door in closed {
            if check_access(self.server.runtime_mut().world_mut(), actor, door) {
                let cell = MapGrid::tile_indices(self.point(door));
                allowed.insert((cell.x, cell.y), door);
            }
        }
        allowed
    }
    /// Cells that a body cannot enter. A closed door counts as a wall.
    pub(super) fn walls(&self) -> BTreeSet<(i32, i32)> {
        let world = self.world();
        world
            .query::<(Physics, Fixtures, Transform)>()
            .into_snapshot()
            .into_iter()
            .filter(|&entity| {
                let pose = world.get::<Transform>(entity).unwrap();
                pose.parent() == Some(self.station)
                    && !world.has::<Item>(entity)
                    && !world.has::<Hands>(entity)
                    && world.get::<Physics>(entity).unwrap().can_collide
                    && world
                        .get::<Fixtures>(entity)
                        .unwrap()
                        .fixtures
                        .iter()
                        .any(|(_, fixture)| fixture.hard)
            })
            .map(|entity| {
                let cell =
                    MapGrid::tile_indices(world.get::<Transform>(entity).unwrap().local_position());
                (cell.x, cell.y)
            })
            .collect()
    }

    pub(super) fn open(&mut self, seat: usize, door: EntityUid) {
        let is_open = |shift: &Self| shift.world().get::<AccessDoor>(door).unwrap().is_open();
        if !is_open(self) {
            self.use_on(seat, door);
        }
        for _ in 0..60 {
            if is_open(self) {
                return;
            }
            self.server.step(1);
        }
        panic!(
            "{} could not open the door at {:?}",
            role(seat),
            self.point(door)
        );
    }

    /// Walks to the nearest free cell within `range` of a point and opens doors on the way.
    pub(super) fn go(&mut self, seat: usize, goal: Vec2, range: f32) {
        const TURN: u32 = 4;
        const DOOR: u32 = 6;
        let walls = self.walls();
        let doors = self.doors(seat);
        let from = MapGrid::tile_indices(self.at(seat));
        let open = |cell: Vector2i| {
            (!walls.contains(&(cell.x, cell.y)) || doors.contains_key(&(cell.x, cell.y)))
                && get_tile(self.world(), self.station, cell).is_some_and(|tile| !tile.is_empty())
        };
        // The key is (cost, x, y, direction). A turn costs more than a step, so routes stay straight.
        let mut queue = BTreeSet::from([(0u32, from.x, from.y, DIRECTIONS.len())]);
        let mut came: BTreeMap<(i32, i32, usize), (i32, i32, usize)> = BTreeMap::new();
        let mut best = BTreeMap::from([((from.x, from.y, DIRECTIONS.len()), 0u32)]);
        let mut end = None;
        while let Some((cost, x, y, facing)) = queue.pop_first() {
            if best[&(x, y, facing)] < cost {
                continue;
            }
            if (center(Vector2i::new(x, y)) - goal).length() <= range
                && !doors.contains_key(&(x, y))
            {
                end = Some((x, y, facing));
                break;
            }
            for (index, (_, step)) in DIRECTIONS.into_iter().enumerate() {
                let next = Vector2i::new(x + step.x, y + step.y);
                if !open(next) {
                    continue;
                }
                let cost = cost
                    + 1
                    + if facing == index { 0 } else { TURN }
                    + if doors.contains_key(&(next.x, next.y)) {
                        DOOR
                    } else {
                        0
                    };
                let key = (next.x, next.y, index);
                if best.get(&key).is_none_or(|&known| cost < known) {
                    best.insert(key, cost);
                    came.insert(key, (x, y, facing));
                    queue.insert((cost, next.x, next.y, index));
                }
            }
        }
        let mut at = end.unwrap_or_else(|| {
            panic!(
                "{} has no public route from {from:?} to {goal:?}",
                role(seat)
            )
        });
        // The cell before each door is a stop too, because the door is opened from there.
        let mut corners = vec![(at, None)];
        while let Some(&previous) = came.get(&at) {
            let door = doors.get(&(at.0, at.1)).copied();
            if previous.2 != at.2 || door.is_some() {
                corners.push((previous, door));
            }
            at = previous;
        }
        for ((x, y, _), door) in corners.into_iter().rev() {
            let target = center(Vector2i::new(x, y));
            // Only one axis is off after the first corner; the other one corrects the drift.
            self.walk(seat, true, target.x);
            self.walk(seat, false, target.y);
            if let Some(door) = door {
                self.open(seat, door);
            }
        }
        assert!(
            (self.at(seat) - goal).length() <= range + 0.3,
            "{} stopped at {:?} on the way to {goal:?}",
            role(seat),
            self.at(seat)
        );
    }

    pub(super) fn point(&self, entity: EntityUid) -> Vec2 {
        self.world()
            .get::<Transform>(entity)
            .unwrap()
            .local_position()
    }
}

/// Energy: the branch loses its main feed and runs on the portable generator.
fn backup_power(shift: &mut Shift) {
    let [apc, portable, lamp] = [
        "PacmanBranchAPC",
        "CruciblePortablePlasmaPacman",
        "PacmanBranchLamp",
    ]
    .map(|id| shift.only(id));
    let near = |shift: &Shift, id: &str| {
        let wanted = shift.point(portable);
        entities_of(shift.world(), id)
            .into_iter()
            .filter(|&item| grid_or_none(shift.world(), item) == Some(shift.station))
            .min_by(|&a, &b| {
                let distance = |item| (shift.point(item) - wanted).length();
                distance(a).total_cmp(&distance(b))
            })
            .unwrap_or_else(|| panic!("no {id} near the generator"))
    };
    let [screwdriver, wrench, plasma] =
        ["Screwdriver", "Wrench", "CruciblePlasmaSheet"].map(|id| near(shift, id));
    let lit = |shift: &Shift| shift.world().get::<LightState>(lamp).unwrap().enabled();
    assert!(lit(shift));
    let at = shift.point(screwdriver);
    shift.go(ENGINEER, at, 0.9);
    shift.take(ENGINEER, screwdriver);
    let at = shift.point(apc);
    shift.go(ENGINEER, at, 1.1);
    // The screwdriver opens the panel, an empty hand throws the breaker.
    service(shift, ENGINEER, apc);
    shift.drop(ENGINEER);
    service(shift, ENGINEER, apc);
    shift.server.step(1);
    assert!(!lit(shift), "the branch went dark without its main feed");
    // Everything else is within reach from the cell above the generator.
    shift.go(ENGINEER, Vec2::new(17.5, 26.5), 0.2);
    shift.take(ENGINEER, wrench);
    shift.use_on(ENGINEER, portable);
    assert!(
        metered_source_connected(shift.world(), portable),
        "the generator is attached"
    );
    shift.drop(ENGINEER);
    shift.take(ENGINEER, plasma);
    shift.use_on(ENGINEER, portable);
    shift.drop(ENGINEER);
    let reserve = |shift: &Shift| {
        let source = shift.world().get::<MeteredPowerSource>(portable).unwrap();
        (source.reserve(), source.enabled())
    };
    assert_eq!(reserve(shift), (8, false), "the generator is fuelled");
    shift.use_on(ENGINEER, portable);
    assert!(reserve(shift).1, "the generator is on");
    shift.server.step(1);
    assert!(lit(shift), "the generator feeds the isolated branch");
    shift.note(
        "energy: the portable generator feeds the isolated branch",
        json!({}),
    );
}

/// A timed action on a machine, from the start to its result.
fn service(shift: &mut Shift, seat: usize, machine: EntityUid) {
    shift.use_on(seat, machine);
    let actor = body(shift.server, seat);
    let action = *shift
        .world()
        .get::<DoAfterProgress>(actor)
        .expect("a timed action");
    assert_eq!(action.request.target, machine);
    shift.server.step(action.deadline.0 - shift.server.tick().0);
    assert_eq!(
        shift.world().get::<DoAfterProgress>(actor).unwrap().outcome,
        Some((action.deadline, DoAfterOutcome::Completed))
    );
    shift.server.step(1);
}

fn grid_or_none(world: &World, entity: EntityUid) -> Option<EntityUid> {
    world.get::<Transform>(entity)?.parent()
}

/// Atmosphere: the panic exhaust empties its room.
fn panic_exhaust(shift: &mut Shift) {
    let site = *shift
        .world()
        .resource::<station_exhaust::Site>()
        .expect("the shift installs the exhaust");
    let pressure = |shift: &Shift| sample(shift.world(), site.cells[0]).pressure_kpa;
    let before = pressure(shift);
    let at = shift.point(site.alarm);
    shift.go(ENGINEER, at, 1.1);
    shift.use_on(ENGINEER, site.alarm);
    assert!(
        shift.world().get::<PanicAlarm>(site.alarm).unwrap().panic(),
        "the alarm is armed"
    );
    shift.server.step(10);
    assert!(
        panic_alarm_powered(shift.world(), site.alarm),
        "the exhaust has power from its own feeder"
    );
    let after = pressure(shift);
    assert!(after < before, "pressure {before} -> {after}");
    shift.use_on(ENGINEER, site.alarm);
    shift.note(
        "atmosphere: the panic exhaust lowers the pressure of its room",
        json!({"before_kpa": before, "after_kpa": after}),
    );
}

/// Supply and service: cargo, hydroponics and the kitchen make one meal together.
fn meal(shift: &mut Shift) {
    let site = *shift
        .world()
        .resource::<station_grand_microwave::Site>()
        .expect("the shift installs the kitchen");
    let request = shift.only("CrucibleGrandPantryOrderConsole");
    let approval = shift.only("CrucibleGrandCargoApprovalConsole");
    let at = shift.point(request);
    shift.go(CHEF, at, 1.3);
    let at = shift.point(approval);
    shift.go(QUARTERMASTER, at, 1.3);
    shift.use_on(CHEF, request);
    shift.use_on(QUARTERMASTER, approval);
    let shipment = shift.only("CrucibleGrandPantryShipment");
    let packet = shift.only(PANTRY);
    shift.server.step(90);
    shift.note(
        "supply: the approved pantry order reaches the kitchen",
        json!({}),
    );

    let tray = shift.only("CrucibleHydroponicTray");
    let seed = shift.only("CrucibleLumenPodSeeds");
    let at = shift.point(seed);
    shift.go(BOTANIST, at, 1.1);
    shift.take(BOTANIST, seed);
    let at = shift.point(tray);
    shift.go(BOTANIST, at, 1.1);
    shift.use_on(BOTANIST, tray);
    shift.server.step(1);
    for id in ["CrucibleHydroponicWater", "CrucibleHydroponicFeed"] {
        let cartridge = shift.only(id);
        let at = shift.point(cartridge);
        shift.go(BOTANIST, at, 1.1);
        shift.take(BOTANIST, cartridge);
        let at = shift.point(tray);
        shift.go(BOTANIST, at, 1.1);
        shift.use_on(BOTANIST, tray);
        shift.drop(BOTANIST);
    }
    shift.server.step(30);
    shift.use_on(BOTANIST, tray);
    let crop = shift.only("CrucibleLumenPod");
    assert!(is_current_harvest(shift.world(), crop, site.round));
    let at = shift.point(crop);
    shift.go(BOTANIST, at, 1.1);
    shift.take(BOTANIST, crop);
    shift.go(BOTANIST, Vec2::new(70.5, 57.5), 0.2);
    shift.drop(BOTANIST);
    shift.note("service: the botanist brings the harvest", json!({}));

    let at = shift.point(shipment);
    shift.go(CHEF, at, 1.1);
    shift.use_on(CHEF, shipment);
    assert_eq!(shift.hand(CHEF), Some(packet));
    let oven = shift.point(site.microwave);
    shift.go(CHEF, oven, 1.1);
    shift.use_on(CHEF, site.microwave);
    let at = shift.point(crop);
    shift.go(CHEF, at, 1.1);
    shift.take(CHEF, crop);
    shift.go(CHEF, oven, 1.1);
    shift.use_on(CHEF, site.microwave);
    shift.server.step(1);
    shift.use_on(CHEF, site.microwave);
    shift.server.step(30);
    let meal = shift.only(MEAL);
    assert_eq!(shift.volume(meal), 200);
    shift.note(
        "service: the chef cooks from the delivered packet and the harvest",
        json!({}),
    );
}

/// Service: the bartender mixes a cocktail.
fn cocktail(shift: &mut Shift) {
    let bar = current_bar(shift.world()).expect("the shift installs the bar");
    let at = shift.point(bar.glass);
    shift.go(BARTENDER, at, 1.1);
    shift.take(BARTENDER, bar.glass);
    shift.go(BARTENDER, center(super::station_grand_bar::DOCK), 0.2);
    shift.drop(BARTENDER);
    for outlet in bar.outlets {
        shift.use_on(BARTENDER, outlet);
    }
    let mixed = shift.world().get::<Solution>(bar.glass).unwrap();
    assert_eq!(mixed.contents().amount(PRODUCT).raw(), 200);
    shift.note(
        "service: the bartender mixes a cocktail",
        json!({"product": PRODUCT}),
    );
}

/// Medicine and chemistry: the chemist makes one dose, the doctor walks over and treats a wound.
fn treatment(shift: &mut Shift) {
    let lab = *shift
        .world()
        .resource::<GrandChemistryLab>()
        .expect("the shift installs the chemistry lab");
    let patient = body(shift.server, CHEMIST);
    let mut wound = DamageSpecifier::default();
    wound.set("Blunt", DamageAmount::from_raw(800));
    apply_damage(shift.server.runtime_mut().world_mut(), patient, wound).unwrap();
    let blunt = |shift: &Shift| {
        shift
            .world()
            .get::<Damageable>(patient)
            .unwrap()
            .damage()
            .amount("Blunt")
            .raw()
    };
    assert_eq!(blunt(shift), 800);
    shift.take(CHEMIST, lab.vessel);
    for outlet in lab.outlets {
        shift.use_on(CHEMIST, outlet);
    }
    shift.use_on(CHEMIST, lab.packer);
    let dose = shift.world().get::<Solution>(lab.syringe).unwrap();
    assert_eq!(dose.contents().amount(MEDICINE).raw(), 200);
    let at = shift.point(lab.syringe);
    shift.go(MEDIC, at, 1.1);
    shift.take(MEDIC, lab.syringe);
    let at = shift.at(CHEMIST);
    shift.go(MEDIC, at, 1.1);
    shift.use_on(MEDIC, patient);
    shift.server.step(6);
    let after = blunt(shift);
    assert!(after < 800, "the dose heals: {after}");
    shift.note(
        "medicine: the doctor treats a wound with the chemist's dose",
        json!({"blunt_before": 800, "blunt_after": after, "wound": "set by the test"}),
    );
}

/// Science: research unlocks a recipe and the fabricator makes it.
fn research(shift: &mut Shift) {
    let lab = station_grand_research::current(shift.world()).expect("the shift installs research");
    assert_eq!(lab.points, RESEARCH_BUDGET);
    let steel = entity_at(
        shift.world(),
        "SheetSteel1",
        center(station_grand_research::STEEL_CELL),
    );
    let at = shift.point(steel);
    shift.go(RESEARCHER, at, 1.1);
    shift.take(RESEARCHER, steel);
    let at = center(station_grand_research::STEEL_CELL);
    shift.go(RESEARCHER, at, 0.2);
    shift.use_on(RESEARCHER, lab.fabricator);
    shift.use_on(RESEARCHER, lab.console);
    assert!(station_grand_research::unlocked(
        shift.world(),
        lab.fabricator
    ));
    shift.use_on(RESEARCHER, lab.fabricator);
    let researcher = body(shift.server, RESEARCHER);
    let order = N::Struct(vec![
        (
            "actor".into(),
            N::Entity(shift.world().net_entity(researcher).unwrap()),
        ),
        (
            "machine".into(),
            N::Entity(shift.world().net_entity(lab.fabricator).unwrap()),
        ),
        (
            "connection".into(),
            N::UInt(shift.server.session(RESEARCHER).unwrap().connection().0),
        ),
        (
            "source_tick".into(),
            N::UInt(u64::from(shift.server.tick().0 + 1)),
        ),
        ("recipe".into(), N::str(RECIPE)),
        ("quantity".into(), N::UInt(1)),
    ]);
    shift.send(
        RESEARCHER,
        InputPayload::Event(ClientEvent {
            name: QUEUE_RECIPE_EVENT.into(),
            value: order,
        }),
    );
    assert!(
        shift
            .world()
            .get::<CraftingMachine>(lab.fabricator)
            .unwrap()
            .active()
            .is_some()
    );
    shift.server.step(32);
    shift.only(RECIPE);
    shift.note(
        "science: research unlocks a recipe and it is made",
        json!({"recipe": RECIPE}),
    );
}

/// Security: the warden opens the armory and draws the pistol.
fn armory(shift: &mut Shift) {
    let gate = entities_of(shift.world(), "AirlockBrigGlassLocked")
        .into_iter()
        .chain(gates_at(
            shift.world(),
            shift.station,
            Vector2i::new(60, 15),
        ))
        .find(|&door| shift.point(door) == Vec2::new(60.5, 15.5))
        .expect("the west armory gate");
    let rack = shift.only("CrucibleGrandArmoryRack");
    shift.go(WARDEN, Vec2::new(59.5, 15.5), 0.2);
    shift.use_on(WARDEN, gate);
    shift.walk(WARDEN, true, 68.25);
    shift.use_on(WARDEN, rack);
    let pistol = shift.hand(WARDEN).expect("the warden draws the pistol");
    assert_eq!(
        prototype(shift.world(), pistol),
        Some("CrucibleGrandArmoryPistol")
    );
    shift.note("security: the warden draws the armory pistol", json!({}));
}

fn gates_at(world: &World, station: EntityUid, cell: Vector2i) -> Vec<EntityUid> {
    crucible_map::entities_on_tile(world, station, cell)
        .into_iter()
        .filter(|&entity| world.has::<crucible_access::AccessDoor>(entity))
        .collect()
}

/// The shuttle comes by itself, takes the crew and ends the round with results.
fn evacuation(shift: &mut Shift, started: u32) {
    assert!(evacuation_countdown(shift.world()).is_none());
    for seat in LEAVING {
        shift.go(seat, center(STATION_LANDING), 0.2);
    }
    shift.note(
        "evacuation: the crew waits at the dock",
        json!({"people": LEAVING.len()}),
    );
    assert!(
        evacuation_countdown(shift.world()).is_none(),
        "nobody called the shuttle"
    );
    let limit = started + (ROUND_SECONDS as u32) * 30;
    while evacuation_countdown(shift.world()).is_none() {
        assert!(shift.server.tick().0 < limit, "the shuttle was not called");
        shift.server.step(1);
    }
    let countdown = evacuation_countdown(shift.world()).unwrap();
    shift.note(
        "evacuation: the shuttle is called automatically",
        json!({"after_seconds": (shift.server.tick().0 - started) / 30,
            "round_seconds": (countdown.deadline.0 - started) / 30}),
    );
    // The flight to the berth takes 150 ticks.
    shift.server.step(180);
    let station_gate = entity_at(shift.world(), GANGWAY, Vec2::new(111.5, 73.5));
    let cabin_gate = entity_at(shift.world(), GANGWAY, Vec2::new(1.5, 2.5));
    let shuttle = grid_of(shift.world(), cabin_gate);
    let mut refused = 0;
    for (index, seat) in LEAVING.into_iter().enumerate() {
        shift.use_on(seat, station_gate);
        assert_eq!(
            grid_of(shift.world(), body(shift.server, seat)),
            shuttle,
            "{} is on board",
            role(seat)
        );
        // The next passenger lands on the same spot and has to wait for a free floor.
        if let Some(&next) = LEAVING.get(index + 1) {
            shift.use_on(next, station_gate);
            refused += u32::from(grid_of(shift.world(), body(shift.server, next)) == shift.station);
        }
        let (function, _) = DIRECTIONS[index % DIRECTIONS.len()];
        shift.press(seat, function, true, None);
        shift.server.step(12);
        shift.press(seat, function, false, None);
        shift.server.step(3);
    }
    shift.note(
        "evacuation: the crew boards one by one",
        json!({"boarded": LEAVING.len(), "waited_for_the_landing": refused}),
    );
    while shift.server.runtime().rounds().phase() == RoundPhase::InRound {
        assert!(shift.server.tick().0 < limit + 30, "the round did not end");
        shift.server.step(1);
    }
    let ended = shift.server.tick().0;
    let snapshot = evacuation_snapshot(shift.world()).expect("the round has an evacuation record");
    let evacuated = |seat| {
        let actor = body(shift.server, seat);
        snapshot
            .outcomes
            .iter()
            .any(|row| row.body == actor && row.evacuated)
    };
    let result = shift.server.runtime().rounds().last_summary().unwrap();
    assert_eq!(result.end_reason.source, RoundEndSource::Rule);
    let people: Vec<_> = (0..ROLES.len())
        .map(|seat| {
            let objective = result.objectives.iter().find(|row| {
                row.objective == "evacuated" && row.player.as_ref() == Some(shift.server.user(seat))
            });
            assert_eq!(evacuated(seat), LEAVING.contains(&seat), "{}", role(seat));
            assert_eq!(
                objective.map(|row| row.completed),
                Some(LEAVING.contains(&seat)),
                "{} in the results",
                role(seat)
            );
            json!({"role": role(seat), "evacuated": evacuated(seat)})
        })
        .collect();
    shift.note(
        "results: the round ends with the shuttle",
        json!({"seconds": (ended - started) / 30, "people": people}),
    );
}

/// The next round starts clean without a server restart.
fn next_round(shift: &mut Shift) {
    let first = shift.server.runtime().rounds().round();
    for _ in 0..60 * 30 {
        if shift.server.runtime().rounds().phase() == RoundPhase::Lobby {
            break;
        }
        shift.server.step(1);
    }
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    for seat in 0..ROLES.len() {
        shift.server.set_ready(seat, true);
    }
    start(shift.server);
    shift.server.step(1);
    assert_eq!(shift.server.runtime().rounds().round(), first + 1);
    shift.station = grid_of(shift.world(), body(shift.server, CAPTAIN));
    shift.check_crew();
    let lab = station_grand_research::current(shift.world()).unwrap();
    assert_eq!(lab.points, RESEARCH_BUDGET);
    let bar = current_bar(shift.world()).unwrap();
    assert_eq!(shift.volume(bar.glass), 0);
    assert!(entities_of(shift.world(), MEAL).is_empty());
    assert!(evacuation_countdown(shift.world()).is_none());
    // The bar and the exhaust work again.
    cocktail(shift);
    panic_exhaust(shift);
    shift.note("next round: the station is new", json!({}));
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut shift = Shift::begin(server);
    let started = shift.server.tick().0;
    let map = verify_map(shift.world());
    // A department that fails does not hide the failures of the others.
    let departments: [(&str, fn(&mut Shift)); 7] = [
        ("energy", backup_power),
        ("atmosphere", panic_exhaust),
        ("supply and kitchen", meal),
        ("bar", cocktail),
        ("medicine", treatment),
        ("science", research),
        ("security", armory),
    ];
    let failed: Vec<_> = departments
        .into_iter()
        .filter(|(_, work)| catch_unwind(AssertUnwindSafe(|| work(&mut shift))).is_err())
        .map(|(name, _)| name)
        .collect();
    assert!(failed.is_empty(), "departments failed: {failed:?}");
    evacuation(&mut shift, started);
    next_round(&mut shift);
    let report = json!({
        "case": "shift", "preset": PRESET, "seed": SEED, "map": map.version,
        "map_sha256": map.sha256, "round_seconds": ROUND_SECONDS, "roles": ROLES,
        "events": shift.log,
    });
    fs::write(
        root.join("shift.json"),
        serde_json::to_string_pretty(&report).unwrap(),
    )
    .unwrap();
}
