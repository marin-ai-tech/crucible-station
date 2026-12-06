//! Canonical ordinary Grand procurement shared by the two hosts.

use std::{fs, path::Path};

use crucible_access::check_worn_access;
use crucible_ecs::{EntityUid, World};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_reach,
};
use crucible_items::{Item, equipment_location, equipped_item, move_to_slot};
use crucible_loop::SimTime;
use crucible_map::Transform;
use crucible_roles::round_role;
use crucible_testkit::TestServer;
use crucible_transport::supply::Order;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::cargo_scenario::{Scenario, net, point, write_rows};
use super::map_witness::MapWitness;

pub(crate) const PRESET: &str = "StationGrandCargo";
const TELEPAD: &str = "CrucibleGrandCargoTelepad";
const CRATE: &str = "CrucibleGrandEngineeringShipment";
const SUPPLY: &str = "Wrench";
const BUDGET: u32 = 100;
const COST: u32 = 40;
const TRANSIT_TICKS: u32 = 90;
const RANGE: f32 = 1.75;

const CASE: &str = "G-40";
const MAP_SOURCE: &str = "content/station/maps/grand.yml";
pub(crate) const SEED: u64 = 40_001;

fn observe(
    s: &Scenario<&mut TestServer>,
    id: &str,
    result: &str,
    actor: EntityUid,
    target: EntityUid,
    details: Value,
) -> Value {
    json!({
        "case": CASE, "round": s.office().round.to_string(), "tick": s.server.tick().0,
        "id": id, "actor": net(s, actor), "target": net(s, target),
        "expected": result, "actual": result, "details": details
    })
}

fn position_id(s: &mut Scenario<&mut TestServer>, card: EntityUid, actor: EntityUid, slot: &str) {
    let world = s.server.runtime_mut().world_mut();
    let source = equipment_location(world, card).unwrap().clone();
    assert_eq!(source.owner, actor);
    move_to_slot(world, card, Some(&source), actor, slot).unwrap();
    assert_eq!(equipped_item(world, actor, slot), Some(card));
}

