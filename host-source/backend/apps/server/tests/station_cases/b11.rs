use std::{collections::BTreeMap, path::Path};

use crucible_access::AccessDoor;
use crucible_device_network::{connect_ports, disconnect_ports};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::{InteractionKind, InteractionRequest, check_reach};
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_DOWN, Physics};
use crucible_players::RolePriority;
use crucible_power_grid::{PowerLoad, is_load_powered};
use crucible_replication::{
    ButtonState, ClientEvent, InputCommand, InputControl, InputPayload, InputReceipt,
    NeutralValue as N, PlayerInput,
};
use crucible_roles::set_preferences;
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::grand_silicon_fixture::{
    CAMERA_ID, CAMERA_IN, CAMERA_OUT, CONTROL, CORE_OUT, CORE_POSITION, Circuit, DOOR_FILE_UID,
    DOOR_IN, REPORT, REQUEST_WINDOW, ROLE, Site, is_core, located, only_route, operator,
};
use super::map_witness::MapWitness;

#[path = "b11_evidence.rs"]
mod evidence;

pub(crate) const AI: usize = 0;
const MEDIC: usize = 1;
pub(crate) const SEED: u64 = 11_042;
pub(crate) const PRESET: &str = "StationGrand";

pub(crate) struct Shift<'a> {
    pub(crate) server: &'a mut TestServer,
    seats: [usize; 2],
    sequence: [u32; 2],
    trace: evidence::Trace,
}

