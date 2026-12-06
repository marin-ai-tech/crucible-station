use std::{
    fs::{self, File},
    io::{BufWriter, Write},
    path::Path,
};

use crucible_ecs::{Tick, World};
use crucible_loop::{RoundEndSource, RoundPhase};
use crucible_roles::{AdmissionContext, character_info};
use crucible_rounds::{RoundRuleInvoked, dynamic_launches, dynamic_remaining_budget};
use crucible_testkit::TestServer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::classic_harness::{consent_to_hidden_role, start};

pub(crate) const PRESET: &str = "StationDynamic";
pub(crate) const CADENCE: u32 = 1800;
const BUDGET: u32 = 5;

pub(crate) const SEED: u64 = 84_001;
pub(crate) const BREACH: &str = "station-classic-engineering-breach";
const COVERT: &str = "station-classic-dynamic-covert";
const PRIVATE_ROLE: &str = "station-classic-saboteur";

pub(crate) fn prepare_round(server: &mut TestServer, players: usize) {
    for index in 0..players {
        let seat = server.join_lobby(&format!("DynamicCrew{index}")).unwrap();
        server.set_ready(seat, true);
    }
    consent_to_hidden_role(server, 0);
    start(server);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    assert_eq!(server.runtime().rounds().participants().len(), players);
}

pub(crate) fn has_covert_briefing(server: &TestServer) -> bool {
    let world = server.runtime().world();
    let session = server.session(0).unwrap();
    let context = AdmissionContext::capture(world, server.user(0), session.connection()).unwrap();
    character_info(world, &context, session.entity().unwrap())
        .unwrap()
        .private_roles
        .iter()
        .any(|role| role.id == PRIVATE_ROLE && !role.objectives.is_empty())
}

pub(crate) struct BudgetedRound {
    round: u32,
    start_tick: u32,
    result_tick: u32,
    restart_tick: u32,
    restarted_round: u32,
    map_version: String,
    tick_rate: u32,
    participants: Vec<Value>,
    witness: String,
    pub(crate) history: Vec<(String, u32, u32, u32)>,
    result: String,
}

pub(crate) fn run_budgeted_round(
    server: &mut TestServer,
    mut loaded_map: impl FnMut(&World) -> String,
    active_breach: impl Fn(&World, u32) -> bool,
) -> BudgetedRound {
    prepare_round(server, 6);
    let round = server.runtime().rounds().round();
    let start_tick = server.tick().0;
    let world = server.runtime().world();
    let map_version = loaded_map(world);
    let tick_rate = world
        .resource::<crucible_loop::SimTime>()
        .unwrap()
        .tick_rate();
    let participants = server
        .runtime()
        .rounds()
        .participants()
        .iter()
        .map(|row| {
            let body = row.entity.unwrap();
            json!({"id": world.net_entity(body).unwrap().to_string(), "role": row.role})
        })
        .collect();
    let witness = world
        .net_entity(server.session(0).unwrap().entity().unwrap())
        .unwrap()
        .to_string();
    assert_eq!(
        dynamic_remaining_budget(server.runtime().world()),
        Some(BUDGET)
    );
    assert!(!has_covert_briefing(server));
    assert!(!active_breach(server.runtime().world(), round));

    let world = server.runtime_mut().world_mut();
    let rule = world
        .entities()
        .into_iter()
        .find(|&entity| {
            world.entity_meta(entity).and_then(|meta| meta.prototype())
                == Some("StationDynamicCovertRule")
        })
        .unwrap();
    world.raise_broadcast(&mut RoundRuleInvoked {
        round,
        ordinal: 1,
        entity: rule,
        tick: Tick(start_tick),
        event: COVERT.to_owned(),
    });
    assert!(!has_covert_briefing(server));
    server.step(CADENCE - 1);
    assert!(
        dynamic_launches(server.runtime().world())
            .unwrap()
            .is_empty()
    );
    server.step(1);
    let first = dynamic_launches(server.runtime().world()).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].invocation.tick.0 - start_tick, CADENCE);
    assert_eq!(first[0].remaining, BUDGET - first[0].cost);
    assert_eq!(
        has_covert_briefing(server),
        first[0].invocation.event == COVERT
    );
    assert_eq!(
        active_breach(server.runtime().world(), round),
        first[0].invocation.event == BREACH
    );

    server.step(CADENCE);
    let launches = dynamic_launches(server.runtime().world()).unwrap();
    assert_eq!(launches.len(), 2);
    assert_eq!(launches[1].invocation.tick.0 - start_tick, CADENCE * 2);
    assert!(
        launches
            .iter()
            .any(|launch| launch.invocation.event == BREACH && launch.cost == 2)
    );
    assert!(
        launches
            .iter()
            .any(|launch| launch.invocation.event == COVERT && launch.cost == 3)
    );
    assert_eq!(dynamic_remaining_budget(server.runtime().world()), Some(0));
    assert!(has_covert_briefing(server));
    assert!(active_breach(server.runtime().world(), round));
    let history = launches
        .iter()
        .map(|launch| {
            (
                launch.invocation.event.clone(),
                launch.invocation.tick.0,
                launch.cost,
                launch.remaining,
            )
        })
        .collect();

    for _ in 0..1000 {
        if server.runtime().rounds().phase() == RoundPhase::PostRound {
            break;
        }
        server.step(1);
    }
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::PostRound);
    let result_tick = server.tick().0;
    let summary = server.runtime().rounds().last_summary().unwrap().clone();
    assert_eq!(summary.round, round);
    assert_eq!(summary.end_reason.source, RoundEndSource::Policy);
    assert!(summary.objectives.iter().any(|row| {
        row.player.as_ref() == Some(server.user(0)) && row.objective == PRIVATE_ROLE
    }));
    server.step(3);
    assert_eq!(server.runtime().rounds().last_summary(), Some(&summary));
    server.step(32);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert_eq!(dynamic_remaining_budget(server.runtime().world()), None);
    assert!(dynamic_launches(server.runtime().world()).is_none());
    for seat in 0..6 {
        server.set_ready(seat, true);
    }
    server.runtime_mut().rounds_mut().request_start();
    server.step(1);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    let restarted_round = server.runtime().rounds().round();
    assert_ne!(restarted_round, round);
    assert_eq!(loaded_map(server.runtime().world()), map_version);
    assert_eq!(
        dynamic_remaining_budget(server.runtime().world()),
        Some(BUDGET)
    );
    assert!(
        dynamic_launches(server.runtime().world())
            .unwrap()
            .is_empty()
    );
    assert!(!has_covert_briefing(server));
    assert!(!active_breach(server.runtime().world(), restarted_round));
    BudgetedRound {
        round,
        start_tick,
        result_tick,
        restart_tick: server.tick().0,
        restarted_round,
        map_version,
        tick_rate,
        participants,
        witness,
        history,
        result: summary.end_reason.text,
    }
}

