//! Canonical StationGrand cryogenic care receipt from one server round.

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;

use super::cryo_treatment::{install_cryogenic_treatment, last_cryogenic_dose};
use crucible_access::AccessReader;
use crucible_ecs::{EntityUid, World};
use crucible_environment::{
    BulkGasTransfer, CellKey, CellSeed, GasMixture, QUANTA_PER_UNIT, last_balance, sample, set_cell,
};
use crucible_loop::{SimRng, SimTime};
use crucible_map::{Vec2, Vector2i, anchor, get_tile, spawn_at};
use crucible_power_grid::vent_control::{ReturnVent, install_return_vent};
use crucible_power_grid::{
    FixedPowerSource, PowerCable, PowerGridState, PowerLoad, Side, VoltageLayer,
    is_load_powered_with_fixed_feeder,
};
use crucible_replication::ButtonState;
use crucible_testkit::TestServer;
use crucible_vitals::patient_storage::PatientStorageKind;
use crucible_vitals::{VitalState, Vitals};
use serde_json::{Value, json};

use super::grand_medbay::{
    BLUNT_TO_CRITICAL, CRYO_ACCESS, Circuit, Medbay, RATE, air, injury, reservoir, stock,
};

use super::map_witness::MapWitness;

const CASE: &str = "E-30";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4130;
pub(crate) const TICK_RATE: u32 = 30;
const SUPPLY: Vector2i = Vector2i::new(14, 44);
const AIR: u64 = 100 * QUANTA_PER_UNIT;

fn net(world: &World, entity: EntityUid) -> String {
    world.net_entity(entity).unwrap().to_string()
}

#[derive(Default)]
struct Journal(Vec<Value>);

impl Journal {
    fn write(&self, root: &Path, name: &str) -> (u32, u32) {
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(root.join(name))
            .unwrap();
        let mut output = std::io::BufWriter::new(file);
        for row in &self.0 {
            writeln!(output, "{row}").unwrap();
        }
        output.flush().unwrap();
        let tick = |value: &Value| u32::try_from(value["tick"].as_u64().unwrap()).unwrap();
        (tick(self.0.first().unwrap()), tick(self.0.last().unwrap()))
    }

    fn action(&mut self, medbay: &Medbay, operation: &str, parameters: Value) {
        self.0
            .push(json!({"case": CASE, "tick": medbay.server.tick().0,
            "round": medbay.server.runtime().rounds().round().to_string(),
            "operation": operation, "parameters": parameters}));
    }

    fn observe(&mut self, medbay: &Medbay, id: &str, result: &str, details: Value) {
        let world = medbay.world();
        self.0.push(json!({"case": CASE, "id": id, "expected": result, "actual": result,
            "tick": world.current_tick().0, "round": medbay.server.runtime().rounds().round().to_string(),
            "actor": net(world, medbay.operator), "target": net(world, medbay.patient), "details": details}));
    }
}