impl<'a> Shift<'a> {
    pub(crate) fn start(server: &'a mut TestServer, silicon: bool) -> Self {
        let seats = [
            (
                "b11-operator",
                if silicon { ROLE } else { "StationEngineer" },
            ),
            ("b11-medic", "MedicalDoctor"),
        ]
        .map(|(name, role)| {
            let seat = server.join_lobby(name).unwrap();
            let user = server.user(seat).clone();
            set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.into(), RolePriority::High)]),
            );
            seat
        });
        let mut shift = Self {
            server,
            seats,
            sequence: [0; 2],
            trace: evidence::Trace::default(),
        };
        shift.start_round();
        shift.trace.admit(shift.server, shift.seats);
        shift
    }

    fn start_round(&mut self) {
        for seat in self.seats {
            self.server.set_ready(seat, true);
        }
        self.action("operator_start");
        self.server.runtime_mut().rounds_mut().request_start();
        self.server.step(4);
        assert_eq!(self.server.runtime().rounds().phase(), RoundPhase::InRound);
    }

    pub(crate) fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    pub(crate) fn body(&self, index: usize) -> EntityUid {
        self.server
            .session(self.seats[index])
            .unwrap()
            .entity()
            .unwrap()
    }

    fn site(&self) -> Site {
        self.world().resource::<Circuit>().unwrap().site
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn position(&self, entity: EntityUid) -> Vec2 {
        self.world()
            .get::<Transform>(entity)
            .unwrap()
            .local_position()
    }

    fn action(&mut self, operation: &str) {
        self.trace
            .action(self.server, self.server.tick().0, operation, Value::Null);
    }

    fn observe(&mut self, id: &str, target: &str, details: Value) {
        self.trace.observe(self.server, id, target, details);
    }

    fn send(&mut self, actor: usize, payload: InputPayload, bound: bool) {
        self.sequence[actor] += 1;
        let seat = self.seats[actor];
        let tick = self.server.tick().0 + 1;
        let actor_id = self.net(self.body(actor));
        let sequence = self.sequence[actor];
        let details = match &payload {
            InputPayload::Event(event) => {
                let Some(N::Str(camera)) = event.value.field("camera") else {
                    panic!("missing camera address")
                };
                let Some(N::Str(operation)) = event.value.field("operation") else {
                    panic!("missing camera operation")
                };
                json!({"actor": actor_id, "bound": bound, "sequence": sequence,
                       "function": event.name.as_ref(), "camera": camera.as_ref(), "command": operation.as_ref()})
            }
            InputPayload::Command(command) => json!({
                "actor": actor_id, "bound": bound, "sequence": sequence, "function": command.function.as_ref(),
                "state": format!("{:?}", command.state), "target": command.target.map(|target| target.to_string()),
            }),
        };
        self.trace.action(self.server, tick, "input", details);
        let input = PlayerInput {
            client_tick: Tick(tick),
            sub_tick: 0,
            sequence: self.sequence[actor],
            payload,
        };
        let receipt = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        self.server.step(1);
    }

    fn control(&mut self, actor: usize, camera: &str, operation: &str, bound: bool) {
        self.send(
            actor,
            InputPayload::Event(ClientEvent {
                name: CONTROL.into(),
                value: N::Struct(vec![
                    ("camera".into(), N::str(camera)),
                    ("operation".into(), N::str(operation)),
                ]),
            }),
            bound,
        );
    }

    fn command(&mut self, actor: usize, name: &str, state: ButtonState, target: Option<EntityUid>) {
        let target = target.map(|uid| self.world().net_entity(uid).unwrap());
        self.send(
            actor,
            InputPayload::Command(InputCommand {
                function: name.into(),
                state,
                coordinates: None,
                target,
            }),
            true,
        );
    }

    fn reports(&self, actor: usize) -> Vec<&N> {
        self.server
            .client(self.seats[actor])
            .events
            .iter()
            .filter(|event| event.event.name.as_ref() == REPORT)
            .map(|event| &event.event.value)
            .collect()
    }

    fn door(&self, site: Site) -> AccessDoor {
        *self.world().get::<AccessDoor>(site.door).unwrap()
    }

    fn walk_south_to(&mut self, limit: f32) {
        let doctor = self.body(MEDIC);
        self.command(MEDIC, MOVE_DOWN, ButtonState::Down, None);
        for _ in 0..160 {
            if self
                .world()
                .get::<Transform>(doctor)
                .unwrap()
                .local_position()
                .y
                <= limit
            {
                break;
            }
            self.server.step(1);
        }
        self.command(MEDIC, MOVE_DOWN, ButtonState::Up, None);
        assert!(
            self.world()
                .get::<Transform>(doctor)
                .unwrap()
                .local_position()
                .y
                <= limit
        );
    }

    fn take_picture(&mut self) {
        let before = self.reports(AI).len();
        let world = self.world();
        let circuit = world.resource::<Circuit>().unwrap();
        let session = self.server.session(self.seats[AI]).unwrap();
        let origin = (
            session.connection(),
            InputControl {
                entity: self.body(AI),
                generation: session.control_generation(),
                round: self.server.runtime().rounds().round(),
                track_held: false,
            },
        );
        assert_eq!(
            operator(world, circuit, origin).as_ref(),
            Some(session.user()),
            "active preset {:?}, phase {:?}, owner {:?}, expected body {:?}, core {:?}, camera {:?}, door {:?}",
            crucible_rounds::active_preset(world),
            self.server.runtime().rounds().phase(),
            crucible_roles::bound_input_owner(world, self.body(AI), origin),
            circuit.core,
            self.position(self.body(AI)),
            self.position(circuit.site.camera),
            self.position(circuit.site.door),
        );
        self.control(AI, CAMERA_ID, "view", true);
        assert_eq!(
            self.reports(AI).len(),
            before,
            "the core cannot answer before delivery"
        );
        let accepted = self
            .world()
            .resource::<Circuit>()
            .unwrap()
            .pending
            .is_some();
        self.server.step(3);
        let circuit = self.world().resource::<Circuit>().unwrap();
        let site = circuit.site;
        let core = self.body(AI);
        assert_eq!(
            self.reports(AI).len(),
            before + 1,
            "camera reply at round {}, tick {}, accepted input: {accepted}, pending: {}, view: {}, powered: {:?}, routes: {:?}",
            site.round,
            self.server.tick().0,
            circuit.pending.is_some(),
            circuit.view.is_some(),
            [core, site.camera, site.door].map(|entity| is_load_powered(self.world(), entity)),
            [
                only_route(self.world(), core, CORE_OUT, site.camera, CAMERA_IN),
                only_route(self.world(), site.camera, CAMERA_OUT, site.door, DOOR_IN),
            ],
        );
        let reports = self.reports(AI);
        let report = reports.last().unwrap();
        assert_eq!(report.field("operation"), Some(&N::str("view")));
        assert_eq!(
            report.field("door"),
            Some(&N::Entity(
                self.world().net_entity(self.site().door).unwrap()
            ))
        );
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    evidence_dir: Option<&Path>,
    verify_map: impl FnOnce(&World) -> Option<MapWitness>,
) {
    let mut shift = Shift::start(server, true);
    let map = verify_map(shift.world());
    let site = shift.site();
    let core = shift.body(AI);
    let medic = shift.body(MEDIC);
    let core_net = shift.net(core);
    let medic_net = shift.net(medic);
    let camera_net = shift.net(site.camera);
    let door_net = shift.net(site.door);
    assert!(located(shift.world(), core, site.grid, CORE_POSITION));
    assert!(is_core(shift.world(), core));
    assert!(
        shift
            .server
            .runtime()
            .rounds()
            .participants()
            .iter()
            .any(|member| { member.role == ROLE && member.entity == Some(core) })
    );
    assert!(
        [core, site.camera, site.door]
            .into_iter()
            .all(|uid| is_load_powered(shift.world(), uid))
    );
    assert!(
        check_reach(
            shift.world(),
            InteractionRequest {
                actor: core,
                target: site.door,
                range: 2.0,
                kind: InteractionKind::Hand,
            }
        )
        .is_err()
    );
    assert!(!shift.door(site).is_open());
    let beyond_reach = check_reach(
        shift.world(),
        InteractionRequest {
            actor: core,
            target: site.door,
            range: 2.0,
            kind: InteractionKind::Hand,
        },
    )
    .is_err();
    let powered = [core, site.camera, site.door].map(|uid| is_load_powered(shift.world(), uid));
    shift.observe(
        "ordinary_ai_and_medic_admit_to_distant_positions",
        &core_net,
        json!({"core": core_net, "medic": medic_net, "camera": camera_net, "door": door_net,
               "core_position": [shift.position(core).x, shift.position(core).y],
               "door_position": [shift.position(site.door).x, shift.position(site.door).y],
               "beyond_reach": beyond_reach,
               "powered": powered,
               "file_uid": DOOR_FILE_UID}),
    );

    shift.control(AI, CAMERA_ID, "open", true);
    shift.control(AI, CAMERA_ID, "view", false);
    shift.control(AI, "unregistered-camera", "view", true);
    shift.control(MEDIC, CAMERA_ID, "view", true);
    shift.server.step(4);
    assert!(shift.reports(AI).is_empty());
    assert!(shift.reports(MEDIC).is_empty());
    assert!(!shift.door(site).is_open());
    let invalid_reports = [shift.reports(AI).len(), shift.reports(MEDIC).len()];

    shift.take_picture();
    shift.observe(
        "camera_report_is_private_and_bound_to_the_original_door",
        &camera_net,
        json!({"camera": camera_net, "door": door_net, "address": CAMERA_ID,
               "invalid_reports": invalid_reports,
               "reports": [shift.reports(AI).len(), shift.reports(MEDIC).len()],
               "loaded_link": only_route(shift.world(), site.camera, CAMERA_OUT, site.door, DOOR_IN)}),
    );
    let expiry = Tick(shift.server.tick().0 + 1);
    shift.action("set_report_expiry");
    let circuit = shift.world_mut().resource_mut::<Circuit>().unwrap();
    circuit.view.as_mut().unwrap().expires = expiry;
    shift.control(AI, CAMERA_ID, "bolt", true);
    assert!(
        shift
            .world()
            .resource::<Circuit>()
            .unwrap()
            .pending
            .is_some()
    );
    shift.server.step(3);
    assert!(!shift.door(site).is_locked());
    assert!(shift.world().resource::<Circuit>().unwrap().view.is_none());
    shift.observe(
        "expired_camera_report_discards_the_queued_command",
        &door_net,
        json!({"expiry": expiry.0, "locked": shift.door(site).is_locked(),
               "view_present": shift.world().resource::<Circuit>().unwrap().view.is_some(),
               "reports": shift.reports(AI).len()}),
    );

    shift.take_picture();
    shift.control(AI, CAMERA_ID, "bolt", true);
    assert!(
        !shift.door(site).is_locked(),
        "the queued command cannot bolt immediately"
    );
    shift.server.step(3);
    assert!(shift.door(site).is_locked());
    let bolt_tick = shift.server.tick().0;
    shift.walk_south_to(37.8);
    shift.command(MEDIC, "Use", ButtonState::Down, Some(site.door));
    assert!(shift.door(site).is_locked());
    assert!(!shift.door(site).is_open());
    assert!(shift.world().get::<Physics>(site.door).unwrap().can_collide);
    shift.observe(
        "remote_bolts_preserve_collision_and_refuse_local_use",
        &door_net,
        json!({"medic": medic_net, "bolt_tick": bolt_tick,
               "locked": shift.door(site).is_locked(), "open": shift.door(site).is_open(),
               "collidable": shift.world().get::<Physics>(site.door).unwrap().can_collide,
               "medic_position": [shift.position(medic).x, shift.position(medic).y]}),
    );

    shift.control(AI, CAMERA_ID, "open", true);
    shift.server.step(3);
    assert!(!shift.door(site).is_open());

    shift.control(AI, CAMERA_ID, "unbolt", true);
    shift.action("disconnect_camera_to_door");
    assert!(
        disconnect_ports(
            shift.world_mut(),
            site.camera,
            CAMERA_OUT,
            site.door,
            DOOR_IN
        )
        .unwrap()
    );
    shift.server.step(REQUEST_WINDOW + 1);
    assert!(shift.door(site).is_locked());
    let cut_preserves_bolt = shift.door(site).is_locked();
    assert!(shift.world().resource::<Circuit>().unwrap().view.is_none());
    shift.action("reconnect_camera_to_door");
    assert!(
        connect_ports(
            shift.world_mut(),
            site.camera,
            CAMERA_OUT,
            site.door,
            DOOR_IN
        )
        .unwrap()
    );
    shift.control(AI, CAMERA_ID, "unbolt", true);
    shift.server.step(3);
    assert!(
        shift.door(site).is_locked(),
        "a restored link needs a fresh camera report"
    );
    let restored_needs_report = shift.door(site).is_locked();

    shift.take_picture();
    shift.action("remove_camera_load");
    let load = *shift.world().get::<PowerLoad>(site.camera).unwrap();
    let removed = shift.world_mut().remove_component::<PowerLoad>(site.camera);
    assert!(removed);
    shift.server.step(3);
    assert!(!is_load_powered(shift.world(), site.camera));
    shift.control(AI, CAMERA_ID, "unbolt", true);
    shift.server.step(3);
    assert!(shift.door(site).is_locked());
    let outage_preserves_bolt = shift.door(site).is_locked();
    shift.action("restore_camera_load");
    shift.world_mut().add_component(site.camera, load).unwrap();
    shift.server.step(3);
    assert!(is_load_powered(shift.world(), site.camera));
    shift.observe(
        "broken_link_and_camera_outage_preserve_the_locked_door",
        &door_net,
        json!({"cut_preserves_bolt": cut_preserves_bolt, "restored_needs_report": restored_needs_report,
               "outage_preserves_bolt": outage_preserves_bolt, "camera_restored": is_load_powered(shift.world(), site.camera)}),
    );

    shift.take_picture();
    shift.control(AI, CAMERA_ID, "unbolt", true);
    shift.server.step(3);
    assert!(!shift.door(site).is_locked());
    shift.control(AI, CAMERA_ID, "open", true);
    shift.server.step(3);
    let open_tick = shift.server.tick().0;
    assert!(shift.door(site).is_open());
    assert!(!shift.world().get::<Physics>(site.door).unwrap().can_collide);
    shift.walk_south_to(35.9);
    assert!(shift.reports(MEDIC).is_empty());
    assert_eq!(shift.body(AI), core);
    assert!(located(shift.world(), core, site.grid, CORE_POSITION));
    shift.observe(
        "unbolt_and_open_allow_ordinary_medical_crossing",
        &door_net,
        json!({"open_tick": open_tick, "medic": medic_net, "core": shift.net(shift.body(AI)),
               "core_anchored": located(shift.world(), core, site.grid, CORE_POSITION),
               "medic_position": [shift.position(medic).x, shift.position(medic).y],
               "open": shift.door(site).is_open(), "locked": shift.door(site).is_locked(),
               "collidable": shift.world().get::<Physics>(site.door).unwrap().can_collide,
               "crew_reports": shift.reports(MEDIC).len()}),
    );

    shift.action("operator_end");
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("B-11 route complete");
    for _ in 0..90 {
        shift.server.step(1);
        if shift.server.runtime().rounds().phase() == RoundPhase::Lobby {
            break;
        }
    }
    assert!(shift.world().resource::<Circuit>().is_none());
    shift.start_round();
    let fresh = shift.site();
    assert_ne!(fresh.round, site.round);
    assert_ne!(fresh.door, site.door);
    assert_ne!(fresh.camera, site.camera);
    assert_ne!(shift.body(AI), core);
    assert!(!shift.door(fresh).is_open());
    assert!(shift.world().resource::<Circuit>().unwrap().view.is_none());
    let fresh_view_empty = shift.world().resource::<Circuit>().unwrap().view.is_none();
    shift.take_picture();
    let new_door = shift.net(fresh.door);
    shift.observe(
        "ordinary_restart_replaces_the_camera_circuit",
        &new_door,
        json!({"new_round": fresh.round, "door": new_door, "camera": shift.net(fresh.camera),
               "core": shift.net(shift.body(AI)), "old_camera_gone": shift.world().terminating_or_deleted(site.camera),
               "old_door_gone": shift.world().terminating_or_deleted(site.door),
               "fresh_view_empty": fresh_view_empty, "fresh_door_open": shift.door(fresh).is_open()}),
    );
    eprintln!(
        "B11 round={} bolt={bolt_tick} open={open_tick} next_round={}",
        site.round, fresh.round
    );
    if let Some(root) = evidence_dir {
        shift
            .trace
            .write(shift.server, root, map.expect("verified Grand map"));
    }
}
