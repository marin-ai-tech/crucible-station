//! Repairing a damaged APC and returning power to the standard Grand consumers.

use super::grand_power_inputs::{complete_service, evidence_file, net, position, walk_to};
use std::{collections::BTreeMap, fs::File, io::Write, path::Path};

use super::map_witness::MapWitness;
use crucible_access::{AccessDoor, check_access};
use crucible_crafting::CraftingMachine;
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::{
    DoAfterOutcome, DoAfterProgress, Hands, INTERACTION_FEEDBACK, InteractionKind,
    SELECT_ACTIVE_HAND_EVENT, active_hand_item,
};
use crucible_light::{ExternalLightPower, LightState};
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2, Vector2i, set_local_position};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_power_grid::{GridRepairReceipt, GridRepairReceiptState, MechanicInput};
use crucible_power_grid::{
    PowerGridState, PowerLoad, PowerMonitorPoint, PowerNetworkReading, PowerRelay, VoltageLayer,
    VoltageStep, read_power_monitor,
};
use crucible_replication::{
    ButtonState, ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue, PlayerInput,
};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

const CASE: &str = "C-13";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4113;
const ENGINEER: usize = 0;
const PASSENGER: usize = 1;
const ROLES: [&str; 2] = ["StationEngineer", "Passenger"];

fn engineering_sector(world: &World, entity: EntityUid) -> bool {
    (22.0..36.0).contains(&position(world, entity).y)
}

fn mapped(world: &World, prototype: &str, at: Vec2) -> EntityUid {
    let mut found = world
        .query::<Transform>()
        .into_snapshot()
        .into_iter()
        .filter(|&id| {
            world.entity_meta(id).and_then(|meta| meta.prototype()) == Some(prototype)
                && position(world, id) == at
        });
    let item = found
        .next()
        .unwrap_or_else(|| panic!("no object {prototype} at {at:?}"));
    assert!(found.next().is_none());
    item
}

fn relay(world: &World, panel: EntityUid) -> PowerRelay {
    *world.get::<PowerRelay>(panel).unwrap()
}

#[derive(Debug, PartialEq, Eq)]
struct PowerFrame {
    topology: u64,
    apc_transfer: Option<u64>,
    meter: PowerNetworkReading,
    grants: BTreeMap<EntityUid, u64>,
    lamps: BTreeMap<EntityUid, bool>,
    workshop_enabled: bool,
}

impl PowerFrame {
    fn read(world: &World, panel: EntityUid, meter: EntityUid, workshop: EntityUid) -> Self {
        let state = world.resource::<PowerGridState>().unwrap();
        assert_eq!(state.tick(), world.current_tick());
        let allocation = state.allocation().unwrap().unwrap();
        let sample =
            read_power_monitor(world, meter).expect("the standard engineering branch monitor");
        assert_eq!(sample.tick, state.tick());
        assert_eq!(sample.connection.layer, VoltageLayer::Low);
        assert_eq!(sample.connection.cell, Vector2i::new(12, 27));
        assert_eq!(
            Some(sample.connection.grid),
            world.get::<Transform>(panel).unwrap().grid_uid()
        );
        let grants = world
            .query::<PowerLoad>()
            .into_snapshot()
            .into_iter()
            .filter_map(|id| allocation.delivered_to(id).map(|credits| (id, credits)))
            .collect();
        let lamps = world
            .query::<(ExternalLightPower, LightState)>()
            .into_snapshot()
            .into_iter()
            // The ordinary shift adds lamps that wait for the panels and the engine.
            .filter(|&id| {
                world.entity_meta(id).and_then(|meta| meta.prototype()) == Some("Poweredlight")
            })
            .map(|id| (id, world.get::<LightState>(id).unwrap().enabled()))
            .collect();
        Self {
            topology: state.topology_revision(),
            apc_transfer: allocation.transferred_by(panel),
            meter: sample.network.expect("the LV cable stays in place"),
            grants,
            lamps,
            workshop_enabled: world.get::<CraftingMachine>(workshop).unwrap().enabled(),
        }
    }