fn install_gas_supply(medbay: &mut Medbay, circuit: &Circuit) -> (EntityUid, EntityUid, CellKey) {
    let world = medbay.server.runtime_mut().world_mut();
    let cold = circuit.transfer.cold;
    let supply = CellKey::new(cold.grid, SUPPLY);
    assert!(get_tile(world, cold.grid, SUPPLY).is_some_and(|tile| !tile.is_empty()));
    assert!(sample(world, supply).cell.is_none());
    set_cell(world, supply, CellSeed::new(2500.0, 300.0, air())).unwrap();
    set_cell(
        world,
        cold,
        CellSeed::new(2500.0, 300.0, GasMixture::default()),
    )
    .unwrap();
    let canister = spawn_at(world, cold.grid, Vec2::new(14.5, 44.5)).unwrap();
    let vent = spawn_at(world, cold.grid, Vec2::new(13.5, 44.5)).unwrap();
    for entity in [canister, vent] {
        anchor(world, entity).unwrap();
    }
    world
        .add_component(
            vent,
            AccessReader::new(
                vec![BTreeSet::from([CRYO_ACCESS.to_owned()])],
                vec!["id".to_owned()],
            ),
        )
        .unwrap();
    world
        .add_component(
            vent,
            PowerLoad {
                layer: VoltageLayer::High,
                requested: 3,
                minimum: 3,
                priority: 0,
            },
        )
        .unwrap();
    let wire = spawn_at(world, cold.grid, Vec2::new(13.5, 44.5)).unwrap();
    anchor(world, wire).unwrap();
    world
        .add_component(
            wire,
            PowerCable {
                layer: VoltageLayer::High,
                connections: [Side::South].into_iter().collect(),
                intact: true,
            },
        )
        .unwrap();
    world
        .get_mut::<PowerCable>(circuit.cable)
        .unwrap()
        .connections = [Side::North, Side::South].into_iter().collect();
    world
        .get_mut::<FixedPowerSource>(circuit.feeder)
        .unwrap()
        .available = 6;
    let request = BulkGasTransfer {
        supply: canister,
        vent,
        inlet: supply,
        outlet: cold,
        limit_quanta: AIR,
        outlet_limit_milli_kpa: 110_000,
    };
    assert!(install_return_vent(world, request, circuit.feeder));
    (vent, canister, supply)
}

