//! The D-22 gameplay trajectory shared by the built-in and signed Station.

use std::{collections::BTreeMap, path::Path};

use crucible_device_network::{
    BinarySignalReceiver, DeviceDelivery, DeviceSignal, GAS_ALARM_OUTPUT, route_signal,
};
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_environment::{
    CellKey, GasCellSampleCommitted, GasSample, QUANTA_PER_UNIT, last_balance, sample,
};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::active_hand_item;
use crucible_loop::{RoundPhase, RoundStarted};
use crucible_map::{Transform, Vec2, Vector2i};
use crucible_physics::ecs::MOVE_RIGHT;
use crucible_players::RolePriority;
use crucible_power_grid::{
    PowerCable, PowerGridState, scrubber_control::GasScrubber, vent_control::ReturnVent,
};
use crucible_replication::{
    ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput, ReplicationState,
};
use crucible_rounds::RoundRuleInvoked;
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::map_witness::MapWitness;

#[path = "d22/evidence.rs"]
mod evidence;

pub(crate) const PLASMA_PRESET: &str = "StationGrandPlasmaLeak";
const GAS_LEAK_RULE: &str = "station-grand-gas-leak";
const LEAK_DELAY: u32 = 24;
pub(super) const ROLES: [&str; 2] = ["ChiefEngineer", "StationEngineer"];
pub(super) const TRACER: &str = "GrandLeakTracer";
pub(super) const PLASMA: &str = "Plasma";
pub(super) const CAP_MILLI_KPA: u32 = 101_300;
pub(super) const ROOM: Vector2i = Vector2i::new(16, 29);
pub(crate) const SEED: u64 = 4122;

#[derive(Default)]
struct ScenarioTrace {
    started: Option<Tick>,
    scheduled: Vec<RoundRuleInvoked>,
}

#[derive(Default)]
struct Observed {
    sample: Option<GasCellSampleCommitted>,
    signals: Vec<(Tick, DeviceSignal)>,
}

impl Component for Observed {}

struct ObserveScenario;

impl System for ObserveScenario {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.insert_resource(ScenarioTrace::default());
        init.subscribe_broadcast::<RoundStarted, _>(|world, _| {
            let tick = world.current_tick();
            world.resource_mut::<ScenarioTrace>().unwrap().started = Some(tick);
        });
        init.subscribe_broadcast::<RoundRuleInvoked, _>(|world, event| {
            if event.event == GAS_LEAK_RULE {
                world
                    .resource_mut::<ScenarioTrace>()
                    .unwrap()
                    .scheduled
                    .push(event.clone());
            }
        });
        init.subscribe::<Observed, GasCellSampleCommitted, _>(|world, owner, report| {
            assert!(report.is_current(world));
            world.get_mut::<Observed>(owner).unwrap().sample = Some(report.clone());
        });
        init.subscribe::<Observed, DeviceSignal, _>(|world, target, signal| {
            let tick = world.current_tick();
            world
                .get_mut::<Observed>(target)
                .unwrap()
                .signals
                .push((tick, signal.clone()));
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<Observed>::new("D22ScenarioObserved"))
        .system(ObserveScenario);
}

pub(super) fn world(server: &TestServer) -> &World {
    server.runtime().world()
}

pub(super) fn center(tile: Vector2i) -> Vec2 {
    Vec2::new(tile.x as f32 + 0.5, tile.y as f32 + 0.5)
}

pub(super) fn position(world: &World, entity: EntityUid) -> &Transform {
    world.get::<Transform>(entity).unwrap()
}

fn observed(world: &World, uid: EntityUid) -> &Observed {
    world.get::<Observed>(uid).unwrap()
}

fn alarm_is_on(world: &World, uid: EntityUid) -> bool {
    world.get::<BinarySignalReceiver>(uid).unwrap().value()
}

pub(super) fn net(world: &World, uid: EntityUid) -> String {
    world.net_entity(uid).unwrap().to_string()
}

pub(crate) struct Apparatus {
    pub(crate) setup_action: &'static str,
    pub(crate) vent: EntityUid,
    pub(crate) scrubber: EntityUid,
    pub(crate) waste: EntityUid,
    pub(crate) supply: EntityUid,
    pub(crate) feeder: EntityUid,
    pub(crate) wrong_feeder: Option<EntityUid>,
    pub(crate) main: EntityUid,
    pub(crate) room_cable: EntityUid,
    pub(crate) cells: [CellKey; 4],
    pub(crate) alarm: EntityUid,
    pub(crate) witness: EntityUid,
    pub(crate) tool: EntityUid,
}

impl Apparatus {
    fn read(&self, server: &TestServer) -> [GasSample; 4] {
        self.cells.map(|cell| sample(world(server), cell))
    }

