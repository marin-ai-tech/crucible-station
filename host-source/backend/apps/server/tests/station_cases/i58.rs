//! The I-58 linking-tool case using ordinary bound input on the Grand deck.

use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
    sync::Arc,
};

use crucible_access::{AccessDoor, DoorTransition, open_door_from_rule};
use crucible_device_network::{
    BinaryDeviceSwitch, DeviceDelivery, DeviceSignal, activate_binary_switch,
    install_door_close_sink, route_signal,
};
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::active_hand_item;
use crucible_items::Item;
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{MapGrid, Transform, Vec2, anchor, get_tile, set_parent_with};
use crucible_physics::ecs::{MOVE_RIGHT, Physics};
use crucible_players::RolePriority;
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

const CASE: &str = "I-58";
pub(crate) const PRESET: &str = "StationGrand";
const ROLE: &str = "ChiefEngineer";
pub(crate) const SEED: u64 = 4158;

#[derive(Default)]
struct Signals(Vec<DeviceSignal>);
impl Component for Signals {}

struct SignalProbe;
impl System for SignalProbe {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Signals, DeviceSignal, _>(|world, target, event| {
            world
                .get_mut::<Signals>(target)
                .unwrap()
                .0
                .push(event.clone());
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<Signals>::new("GrandWiringEvidenceSignals").from_default())
        .system(SignalProbe);
}

fn write_file(dir: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(name))
        .unwrap()
}

fn net(world: &World, entity: EntityUid) -> String {
    world.net_entity(entity).unwrap().to_string()
}

struct Journal {
    file: File,
    ticks: Option<(u32, u32)>,
}

impl Journal {
    fn open(dir: &Path, name: &str) -> Self {
        Self {
            file: write_file(dir, name),
            ticks: None,
        }
    }

    fn entry(&mut self, tick: u32, value: Value) {
        let bounds = self.ticks.get_or_insert((tick, tick));
        assert!(tick >= bounds.1);
        bounds.1 = tick;
        writeln!(self.file, "{value}").unwrap();
    }
}

struct Circuit {
    tool: EntityUid,
    button: EntityUid,
    door: EntityUid,
    witness: EntityUid,
}

impl Circuit {
    fn new(server: &mut TestServer, grid: EntityUid) -> Self {
        let placements = [
            ("GrandWiringEvidenceTool", Vec2::new(15.5, 28.5)),
            ("GrandWiringEvidenceButton", Vec2::new(16.5, 29.5)),
            ("GrandWiringEvidenceDoor", Vec2::new(17.5, 28.5)),
            ("GrandWiringEvidenceDoor", Vec2::new(18.5, 29.5)),
        ];
        let [tool, button, door, witness] = placements.map(|(prototype, position)| {
            let entity = server.runtime_mut().spawn(prototype).unwrap();
            let world = server.runtime_mut().world_mut();
            assert!(
                !get_tile(world, grid, MapGrid::tile_indices(position))
                    .unwrap()
                    .is_empty()
            );
            set_parent_with(world, entity, grid, position, 0.0).unwrap();
            entity
        });
        let world = server.runtime_mut().world_mut();
        for entity in [button, door, witness] {
            anchor(world, entity).unwrap();
        }
        activate_binary_switch(world, button).unwrap();
        for entity in [door, witness] {
            install_door_close_sink(world, entity).unwrap();
            world.add_component(entity, Signals::default()).unwrap();
            assert_eq!(
                open_door_from_rule(world, entity),
                Ok(DoorTransition::Changed)
            );
            assert!(!world.get::<Physics>(entity).unwrap().can_collide);
        }
        Self {
            tool,
            button,
            door,
            witness,
        }
    }

    fn route(&self, world: &World) -> Vec<DeviceDelivery> {
        route_signal(world, self.button, "out", &[1]).unwrap()
    }

    fn signal_log(world: &World, door: EntityUid) -> &[DeviceSignal] {
        &world.get::<Signals>(door).unwrap().0
    }

    fn button_value(&self, world: &World) -> bool {
        world
            .get::<BinaryDeviceSwitch>(self.button)
            .unwrap()
            .value()
    }

    fn both_open(&self, world: &World) -> bool {
        [self.door, self.witness]
            .into_iter()
            .all(|door| world.get::<AccessDoor>(door).unwrap().is_open())
    }

    fn identities(&self, world: &World) -> Value {
        let entities = [self.tool, self.button, self.door, self.witness].map(|entity| {
            let position = world.get::<Transform>(entity).unwrap().local_position();
            json!({"entity": net(world, entity), "position": [position.x, position.y]})
        });
        json!({
            "tool": entities[0], "button": entities[1], "door": entities[2], "unrelated_door": entities[3],
            "tool_identity": world.get::<Item>(self.tool).unwrap().identity().to_string(),
        })
    }
}

