//! Engineering monitor readouts through bound input and targeted feedback.

use std::{collections::BTreeMap, fs::File, io::Write, path::Path};

use crucible_ecs::{EntityUid, World};
use crucible_interaction::{INTERACTION_FEEDBACK, active_hand_item};
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2, Vector2i};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_power_grid::{
    PowerMonitorPoint, PowerNetworkReading, PowerRelay, VoltageLayer, VoltageStep,
    read_power_monitor,
};
use crucible_replication::{ButtonState, NeutralValue};
use crucible_testkit::TestServer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use super::grand_power_inputs::{command, complete_service, evidence_file, net, position, walk_to};
use super::map_witness::MapWitness;

const MONITOR_CASE: &str = "C-20";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4101;

struct MonitorCase<'a> {
    server: &'a mut TestServer,
    seat: usize,
    witness: usize,
    actor: EntityUid,
    monitor: EntityUid,
    sequence: u32,
    actions: File,
    observations: File,
}

impl MonitorCase<'_> {
    fn record(&mut self, operation: &str, parameters: Value) {
        let tick = self.server.tick().0;
        let round = self.server.runtime().rounds().round();
        writeln!(
            self.actions,
            "{}",
            json!({
                "case": MONITOR_CASE, "operation": operation, "round": round,
                "tick": tick, "parameters": parameters,
            })
        )
        .unwrap();
    }

    fn walk(&mut self, direction: &str, gate: &str, reached: impl Fn(Vec2) -> bool) {
        self.record("walk", json!({"direction": direction, "gate": gate}));
        walk_to(
            self.server,
            self.seat,
            self.actor,
            &mut self.sequence,
            direction,
            reached,
        );
    }

    fn act(&mut self, function: &str, target: Option<EntityUid>) {
        let net_target = target.map(|uid| net(self.server.runtime().world(), uid));
        self.record(
            "bound_input",
            json!({
                "function": function, "target": net_target, "sequence": self.sequence + 1,
            }),
        );
        command(
            self.server,
            self.seat,
            &mut self.sequence,
            function,
            ButtonState::Down,
            target,
        );
    }

    fn service(&mut self, panel: EntityUid) {
        self.act("Use", Some(panel));
        complete_service(self.server, self.actor, panel);
        self.server.step(1);
        let closed = self
            .server
            .runtime()
            .world()
            .get::<PowerRelay>(panel)
            .unwrap()
            .closed;
        self.record("panel_service_committed", json!({"closed": closed}));
    }

    fn read(&mut self, id: &str, powered: bool) -> PowerNetworkReading {
        self.act("Use", Some(self.monitor));
        let world = self.server.runtime().world();
        let sample = read_power_monitor(world, self.monitor).expect("mapped monitor sample");
        assert_eq!(sample.tick, world.current_tick());
        assert_eq!(sample.connection.layer, VoltageLayer::Low);
        assert_eq!(sample.connection.cell, Vector2i::new(12, 27));
        let value = sample
            .network
            .expect("monitor remains connected to the LV branch");
        let report = format!(
            "Power monitor LV (12, 27) at tick {}: supplied {}, requested {}, delivered {}, reserve {}, unpowered loads {}",
            sample.tick,
            value.supplied,
            value.requested,
            value.delivered,
            value.reserve,
            value.unpowered_loads,
        );
        let received = |seat| {
            self.server.client(seat).events.iter().any(|message| {
                message.event.name.as_ref() == INTERACTION_FEEDBACK
                    && message.event.value == NeutralValue::str(report.as_str())
            })
        };
        assert!(received(self.seat), "engineer did not see {report}");
        assert!(
            !received(self.witness),
            "monitor report leaked to other client"
        );
        assert!(value.requested > 0);
        let observed = if powered {
            assert!(value.supplied > 0);
            assert_eq!(value.delivered, value.requested);
            assert_eq!(value.unpowered_loads, 0);
            "healthy_lv_load"
        } else {
            assert_eq!(value.supplied, 0);
            assert_eq!(value.delivered, 0);
            assert!(value.unpowered_loads > 0);
            "isolated_lv_branch"
        };
        writeln!(
            self.observations,
            "{}",
            json!({
                "case": MONITOR_CASE, "id": id, "actual": observed, "expected": observed,
                "actor": net(world, self.actor), "target": net(world, self.monitor),
                "round": self.server.runtime().rounds().round().to_string(), "tick": sample.tick.0,
                "details": {"bound_player_received": true, "witness_received": false,
                    "report": report, "supplied": value.supplied, "requested": value.requested,
                    "delivered": value.delivered, "reserve": value.reserve,
                    "unpowered_loads": value.unpowered_loads},
            })
        )
        .unwrap();
        value
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    witness_map: impl FnOnce(&World) -> MapWitness,
) {
    let engineer = server.join_lobby("c20-engineer").unwrap();
    let passenger = server.join_lobby("c20-passenger").unwrap();
    for (seat, role) in [(engineer, "StationEngineer"), (passenger, "Passenger")] {
        let user = server.user(seat).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([(role.to_owned(), RolePriority::High)]),
        );
        server.set_ready(seat, true);
    }
    server.runtime_mut().rounds_mut().request_start();
    server.step(2);
    let actor = server.session(engineer).unwrap().entity().unwrap();
    let witness = server.session(passenger).unwrap().entity().unwrap();
    let round = server.runtime().rounds();
    assert_eq!(round.phase(), RoundPhase::InRound);
    for (seat, role) in [(engineer, "StationEngineer"), (passenger, "Passenger")] {
        assert!(
            round
                .participants()
                .iter()
                .any(|participant| &participant.player == server.user(seat)
                    && participant.role == role)
        );
    }
    let world = server.runtime().world();
    let monitor = world.query::<PowerMonitorPoint>().into_snapshot();
    assert_eq!(monitor.len(), 1);
    let monitor = monitor[0];
    assert_eq!(position(world, monitor), Vec2::new(11.5, 27.5));
    assert_eq!(
        world.entity_meta(monitor).unwrap().prototype(),
        Some("ComputerPowerMonitoring")
    );
    let panel = world
        .query::<(PowerRelay, Transform)>()
        .into_snapshot()
        .into_iter()
        .find(|&uid| {
            world.get::<PowerRelay>(uid).unwrap().step == VoltageStep::MediumToLow
                && position(world, uid) == Vec2::new(12.5, 27.5)
        })
        .expect("mapped engineering APC");
    let screwdriver = world
        .query::<Transform>()
        .into_snapshot()
        .into_iter()
        .find(|&uid| {
            world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some("Screwdriver")
                && position(world, uid) == Vec2::new(16.5, 30.5)
        })
        .expect("mapped engineering screwdriver");
    let map = witness_map(world);
    let source_name = "power-monitor.yml";
    let source = std::fs::read(root.join(source_name)).unwrap();
    let monitor_sources = [json!({
        "name": source_name,
        "source": "content/station/prototypes/power-monitor.yml",
        "sha256": format!("{:x}", Sha256::digest(source)),
    })];
    let mut metadata = json!({
        "case": MONITOR_CASE, "preset": crucible_rounds::active_preset(world).unwrap(),
        "round": round.round().to_string(), "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
        "seed": world.resource::<SimRng>().unwrap().seed().to_string(),
        "first_tick": world.current_tick().0, "map_sha256": map.sha256,
        "map_version": map.version, "map_entities": map.entities,
        "map_source": "content/station/maps/grand.yml", "monitor_sources": monitor_sources,
        "monitor": net(world, monitor), "panel": net(world, panel), "tool": net(world, screwdriver),
        "participants": [{"id": net(world, actor), "role": "StationEngineer"}, {"id": net(world, witness), "role": "Passenger"}],
        "conditions": ["ordinary admission, test operator starts round", "mapped meter and APC, bound inputs", "no direct circuit or body mutation"],
    });

    let mut case = MonitorCase {
        server,
        seat: engineer,
        witness: passenger,
        actor,
        monitor,
        sequence: 0,
        actions: evidence_file(root, "actions.jsonl"),
        observations: evidence_file(root, "observations.jsonl"),
    };
    case.record(
        "admitted",
        json!({"roles": ["StationEngineer", "Passenger"]}),
    );
    case.walk(MOVE_UP, "y>=30.2", |p| p.y >= 30.2);
    case.walk(MOVE_RIGHT, "x>=15.8", |p| p.x >= 15.8);
    case.act("Use", Some(screwdriver));
    assert_eq!(
        active_hand_item(case.server.runtime().world(), actor),
        Ok(Some(screwdriver))
    );
    case.walk(MOVE_LEFT, "x<=12.7", |p| p.x <= 12.7);
    case.walk(MOVE_DOWN, "y<=27.7", |p| p.y <= 27.7);
    case.service(panel);
    case.act("Drop", None);
    assert_eq!(
        active_hand_item(case.server.runtime().world(), actor),
        Ok(None)
    );
    let before = case.read("monitor_healthy_load", true);

    case.service(panel);
    assert!(
        !case
            .server
            .runtime()
            .world()
            .get::<PowerRelay>(panel)
            .unwrap()
            .closed
    );
    let fault = case.read("monitor_isolated_branch", false);
    assert_eq!(fault.requested, before.requested);
    case.service(panel);
    assert!(
        case.server
            .runtime()
            .world()
            .get::<PowerRelay>(panel)
            .unwrap()
            .closed
    );
    assert_eq!(case.read("monitor_restored_load", true), before);

    metadata["observed_tick"] = json!(case.server.tick().0);
    writeln!(evidence_file(root, "config.json"), "{metadata}").unwrap();
}
