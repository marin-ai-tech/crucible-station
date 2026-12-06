//! U4.1 B-07 exercises both department readers through the bound Station input path.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::sync::Arc;

use super::MapWitness;
use crucible_access::{
    AccessCredential, AccessDoor, AccessReader, DoorReject, DoorTransition, PoweredDoorObservation,
    observe_powered_door, observed_powered_door,
};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::active_hand_item;
use crucible_items::equipped_item;
use crucible_loop::{CurrentRoundPhase, RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP, Physics, WALK};
use crucible_players::{RolePriority, SessionStatus};
use crucible_power_grid::{PowerLoad, is_load_powered};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::RoleDocument;
use crucible_testkit::TestServer;
use crucible_vitals::{VitalState, Vitals};
use serde_json::{Value, json};

const CASE: &str = "B-07";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4101;
// Grand gained an engineering repeater after the original B-07 fixture was recorded.
const MAP_SHA: &str = "13716db0325912c226a030196c92383a4cc4f824a0d453a7a3c5fc64bec1bb1c";
const MAX_WALK_TICKS: u32 = 300;
const ALIGNMENT: f32 = 0.16;

fn new_file(dir: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(name))
        .unwrap_or_else(|error| panic!("could not create {name}: {error}"))
}

fn write_record(file: &mut File, value: Value) {
    writeln!(file, "{value}").expect("write B-07 evidence");
}

fn net(world: &World, entity: EntityUid) -> String {
    world
        .net_entity(entity)
        .expect("evidence entity net ID")
        .to_string()
}

fn transform(world: &World, entity: EntityUid) -> &Transform {
    world.get::<Transform>(entity).expect("map transform")
}

#[derive(Clone, Copy)]
enum Axis {
    X,
    Y,
}

impl Axis {
    fn get(self, point: Vec2) -> f32 {
        match self {
            Self::X => point.x,
            Self::Y => point.y,
        }
    }

    fn perpendicular(self) -> Self {
        match self {
            Self::X => Self::Y,
            Self::Y => Self::X,
        }
    }

    fn function(self, step: f32) -> &'static str {
        match self {
            Self::X if step > 0.0 => MOVE_RIGHT,
            Self::X => MOVE_LEFT,
            Self::Y if step > 0.0 => MOVE_UP,
            Self::Y => MOVE_DOWN,
        }
    }
}

#[derive(Clone, Copy)]
struct Crew {
    seat: usize,
    body: EntityUid,
    card: EntityUid,
    role: &'static str,
    name: &'static str,
    tag: &'static str,
    missing_tag: &'static str,
    teleports: u32,
}

struct Entry {
    name: &'static str,
    role: &'static str,
    tag: &'static str,
    missing_tag: &'static str,
}

const DOCTOR: Entry = Entry {
    name: "b07-medical",
    role: "MedicalDoctor",
    tag: "Medical",
    missing_tag: "Brig",
};
const OFFICER: Entry = Entry {
    name: "b07-security",
    role: "SecurityOfficer",
    tag: "Brig",
    missing_tag: "Medical",
};

#[derive(Clone, Copy)]
struct Reader {
    file_uid: u32,
    center: Vec2,
    axis: Axis,
    direction: f32,
    foreign_side: f32,
    tag: &'static str,
    deny_id: &'static str,
    open_id: &'static str,
    cross_id: &'static str,
    crossed: &'static str,
}

const MEDICAL: Reader = Reader {
    file_uid: 3425,
    center: Vec2::new(14.5, 36.5),
    axis: Axis::Y,
    direction: -1.0,
    foreign_side: 1.0,
    tag: "Medical",
    deny_id: "security_denied_medical",
    open_id: "doctor_opened_medical",
    cross_id: "doctor_crossed_medical",
    crossed: "crossed_south",
};
const BRIG: Reader = Reader {
    file_uid: 3428,
    center: Vec2::new(47.5, 15.5),
    axis: Axis::X,
    direction: 1.0,
    foreign_side: -1.0,
    tag: "Brig",
    deny_id: "doctor_denied_brig",
    open_id: "security_opened_brig",
    cross_id: "security_crossed_brig",
    crossed: "crossed_east",
};