fn record_fixture_slot(s: &mut Scenario<&mut TestServer>, card: EntityUid, slot: &str) {
    let row = json!({
        "case": CASE, "round": s.office().round.to_string(), "tick": s.server.tick().0,
        "operation": "fixture_move_issued_id",
        "parameters": {
            "actor": net(s, s.actor(s.engineer)), "credential": net(s, card), "slot": slot,
        }
    });
    s.input_trace.as_mut().unwrap().push(row);
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    map_witness: impl FnOnce(&World) -> MapWitness,
) {
    let map_hash = format!(
        "{:x}",
        Sha256::digest(fs::read(root.join("grand.yml")).unwrap())
    );
    let mut s = Scenario::from_server(server, CASE);
    s.input_trace = Some(Vec::new());
    let first_tick = s.server.tick().0;
    let engineer = s.actor(s.engineer);
    let quartermaster = s.actor(s.quartermaster);
    let started_engineer = point(&s, engineer);
    let started_qm = point(&s, quartermaster);
    assert!([[14.5, 27.5], [14.5, 26.5]].contains(&started_engineer));
    assert_eq!(started_qm, [14.5, 56.5]);

    let (request, approve, source, destination) = {
        let office = s.office();
        (office.request, office.approve, office.load, office.receive)
    };
    assert_eq!(s.office().order, Order::Available);
    assert_eq!(s.office().balance, BUDGET);
    assert_eq!(point(&s, request), [15.5, 28.5]);
    assert_eq!(point(&s, approve), [15.5, 57.5]);
    assert_eq!(point(&s, source.entity), [17.5, 58.5]);
    assert_eq!(point(&s, destination.entity), [18.5, 28.5]);
    for pad in [source, destination] {
        assert!(pad.available(s.world(), s.office().grid));
        assert_eq!(
            s.world().entity_meta(pad.entity).unwrap().prototype(),
            Some(TELEPAD)
        );
    }
    assert_ne!(source.entity, destination.entity);

    s.walk_axis(s.engineer, 27.5, false);
    s.walk_axis(s.quartermaster, 57.3, false);
    let reach = |actor, target| InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    assert!(check_reach(s.world(), reach(engineer, request)).is_ok());
    assert!(check_reach(s.world(), reach(quartermaster, approve)).is_ok());
    assert!(check_worn_access(s.world(), engineer, request));
    assert!(check_worn_access(s.world(), quartermaster, approve));
    let mut observations = vec![observe(
        &s,
        "authored_roles_walk_to_consoles",
        "bound_walk",
        engineer,
        request,
        json!({
            "engineer": net(&s, engineer), "quartermaster": net(&s, quartermaster),
            "engineer_spawn": started_engineer, "quartermaster_spawn": started_qm,
            "engineer_position": point(&s, engineer), "quartermaster_position": point(&s, quartermaster),
            "request_console": net(&s, request), "approval_console": net(&s, approve),
            "request_point": point(&s, request), "approval_point": point(&s, approve)
        }),
    )];

    s.use_at(s.engineer, request);
    assert_eq!(
        s.office().order,
        Order::Requested {
            requester: engineer
        }
    );
    assert_eq!(s.office().balance, BUDGET);
    assert!(source.available(s.world(), s.office().grid));
    observations.push(observe(
        &s,
        "department_places_unpaid_order",
        "pending_without_debit",
        engineer,
        request,
        json!({"order": 1, "item_prototype": SUPPLY, "price": COST, "balance": s.office().balance}),
    ));

    s.use_at(s.quartermaster, approve);
    let approved_tick = s.server.tick().0;
    let Order::InTransit(shipment) = s.office().order else {
        panic!("Quartermaster did not approve the pending order");
    };
    assert_eq!(shipment.due.0, approved_tick + TRANSIT_TICKS);
    let crate_net = net(&s, shipment.crate_entity);
    let item_net = net(&s, shipment.item);
    let item_identity = s.world().get::<Item>(shipment.item).unwrap().identity();
    let launch_teleports = s
        .world()
        .get::<Transform>(shipment.crate_entity)
        .unwrap()
        .teleport_count();
    assert_eq!(
        s.world().entity_meta(shipment.item).unwrap().prototype(),
        Some(SUPPLY)
    );
    assert_eq!(
        s.world()
            .entity_meta(shipment.crate_entity)
            .unwrap()
            .prototype(),
        Some(CRATE)
    );
    assert_eq!(s.office().balance, BUDGET - COST);
    s.check_sealed(shipment, source);

    s.use_at(s.quartermaster, approve);
    assert_eq!(s.office().order, Order::InTransit(shipment));
    assert_eq!(s.office().balance, BUDGET - COST);
    let crate_count = s
        .world()
        .entities()
        .into_iter()
        .filter(|&uid| s.world().entity_meta(uid).and_then(|meta| meta.prototype()) == Some(CRATE))
        .count();
    assert_eq!(crate_count, 1);
    observations.push(observe(
        &s,
        "quartermaster_approves_once",
        "one_debit",
        quartermaster,
        approve,
        json!({
            "order": 1, "balance_before": BUDGET, "balance_after": s.office().balance,
            "debit": COST, "repeat_unchanged": true, "crate_count": crate_count,
            "approved_tick": approved_tick, "due": shipment.due.0, "crate": crate_net,
            "item": item_net, "item_identity": item_identity
        }),
    ));

    s.walk_axis(s.engineer, 17.45, true);
    assert!(s.server.tick() < shipment.due);
    s.server.step(shipment.due.0 - s.server.tick().0 - 1);
    assert_eq!(s.server.tick().0 + 1, shipment.due.0);
    assert_eq!(s.office().order, Order::InTransit(shipment));
    s.check_sealed(shipment, source);
    assert!(destination.available(s.world(), s.office().grid));
    observations.push(observe(
        &s,
        "crate_stays_sealed_on_source_until_due",
        "on_source_before_due",
        quartermaster,
        source.entity,
        json!({
            "order": 1, "pad": net(&s, source.entity), "point": point(&s, source.entity),
            "crate": crate_net, "item": item_net, "item_identity": item_identity,
            "due": shipment.due.0, "observed": s.server.tick().0, "teleports": launch_teleports
        }),
    ));

    s.server.step(1);
    assert_eq!(s.server.tick(), shipment.due);
    assert_eq!(s.office().order, Order::Delivered);
    s.check_sealed(shipment, destination);
    assert!(source.available(s.world(), s.office().grid));
    assert_eq!(s.office().balance, BUDGET - COST);
    assert_eq!(net(&s, shipment.crate_entity), crate_net);
    assert_eq!(net(&s, shipment.item), item_net);
    assert_eq!(
        s.world().get::<Item>(shipment.item).unwrap().identity(),
        item_identity
    );
    let arrival_teleports = s
        .world()
        .get::<Transform>(shipment.crate_entity)
        .unwrap()
        .teleport_count();
    assert_eq!(arrival_teleports, launch_teleports + 1);
    observations.push(observe(
        &s,
        "same_crate_and_payload_arrive_on_receiving_pad",
        "same_shipment_at_due",
        engineer,
        destination.entity,
        json!({
            "order": 1, "pad": net(&s, destination.entity), "point": point(&s, destination.entity),
            "crate": crate_net, "item": item_net, "item_identity": item_identity,
            "due": shipment.due.0, "observed": s.server.tick().0,
            "teleports": arrival_teleports, "source_clear": true, "balance": s.office().balance
        }),
    ));

    let card = equipped_item(s.world(), engineer, "id").unwrap();
    let active = s.world().get::<Hands>(engineer).unwrap().active_slot();
    let offhand = if active == "left" { "right" } else { "left" };
    assert_eq!(active_hand_item(s.world(), engineer), Ok(None));
    assert!(check_worn_access(
        s.world(),
        engineer,
        shipment.crate_entity
    ));
    position_id(&mut s, card, engineer, offhand);
    record_fixture_slot(&mut s, card, offhand);
    assert!(equipped_item(s.world(), engineer, "id").is_none());
    assert!(!check_worn_access(
        s.world(),
        engineer,
        shipment.crate_entity
    ));
    s.use_at(s.engineer, shipment.crate_entity);
    s.check_sealed(shipment, destination);
    assert_eq!(active_hand_item(s.world(), engineer), Ok(None));
    observations.push(observe(
        &s,
        "handheld_credential_cannot_open_delivered_crate",
        "denied",
        engineer,
        shipment.crate_entity,
        json!({
            "order": 1, "crate": crate_net, "item": item_net, "item_identity": item_identity,
            "credential": net(&s, card), "credential_slot": offhand, "still_stored": true
        }),
    ));

    position_id(&mut s, card, engineer, "id");
    record_fixture_slot(&mut s, card, "id");
    assert!(check_worn_access(
        s.world(),
        engineer,
        shipment.crate_entity
    ));
    s.use_at(s.engineer, shipment.crate_entity);
    assert_eq!(
        active_hand_item(s.world(), engineer),
        Ok(Some(shipment.item))
    );
    assert_eq!(
        s.world().get::<Transform>(shipment.item).unwrap().parent(),
        Some(engineer)
    );
    assert_eq!(
        s.world().get::<Item>(shipment.item).unwrap().identity(),
        item_identity
    );
    assert_eq!(s.office().balance, BUDGET - COST);
    observations.push(observe(
        &s,
        "worn_credential_opens_same_delivered_crate",
        "same_item_in_hand",
        engineer,
        shipment.crate_entity,
        json!({
            "order": 1, "crate": crate_net, "item": item_net, "item_identity": item_identity,
            "credential": net(&s, card), "credential_slot": "id", "item_prototype": SUPPLY,
            "recipient": net(&s, engineer), "balance": s.office().balance
        }),
    ));

    let participants: Vec<_> = [s.engineer, s.quartermaster, s.passenger]
        .iter()
        .map(|&seat| {
            let actor = s.actor(seat);
            json!({
                "id": net(&s, actor), "role": round_role(s.world(), actor).unwrap(),
                "session": s.server.user(seat).as_str()
            })
        })
        .collect();
    let map = map_witness(s.world());
    assert_eq!(map.sha256, map_hash);
    assert_eq!(map.version, format!("grand@{}", &map_hash[..12]));
    assert!(map.entities > 0);
    let config = json!({
        "case": CASE, "preset": PRESET, "round": s.office().round.to_string(),
        "seed": SEED.to_string(), "tick_rate": s.world().resource::<SimTime>().unwrap().tick_rate(),
        "map_sha256": map_hash, "map_source": MAP_SOURCE, "map_version": map.version,
        "participants": participants, "first_tick": first_tick, "observed_tick": s.server.tick().0,
        "conditions": [
            "Three virtual players start the ordinary Grand Cargo preset with real assignments and kits",
            "Engineer and Quartermaster walk from authored spawns and operate their consoles through bound input",
            "A fixture moves the real issued ID between the offhand and the worn ID slot to isolate credential location",
            "Both crate clicks use bound input; the simulation performs the debit, delayed movement and inventory transfer"
        ]
    });
    write_rows(root, "config.json", &[config]);
    write_rows(root, "actions.jsonl", &s.input_trace.take().unwrap());
    write_rows(root, "observations.jsonl", &observations);
}