struct Case<'server> {
    server: &'server mut TestServer,
    seat: usize,
    actor: EntityUid,
    sequence: u32,
    actions: Journal,
    observations: Journal,
}

impl<'server> Case<'server> {
    fn open(server: &'server mut TestServer, dir: &Path) -> Self {
        let seat = server.join_lobby("i58-engineer").unwrap();
        let user = server.user(seat).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([(ROLE.to_owned(), RolePriority::High)]),
        );
        server.set_ready(seat, true);
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        let actor = server.session(seat).unwrap().entity().unwrap();
        let round = server.runtime().rounds();
        assert_eq!(round.phase(), RoundPhase::InRound);
        assert!(round.participants().iter().any(|entry| entry.role == ROLE
            && &entry.player == server.user(seat)
            && entry.entity == Some(actor)));
        Self {
            server,
            seat,
            actor,
            sequence: 0,
            actions: Journal::open(dir, "actions.jsonl"),
            observations: Journal::open(dir, "observations.jsonl"),
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn transform(&self) -> &Transform {
        self.world().get::<Transform>(self.actor).unwrap()
    }

    fn action(&mut self, operation: &str, parameters: Value) {
        let tick = self.server.tick().0;
        self.actions.entry(
            tick,
            json!({
                "case": CASE, "operation": operation, "parameters": parameters, "tick": tick,
                "round": self.server.runtime().rounds().round().to_string(),
            }),
        );
    }

    fn observe(&mut self, id: &str, expected: &str, target: EntityUid, details: Value) {
        let world = self.world();
        let tick = world.current_tick().0;
        let entry = json!({
            "case": CASE, "id": id, "expected": expected, "actual": expected,
            "actor": net(world, self.actor), "target": net(world, target), "tick": tick,
            "round": self.server.runtime().rounds().round().to_string(), "details": details,
        });
        self.observations.entry(tick, entry);
    }

    fn command(
        &mut self,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.sequence += 1;
        let target = target.map(|entity| self.world().net_entity(entity).unwrap());
        let client_tick = Tick(self.server.tick().0 + 1);
        let input = PlayerInput {
            client_tick,
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: Arc::from(function),
                state,
                coordinates: None,
                target,
            }),
        };
        let accepted = if bound {
            self.server.send_bound_input(self.seat, input)
        } else {
            self.server.send_input(self.seat, input)
        };
        assert_eq!(accepted, InputReceipt::Queued);
        self.action("player_input_queued", json!({
            "function": function, "sequence": self.sequence, "bound": bound, "client_tick": client_tick.0,
            "target": target.map(|entity| entity.to_string()),
            "state": match state { ButtonState::Down => "down", ButtonState::Up => "up" },
        }));
        self.server.step(1);
    }

    fn use_on(&mut self, target: EntityUid, bound: bool) {
        self.command("Use", ButtonState::Down, Some(target), bound);
    }

    fn hand(&self) -> Option<EntityUid> {
        active_hand_item(self.world(), self.actor).unwrap()
    }

    fn walk_to_apparatus(&mut self) {
        self.command(MOVE_RIGHT, ButtonState::Down, None, true);
        for _ in 0..60 {
            if self.transform().local_position().x >= 16.1 {
                self.command(MOVE_RIGHT, ButtonState::Up, None, true);
                self.server.step(2);
                return;
            }
            self.server.step(1);
        }
        panic!("engineer did not reach the test circuit");
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    dir: &Path,
    map_witness: impl FnOnce(&World) -> (String, String, usize),
) {
    let mut case = Case::open(server, dir);
    let (digest, version, map_entities) = map_witness(case.world());
    assert_eq!(version, format!("grand@{}", &digest[..12]));
    let grid = case.transform().grid_uid().unwrap();
    let start = case.transform().local_position();
    let teleports = case.transform().teleport_count();
    assert_eq!(start, Vec2::new(14.5, 28.5));
    case.action(
        "admission_observed",
        json!({"role": ROLE, "position": [start.x, start.y]}),
    );
    let circuit = Circuit::new(case.server, grid);
    let identities = circuit.identities(case.world());
    case.action("placed_unwired_apparatus", identities.clone());
    case.server.step(1);
    assert!(circuit.route(case.world()).is_empty());
    assert!(circuit.both_open(case.world()));

    case.walk_to_apparatus();
    assert!(case.transform().local_position().x > start.x + 1.0);
    assert_eq!(case.hand(), None);
    case.use_on(circuit.button, true);
    assert!(circuit.button_value(case.world()));
    case.server.step(1);
    assert!(circuit.both_open(case.world()));
    assert!(Circuit::signal_log(case.world(), circuit.door).is_empty());
    assert!(Circuit::signal_log(case.world(), circuit.witness).is_empty());
    case.observe(
        "unlinked_button_no_delivery",
        "both_open",
        circuit.button,
        json!({"button_value": true, "door_deliveries": 0, "witness_deliveries": 0}),
    );

    case.use_on(circuit.button, true);
    assert!(!circuit.button_value(case.world()));
    case.use_on(circuit.tool, true);
    assert_eq!(case.hand(), Some(circuit.tool));
    case.use_on(circuit.button, false);
    case.use_on(circuit.door, true);
    assert!(circuit.route(case.world()).is_empty());
    case.observe(
        "unbound_wiring_refused",
        "no_route",
        circuit.door,
        json!({"unbound_source_selection": true, "delivery_preview_count": 0}),
    );

    case.use_on(circuit.button, true);
    assert!(circuit.route(case.world()).is_empty());
    assert_eq!(case.hand(), Some(circuit.tool));
    case.observe(
        "bound_source_selection",
        "no_route",
        circuit.button,
        json!({"tool": net(case.world(), circuit.tool), "delivery_preview_count": 0}),
    );
    case.use_on(circuit.door, true);
    assert_eq!(
        circuit.route(case.world()),
        [DeviceDelivery {
            target: circuit.door,
            port: "close".to_owned(),
            payload: vec![1],
        }]
    );
    assert!(circuit.both_open(case.world()));
    case.observe("bound_tool_links_exact_input", "one_close_route", circuit.door,
        json!({"button": net(case.world(), circuit.button), "output": "out", "input": "close", "targets": 1}));

    case.command("Drop", ButtonState::Down, None, true);
    assert_eq!(case.hand(), None);
    case.use_on(circuit.button, true);
    let pressed = case.server.tick().0;
    assert!(circuit.button_value(case.world()));
    assert!(circuit.both_open(case.world()));
    assert!(Circuit::signal_log(case.world(), circuit.door).is_empty());
    case.observe(
        "linked_press_queues_delivery",
        "still_open",
        circuit.button,
        json!({"pressed_tick": pressed, "button_value": true}),
    );

    case.server.step(1);
    let world = case.world();
    assert_eq!(case.server.tick().0, pressed + 1);
    assert!(!world.get::<AccessDoor>(circuit.door).unwrap().is_open());
    assert!(world.get::<Physics>(circuit.door).unwrap().can_collide);
    assert!(world.get::<AccessDoor>(circuit.witness).unwrap().is_open());
    assert!(!world.get::<Physics>(circuit.witness).unwrap().can_collide);
    assert_eq!(
        Circuit::signal_log(world, circuit.door),
        [DeviceSignal {
            source: circuit.button,
            port: "close".to_owned(),
            payload: vec![1],
        }]
    );
    assert!(Circuit::signal_log(world, circuit.witness).is_empty());
    case.observe(
        "button_closes_only_linked_door",
        "one_closed",
        circuit.door,
        json!({
            "source": net(world, circuit.button), "delivery_tick": case.server.tick().0,
            "input": "close", "payload": [1], "linked_barrier_collides": true,
            "unrelated_door": net(world, circuit.witness), "unrelated_door_open": true,
            "unrelated_deliveries": 0,
        }),
    );
    assert_eq!(case.transform().grid_uid(), Some(grid));
    assert_eq!(case.transform().teleport_count(), teleports);

    let world = case.world();
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    let seed = world.resource::<SimRng>().unwrap().seed();
    assert_eq!(seed, SEED);
    let participants: Vec<_> = case.server.runtime().rounds().participants().iter().map(|entry| {
        json!({"id": net(world, entry.entity.unwrap()), "name": entry.player.as_str(), "role": entry.role})
    }).collect();
    let (first_action_tick, last_action_tick) = case.actions.ticks.unwrap();
    let (first_tick, observed_tick) = case.observations.ticks.unwrap();
    let config = json!({
        "case": CASE, "preset": PRESET, "seed": seed.to_string(),
        "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
        "round": case.server.runtime().rounds().round().to_string(),
        "map_sha256": digest, "map_version": version, "map_entities": map_entities,
        "participants": participants, "grid": net(world, grid), "apparatus": identities,
        "first_action_tick": first_action_tick, "last_action_tick": last_action_tick,
        "first_tick": first_tick, "observed_tick": observed_tick,
        "conditions": [
            "ordinary ChiefEngineer admission on the authored Grand map",
            "opt-in server modules and original switch, tool and two doors placed on the engineering deck",
            "fixture opens both doors and registers unwired endpoints before the player acts",
            "ordinary engineer movement, pickup, linking and button presses use current bound input",
            "the only link is created by the held tool; the unused door is a delivery witness",
        ],
    });
    writeln!(write_file(dir, "config.json"), "{config}").unwrap();
}