impl Reader {
    fn find(self, world: &World, grid: EntityUid) -> EntityUid {
        let mut candidates = world
            .query::<(AccessDoor, AccessReader, PowerLoad, Transform)>()
            .into_snapshot()
            .into_iter()
            .filter(|&target| {
                let pose = transform(world, target);
                let access = world.get::<AccessReader>(target).unwrap();
                pose.parent() == Some(grid)
                    && pose.local_position() == self.center
                    && matches!(access.alternatives(),
                        [only] if only.len() == 1 && only.contains(self.tag))
            });
        let target = candidates
            .next()
            .expect("authored powered department reader");
        assert!(
            candidates.next().is_none(),
            "ambiguous reader at {:?}",
            self.center
        );
        target
    }

    fn signed(self, point: Vec2) -> f32 {
        self.axis.get(point - self.center) * self.direction
    }

    fn lateral(self, point: Vec2) -> f32 {
        self.axis.perpendicular().get(point - self.center).abs()
    }
}

struct Case<'a> {
    server: &'a mut TestServer,
    actions: File,
    checks: File,
    sequence: u32,
}

impl Case<'_> {
    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn action(&mut self, name: &str, parameters: Value) {
        write_record(
            &mut self.actions,
            json!({"case":CASE,"operation":name,"tick":self.server.tick().0,
                "round":self.server.runtime().rounds().round(),"parameters":parameters}),
        );
    }

    fn advance(&mut self, ticks: u32) {
        self.action("advance", json!({"ticks":ticks}));
        self.server.step(ticks);
    }

    fn join(&mut self, entry: &Entry) -> usize {
        self.action("join_lobby", json!({"name":entry.name}));
        let seat = self.server.join_lobby(entry.name).unwrap();
        let user = self.server.user(seat).clone();
        self.action(
            "set_preferences",
            json!({"name":entry.name,"role":entry.role,"priority":"High"}),
        );
        crucible_roles::set_preferences(
            self.server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([(entry.role.to_owned(), RolePriority::High)]),
        );
        self.action("set_ready", json!({"name":entry.name,"ready":true}));
        self.server.set_ready(seat, true);
        seat
    }

    fn crew(&self, entry: &Entry, seat: usize) -> Crew {
        let session = self.server.session(seat).unwrap();
        let body = session
            .entity()
            .expect("controlled character after admission");
        let crew = Crew {
            seat,
            body,
            card: equipped_item(self.world(), body, "id").expect("issued ID"),
            role: entry.role,
            name: entry.name,
            tag: entry.tag,
            missing_tag: entry.missing_tag,
            teleports: transform(self.world(), body).teleport_count(),
        };
        self.verify_crew(crew);
        crew
    }

    fn verify_crew(&self, crew: Crew) {
        let session = self.server.session(crew.seat).unwrap();
        assert_eq!(session.status(), SessionStatus::InGame);
        assert_eq!(session.entity(), Some(crew.body));
        let participant = self
            .server
            .runtime()
            .rounds()
            .participants()
            .iter()
            .find(|entry| &entry.player == self.server.user(crew.seat))
            .unwrap();
        assert_eq!(participant.role, crew.role);
        assert_eq!(participant.entity, Some(crew.body));
        assert_eq!(
            self.world().get::<Vitals>(crew.body).unwrap().state(),
            VitalState::Alive
        );
        assert_eq!(
            transform(self.world(), crew.body).teleport_count(),
            crew.teleports
        );
        assert_eq!(
            equipped_item(self.world(), crew.body, "id"),
            Some(crew.card)
        );
        assert_eq!(transform(self.world(), crew.card).parent(), Some(crew.body));
        assert_eq!(
            self.world().get::<RoleDocument>(crew.card).unwrap().role,
            crew.role
        );
        let tags = self
            .world()
            .get::<AccessCredential>(crew.card)
            .unwrap()
            .tags();
        assert!(
            tags.contains("Common") && tags.contains(crew.tag) && !tags.contains(crew.missing_tag)
        );
    }

    fn position(&self, crew: Crew) -> Vec2 {
        transform(self.world(), crew.body).local_position()
    }

    fn check(
        &mut self,
        crew: Crew,
        target: EntityUid,
        id: &str,
        expected: &str,
        actual: &str,
        details: Value,
    ) {
        let world = self.world();
        let phase = world.resource::<CurrentRoundPhase>().unwrap();
        assert_eq!(phase.phase, RoundPhase::InRound);
        let observation = json!({"case":CASE,"id":id,"expected":expected,"actual":actual,
            "tick":world.current_tick().0,"actor":net(world,crew.body),"target":net(world,target),
            "round":phase.round.to_string(),"details":details});
        write_record(&mut self.checks, observation);
        assert_eq!(actual, expected, "{CASE}/{id}");
    }

    fn command(
        &mut self,
        crew: Crew,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
    ) {
        self.sequence += 1;
        let target = target.map(|entity| self.world().net_entity(entity).unwrap());
        let client_tick = Tick(self.server.tick().0 + 1);
        self.action(
            "bound_input",
            json!({"seat":crew.name,"sequence":self.sequence,
            "client_tick":client_tick.0,"function":function,"state":format!("{state:?}"),
            "target":target.map(|id| id.to_string())}),
        );
        assert_eq!(
            self.server.send_bound_input(
                crew.seat,
                PlayerInput {
                    client_tick,
                    sub_tick: 0,
                    sequence: self.sequence,
                    payload: InputPayload::Command(InputCommand {
                        function: Arc::from(function),
                        state,
                        coordinates: None,
                        target,
                    }),
                }
            ),
            InputReceipt::Queued,
        );
        self.advance(1);
    }

    fn walk(&mut self, crew: Crew, axis: Axis, goal: f32) {
        self.walk_observed(crew, axis, goal, |_| {});
    }

    fn walk_observed(&mut self, crew: Crew, axis: Axis, goal: f32, mut observe: impl FnMut(&Self)) {
        for _ in 0..3 {
            let start = self.position(crew);
            let error = goal - axis.get(start);
            if error.abs() <= ALIGNMENT {
                self.verify_crew(crew);
                return;
            }
            let direction = error.signum();
            let function = axis.function(direction);
            self.action(
                "waypoint",
                json!({"seat":crew.name,"function":function,"goal":goal,
                "start":[start.x,start.y]}),
            );
            self.command(crew, function, ButtonState::Down, None);
            observe(self);
            let from = self.server.tick().0;
            for _ in 0..MAX_WALK_TICKS {
                if (goal - axis.get(self.position(crew))) * direction <= 0.04 {
                    break;
                }
                self.server.step(1);
                observe(self);
            }
            let ticks = self.server.tick().0 - from;
            let at = self.position(crew);
            self.action(
                "walk_observed",
                json!({"seat":crew.name,"from_tick":from,"ticks":ticks,
                "position":[at.x,at.y],"goal":goal}),
            );
            self.command(crew, function, ButtonState::Up, None);
            observe(self);
            self.advance(2);
            observe(self);
            assert!(
                ticks < MAX_WALK_TICKS,
                "{} could not reach {goal} along {function}; stopped at {at:?}",
                crew.name
            );
        }
        let at = self.position(crew);
        assert!(
            (axis.get(at) - goal).abs() <= ALIGNMENT,
            "{} could not align at {goal}; stopped at {at:?}",
            crew.name
        );
        self.verify_crew(crew);
    }

    fn use_reader(&mut self, crew: Crew, target: EntityUid) -> PoweredDoorObservation {
        self.verify_crew(crew);
        assert_eq!(active_hand_item(self.world(), crew.body), Ok(None));
        assert!(
            (self.position(crew) - transform(self.world(), target).local_position()).length()
                <= 2.0,
            "ordinary Use must start in reach"
        );
        observe_powered_door(self.server.runtime_mut().world_mut(), crew.body, target);
        self.command(crew, "Use", ButtonState::Down, Some(target));
        let decision = observed_powered_door(self.world(), crew.body, target)
            .expect("door processed the actor's Use");
        assert_eq!(
            decision.attempts, 1,
            "one Use must produce one door decision"
        );
        decision
    }

    fn door_state(&self, target: EntityUid, expected_open: bool) -> bool {
        let world = self.world();
        let door = world.get::<AccessDoor>(target).unwrap();
        let physics = world.get::<Physics>(target).unwrap();
        door.is_open() == expected_open
            && !door.is_locked()
            && (physics.can_collide != expected_open)
            && is_load_powered(world, target)
    }

    fn deny(&mut self, reader: Reader, target: EntityUid, foreign: Crew) {
        assert!(self.door_state(target, false));
        let start = self.position(foreign);
        assert!(reader.signed(start) * reader.foreign_side > 0.5);
        let decision = self.use_reader(foreign, target);
        let exact = decision.opening && decision.result == Err(DoorReject::AccessDenied);
        let actual = if exact && self.door_state(target, false) {
            "access_denied_closed"
        } else {
            "unexpected"
        };
        let results = [format!("{:?}", decision.result)];
        let card = net(self.world(), foreign.card);
        self.check(
            foreign,
            target,
            reader.deny_id,
            "access_denied_closed",
            actual,
            json!({"file_uid":reader.file_uid,"card":card,"production_results":results,
                "closed":!self.world().get::<AccessDoor>(target).unwrap().is_open(),
                "powered":is_load_powered(self.world(),target),"actor_local":[start.x,start.y]}),
        );
    }

    fn open_and_cross(
        &mut self,
        reader: Reader,
        target: EntityUid,
        owner: Crew,
        foreign: Crew,
        goal: f32,
    ) {
        assert!(self.door_state(target, false));
        self.verify_crew(foreign);
        let before = self.position(owner);
        let foreign_before = self.position(foreign);
        assert!(reader.signed(before) < -0.5 && reader.lateral(before) <= ALIGNMENT);
        assert!(reader.signed(foreign_before) * reader.foreign_side > 0.5);
        let decision = self.use_reader(owner, target);
        let changed = decision.opening && decision.result == Ok(DoorTransition::Changed);
        let opened = if changed && self.door_state(target, true) {
            "powered_open"
        } else {
            "unexpected"
        };
        let source_tick = self.server.tick().0;
        let card = net(self.world(), owner.card);
        self.check(
            owner,
            target,
            reader.open_id,
            "powered_open",
            opened,
            json!({"file_uid":reader.file_uid,"card":card,"production_open":changed,
                "actor_local":[before.x,before.y]}),
        );

        let mut plane = None;
        self.walk_observed(owner, reader.axis, goal, |case| {
            let position = case.position(owner);
            assert!(
                case.door_state(target, true),
                "reader must stay powered and open through crossing"
            );
            assert!(
                reader.lateral(position) <= 0.5,
                "owner must traverse the aperture"
            );
            assert!(
                reader.signed(case.position(foreign)) * reader.foreign_side > 0.5,
                "foreign actor crossed during the positive control"
            );
            if reader.signed(position) >= 0.0 && plane.is_none() {
                plane = Some((case.server.tick().0, [position.x, position.y]));
            }
        });
        let after = self.position(owner);
        let foreign_after = self.position(foreign);
        let crossed = if plane.is_some() && reader.signed(after) > 0.5 {
            reader.crossed
        } else {
            "uncrossed"
        };
        let foreign_net = net(self.world(), foreign.body);
        self.check(
            owner,
            target,
            reader.cross_id,
            reader.crossed,
            crossed,
            json!({"file_uid":reader.file_uid,"opening_tick":source_tick,"plane":plane,
                "before":[before.x,before.y],"after":[after.x,after.y],"foreign":foreign_net,
                "foreign_before":[foreign_before.x,foreign_before.y],
                "foreign_after":[foreign_after.x,foreign_after.y]}),
        );
        self.verify_crew(owner);
        self.verify_crew(foreign);
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    dir: &Path,
    duration: Option<u64>,
    map_witness: impl FnOnce(&World) -> MapWitness,
) {
    let mut case = Case {
        server,
        actions: new_file(dir, "actions.jsonl"),
        checks: new_file(dir, "observations.jsonl"),
        sequence: 0,
    };
    let medical = case.join(&DOCTOR);
    let security = case.join(&OFFICER);
    case.action("request_start", json!({"source":"test operator"}));
    case.server.runtime_mut().rounds_mut().request_start();
    case.advance(2);
    assert_eq!(case.server.runtime().rounds().phase(), RoundPhase::InRound);
    assert_eq!(case.server.runtime().rounds().participants().len(), 2);

    let doctor = case.crew(&DOCTOR, medical);
    let officer = case.crew(&OFFICER, security);
    let world = case.world();
    let grid = transform(world, doctor.body).grid_uid().unwrap();
    assert_eq!(transform(world, officer.body).grid_uid(), Some(grid));
    let medical_door = MEDICAL.find(world, grid);
    let brig_door = BRIG.find(world, grid);
    assert_ne!(medical_door, brig_door);
    assert_ne!(doctor.card, officer.card);
    let map = map_witness(world);
    assert_eq!(map.sha256, MAP_SHA);
    assert_eq!(map.version, format!("grand@{}", &map.sha256[..12]));
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    let mut evidence_config = json!({
            "case":CASE,"preset":crucible_rounds::active_preset(world).unwrap(),
            "map_sha256":map.sha256,"map_version":map.version,"map_entities":map.entities,
            "grid":net(world,grid),"tick_rate":world.resource::<SimTime>().unwrap().tick_rate(),
            "seed":world.resource::<SimRng>().unwrap().seed().to_string(),
            "round":case.server.runtime().rounds().round().to_string(),"first_tick":world.current_tick().0,
            "lobby_seconds":90,"round_seconds":duration,
            "participants":[{"id":net(world,doctor.body),"name":doctor.name,"role":doctor.role},
                            {"id":net(world,officer.body),"name":officer.name,"role":officer.role}],
            "conditions":["ordinary role admission and bound Station inputs",
                "fresh pinned Grand map, seed 4101, MedicalDoor 3425 and BrigDoor 3428",
                "real collision-aware route, no position or credential edits"],
    });
    assert!(case.door_state(medical_door, false) && case.door_state(brig_door, false));
    for crew in [doctor, officer] {
        case.command(crew, WALK, ButtonState::Down, None);
    }

    // The common corridor uses the same apertures as the sealed native run.
    case.walk(doctor, Axis::Y, 38.1);
    case.walk(officer, Axis::Y, 15.5);
    case.walk(officer, Axis::X, 27.5);
    case.walk(officer, Axis::X, 14.5);
    case.walk(officer, Axis::Y, 34.9);
    case.deny(MEDICAL, medical_door, officer);
    case.walk(officer, Axis::X, 12.9);
    case.open_and_cross(MEDICAL, medical_door, doctor, officer, 34.6);

    case.walk(doctor, Axis::Y, 15.5);
    case.walk(doctor, Axis::X, 27.5);
    case.walk(doctor, Axis::X, 40.5);
    case.walk(doctor, Axis::X, 45.9);
    case.walk(officer, Axis::X, 14.5);
    case.walk(officer, Axis::Y, 15.5);
    case.walk(officer, Axis::X, 27.5);
    case.walk(officer, Axis::X, 40.5);
    case.walk(officer, Axis::X, 43.1);
    case.deny(BRIG, brig_door, doctor);
    case.walk(doctor, Axis::Y, 17.1);
    case.walk(officer, Axis::X, 46.1);
    case.open_and_cross(BRIG, brig_door, officer, doctor, 49.0);

    for crew in [doctor, officer] {
        case.command(crew, WALK, ButtonState::Up, None);
        assert_eq!(transform(case.world(), crew.body).grid_uid(), Some(grid));
    }
    evidence_config["observed_tick"] = json!(case.world().current_tick().0);
    write_record(&mut new_file(dir, "config.json"), evidence_config);
}