    fn enabled(&self, server: &TestServer) -> bool {
        world(server)
            .get::<ReturnVent>(self.vent)
            .unwrap()
            .enabled()
    }

    fn power(&self, server: &TestServer, grant: u64, allowed: u64) {
        let state = world(server).resource::<PowerGridState>().unwrap();
        assert_eq!(state.tick(), server.tick());
        let allocation = state.allocation().unwrap().unwrap();
        assert_eq!(allocation.delivered_to(self.vent).unwrap_or(0), grant);
        assert_eq!(allocation.drawn_from(self.feeder).unwrap_or(0), allowed);
        if let Some(feeder) = self.wrong_feeder {
            assert_eq!(allocation.drawn_from(feeder).unwrap_or(0), 0);
        }
        assert!(allocation.drawn_from(self.main).unwrap_or(0) > 0);
    }
}

pub(super) struct Crew<'a> {
    pub(super) server: &'a mut TestServer,
    pub(super) seats: [usize; 2],
    pub(super) actors: [EntityUid; 2],
    seq: [u32; 2],
    pub(super) actions: Vec<Value>,
}

impl<'a> Crew<'a> {
    pub(super) fn admit(server: &'a mut TestServer, preset: &str) -> Self {
        let mut actions = Vec::new();
        let seats = ROLES.map(|role| {
            let seat = server.join_lobby(role).unwrap();
            let user = server.user(seat).clone();
            crucible_roles::set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.into(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
            actions.push(evidence::action(
                server.tick(),
                "join_set_high_role_and_ready",
                json!({"user": user.as_str(), "role": role}),
            ));
            seat
        });
        server.runtime_mut().rounds_mut().request_start();
        actions.push(evidence::action(
            server.tick(),
            "request_round_start",
            json!({"origin": "test_operator", "preset": preset}),
        ));
        server.step(2);
        let round = server.runtime().rounds();
        assert_eq!(round.phase(), RoundPhase::InRound);
        let actors = [0, 1].map(|index| {
            let actor = server.session(seats[index]).unwrap().entity().unwrap();
            assert!(
                round
                    .participants()
                    .iter()
                    .any(|entry| { entry.entity == Some(actor) && entry.role == ROLES[index] })
            );
            actor
        });
        Self {
            server,
            seats,
            actors,
            seq: [0, 0],
            actions,
        }
    }

    pub(super) fn record_action(&mut self, operation: &str, parameters: Value) {
        self.actions
            .push(evidence::action(self.server.tick(), operation, parameters));
    }

    pub(super) fn input(
        &mut self,
        index: usize,
        function: &str,
        state: ButtonState,
        entity: Option<EntityUid>,
        bound: bool,
    ) {
        self.seq[index] += 1;
        let client_tick = Tick(self.server.tick().0 + 1);
        let target = entity.map(|id| world(self.server).net_entity(id).unwrap());
        let input = PlayerInput {
            client_tick,
            sub_tick: 0,
            sequence: self.seq[index],
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                target,
                coordinates: None,
            }),
        };
        let queued = if bound {
            self.server.send_bound_input(self.seats[index], input)
        } else {
            self.server.send_input(self.seats[index], input)
        };
        assert_eq!(queued, InputReceipt::Queued);
        self.record_action(
            "queue_player_input",
            json!({
                "actor": net(world(self.server), self.actors[index]),
                "user": self.server.user(self.seats[index]).as_str(),
                "role": ROLES[index], "function": function, "state": format!("{state:?}"),
                "target": target.map(|net| net.to_string()), "bound": bound,
                "client_tick": client_tick.0, "sequence": self.seq[index], "sub_tick": 0,
                "receipt": "queued",
            }),
        );
        self.server.step(1);
    }

    pub(super) fn use_on(&mut self, index: usize, target: EntityUid, bound: bool) {
        self.input(index, "Use", ButtonState::Down, Some(target), bound);
    }

    pub(super) fn walk(&mut self, index: usize, direction: &str, reached: impl Fn(Vec2) -> bool) {
        self.input(index, direction, ButtonState::Down, None, true);
        for _ in 0..90 {
            if reached(position(world(self.server), self.actors[index]).local_position()) {
                self.input(index, direction, ButtonState::Up, None, true);
                self.server.step(2);
                return;
            }
            self.server.step(1);
        }
        panic!("ordinary movement did not reach the local vent service position");
    }
}