    fn check_healthy(&self, baseline: Option<&Self>) {
        assert!(self.apc_transfer.unwrap_or_default() > 0);
        assert_eq!(self.meter.supplied, self.meter.requested);
        assert_eq!(self.meter.delivered, self.meter.requested);
        assert_eq!(self.meter.unpowered_loads, 0);
        assert!(self.lamps.values().all(|on| *on));
        assert!(self.workshop_enabled);
        if let Some(baseline) = baseline {
            assert_eq!(self, baseline);
        }
    }

    fn check_off(&self, world: &World, baseline: &Self, workshop: EntityUid) {
        assert_eq!(self.topology, baseline.topology);
        assert_eq!(self.apc_transfer.unwrap_or_default(), 0);
        assert_eq!(self.meter.requested, baseline.meter.requested);
        assert_eq!(self.meter.supplied, 0);
        assert_eq!(self.meter.delivered, 0);
        assert!(self.meter.unpowered_loads > 0);
        assert!(!self.workshop_enabled);
        assert_eq!(self.grants[&workshop], 0);
        assert_eq!(self.lamps.len(), baseline.lamps.len());
        for (&id, &on) in &self.lamps {
            assert_eq!(on, !engineering_sector(world, id));
            assert_eq!(self.grants[&id], if on { baseline.grants[&id] } else { 0 },);
        }
        let doors = world.query::<(AccessDoor, PowerLoad)>().into_snapshot();
        assert!(doors.iter().any(|&id| engineering_sector(world, id)));
        assert!(doors.iter().any(|&id| !engineering_sector(world, id)));
        for id in doors {
            assert_eq!(
                self.grants[&id],
                if engineering_sector(world, id) {
                    0
                } else {
                    baseline.grants[&id]
                }
            );
        }
    }

    fn details(&self, world: &World, workshop: EntityUid) -> Value {
        let mut local_lamps = Vec::new();
        let mut other_lamps = Vec::new();
        for (&id, &on) in &self.lamps {
            let value = json!({"id": net(world, id), "on": on, "delivered": self.grants[&id]});
            if engineering_sector(world, id) {
                local_lamps.push(value);
            } else {
                other_lamps.push(value);
            }
        }
        let doors: Vec<_> = world.query::<(AccessDoor, PowerLoad)>().into_snapshot().into_iter().map(|id| {
            json!({"id": net(world, id), "delivered": self.grants[&id], "engineering_sector": engineering_sector(world, id)})
        }).collect();
        json!({
            "topology_revision": self.topology, "apc_transfer": self.apc_transfer,
            "monitor": {
                "supplied": self.meter.supplied, "requested": self.meter.requested,
                "delivered": self.meter.delivered, "unpowered_loads": self.meter.unpowered_loads,
            },
            "workshop": {"id": net(world, workshop), "enabled": self.workshop_enabled, "delivered": self.grants[&workshop]},
            "engineering_lamps": local_lamps, "other_lamps": other_lamps, "doors": doors,
        })
    }
}

struct Case<'a> {
    server: &'a mut TestServer,
    seats: [usize; 2],
    bodies: [EntityUid; 2],
    panel: EntityUid,
    meter: EntityUid,
    workshop: EntityUid,
    sequences: [u32; 2],
    actions: File,
    observations: File,
    bounds: Option<(u32, u32)>,
}

