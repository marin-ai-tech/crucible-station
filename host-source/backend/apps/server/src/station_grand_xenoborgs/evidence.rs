use super::*;
use serde_json::{Value as JsonValue, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File, OpenOptions},
    io::Write,
    path::Path,
};
const CASE: &str = "M-76";
fn net(trial: &Trial<'_>, entity: EntityUid) -> String {
    trial.world().net_entity(entity).unwrap().to_string()
}
fn append(trial: &Trial<'_>, name: &str, value: JsonValue) {
    if let Some(root) = trial.evidence {
        let mut file = OpenOptions::new()
            .append(true)
            .open(root.join(name))
            .unwrap();
        writeln!(file, "{value}").unwrap();
    }
}
pub(super) fn capture_input(trial: &Trial<'_>, seat: usize, input: &PlayerInput, bound: bool) {
    if trial.evidence.is_none() {
        return;
    }
    let body = match &input.payload {
        InputPayload::Command(c) => {
            json!({"function": c.function.as_ref(), "state": format!("{:?}",c.state), "target": c.target.map(|n|n.to_string())})
        }
        InputPayload::Event(e) => json!({"event": e.name.as_ref()}),
    };
    append(
        trial,
        "actions.jsonl",
        json!({"case": CASE,"round": trial.server.runtime().rounds().round().to_string(),
        "tick": trial.server.tick().0, "input_tick": input.client_tick.0, "sequence": input.sequence,
        "seat": seat, "actor": net(trial,trial.body(seat)), "bound": bound, "body": body}),
    );
}
fn observe(
    trial: &Trial<'_>,
    id: &str,
    expected: &str,
    actor: EntityUid,
    target: EntityUid,
    details: JsonValue,
) {
    append(
        trial,
        "observations.jsonl",
        json!({"case":CASE,"round":trial.server.runtime().rounds().round().to_string(),
        "tick":trial.server.tick().0,"id":id,"expected":expected,"actual":expected,"actor":net(trial,actor),"target":net(trial,target),"details":details}),
    );
}
fn operator_action(trial: &Trial<'_>, donors: &[String]) {
    append(
        trial,
        "actions.jsonl",
        json!({"case":CASE,"round":trial.server.runtime().rounds().round().to_string(),
        "tick":trial.server.tick().0,"operation":"operator_positions_and_kills_donors", "donors": donors, "damage":"2000 Blunt"}),
    );
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    map_version: impl FnOnce(&World) -> String,
) {
    File::create_new(root.join("actions.jsonl")).unwrap();
    File::create_new(root.join("observations.jsonl")).unwrap();
    let mut trial = Trial::start_roles(
        server,
        &[
            COLLECTOR,
            "StationEngineer",
            "StationEngineer",
            "ChiefEngineer",
        ],
        Some(root),
    );
    let actor = trial.body(0);
    let round = trial.server.runtime().rounds().round();
    let ship = trial.ship();
    let core = trial.custody().core.unwrap().core;
    let donors = [trial.body(1), trial.body(2), trial.body(3)];
    let first_tick = trial.server.tick().0;
    let donor_nets: Vec<String> = donors.iter().map(|&d| net(&trial, d)).collect();
    let grid_net = net(&trial, ship.deck.grid);
    observe(
        &trial,
        "crew_and_collector_admit",
        "four_distinct_admitted_bodies",
        actor,
        core,
        json!({"donors": donor_nets, "ship": grid_net}),
    );

    // The operator places three distinct admitted bodies and supplies the lethal stimulus.
    // Every extraction, crossing and deposit below is current player input.
    for (donor, x) in donors.into_iter().zip([12.05, 12.75, 13.5]) {
        set_parent_with(
            trial.world_mut(),
            donor,
            ship.station.grid,
            Vec2::new(x, 27.6),
            0.0,
        )
        .unwrap();
        let mut damage = DamageSpecifier::default();
        damage.set("Blunt", DamageAmount::from_decimal("2000").unwrap());
        assert!(matches!(
            apply_damage(trial.world_mut(), donor, damage),
            Ok(DamageOutcome::Changed(_))
        ));
    }
    trial.server.step(1);
    operator_action(&trial, &donor_nets);
    observe(
        &trial,
        "operator_supplies_donor_corpses",
        "three_unique_dead_donors",
        actor,
        core,
        json!({"donors": donor_nets, "operator_setup": true}),
    );
    trial.walk(0, MOVE_LEFT, |pose| pose.x <= 12.5);
    trial.wait_for_braking(0);

    for (index, donor) in donors.into_iter().enumerate() {
        assert_eq!(
            trial.world().get::<Vitals>(donor).unwrap().state(),
            VitalState::Dead
        );
        trial.use_on(donor, true);
        let action = trial.custody().pending[&actor].action;
        let progress = *trial.world().get::<DoAfterProgress>(actor).unwrap();
        let wait = progress.deadline.0 - trial.world().current_tick().0;
        trial.server.step(wait + 1);
        let after = trial.world().get::<DoAfterProgress>(actor).unwrap();
        assert_eq!(after.id, action);
        assert_eq!(
            after.outcome.map(|(_, outcome)| outcome),
            Some(DoAfterOutcome::Completed)
        );
        let brain = active_hand_item(trial.world(), actor).unwrap().unwrap();
        assert!(trial.custody().originals.values().any(|(source, actual)| {
            source.body == donor && source.round == round && *actual == brain
        }));
        trial.walk(0, MOVE_LEFT, |pose| pose.x <= 10.5);
        trial.wait_for_braking(0);
        if index == 0 {
            trial.use_on(ship.station.control, true);
            trial.await_flight(ship.berth);
            observe(
                &trial,
                "physical_mothership_docks",
                "original_ship_reaches_station",
                actor,
                core,
                json!({"ship": grid_net, "berth": net(&trial, ship.berth)}),
            );
        }
        trial.use_on(ship.station.control, true);
        assert_eq!(
            trial.world().get::<Transform>(actor).unwrap().grid_uid(),
            Some(ship.deck.grid)
        );
        trial.walk(0, MOVE_LEFT, |pose| pose.x <= 4.1);
        trial.wait_for_braking(0);
        trial.use_on(core, true);
        assert_eq!(
            equipped_item(trial.world(), core, SLOTS[index]),
            Some(brain)
        );
        assert_eq!(trial.custody().delivered.len(), index + 1);
        assert_eq!(
            equipment_location(trial.world(), brain).unwrap().owner,
            core
        );
        assert_eq!(
            trial.world().get::<Transform>(brain).unwrap().parent(),
            Some(core)
        );
        observe(
            &trial,
            [
                "first_brain_deposited",
                "second_brain_deposited",
                "third_brain_deposited",
            ][index],
            "original_brain_in_powered_core",
            actor,
            core,
            json!({"donor": net(&trial, donor), "brain": net(&trial, brain), "index": index,
                   "count": trial.custody().delivered.len(), "ship": grid_net}),
        );
        if index + 1 < SLOTS.len() {
            trial.use_on(core, true);
            assert_eq!(trial.custody().delivered.len(), index + 1);
            trial.walk(0, MOVE_RIGHT, |pose| pose.x >= 5.35);
            trial.wait_for_braking(0);
            trial.use_on(ship.deck.control, true);
            assert_eq!(
                trial.world().get::<Transform>(actor).unwrap().grid_uid(),
                Some(ship.station.grid)
            );
            trial.walk(0, MOVE_RIGHT, |pose| pose.x >= 12.5);
            trial.wait_for_braking(0);
        }
    }

    let result = trial.result(XENOBORGS_WIN);
    assert_eq!(result.round, round);
    assert!(
        result
            .objectives
            .iter()
            .any(|row| row.objective == "station.xenoborgs.quota" && row.completed)
    );
    observe(
        &trial,
        "quota_freezes_xenoborg_victory",
        "three_brains_and_one_winning_result",
        actor,
        core,
        json!({"round": round, "count": trial.custody().delivered.len(), "winner": XENOBORGS_WIN}),
    );
    let mut late_damage = DamageSpecifier::default();
    late_damage.set("Blunt", DamageAmount::from_decimal("1000").unwrap());
    apply_damage(trial.world_mut(), core, late_damage).unwrap();
    trial.server.step(2);
    assert_eq!(
        trial.server.runtime().rounds().last_summary(),
        Some(&result)
    );
    let world = trial.world();
    let digest = |name: &str| format!("{:x}", Sha256::digest(fs::read(root.join(name)).unwrap()));
    let map_sha = digest("grand.yml");
    assert_eq!(map_version(world), format!("grand@{}", &map_sha[..12]));
    let participants: Vec<_> = trial.server.runtime().rounds().participants().iter().map(|row|
        json!({"id": net(&trial, row.entity.unwrap()), "role": row.role, "session": row.player.as_str()})).collect();
    assert_eq!(participants.len(), 4);
    let sources = [
        (
            "grand-xenoborg-intake.yml",
            "content/station/prototypes/grand-xenoborg-intake.yml",
        ),
        (
            "grand-xenoborg-mothership.yml",
            "content/station/maps/grand-xenoborg-mothership.yml",
        ),
    ];
    let config = json!({"case": CASE, "preset": PRESET, "round": round.to_string(),
        "seed": world.resource::<crucible_loop::SimRng>().unwrap().seed().to_string(),
        "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(), "map_source": "content/station/maps/grand.yml",
        "map_sha256": map_sha, "first_tick": first_tick, "observed_tick": trial.server.tick().0,
        "participants": participants, "conditions": [
            "Four ordinary admitted roles; operator requests the start.",
            "Operator places three distinct crew bodies and applies lethal Blunt damage before bound extraction.",
            "All collector movement, extraction, shuttle use and brain deposits are bound inputs; policy result freezes at quota."
        ], "fixture_sources": sources.map(|(name, source)| json!({"name": name,"source": source,"sha256": digest(name)}))});
    serde_json::to_writer_pretty(File::create_new(root.join("config.json")).unwrap(), &config)
        .unwrap();
}