fn use_vent(medbay: &mut Medbay, vent: EntityUid, bound: bool) {
    medbay.command(0, "Use", ButtonState::Down, Some(vent), bound);
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut actions = Journal::default();
    let mut checks = Journal::default();
    let mut medbay = Medbay::start(server, PatientStorageKind::Cryogenic);
    let map = verify_map(medbay.world());
    assert!(map.entities > 0);
    assert_eq!(
        medbay.world().resource::<SimTime>().unwrap().tick_rate(),
        TICK_RATE,
    );
    let circuit = Circuit::install(&mut medbay);
    let (vent, canister, supply) = install_gas_supply(&mut medbay, &circuit);
    let cold = circuit.transfer.cold;
    let world = medbay.server.runtime_mut().world_mut();
    world
        .add_component(medbay.chamber, reservoir(&[("Cryoxadone", 100)]))
        .unwrap();
    assert!(install_cryogenic_treatment(
        world,
        medbay.chamber,
        circuit.transfer.radiator
    ));
    let original_body = (
        net(medbay.world(), medbay.patient),
        medbay.body_pose().parent(),
        medbay.body_pose().teleport_count(),
    );
    let vent_id = net(medbay.world(), vent);
    let chamber_id = net(medbay.world(), medbay.chamber);
    let freezer_id = net(medbay.world(), circuit.transfer.radiator);
    let supply_id = net(medbay.world(), canister);
    let feeder_id = net(medbay.world(), circuit.feeder);
    let heater_before = circuit.samples(&medbay)[1].clone();
    actions.action(&medbay, "fixture_install", json!({"chamber": chamber_id, "vent": vent_id,
        "freezer": freezer_id, "grid": net(medbay.world(), cold.grid), "gas_reservoir": supply_id, "feeder": feeder_id,
        "air_supply_cell": [supply.indices.x, supply.indices.y], "cold_cell": [cold.indices.x, cold.indices.y],
        "cryoxadone_raw": stock(&medbay)}));

    use_vent(&mut medbay, vent, false);
    actions.action(
        &medbay,
        "unbound_use",
        json!({"target": vent_id, "sequence": medbay.sequence}),
    );
    assert!(!medbay.world().get::<ReturnVent>(vent).unwrap().enabled());
    assert_eq!(sample(medbay.world(), cold).contents, GasMixture::default());
    checks.observe(
        &medbay,
        "unbound_vent_refused",
        "empty_chamber_and_vent_off",
        json!({"vent": vent_id}),
    );

    use_vent(&mut medbay, vent, true);
    actions.action(
        &medbay,
        "bound_use",
        json!({"target": vent_id, "sequence": medbay.sequence}),
    );
    let valve_tick = medbay.server.tick();
    assert!(
        medbay.world().get::<ReturnVent>(vent).unwrap().enabled(),
        "bound vent control must accept the admitted operator at tick {valve_tick:?}"
    );
    // A newly enabled vent queues transport on the next PowerGridReady if
    // the ordinary input arrived after the current tick's power allocation.
    if sample(medbay.world(), cold).contents == GasMixture::default() {
        medbay.server.step(1);
    }
    let transfer_tick = last_balance(medbay.world()).unwrap().tick;
    assert_eq!(transfer_tick, medbay.server.tick());
    assert!(transfer_tick.0 >= valve_tick.0 && transfer_tick.0 - valve_tick.0 <= 1);
    let supplied = sample(medbay.world(), cold);
    assert!(is_load_powered_with_fixed_feeder(
        medbay.world(),
        vent,
        circuit.feeder
    ));
    let allocation = medbay
        .world()
        .resource::<PowerGridState>()
        .unwrap()
        .allocation()
        .unwrap()
        .unwrap();
    let vent_grant = allocation.delivered_to(vent).unwrap();
    assert_eq!(vent_grant, 3);
    assert_eq!(supplied.contents, air());
    assert_eq!(supplied.temperature_kelvin, Some(300.0));
    assert_eq!(
        sample(medbay.world(), supply).contents,
        GasMixture::default()
    );
    checks.observe(&medbay, "powered_gas_supply", "room_filled_from_mounted_reservoir", json!({
        "vent": vent_id, "gas_reservoir": supply_id, "feeder": feeder_id, "grant": vent_grant,
            "valve_tick": valve_tick.0, "transfer_tick": transfer_tick.0,
        "oxygen_quanta": supplied.contents.raw_amount("Oxygen"),
        "nitrogen_quanta": supplied.contents.raw_amount("Nitrogen"), "temperature": supplied.temperature_kelvin}));
    use_vent(&mut medbay, vent, true);
    actions.action(
        &medbay,
        "bound_use",
        json!({"target": vent_id, "sequence": medbay.sequence}),
    );
    assert!(!medbay.world().get::<ReturnVent>(vent).unwrap().enabled());

    medbay.change_injury(BLUNT_TO_CRITICAL, VitalState::Critical);
    actions.action(
        &medbay,
        "controlled_blunt_injury",
        json!({"patient": original_body.0, "raw": BLUNT_TO_CRITICAL}),
    );
    medbay.tow();
    actions.action(
        &medbay,
        "bound_try_pull",
        json!({"target": original_body.0, "sequence": medbay.sequence}),
    );
    medbay.use_chamber(0, true);
    actions.action(
        &medbay,
        "bound_use",
        json!({"target": chamber_id, "sequence": medbay.sequence}),
    );
    assert_eq!(medbay.occupant(), Some(medbay.patient));
    assert_eq!(injury(&medbay, "Blunt"), BLUNT_TO_CRITICAL);
    assert_eq!(stock(&medbay), 100);
    checks.observe(
        &medbay,
        "critical_patient_in_care",
        "same_critical_body_reserved_without_dose",
        json!({
        "chamber": chamber_id, "blunt_raw": BLUNT_TO_CRITICAL, "dose_raw": stock(&medbay)}),
    );

    circuit.connect(&mut medbay, false);
    actions.action(
        &medbay,
        "controlled_power_loss",
        json!({"cable": net(medbay.world(), circuit.cable)}),
    );
    circuit.use_switch(&mut medbay, true);
    actions.action(
        &medbay,
        "bound_use",
        json!({"target": freezer_id, "sequence": medbay.sequence}),
    );
    assert!(circuit.running(&medbay));
    assert_eq!(sample(medbay.world(), cold), supplied);
    assert_eq!(stock(&medbay), 100);
    assert!(last_cryogenic_dose(medbay.world(), medbay.chamber).is_none());
    checks.observe(
        &medbay,
        "power_loss_refused",
        "no_heat_transfer_or_dose",
        json!({"freezer": freezer_id}),
    );

    circuit.connect(&mut medbay, true);
    actions.action(
        &medbay,
        "controlled_power_restore",
        json!({"cable": net(medbay.world(), circuit.cable)}),
    );
    medbay.server.step(1);
    circuit.assert_heat(&medbay, &[supplied, heater_before], RATE, [270.0, 330.0]);
    let cooled = sample(medbay.world(), cold);
    let moved = last_balance(medbay.world()).unwrap().heat_transfers[&circuit.transfer.radiator];
    checks.observe(&medbay, "committed_freezer_cycle", "heat_moved_to_radiator_with_gas_preserved", json!({
        "cold_temperature": cooled.temperature_kelvin, "heat_quanta": moved.energy_quanta, "freezer": freezer_id}));
    let dose = last_cryogenic_dose(medbay.world(), medbay.chamber).unwrap();
    assert_eq!(dose.tick, medbay.server.tick());
    assert_eq!(dose.patient, medbay.patient);
    assert_eq!(dose.quantity.raw(), 100);
    assert_eq!(dose.healed.raw(), 2_500);
    assert_eq!(stock(&medbay), 0);
    assert_eq!(injury(&medbay, "Blunt"), 9_500);
    assert_eq!(
        medbay
            .world()
            .get::<Vitals>(medbay.patient)
            .unwrap()
            .state(),
        VitalState::Alive
    );
    checks.observe(&medbay, "cryoxadone_atomic_treatment", "one_cold_dose_healed_same_body", json!({
        "spent_raw": dose.quantity.raw(), "healed_raw": dose.healed.raw(), "blunt_raw": injury(&medbay, "Blunt")}));

    medbay.use_chamber(0, true);
    actions.action(
        &medbay,
        "bound_use",
        json!({"target": chamber_id, "sequence": medbay.sequence}),
    );
    assert_eq!(medbay.occupant(), None);
    assert_eq!(
        medbay.server.session(medbay.seats[1]).unwrap().entity(),
        Some(medbay.patient)
    );
    assert_eq!(
        (
            net(medbay.world(), medbay.patient),
            medbay.body_pose().parent(),
            medbay.body_pose().teleport_count()
        ),
        original_body
    );
    checks.observe(
        &medbay,
        "ordinary_extraction",
        "same_living_body_and_control_released",
        json!({"chamber": chamber_id}),
    );
    config(root, &medbay, &actions, &checks, map);
}

