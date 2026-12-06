//! The same ordinary AME route is run by both the built-in and installed Station.

use std::{fs, path::Path};

use crucible_access::check_worn_access;
use crucible_ecs::EntityUid;
use crucible_interaction::active_hand_item;
use crucible_items::{Item, Stack, equipped_item};
use crucible_light::LightState;
use crucible_loop::SimTime;
use crucible_map::Transform;
use crucible_power_grid::{MeteredPowerSource, PowerGridState, metered_source_connected};
use crucible_replication::ButtonState;
use crucible_roles::round_role;
use crucible_testkit::TestServer;
use crucible_transport::supply::Order;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::cargo_scenario::{Scenario, net, point, write_rows};
use super::map_witness::MapWitness;

pub(crate) const PRESET: &str = "StationGrandAme";
const CARTRIDGE: &str = "CrucibleAmeCartridge";
const SHIPMENT: &str = "CrucibleGrandAmeShipment";
const SOURCE: &str = "CrucibleAmeSource";
const LAMP: &str = "CrucibleAmeServiceLamp";
const SOCKET: &str = "CrucibleAmeServiceSocket";
const BUDGET: u32 = 100;
const COST: u32 = 40;
const TRANSIT_TICKS: u32 = 90;

const CASE: &str = "C-16";
pub(crate) const SEED: u64 = 4116;
const SITE_SOURCES: [(&str, &str); 2] = [
    ("ame-power.yml", "content/station/prototypes/ame-power.yml"),
    (
        "ame-install.rs",
        "backend/extensions/ext-station/src/ame.rs",
    ),
];

fn unique_prototype(s: &Scenario<&mut TestServer>, prototype: &str) -> EntityUid {
    let entities: Vec<_> = s
        .world()
        .entities()
        .into_iter()
        .filter(|&uid| {
            s.world().entity_meta(uid).and_then(|meta| meta.prototype()) == Some(prototype)
        })
        .collect();
    assert_eq!(entities.len(), 1, "expected one {prototype}");
    entities[0]
}

fn expect_power(
    s: &Scenario<&mut TestServer>,
    source: EntityUid,
    lamp: EntityUid,
    reserve: u64,
    draw: u64,
    enabled: bool,
) {
    let world = s.world();
    let state = world.resource::<PowerGridState>().unwrap();
    assert_eq!(state.tick(), world.current_tick());
    let allocation = state.allocation().unwrap().unwrap();
    assert_eq!(allocation.drawn_from(source).unwrap_or_default(), draw);
    assert_eq!(allocation.delivered_to(lamp).unwrap_or_default(), draw);
    assert_eq!(world.get::<LightState>(lamp).unwrap().enabled(), draw > 0);
    let meter = world.get::<MeteredPowerSource>(source).unwrap();
    assert_eq!(meter.reserve(), reserve);
    assert_eq!(meter.enabled(), enabled);
    assert!(metered_source_connected(world, source));
}

fn observe(
    s: &Scenario<&mut TestServer>,
    id: &str,
    actual: &str,
    actor: EntityUid,
    target: EntityUid,
    details: Value,
) -> Value {
    json!({
        "case": CASE, "round": s.office().round.to_string(), "tick": s.server.tick().0,
        "id": id, "actual": actual, "expected": actual,
        "actor": net(s, actor), "target": net(s, target), "details": details
    })
}

