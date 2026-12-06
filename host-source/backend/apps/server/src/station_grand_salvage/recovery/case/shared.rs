use std::{collections::BTreeMap, path::Path};

use crucible_crafting::CraftingMachine;
use crucible_damage::{DamageAmount, Damageable};
use crucible_environment::{PersonalBreathingSupply, sample_entity};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_testkit::TestServer;
use crucible_vitals::{VitalState, Vitals};
use serde_json::{Value, json};

use super::*;

pub(crate) const SEED: u64 = 43;

pub(in super::super) fn admit(server: &mut TestServer) -> (usize, Site, Tick) {
    let seat = server.join_lobby("g43-salvage-specialist").unwrap();
    let user = server.user(seat).clone();
    crucible_roles::set_preferences(
        server.runtime_mut().world_mut(),
        &user,
        BTreeMap::from([("SalvageSpecialist".to_owned(), RolePriority::High)]),
    );
    server.set_ready(seat, true);
    let start_tick = server.tick();
    server.runtime_mut().rounds_mut().request_start();
    server.step(2);
    assert_eq!(
        server.runtime().rounds().phase(),
        RoundPhase::InRound,
        "Grand salvage preparation: {:?}",
        crucible_rounds::preset_preparation_error(server.runtime().world()),
    );
    let actor = server.session(seat).unwrap().entity().unwrap();
    assert!(
        server
            .runtime()
            .rounds()
            .participants()
            .iter()
            .any(|entry| {
                entry.player == user
                    && entry.role == "SalvageSpecialist"
                    && entry.entity == Some(actor)
            })
    );
    let world = server.runtime().world();
    let maps = world.query::<Capture>().into_snapshot();
    assert_eq!(maps.len(), 1);
    let site = world.get::<Capture>(maps[0]).unwrap().site;
    assert!(check_worn_access(world, actor, site.magnet));
    assert_eq!(
        world.get::<Transform>(actor).unwrap().local_position(),
        Vec2::new(40.5, 55.5),
    );
    assert_eq!(
        world
            .get::<Transform>(site.transport.grid())
            .unwrap()
            .world_position(),
        OUTSIDE,
    );
    (seat, site, start_tick)
}

struct Shift<'a> {
    server: &'a mut TestServer,
    seat: usize,
    body: EntityUid,
    sequence: u32,
    site: Site,
    trace: Option<evidence::Trace>,
}