impl Case<'_> {
    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn write_action(&mut self, operation: &str, parameters: Value) {
        writeln!(
            self.actions,
            "{}",
            json!({
                "case": CASE, "tick": self.server.tick().0,
                "round": self.server.runtime().rounds().round().to_string(),
                "operation": operation, "parameters": parameters,
            })
        )
        .unwrap();
    }

    fn observe(&mut self, seat: usize, id: &str, result: &str, details: Value) {
        let world = self.world();
        let tick = world.current_tick().0;
        let record = json!({
            "case": CASE, "id": id, "expected": result, "actual": result, "tick": tick,
            "round": self.server.runtime().rounds().round().to_string(),
            "actor": net(world, self.bodies[seat]), "target": net(world, self.panel), "details": details,
        });
        let bounds = self.bounds.get_or_insert((tick, tick));
        assert!(tick >= bounds.1);
        bounds.1 = tick;
        writeln!(self.observations, "{record}").unwrap();
    }

    fn queue(&mut self, seat: usize, payload: InputPayload, bound: bool, description: Value) {
        self.sequences[seat] += 1;
        let client_tick = Tick(self.server.tick().0 + 1);
        let input = PlayerInput {
            client_tick,
            sub_tick: 0,
            sequence: self.sequences[seat],
            payload,
        };
        let received = if bound {
            self.server.send_bound_input(self.seats[seat], input)
        } else {
            self.server.send_input(self.seats[seat], input)
        };
        assert_eq!(received, InputReceipt::Queued);
        self.write_action(
            "player_input",
            json!({
                "actor": net(self.world(), self.bodies[seat]), "client_tick": client_tick.0,
                "sequence": self.sequences[seat], "bound": bound, "input": description,
            }),
        );
        self.server.step(1);
    }

    fn input(&mut self, seat: usize, function: &str, target: Option<EntityUid>, bound: bool) {
        let target = target.map(|id| self.world().net_entity(id).unwrap());
        self.queue(
            seat,
            InputPayload::Command(InputCommand {
                function: function.into(),
                state: ButtonState::Down,
                coordinates: None,
                target,
            }),
            bound,
            json!({"function": function, "target": target.map(|id| id.to_string())}),
        );
    }

    fn key_panel(&mut self, seat: usize, bound: bool) {
        self.input(seat, "Use", Some(self.panel), bound);
    }

    fn walk(&mut self, direction: &str, reached: impl Fn(Vec2) -> bool) {
        let from = position(self.world(), self.bodies[ENGINEER]);
        let actor = self.bodies[ENGINEER];
        let [down, up] = walk_to(
            self.server,
            self.seats[ENGINEER],
            actor,
            &mut self.sequences[ENGINEER],
            direction,
            reached,
        );
        let to = position(self.world(), actor);
        self.write_action(
            "bound_walk",
            json!({
                "actor": net(self.world(), actor), "function": direction,
                "from": [from.x, from.y], "to": [to.x, to.y],
                "down": {"sequence": down.sequence, "client_tick": down.client_tick},
                "up": {"sequence": up.sequence, "client_tick": up.client_tick},
            }),
        );
    }

    fn switch_hand(&mut self) {
        let actor = self.bodies[ENGINEER];
        let hands = self.world().get::<Hands>(actor).unwrap();
        let slot = hands
            .slots()
            .iter()
            .find(|slot| slot.as_str() != hands.active_slot())
            .unwrap()
            .clone();
        let target = self.world().net_entity(actor).unwrap();
        self.queue(
            ENGINEER,
            InputPayload::Event(ClientEvent {
                name: SELECT_ACTIVE_HAND_EVENT.into(),
                value: NeutralValue::Struct(vec![
                    ("actor".into(), NeutralValue::Entity(target)),
                    ("slot".into(), NeutralValue::str(slot.as_str())),
                ]),
            }),
            true,
            json!({"event": SELECT_ACTIVE_HAND_EVENT, "slot": slot}),
        );
        assert_eq!(
            self.world().get::<Hands>(actor).unwrap().active_slot(),
            slot
        );
    }

    fn hand(&self) -> Option<EntityUid> {
        active_hand_item(self.world(), self.bodies[ENGINEER]).unwrap()
    }

    fn progress(&self) -> DoAfterProgress {
        *self
            .world()
            .get::<DoAfterProgress>(self.bodies[ENGINEER])
            .unwrap()
    }

    fn service(&mut self) -> DoAfterProgress {
        self.key_panel(ENGINEER, true);
        let started = self.progress();
        complete_service(self.server, self.bodies[ENGINEER], self.panel);
        self.server.step(1);
        started
    }

    fn start_repair(&mut self, wrench: EntityUid) -> (GridRepairReceipt, DoAfterProgress) {
        let actor = self.bodies[ENGINEER];
        let player = self.server.session(self.seats[ENGINEER]).unwrap();
        let input = MechanicInput {
            connection: player.connection(),
            generation: player.control_generation(),
            round: self.server.runtime().rounds().round(),
            sequence: self.sequences[ENGINEER] + 1,
        };
        assert_eq!(self.hand(), Some(wrench));
        self.key_panel(ENGINEER, true);
        let progress = self.progress();
        assert_eq!(
            progress.request.kind,
            InteractionKind::Using { used: wrench }
        );
        let receipt = GridRepairReceipt::capture(self.world(), actor, self.panel, input)
            .expect("the server accepted the repair from the current bound input");
        assert_eq!(receipt.state(self.world()), GridRepairReceiptState::Pending);
        let other_input = MechanicInput {
            sequence: input.sequence + 1,
            ..input
        };
        assert!(GridRepairReceipt::capture(self.world(), actor, self.panel, other_input).is_none());
        (receipt, progress)
    }

    fn power_frame(&self) -> PowerFrame {
        PowerFrame::read(self.world(), self.panel, self.meter, self.workshop)
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let seats = ROLES.map(|role| {
        let seat = server.join_lobby(role).unwrap();
        let user = server.user(seat).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([(role.to_owned(), RolePriority::High)]),
        );
        server.set_ready(seat, true);
        seat
    });
    server.runtime_mut().rounds_mut().request_start();
    server.step(2);
    let current_round = server.runtime().rounds();
    assert_eq!(current_round.phase(), RoundPhase::InRound);
    let round = current_round.round();
    let bodies = std::array::from_fn(|index| {
        let seat = seats[index];
        let body = server.session(seat).unwrap().entity().unwrap();
        assert!(current_round.participants().iter().any(|entry| {
            &entry.player == server.user(seat)
                && entry.role == ROLES[index]
                && entry.entity == Some(body)
        }));
        body
    });
    let [engineer, witness] = bodies;
    let world = server.runtime().world();
    let panel = mapped(world, "APCBasic", Vec2::new(12.5, 27.5));
    let screwdriver = mapped(world, "Screwdriver", Vec2::new(16.5, 30.5));
    let wrench = mapped(world, "Wrench", Vec2::new(17.5, 30.5));
    let meter = mapped(world, "ComputerPowerMonitoring", Vec2::new(11.5, 27.5));
    assert!(world.has::<PowerMonitorPoint>(meter));
    let [workshop] = world
        .query::<(CraftingMachine, PowerLoad)>()
        .into_snapshot()
        .into_iter()
        .filter(|&machine| {
            world.entity_meta(machine).and_then(|meta| meta.prototype()) == Some("Autolathe")
        })
        .collect::<Vec<_>>()
        .try_into()
        .expect("one standard Workshop machine");
    let grid = world.get::<Transform>(panel).unwrap().grid_uid().unwrap();
    assert!(world.get::<Transform>(panel).unwrap().anchored());
    let mapped_relay = relay(world, panel);
    assert_eq!(mapped_relay.step, VoltageStep::MediumToLow);
    assert!(mapped_relay.closed && mapped_relay.intact);
    let engineer_pose = world.get::<Transform>(engineer).unwrap();
    let original_teleports = engineer_pose.teleport_count();
    assert_eq!(engineer_pose.grid_uid(), Some(grid));
    let mut case = Case {
        server,
        seats,
        bodies,
        panel,
        meter,
        workshop,
        sequences: [0; 2],
        actions: evidence_file(root, "actions.jsonl"),
        observations: evidence_file(root, "observations.jsonl"),
        bounds: None,
    };
    case.write_action(
        "ordinary_round_admission",
        json!({"roles": ROLES, "round": round}),
    );
    let powered = case.power_frame();
    powered.check_healthy(None);
    case.observe(
        ENGINEER,
        "mapped_apc_feeds_lv_loads",
        "live_lv_allocation",
        powered.details(case.world(), workshop),
    );

    let world = case.server.runtime_mut().world_mut();
    world.get_mut::<PowerRelay>(panel).unwrap().intact = false;
    assert_eq!(
        world.get::<Transform>(witness).unwrap().grid_uid(),
        Some(grid)
    );
    set_local_position(world, witness, Vec2::new(11.8, 27.5)).unwrap();
    case.write_action("controlled_fault_and_access_control_position", json!({
        "panel": net(case.world(), panel), "changed_field": "PowerRelay.intact", "before": true, "after": false,
        "passenger": net(case.world(), witness), "passenger_fixture_xy": [11.8, 27.5],
    }));
    case.server.step(1);
    let failed = case.power_frame();
    failed.check_off(case.world(), &powered, workshop);
    assert!(relay(case.world(), panel).closed);
    case.observe(
        ENGINEER,
        "controlled_apc_fault_drops_only_its_loads",
        "same_cables_lv_branch_off",
        failed.details(case.world(), workshop),
    );

    case.walk(MOVE_UP, |p| p.y >= 30.2);
    case.walk(MOVE_RIGHT, |p| p.x >= 16.1);
    case.input(ENGINEER, "Use", Some(screwdriver), true);
    assert_eq!(case.hand(), Some(screwdriver));
    case.switch_hand();
    case.input(ENGINEER, "Use", Some(wrench), true);
    assert_eq!(case.hand(), Some(wrench));
    case.switch_hand();
    assert_eq!(case.hand(), Some(screwdriver));
    case.walk(MOVE_LEFT, |p| p.x <= 13.2);
    case.walk(MOVE_DOWN, |p| p.y <= 27.7);
    let covered = case.service();
    assert!(relay(case.world(), panel).closed);
    assert!(!relay(case.world(), panel).intact);
    case.switch_hand();
    case.key_panel(ENGINEER, true);
    assert_eq!(case.progress().id, covered.id);
    assert!(relay(case.world(), panel).closed);
    case.observe(
        ENGINEER,
        "closed_breaker_refuses_fault_repair",
        "relay_remains_broken",
        json!({
            "panel_open_action": covered.id.raw(), "tool": net(case.world(), wrench),
            "breaker_closed": true, "relay_intact": false,
        }),
    );

    let denied_from = case.server.client(seats[PASSENGER]).events.len();
    assert!((position(case.world(), witness) - position(case.world(), panel)).length() <= 1.5);
    assert!(!check_access(
        case.server.runtime_mut().world_mut(),
        witness,
        panel
    ));
    case.key_panel(PASSENGER, true);
    assert!(!case.world().has::<DoAfterProgress>(witness));
    let denied = "Servicing this power panel requires Engineering access.";
    assert!(
        case.server.client(seats[PASSENGER]).events[denied_from..]
            .iter()
            .any(|message| {
                message.event.name.as_ref() == INTERACTION_FEEDBACK
                    && message.event.value == NeutralValue::str(denied)
            })
    );
    assert!(relay(case.world(), panel).closed);
    case.observe(
        PASSENGER,
        "passenger_refused_at_open_panel",
        "engineering_access_required",
        json!({"feedback": denied}),
    );

    case.switch_hand();
    case.input(ENGINEER, "Drop", None, true);
    assert_eq!(case.hand(), None);
    let breaker_off = case.service();
    assert!(!relay(case.world(), panel).closed);
    assert!(!relay(case.world(), panel).intact);
    case.switch_hand();
    assert_eq!(case.hand(), Some(wrench));
    case.key_panel(ENGINEER, false);
    assert_eq!(case.progress().id, breaker_off.id);
    assert!(!relay(case.world(), panel).intact);
    case.observe(
        ENGINEER,
        "unbound_repair_input_refused",
        "isolated_fault_unchanged",
        json!({
            "breaker_off_action": breaker_off.id.raw(), "tool": net(case.world(), wrench),
            "breaker_closed": false, "relay_intact": false,
        }),
    );

    let (cancelled_repair, interrupted) = case.start_repair(wrench);
    assert_eq!(interrupted.request.target, panel);
    assert!(interrupted.outcome.is_none());
    let away = position(case.world(), engineer).x + 0.65;
    case.walk(MOVE_RIGHT, |p| p.x >= away);
    assert!(case.server.tick().0 < interrupted.deadline.0);
    assert_eq!(case.progress().id, interrupted.id);
    assert!(matches!(
        case.progress().outcome,
        Some((_, DoAfterOutcome::Interrupted(_)))
    ));
    assert_eq!(
        cancelled_repair.state(case.world()),
        GridRepairReceiptState::Interrupted
    );
    assert_eq!(case.hand(), Some(wrench));
    assert!(!relay(case.world(), panel).intact);
    assert_eq!(case.power_frame(), failed);
    case.observe(
        ENGINEER,
        "movement_cancels_pending_repair",
        "same_fault_tool_preserved",
        json!({
            "action": interrupted.id.raw(), "deadline": interrupted.deadline.0,
            "tool": net(case.world(), wrench), "topology_revision": failed.topology,
        }),
    );

    case.walk(MOVE_LEFT, |p| p.x <= 13.2);
    let (committing_repair, repaired) = case.start_repair(wrench);
    complete_service(case.server, engineer, panel);
    case.server.step(1);
    assert_eq!(
        committing_repair.state(case.world()),
        GridRepairReceiptState::Committed
    );
    assert_eq!(
        cancelled_repair.state(case.world()),
        GridRepairReceiptState::Interrupted
    );
    assert_ne!(repaired.id, interrupted.id);
    assert_eq!(case.hand(), Some(wrench));
    assert!(relay(case.world(), panel).intact);
    assert!(!relay(case.world(), panel).closed);
    assert_eq!(case.power_frame(), failed);
    case.observe(
        ENGINEER,
        "wrench_completes_mapped_apc_repair",
        "repaired_relay_breaker_still_off",
        json!({
            "action": repaired.id.raw(), "deadline": repaired.deadline.0,
            "tool": net(case.world(), wrench), "topology_revision": failed.topology,
        }),
    );

    case.switch_hand();
    assert_eq!(case.hand(), None);
    let breaker_on = case.service();
    assert_eq!(relay(case.world(), panel), mapped_relay);
    let restored = case.power_frame();
    restored.check_healthy(Some(&powered));
    assert_eq!(
        case.server.session(seats[ENGINEER]).unwrap().entity(),
        Some(engineer)
    );
    assert_eq!(case.server.runtime().rounds().round(), round);
    assert_eq!(
        case.world()
            .get::<Transform>(engineer)
            .unwrap()
            .teleport_count(),
        original_teleports
    );
    let mut details = restored.details(case.world(), workshop);
    details["action"] = json!(breaker_on.id.raw());
    details["teleports_before_and_after"] = json!(original_teleports);
    case.observe(
        ENGINEER,
        "breaker_on_restores_same_lv_loads",
        "allocation_lights_doors_workshop_restored",
        details,
    );

    let world = case.world();
    let map = verify_map(world);
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    assert_eq!(world.resource::<SimRng>().unwrap().seed(), SEED);
    let (first_tick, observed_tick) = case.bounds.unwrap();
    let participants = std::array::from_fn::<_, 2, _>(|index| {
        json!({
            "id": net(world, bodies[index]), "name": case.server.user(seats[index]).as_str(), "role": ROLES[index],
        })
    });
    let record = json!({
        "case": CASE, "preset": PRESET, "seed": SEED.to_string(), "round": round.to_string(),
        "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(), "map_sha256": map.sha256, "map_version": map.version, "map_entities": map.entities,
        "participants": participants, "grid": net(world, grid), "panel": net(world, panel),
        "meter": net(world, meter), "workshop": net(world, workshop),
        "first_tick": first_tick, "observed_tick": observed_tick,
        "conditions": [
            "Regular admission of an engineer and a passenger on Grand.",
            "The operator turns off only the working-order flag of the standard engineering APC and places a passenger to check access control.",
            "The engineer goes from the standard spawn for a screwdriver and a wrench and services the panel with the current bound input.",
            "The same cables and consumers are checked before the fault, after the repair, and after the breaker is switched on separately.",
        ],
    });
    writeln!(evidence_file(root, "config.json"), "{record}").unwrap();
}