const CASE: &str = "M-84";
const MAP_FILE: &str = "classic.yml";
const MAP_SOURCE: &str = "content/station/maps/classic.yml";

fn write(root: &Path, name: &str, entries: &[Value]) {
    let mut output = BufWriter::new(File::create_new(root.join(name)).unwrap());
    for entry in entries {
        writeln!(output, "{entry}").unwrap();
    }
    output.flush().unwrap();
}

pub(crate) fn run(
    first: &mut TestServer,
    second: &mut TestServer,
    root: &Path,
    mut loaded_map: impl FnMut(&World) -> String,
    active_breach: fn(&World, u32) -> bool,
) {
    let map_sha = format!(
        "{:x}",
        Sha256::digest(fs::read(root.join(MAP_FILE)).unwrap())
    );
    let run = run_budgeted_round(first, &mut loaded_map, active_breach);
    let replay = run_budgeted_round(second, loaded_map, active_breach);
    assert_eq!(run.history, replay.history);
    assert_eq!(run.map_version, format!("classic@{}", &map_sha[..12]));

    let round = run.round.to_string();
    let action = |tick, operation, parameters| {
        json!({"case": CASE, "round": round, "tick": tick,
               "operation": operation, "parameters": parameters})
    };
    let observation = |tick, id, details| {
        json!({"case": CASE, "round": round, "tick": tick, "id": id,
               "actor": run.witness, "target": run.witness,
               "expected": "pass", "actual": "pass", "details": details})
    };
    let mut actions = vec![
        action(
            run.start_tick,
            "ready_and_consent",
            json!({"players": 6, "seed": SEED}),
        ),
        action(
            run.start_tick,
            "probe_unscheduled_invocation",
            json!({"rule": COVERT}),
        ),
    ];
    let mut observations = vec![observation(
        run.start_tick,
        "authored_dynamic_admission",
        json!({
            "preset": PRESET, "map_version": run.map_version, "initial_budget": BUDGET,
            "cadence": CADENCE, "unscheduled_covert_denied": true
        }),
    )];
    for (event, tick, cost, remaining) in &run.history {
        let (id, effect) = match event.as_str() {
            BREACH => ("budgeted_engineering_breach", "active_engineering_breach"),
            COVERT => ("budgeted_covert_assignment", "consented_private_objective"),
            _ => panic!("unexpected authored rule {event}"),
        };
        let parameters = json!({"event": event, "cost": cost, "remaining": remaining,
                                "actual_effect": effect});
        actions.push(action(*tick, "director_dispatch", parameters.clone()));
        observations.push(observation(*tick, id, parameters));
    }
    actions.push(action(
        run.result_tick,
        "round_policy_finished",
        json!({"reason": run.result}),
    ));
    observations.push(observation(
        run.result_tick,
        "stable_results_and_replay",
        json!({
            "source": "Policy", "reason": run.result, "covert_objective": PRIVATE_ROLE,
            "seeded_replay_matches": true
        }),
    ));
    actions.push(action(
        run.restart_tick,
        "ordinary_restart",
        json!({"new_round": run.restarted_round}),
    ));
    observations.push(observation(
        run.restart_tick,
        "new_round_budget_reset",
        json!({
            "new_round": run.restarted_round, "budget": BUDGET, "launches": 0,
            "covert_assignment": false, "engineering_breach": false
        }),
    ));

    let config = json!({
        "case": CASE, "preset": PRESET, "round": round, "seed": SEED.to_string(),
        "tick_rate": run.tick_rate, "map_sha256": map_sha, "map_source": MAP_SOURCE,
        "map_version": run.map_version,
        "participants": run.participants, "first_tick": run.start_tick,
        "observed_tick": run.restart_tick,
        "conditions": [
            "Six virtual crew use normal Ready and one account supplies current lobby consent",
            "The operator starts the timed round and probes one rejected unscheduled invocation",
            "The normal director runs the two authored rules and records successful budget debits",
            "A second run replays the same seed and budget history from a clean simulation"
        ]
    });
    write(root, "config.json", &[config]);
    write(root, "actions.jsonl", &actions);
    write(root, "observations.jsonl", &observations);
}