fn config(root: &Path, medbay: &Medbay, actions: &Journal, checks: &Journal, map: MapWitness) {
    let (first_action_tick, last_action_tick) = actions.write(root, "actions.jsonl");
    let (first_tick, observed_tick) = checks.write(root, "observations.jsonl");
    let world = medbay.world();
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    let participants: Vec<_> = medbay.server.runtime().rounds().participants().iter().map(|entry| {
        json!({"id": net(world, entry.entity.unwrap()), "name": entry.player.as_str(), "role": entry.role})
    }).collect();
    assert_eq!(participants.len(), 2);
    let config = json!({"case": CASE, "preset": PRESET, "seed": world.resource::<SimRng>().unwrap().seed().to_string(),
    "round": medbay.server.runtime().rounds().round().to_string(), "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
    "map_sha256": map.sha256, "map_version": map.version, "participants": participants,
    "first_action_tick": first_action_tick, "last_action_tick": last_action_tick, "first_tick": first_tick, "observed_tick": observed_tick,
    "conditions": [
        "two virtual participants enter StationGrand as ChiefMedicalOfficer and MedicalIntern and walk from their role spawns",
        "an opt-in medbay fixture mounts the chamber, the gas feed and isolated powered radiator on existing static tiles and stocks one pure Cryoxadone dose",
        "the chamber fixture starts empty and receives its warm air from a separately seeded mounted reservoir through the powered vent",
        "the test applies controlled Blunt damage and interrupts and restores one exact cable; custody, valve, freezer and extraction use ordinary bound commands",
    ]});
    let path = root.join("config.json");
    assert!(!path.exists());
    writeln!(File::create(path).unwrap(), "{config}").unwrap();
}