fn play_route(server: &mut TestServer) -> (Scenario<&mut TestServer>, Vec<Value>) {
    let mut s = Scenario::from_server(server, CASE);
    s.input_trace = Some(Vec::new());
    let engineer = s.actor(s.engineer);
    let quartermaster = s.actor(s.quartermaster);
    let engineer_spawn = point(&s, engineer);
    let qm_spawn = point(&s, quartermaster);
    assert!([[14.5, 27.5], [14.5, 26.5]].contains(&engineer_spawn));
    assert_eq!(qm_spawn, [14.5, 56.5]);
    let engineer_teleports = s
        .world()
        .get::<Transform>(engineer)
        .unwrap()
        .teleport_count();
    let qm_teleports = s
        .world()
        .get::<Transform>(quartermaster)
        .unwrap()
        .teleport_count();

    let source = unique_prototype(&s, SOURCE);
    let lamp = unique_prototype(&s, LAMP);
    let socket = unique_prototype(&s, SOCKET);
    assert_eq!(point(&s, source), [17.5, 25.5]);
    assert_eq!(point(&s, socket), [17.5, 25.5]);
    assert_eq!(point(&s, lamp), [18.5, 25.5]);
    let (request, approve, load, receive) = (
        s.office().request,
        s.office().approve,
        s.office().load,
        s.office().receive,
    );
    assert_eq!(s.office().item_prototype(), CARTRIDGE);
    assert_eq!(s.office().order, Order::Available);
    assert!(load.available(s.world(), s.office().grid));
    assert!(receive.available(s.world(), s.office().grid));
    expect_power(&s, source, lamp, 0, 0, false);
    let mut observations = vec![observe(
        &s,
        "mapped_empty_source",
        "installed_empty",
        engineer,
        source,
        json!({
            "engineer_spawn": engineer_spawn, "quartermaster_spawn": qm_spawn,
            "engineer_spawn_teleports": engineer_teleports, "quartermaster_spawn_teleports": qm_teleports,
            "source_position": point(&s, source), "socket": net(&s, socket), "lamp": net(&s, lamp),
            "lamp_position": point(&s, lamp), "reserve": 0, "draw": 0, "enabled": false,
            "request": net(&s, request), "approval": net(&s, approve)
        }),
    )];

    s.walk_axis(s.engineer, 27.5, false);
    s.use_at(s.engineer, request);
    assert_eq!(
        s.office().order,
        Order::Requested {
            requester: engineer
        }
    );
    assert_eq!(s.office().balance, BUDGET);
    assert!(load.available(s.world(), s.office().grid));
    observations.push(observe(
        &s,
        "engineering_orders_cartridge",
        "requested_without_debit",
        engineer,
        request,
        json!({
            "order": 1, "balance": s.office().balance, "item_prototype": CARTRIDGE
        }),
    ));

    s.walk_axis(s.quartermaster, 57.3, false);
    s.use_at(s.quartermaster, approve);
    let approved = s.server.tick().0;
    let Order::InTransit(shipment) = s.office().order else {
        panic!("Quartermaster did not approve the engineering cartridge order");
    };
    assert_eq!(shipment.due.0, approved + TRANSIT_TICKS);
    assert_eq!(shipment.item, unique_prototype(&s, CARTRIDGE));
    assert_eq!(shipment.crate_entity, unique_prototype(&s, SHIPMENT));
    let item_identity = s.world().get::<Item>(shipment.item).unwrap().identity();
    let item = net(&s, shipment.item);
    let crate_id = net(&s, shipment.crate_entity);
    s.use_at(s.quartermaster, approve);
    assert_eq!(s.office().order, Order::InTransit(shipment));
    assert_eq!(s.office().balance, BUDGET - COST);
    s.check_sealed(shipment, load);
    observations.push(observe(
        &s,
        "cargo_approves_once",
        "one_debit",
        quartermaster,
        approve,
        json!({
            "order": 1, "price": COST, "balance": s.office().balance,
            "approved_tick": approved, "due": shipment.due.0, "item": item,
            "item_identity": item_identity, "crate": crate_id, "source_pad": net(&s, load.entity),
            "source_cell": [load.cell.x, load.cell.y]
        }),
    ));

    s.walk_axis(s.engineer, 17.45, true);
    assert!(s.server.tick() < shipment.due);
    s.server.step(shipment.due.0 - s.server.tick().0 - 1);
    s.check_sealed(shipment, load);
    assert!(receive.available(s.world(), s.office().grid));
    assert_eq!(s.office().order, Order::InTransit(shipment));
    s.server.step(1);
    assert_eq!(s.server.tick(), shipment.due);
    assert_eq!(s.office().order, Order::Delivered);
    s.check_sealed(shipment, receive);
    assert!(load.available(s.world(), s.office().grid));
    observations.push(observe(&s, "original_cartridge_arrives", "delivered_at_due_tick", engineer, shipment.crate_entity, json!({
        "order": 1, "item": item, "item_identity": item_identity, "crate": crate_id,
        "receive_pad": net(&s, receive.entity), "receive_cell": [receive.cell.x, receive.cell.y],
        "due": shipment.due.0, "balance": s.office().balance
    })));

    let id = equipped_item(s.world(), engineer, "id").unwrap();
    assert!(check_worn_access(
        s.world(),
        engineer,
        shipment.crate_entity
    ));
    s.use_at(s.engineer, shipment.crate_entity);
    let custody_tick = s.server.tick().0;
    assert_eq!(
        active_hand_item(s.world(), engineer),
        Ok(Some(shipment.item))
    );
    s.walk_axis(s.engineer, 26.4, false);
    assert_eq!(
        s.world()
            .get::<Transform>(engineer)
            .unwrap()
            .teleport_count(),
        engineer_teleports
    );
    assert_eq!(
        s.world()
            .get::<Transform>(quartermaster)
            .unwrap()
            .teleport_count(),
        qm_teleports
    );
    assert_eq!(
        active_hand_item(s.world(), engineer),
        Ok(Some(shipment.item))
    );
    assert_eq!(
        s.world().get::<Item>(shipment.item).unwrap().identity(),
        item_identity
    );
    assert!(check_worn_access(s.world(), engineer, source));
    assert_eq!(s.world().get::<Stack>(shipment.item).unwrap().count(), 1);
    s.use_at(s.engineer, source);
    assert_eq!(s.world().get::<Stack>(shipment.item).unwrap().count(), 0);
    s.use_at(s.engineer, source);
    expect_power(&s, source, lamp, 12, 0, false);
    observations.push(observe(
        &s,
        "cartridge_loaded_once",
        "same_item_reserved_off",
        engineer,
        source,
        json!({
            "item": item, "item_identity": item_identity, "credential": net(&s, id), "slot": "id",
            "crate": crate_id, "custody_tick": custody_tick,
            "engineer_teleports": engineer_teleports, "quartermaster_teleports": qm_teleports,
            "reserve": 12, "draw": 0, "enabled": false, "stack_before": 1, "stack_after": 0
        }),
    ));

    s.input(s.engineer, "Drop", ButtonState::Down, None);
    assert_eq!(active_hand_item(s.world(), engineer), Ok(None));
    s.use_at(s.engineer, source);
    expect_power(&s, source, lamp, 12, 0, true);
    let started = s.server.tick().0;
    s.server.step(1);
    expect_power(&s, source, lamp, 11, 1, true);
    observations.push(observe(&s, "engineering_starts_lamp", "metered_output", engineer, source, json!({
        "start": started, "credential": net(&s, id), "lamp": net(&s, lamp), "reserve_before": 12,
        "reserve_after": 11, "draw": 1, "enabled": true, "lit": true
    })));

    s.server.step(11);
    expect_power(&s, source, lamp, 0, 1, true);
    s.server.step(1);
    expect_power(&s, source, lamp, 0, 0, true);
    assert_eq!(s.office().balance, BUDGET - COST);
    observations.push(observe(&s, "depleted_branch_stops", "finite_reserve_exhausted", engineer, lamp, json!({
        "source": net(&s, source), "reserve": 0, "draw": 0, "lit": false, "balance": s.office().balance
    })));
    (s, observations)
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    map_witness: impl FnOnce(&crucible_ecs::World) -> MapWitness,
) {
    let map_hash = format!(
        "{:x}",
        Sha256::digest(fs::read(root.join("grand.yml")).unwrap())
    );
    let site_sources: Vec<_> = SITE_SOURCES
        .map(|(name, source)| {
            let sha256 = format!("{:x}", Sha256::digest(fs::read(root.join(name)).unwrap()));
            json!({"name": name, "source": source, "sha256": sha256})
        })
        .into();
    let (mut s, observations) = play_route(server);
    let map = map_witness(s.world());
    assert_eq!(map.sha256, map_hash);
    assert_eq!(map.version, format!("grand@{}", &map_hash[..12]));
    assert!(map.entities > 0);
    let participants: Vec<_> = [s.engineer, s.quartermaster, s.passenger].into_iter().map(|seat| {
        let actor = s.actor(seat);
        json!({"id": net(&s, actor), "role": round_role(s.world(), actor).unwrap(), "session": s.server.user(seat).as_str()})
    }).collect();
    let config = json!({
        "case": CASE, "preset": PRESET, "round": s.office().round.to_string(), "seed": SEED.to_string(),
        "tick_rate": s.world().resource::<SimTime>().unwrap().tick_rate(), "map_sha256": map_hash,
        "map_source": "content/station/maps/grand.yml", "map_version": map.version, "participants": participants,
        "ame_sources": site_sources, "first_tick": observations.first().unwrap()["tick"], "observed_tick": s.server.tick().0,
        "conditions": [
            "The opt-in Grand AME preset installs its service circuit and reuses the Engineering Cargo lane",
            "Players retain their authored spawn positions and issued role credentials",
            "Movement, consoles, crate handling, fuel and the start control use ordinary bound input"
        ]
    });
    write_rows(root, "config.json", &[config]);
    write_rows(root, "actions.jsonl", &s.input_trace.take().unwrap());
    write_rows(root, "observations.jsonl", &observations);
}