#[allow(clippy::too_many_arguments)] // the case runner takes the whole scenario setup
pub(crate) fn run(
    server: &mut TestServer,
    preset: &str,
    substance: &str,
    other_substance: &str,
    expected_heat: u128,
    evidence_dir: Option<&Path>,
    fixture: impl FnOnce(&mut TestServer, EntityUid, EntityUid) -> Apparatus,
    map: impl FnOnce(&World) -> MapWitness,
) {
    let mut crew = Crew::admit(server, preset);
    let grid = position(world(crew.server), crew.actors[0])
        .grid_uid()
        .unwrap();
    let teleports = crew
        .actors
        .map(|actor| position(world(crew.server), actor).teleport_count());
    let emitters: Vec<_> = world(crew.server)
        .entities()
        .into_iter()
        .filter(|&entity| {
            world(crew.server)
                .entity_meta(entity)
                .and_then(|meta| meta.prototype())
                == Some("GrandScheduledLeakEmitter")
        })
        .collect();
    let [emitter] = emitters.as_slice() else {
        panic!("one loaded scheduled emitter")
    };
    let emitter = *emitter;
    assert_eq!(position(world(crew.server), emitter).parent(), Some(grid));
    assert_eq!(
        position(world(crew.server), emitter).local_position(),
        center(ROOM)
    );
    let circuit = fixture(crew.server, crew.actors[0], emitter);
    let [room, reservoir, _, _] = circuit.cells;
    let [alarm, witness, tool] = [circuit.alarm, circuit.witness, circuit.tool];
    assert!(
        world(crew.server).has::<crucible_device_network::DeviceGasAlarm>(emitter),
        "the mounted emitter must drive the authored alarm"
    );
    let stage = crew.server.runtime_mut().world_mut();
    for device in [emitter, alarm, witness] {
        stage.add_component(device, Observed::default()).unwrap();
    }
    let start = stage.resource::<ScenarioTrace>().unwrap().started.unwrap();
    let due = Tick(start.0 + LEAK_DELAY);
    let current = world(crew.server);
    crew.record_action(
        circuit.setup_action,
        json!({
            "origin": "test_operator", "grid": net(current, grid), "room": [ROOM.x, ROOM.y],
            "oxygen_moles": 20, "nitrogen_moles": 76, "volume_liters": 2500,
            "temperature_kelvin": 293.15, "scheduled_rule_due": due.0,
            "emitter": net(current, emitter), "tool": net(current, tool),
            "alarm": net(current, alarm), "witness": net(current, witness),
            "scrubber": net(current, circuit.scrubber), "waste": net(current, circuit.waste),
            "vent": net(current, circuit.vent), "reservoir": net(current, circuit.supply),
            "return_feeder": net(current, circuit.feeder), "room_cable": net(current, circuit.room_cable),
        }),
    );

    // Newly placed equipment must enter the operator's normal view before Use.
    crew.server.step(1);
    let current = world(crew.server);
    let operator = position(current, crew.actors[0]);
    let tool_pose = position(current, tool);
    assert_eq!(operator.grid_uid(), Some(grid));
    assert_eq!(tool_pose.parent(), Some(grid));
    assert!((operator.world_position() - tool_pose.world_position()).length_squared() <= 4.0);
    assert!(
        current
            .resource::<ReplicationState>()
            .unwrap()
            .lock()
            .is_visible(crew.server.user(crew.seats[0]), tool),
        "the operator must see the floor tool before the bound pickup"
    );
    let prepared = circuit.read(crew.server);
    assert_eq!(prepared[0].contents.raw_amount(substance), 0);
    assert!(prepared[0].pressure_kpa < f64::from(CAP_MILLI_KPA) / 1000.0);

    crew.use_on(0, tool, true);
    assert_eq!(
        active_hand_item(world(crew.server), crew.actors[0]),
        Ok(Some(tool))
    );
    crew.walk(0, MOVE_RIGHT, |pos| pos.x >= 16.0);
    assert!(
        route_signal(world(crew.server), emitter, GAS_ALARM_OUTPUT, &[1])
            .unwrap()
            .is_empty()
    );
    crew.use_on(0, emitter, true);
    crew.use_on(0, alarm, true);
    let wired = crew.server.tick();
    assert_eq!(
        route_signal(world(crew.server), emitter, GAS_ALARM_OUTPUT, &[1]).unwrap(),
        [DeviceDelivery {
            target: alarm,
            port: "set".into(),
            payload: vec![1]
        }],
    );
    crew.input(0, "Drop", ButtonState::Down, None, true);
    assert_eq!(
        active_hand_item(world(crew.server), crew.actors[0]),
        Ok(None)
    );
    assert!(
        crew.server.tick() < due,
        "ordinary wiring must finish before the director"
    );
    crew.server.step(due.0 - crew.server.tick().0);
    let current = world(crew.server);
    let [invoked] = current
        .resource::<ScenarioTrace>()
        .unwrap()
        .scheduled
        .as_slice()
    else {
        panic!("one normal director invocation");
    };
    let invoked = invoked.clone();
    assert_eq!(invoked.tick, due);
    assert_eq!(invoked.round, crew.server.runtime().rounds().round());
    assert_eq!(circuit.read(crew.server), prepared);
    assert!(!alarm_is_on(current, alarm));

    crew.server.step(1);
    let current = world(crew.server);
    let release_tick = crew.server.tick();
    assert_eq!(release_tick.0, due.0 + 1);
    let report = observed(current, emitter).sample.as_ref().unwrap();
    assert_eq!(report.tick(), release_tick);
    assert_eq!(report.cell(), room);
    assert_eq!(report.substance(), substance);
    assert_eq!(report.quantity_quanta(), 2 * QUANTA_PER_UNIT);
    assert!(!alarm_is_on(current, alarm));
    let balance = last_balance(current).unwrap();
    assert_eq!(
        balance.supplied.substance_quanta(substance),
        u128::from(2 * QUANTA_PER_UNIT)
    );
    assert_eq!(balance.supplied.substance_quanta(other_substance), 0);
    let supplied_heat = balance.supplied.energy_quanta();
    assert_eq!(supplied_heat, expected_heat);
    let leaked = circuit.read(crew.server);
    assert_eq!(leaked[0].contents.raw_amount(other_substance), 0);
    assert_eq!(
        u128::from(leaked[0].energy_quanta - prepared[0].energy_quanta),
        supplied_heat
    );
    assert_eq!(leaked[1..], prepared[1..]);

    crew.server.step(1);
    let current = world(crew.server);
    let raised = crew.server.tick();
    assert_eq!(raised.0, release_tick.0 + 1);
    assert!(
        alarm_is_on(current, alarm),
        "the wired alarm must receive its high signal on tick {raised:?}; signals: {:?}",
        observed(current, alarm).signals
    );
    assert_eq!(
        observed(current, alarm).signals,
        [(
            raised,
            DeviceSignal {
                source: emitter,
                port: "set".into(),
                payload: vec![1],
            }
        )]
    );
    assert!(observed(current, witness).signals.is_empty());

    crew.use_on(0, circuit.scrubber, true);
    crew.server.step(4);
    let scrubbed_at = crew.server.tick();
    let scrubbed = circuit.read(crew.server);
    assert_eq!(scrubbed[0].contents.raw_amount(substance), 0);
    assert_eq!(
        scrubbed[2].contents.raw_amount(substance),
        2 * QUANTA_PER_UNIT
    );
    assert_eq!(scrubbed[2].contents.raw_amount(other_substance), 0);
    assert_eq!(scrubbed[0], prepared[0]);
    let scrub_heat = leaked[0].energy_quanta - scrubbed[0].energy_quanta;
    assert_eq!(
        scrubbed[2].energy_quanta - leaked[2].energy_quanta,
        scrub_heat
    );
    assert_eq!(scrubbed[1], prepared[1]);
    assert_eq!(scrubbed[3], prepared[3]);
    let current = world(crew.server);
    let [_, (cleared, clear_signal)] = observed(current, alarm).signals.as_slice() else {
        panic!("alarm raised once and cleared once after scrubbing");
    };
    let cleared = *cleared;
    assert_eq!(
        *clear_signal,
        DeviceSignal {
            source: emitter,
            port: "set".into(),
            payload: vec![0]
        }
    );
    assert!(cleared > raised && cleared <= scrubbed_at);
    assert!(!alarm_is_on(current, alarm));
    crew.use_on(0, circuit.scrubber, true);
    assert!(
        !world(crew.server)
            .get::<GasScrubber>(circuit.scrubber)
            .unwrap()
            .enabled()
    );
    assert_eq!(circuit.read(crew.server), scrubbed);

    crew.use_on(0, circuit.vent, true);
    if circuit.read(crew.server) == scrubbed {
        crew.server.step(1);
    }
    assert!(circuit.enabled(crew.server));
    circuit.power(crew.server, 2, 4);
    let return_at = crew.server.tick();
    let refilled = circuit.read(crew.server);
    for (gas, quantity) in [("Nitrogen", 1_576_923), ("Oxygen", 423_077)] {
        assert_eq!(
            refilled[0].contents.raw_amount(gas) - scrubbed[0].contents.raw_amount(gas),
            quantity
        );
        assert_eq!(
            scrubbed[1].contents.raw_amount(gas) - refilled[1].contents.raw_amount(gas),
            quantity
        );
    }
    assert_eq!(refilled[1].cell, Some(reservoir));
    let return_heat = scrubbed[1].energy_quanta - refilled[1].energy_quanta;
    assert!(return_heat > 0);
    assert_eq!(
        refilled[0].energy_quanta - scrubbed[0].energy_quanta,
        return_heat
    );
    assert!(refilled[0].pressure_kpa > scrubbed[0].pressure_kpa);
    assert!(refilled[0].pressure_kpa <= f64::from(CAP_MILLI_KPA) / 1000.0);
    assert_eq!(refilled[0].contents.raw_amount(substance), 0);
    assert_eq!(refilled[2..], scrubbed[2..]);

    crew.server
        .runtime_mut()
        .world_mut()
        .get_mut::<PowerCable>(circuit.room_cable)
        .unwrap()
        .intact = false;
    crew.record_action(
        "isolate_vent_power",
        json!({
            "origin": "test_operator",
            "target": net(world(crew.server), circuit.room_cable),
            "intact": false,
        }),
    );
    crew.server.step(2);
    circuit.power(crew.server, 0, 0);
    assert_eq!(circuit.read(crew.server), refilled);
    let current = world(crew.server);
    assert!(observed(current, witness).signals.is_empty());
    assert!(!alarm_is_on(current, witness));
    assert_eq!(
        current.resource::<ScenarioTrace>().unwrap().scheduled.len(),
        1
    );
    assert_eq!(
        crew.actors
            .map(|actor| position(current, actor).teleport_count()),
        teleports
    );

    let map_witness = map(current);
    let summary = json!({
            "scope": "single-round D-22 authored atmosphere, server only",
            "substance": substance,
            "plasma": substance == PLASMA,
            "preset": preset,
            "map_version": map_witness.version,
            "round": invoked.round,
            "roles": ROLES,
            "actors": crew.actors.map(|actor| net(current, actor)),
            "room": [ROOM.x, ROOM.y],
            "grid": net(current, grid),
            "setup": {"room_oxygen_moles": 20, "room_nitrogen_moles": 76, "unpowered_return_control": true},
            "rule": {"entity": net(current, invoked.entity), "tick": invoked.tick.0, "wired_tick": wired.0},
            "release": {"tick": release_tick.0, "emitter": net(current, emitter), "species_quanta": 2 * QUANTA_PER_UNIT, "heat_quanta": supplied_heat},
            "alarm": {"device": net(current, alarm), "high_tick": raised.0, "clear_tick": cleared.0, "witness": net(current, witness), "witness_signals": 0},
            "scrub": {"device": net(current, circuit.scrubber), "target": net(current, circuit.waste), "observed_tick": scrubbed_at.0,
                "species_quanta": 2 * QUANTA_PER_UNIT, "heat_quanta": scrub_heat},
            "return": {"device": net(current, circuit.vent), "source": net(current, circuit.supply), "tick": return_at.0,
                "nitrogen_quanta": 1_576_923, "oxygen_quanta": 423_077, "heat_quanta": return_heat,
                "before_kpa": scrubbed[0].pressure_kpa, "after_kpa": refilled[0].pressure_kpa, "last_loss_tick": crew.server.tick().0},
    });
    if let Some(root) = evidence_dir {
        evidence::write(root, &crew, &summary, &map_witness, circuit.setup_action);
    }
    println!("{summary}");
}