impl<'a> Shift<'a> {
    fn start(server: &'a mut TestServer, trace: Option<evidence::Trace>) -> Self {
        let (seat, site, start_tick) = admit(server);
        let body = server.session(seat).unwrap().entity().unwrap();
        let mut shift = Self {
            server,
            seat,
            body,
            sequence: 0,
            site,
            trace,
        };
        shift.action(
            start_tick,
            "ready_and_start",
            json!({"role": "SalvageSpecialist"}),
        );
        shift
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn recovery(&self) -> SiteRecovery {
        *self.world().get::<SiteRecovery>(self.site.map).unwrap()
    }

    fn pose(&self) -> &Transform {
        self.world().get::<Transform>(self.body).unwrap()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn action(&mut self, tick: Tick, operation: &str, parameters: Value) {
        if let Some(trace) = &mut self.trace {
            trace.actions.push(json!({
                "case": evidence::CASE, "round": self.server.runtime().rounds().round().to_string(),
                "tick": tick.0, "operation": operation, "parameters": parameters,
            }));
        }
    }

    fn observe(&mut self, id: &str, outcome: &str, target: EntityUid, details: Value) {
        if self.trace.is_some() {
            let row = json!({
                "case": evidence::CASE, "round": self.server.runtime().rounds().round().to_string(),
                "tick": self.server.tick().0, "actor": self.net(self.body), "target": self.net(target),
                "id": id, "expected": outcome, "actual": outcome, "details": details,
            });
            if let Some(trace) = &mut self.trace {
                trace.observations.push(row);
            }
        }
    }

    fn command(&mut self, name: &str, state: ButtonState, target: Option<EntityUid>, bound: bool) {
        self.sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sequence: self.sequence,
            sub_tick: 0,
            payload: InputPayload::Command(InputCommand {
                function: name.into(),
                state,
                target: target.map(|entity| self.world().net_entity(entity).unwrap()),
                coordinates: None,
            }),
        };
        let client_tick = input.client_tick.0;
        let queued = if bound {
            self.server.send_bound_input(self.seat, input)
        } else {
            self.server.send_input(self.seat, input)
        };
        assert_eq!(queued, InputReceipt::Queued);
        if self.trace.is_some() {
            self.action(
                self.server.tick(),
                "player_input",
                json!({
                    "actor": self.net(self.body), "function": name, "state": format!("{state:?}"),
                    "target": target.map(|entity| self.net(entity)), "bound": bound,
                    "sequence": self.sequence, "client_tick": client_tick,
                }),
            );
        }
        self.server.step(1);
    }

    fn press(&mut self, target: EntityUid) {
        self.command("Use", ButtonState::Down, Some(target), true);
    }

    fn walk(&mut self, direction: &str, y: f32) {
        let reached = |at: f32| {
            if direction == MOVE_UP {
                at >= y
            } else {
                at <= y
            }
        };
        self.command(direction, ButtonState::Down, None, true);
        for _ in 0..300 {
            if reached(self.pose().world_position().y) {
                self.command(direction, ButtonState::Up, None, true);
                return;
            }
            self.server.step(1);
        }
        panic!(
            "walking toward {y} stopped at {:?}, owning grid {:?}",
            self.pose().world_position(),
            self.pose().grid_uid()
        );
    }

    fn hand(&self) -> Option<EntityUid> {
        active_hand_item(self.world(), self.body).unwrap()
    }

    fn reserve(&self, tank: EntityUid) -> u32 {
        self.world()
            .get::<PersonalBreathingSupply>(tank)
            .unwrap()
            .remaining_breaths()
    }

    fn ore_stock(&self, processor: EntityUid) -> u32 {
        self.world()
            .get::<CraftingMachine>(processor)
            .unwrap()
            .available()
            .get(ORE_KIND)
            .copied()
            .unwrap_or_default()
    }

    fn ingots(&self) -> Vec<EntityUid> {
        entities_on_tile(self.world(), self.site.station, PROCESSOR_CELL)
            .into_iter()
            .filter(|&entity| {
                self.world()
                    .entity_meta(entity)
                    .and_then(|meta| meta.prototype())
                    == Some("CrucibleGrandSalvageIngot")
            })
            .collect()
    }
}

fn recover_and_process(mut shift: Shift<'_>) -> Shift<'_> {
    let recovery = shift.recovery();
    let site = shift.site;
    assert!(
        shift.world().has::<Crew>(shift.body),
        "ordinary admission did not issue the recovery kit"
    );
    let [_, _, _, tank, boots] =
        GEAR.map(|(_, slot)| equipped_item(shift.world(), shift.body, slot).unwrap());
    let teleport_count = shift.pose().teleport_count();
    let round = shift.server.runtime().rounds().round();
    assert!(sample_entity(shift.world(), shift.body).pressure_kpa >= 50.0);
    assert!(shift.recovery().deck.is_none());
    assert!(
        shift
            .world()
            .get::<crucible_access::AccessDoor>(recovery.hatch)
            .unwrap()
            .is_locked()
    );
    shift.observe("ordinary_salvage_admission", "issued_protected_salvage_role", site.station,
        json!({"station": shift.net(site.station), "tank": shift.net(tank), "boots": shift.net(boots),
            "pressure_kpa": sample_entity(shift.world(), shift.body).pressure_kpa,
            "reserve": shift.reserve(tank), "teleports": teleport_count,
            "hatch": shift.net(recovery.hatch)}));
    shift.press(site.magnet);
    let flight = transport_state(shift.world(), site.transport)
        .unwrap()
        .active_flight
        .unwrap();
    shift
        .server
        .step(flight.due_at.0 - shift.server.tick().0 + 1);
    assert!(shift.recovery().deck.is_some());
    assert!(
        !shift
            .world()
            .get::<crucible_access::AccessDoor>(recovery.hatch)
            .unwrap()
            .is_locked()
    );
    let arrival = transport_state(shift.world(), site.transport)
        .unwrap()
        .last_result
        .unwrap();
    assert_eq!(
        (arrival.flight, arrival.outcome),
        (flight, FlightOutcome::Arrived)
    );
    assert!(capture_arrived(shift.world(), site));
    assert!(vein_on(shift.world(), site.vein, site.transport.grid()));
    shift.observe(
        "magnet_captures_original_derelict",
        "checked_arrival_deploys_exterior_walkway",
        site.magnet,
        json!({"wreck": shift.net(site.transport.grid()), "vein": shift.net(site.vein),
            "flight": format!("{:?}", flight.id), "departed": flight.started_at.0,
            "arrived": arrival.resolved_at.0, "hatch": shift.net(recovery.hatch),
            "walkway": [WALKWAY.x, WALKWAY.y]}),
    );

    shift.press(boots);
    let issued_reserve = shift.reserve(tank);
    shift.walk(MOVE_UP, 80.40);
    shift.press(recovery.tool);
    assert_eq!(shift.hand(), Some(recovery.tool));
    shift.walk(MOVE_UP, 81.35);
    assert_eq!(shift.reserve(tank), issued_reserve);
    shift.press(tank);
    assert!(
        eva_crossing_protected(shift.world(), shift.body, true),
        "issued air or boots did not attach: return protection={}, reserve={}",
        eva_crossing_protected(shift.world(), shift.body, false),
        shift.reserve(tank),
    );
    shift.press(recovery.hatch);
    assert!(
        shift
            .world()
            .get::<crucible_access::AccessDoor>(recovery.hatch)
            .unwrap()
            .is_open()
    );
    shift.walk(MOVE_UP, 84.25);
    let position = shift.pose().world_position();
    assert_eq!(
        shift.pose().grid_uid(),
        Some(site.transport.grid()),
        "crossing landed at {position:?}, parent={:?}, local to wreck={:?}, capture={}, protected={}, walkway={:?}/{:?}, tank={}",
        shift.pose().parent(),
        to_local(shift.world(), site.transport.grid(), position),
        capture_arrived(shift.world(), site),
        eva_crossing_protected(shift.world(), shift.body, true),
        get_tile(shift.world(), site.station, WALKWAY),
        shift.recovery().deck,
        shift.reserve(tank),
    );
    assert_eq!(shift.pose().teleport_count(), teleport_count);
    let outside = sample_entity(shift.world(), shift.body);
    assert_eq!(
        outside.cell,
        Some(CellKey::new(site.transport.grid(), Vector2i::new(0, 0)))
    );
    assert_eq!(outside.pressure_kpa, 0.0);
    let vacuum_reserve = shift.reserve(tank);
    shift.server.step(1);
    assert_eq!(shift.reserve(tank) + 1, vacuum_reserve);
    assert_eq!(sample_entity(shift.world(), shift.body).cell, outside.cell);
    assert!(shift.reserve(tank) > 0);
    let crossed = shift.server.tick();
    shift.observe(
        "ordinary_eva_crossing",
        "same_body_in_vacuum_with_measured_air_debit",
        site.transport.grid(),
        json!({"wreck": shift.net(site.transport.grid()), "tank": shift.net(tank),
            "boots": shift.net(boots), "teleports": shift.pose().teleport_count(),
            "pressure_kpa": outside.pressure_kpa, "reserve_before": vacuum_reserve,
            "reserve_after": shift.reserve(tank), "position": [position.x, position.y]}),
    );

    shift.command("Use", ButtonState::Down, Some(site.vein), false);
    assert!(shift.recovery().ore.is_none());
    shift.observe(
        "unbound_mining_refused",
        "no_ore_without_bound_use",
        site.vein,
        json!({"tool": shift.net(recovery.tool), "ore": shift.recovery().ore.is_some()}),
    );
    shift.press(site.vein);
    let ore = shift
        .recovery()
        .ore
        .expect("finite ore extracted from original vein");
    assert_eq!(shift.world().get::<Stack>(ore.0).unwrap().count(), 2);
    assert_eq!(
        shift.world().get::<Transform>(ore.0).unwrap().parent(),
        Some(site.transport.grid())
    );
    shift.press(site.vein);
    assert_eq!(shift.recovery().ore, Some(ore));
    assert!(vein_on(shift.world(), site.vein, site.transport.grid()));
    let ore_net = shift.net(ore.0);
    shift.observe("original_vein_finite_batch", "same_vein_yields_two_units_once", site.vein,
        json!({"wreck": shift.net(site.transport.grid()), "vein": shift.net(site.vein),
            "ore": ore_net, "ore_identity": ore.1, "quantity": shift.world().get::<Stack>(ore.0).unwrap().count()}));
    shift.command("Drop", ButtonState::Down, None, true);
    shift.press(ore.0);
    assert_eq!(shift.hand(), Some(ore.0));
    let mined = shift.server.tick();
    shift.observe(
        "ordinary_pickup_of_original_ore",
        "original_stack_in_active_hand",
        ore.0,
        json!({"ore": ore_net, "ore_identity": shift.world().get::<Item>(ore.0).unwrap().identity(),
            "revision": shift.world().get::<Item>(ore.0).unwrap().location_revision()}),
    );

    shift.walk(MOVE_DOWN, 83.50);
    assert_eq!(shift.pose().grid_uid(), Some(site.station));
    if !shift
        .world()
        .get::<crucible_access::AccessDoor>(recovery.hatch)
        .unwrap()
        .is_open()
    {
        shift.press(recovery.hatch);
    }
    shift.walk(MOVE_DOWN, 80.85);
    assert!(sample_entity(shift.world(), shift.body).pressure_kpa >= 50.0);
    assert_eq!(shift.pose().teleport_count(), teleport_count);
    assert_eq!(
        shift.server.session(shift.seat).unwrap().entity(),
        Some(shift.body)
    );
    assert_eq!(shift.server.runtime().rounds().round(), round);
    assert_eq!(
        shift.world().get::<Vitals>(shift.body).unwrap().state(),
        VitalState::Alive
    );
    assert_eq!(
        shift.world().get::<Damageable>(shift.body).unwrap().total(),
        DamageAmount::ZERO
    );
    shift.press(tank);
    shift.press(boots);
    let remaining = shift.reserve(tank);
    shift.server.step(2);
    assert_eq!(shift.reserve(tank), remaining);
    let returned = shift.server.tick();
    assert_eq!(shift.hand(), Some(ore.0));
    let held = shift.world().get::<Item>(ore.0).unwrap();
    shift.observe(
        "ordinary_return_with_original_ore",
        "same_body_and_ore_back_in_station_air",
        site.station,
        json!({"station": shift.net(site.station), "ore": ore_net,
            "ore_identity": held.identity(), "revision": held.location_revision(),
            "teleports": shift.pose().teleport_count(), "reserve": remaining,
            "pressure_kpa": sample_entity(shift.world(), shift.body).pressure_kpa}),
    );

    let set_power = |shift: &mut Shift<'_>, available| {
        if shift.trace.is_some() {
            shift.action(
                shift.server.tick(),
                "controlled_processor_feeder",
                json!({
                    "feeder": shift.net(recovery.feeder), "available": available,
                }),
            );
        }
        shift
            .server
            .runtime_mut()
            .world_mut()
            .get_mut::<FixedPowerSource>(recovery.feeder)
            .unwrap()
            .available = available;
        shift.server.step(1);
    };
    assert!(processor_live(shift.world(), shift.body, recovery));
    set_power(&mut shift, 0);
    assert!(!processor_live(shift.world(), shift.body, recovery));
    shift.press(recovery.processor);
    assert_eq!(shift.hand(), Some(ore.0));
    assert_eq!(shift.ore_stock(recovery.processor), 0);
    shift.observe(
        "unpowered_processor_refuses_intake",
        "held_ore_and_empty_stock_preserved",
        recovery.processor,
        json!({"ore": ore_net, "ore_identity": ore.1,
            "feeder": shift.net(recovery.feeder), "stock": shift.ore_stock(recovery.processor)}),
    );
    set_power(&mut shift, 2);
    assert!(processor_live(shift.world(), shift.body, recovery));
    shift.press(recovery.processor);
    assert_eq!(shift.hand(), None);
    assert_eq!(shift.ore_stock(recovery.processor), 2);
    assert!(shift.world().terminating_or_deleted(ore.0));
    shift.observe(
        "powered_processor_accepts_original_ore",
        "two_original_units_enter_processor_once",
        recovery.processor,
        json!({"ore": ore_net, "ore_identity": ore.1,
            "feeder": shift.net(recovery.feeder), "stock": shift.ore_stock(recovery.processor)}),
    );
    shift.press(recovery.processor);
    shift.server.step(24);
    let [ingot]: [EntityUid; 1] = shift.ingots().try_into().expect("one processed ingot");
    shift.press(recovery.processor);
    shift.server.step(24);
    assert_eq!(shift.ore_stock(recovery.processor), 0);
    assert_eq!(shift.ingots(), [ingot]);
    shift.press(ingot);
    assert_eq!(shift.hand(), Some(ingot));
    assert_ne!(ore.0, ingot);
    shift.observe("one_processed_ingot_recovered", "one_ingot_after_repeat_and_bound_pickup",
        ingot, json!({"ore": ore_net, "ore_identity": ore.1, "processor": shift.net(recovery.processor),
            "ingot": shift.net(ingot), "ingot_identity": shift.world().get::<Item>(ingot).unwrap().identity(),
            "stock": shift.ore_stock(recovery.processor), "produced": 1}));
    println!(
        "G43 round {round} derelict {:?} vein {:?} ore {ore:?} ingot {ingot:?} vacuum {} mined {} returned {} complete {}",
        site.transport.grid(),
        site.vein,
        crossed.0,
        mined.0,
        returned.0,
        shift.server.tick().0,
    );
    shift
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> (String, String),
) {
    let mut shift = recover_and_process(Shift::start(server, Some(evidence::Trace::default())));
    let (map_hash, map_version) = verify_map(shift.world());
    shift
        .trace
        .take()
        .unwrap()
        .finish(&shift, root, &map_hash, &map_version);
}
