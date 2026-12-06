use std::{collections::BTreeMap, path::Path};

use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::INTERACTION_FEEDBACK;

use crucible_items::{equipment_location, equipped_item, move_to_slot, unequip};
use crucible_loop::RoundPhase;
use crucible_map::Transform;
use crucible_physics::ecs::MOVE_UP;
use crucible_players::RolePriority;
use crucible_power_grid::FixedPowerSource;
use crucible_replication::{
    ButtonState, InputCommand, InputPayload, InputReceipt, NeutralValue, PlayerInput,
};
use crucible_roles::{RoleDocument, set_preferences};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::map_witness::MapWitness;
#[cfg(test)]
use super::station_grand_anomaly::VESSEL;
use super::station_grand_anomaly::{
    Anomaly, CRITICAL, CRITICAL_LOAD, NODE, SAMPLE_INTERVAL, STABLE, STARTING_LOAD, Site, current,
    on_vessel_cell, powered,
};

#[path = "i55_evidence.rs"]
mod evidence;
pub(crate) use evidence::SEED;
use evidence::{CASE, Trace};

pub(crate) const PRESET: &str = "StationGrand";
const ROLE: &str = "ResearchDirector";

struct Shift<'server> {
    server: &'server mut TestServer,
    seat: usize,
    sequence: u32,
    actions: Vec<Value>,
}

impl<'server> Shift<'server> {
    fn launch(server: &'server mut TestServer) -> Self {
        let seat = server.join_lobby("i55-research").unwrap();
        let user = server.user(seat).clone();
        let world = server.runtime_mut().world_mut();
        set_preferences(
            world,
            &user,
            BTreeMap::from([(ROLE.into(), RolePriority::High)]),
        );
        let mut shift = Self {
            server,
            seat,
            sequence: 0,
            actions: Vec::new(),
        };
        shift.start();
        shift
    }

    fn start(&mut self) {
        self.server.set_ready(self.seat, true);
        self.server.runtime_mut().rounds_mut().request_start();
        self.server.step(2);
        assert_eq!(self.server.runtime().rounds().phase(), RoundPhase::InRound);
        assert_eq!(
            self.world().get::<RoleDocument>(self.card()).unwrap().role,
            ROLE
        );
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    fn actor(&self) -> EntityUid {
        self.server.session(self.seat).unwrap().entity().unwrap()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn action(&mut self, operation: &str, details: Value) {
        self.actions.push(json!({
            "case": CASE, "tick": self.server.tick().0,
            "round": self.server.runtime().rounds().round().to_string(),
            "operation": operation, "details": details,
        }));
    }

    fn reading(&self) -> Value {
        let site = self.site();
        let node = site.anomaly.map(|anomaly| json!({
            "id": self.net(anomaly.entity), "operator": self.net(anomaly.operator),
            "load": anomaly.load, "samples": anomaly.samples, "contained": anomaly.contained,
            "next_sample": anomaly.next_sample.0, "alert_tick": anomaly.critical_at.map(|tick| tick.0),
            "inside_vessel": on_vessel_cell(self.world(), anomaly.entity, site),
        }));
        json!({
            "round": site.round, "actor": self.net(self.actor()),
            "vessel": self.net(site.vessel), "ape": self.net(site.ape),
            "generator": self.net(site.generator), "feeder": self.net(site.feeder),
            "worn_card": equipped_item(self.world(), self.actor(), "id").map(|card| self.net(card)),
            "closed": site.closed, "armed": site.armed,
            "ape_powered": powered(self.world(), site.ape, site),
            "generator_powered": powered(self.world(), site.generator, site),
            "alerts": self.reports(CRITICAL), "stability_notices": self.reports(STABLE),
            "node": node,
        })
    }

    fn card(&self) -> EntityUid {
        equipped_item(self.world(), self.actor(), "id").unwrap()
    }

    fn site(&self) -> Site {
        current(self.world()).unwrap()
    }

    fn active(&self) -> Anomaly {
        self.site().anomaly.unwrap()
    }

    fn send(&mut self, function: &str, state: ButtonState, target: Option<EntityUid>, bound: bool) {
        self.sequence += 1;
        self.action(
            "input",
            json!({
                "actor": self.net(self.actor()), "bound": bound, "function": function,
                "state": format!("{state:?}"), "target": target.map(|uid| self.net(uid)),
                "client_tick": self.server.tick().0 + 1, "sequence": self.sequence,
            }),
        );
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|entity| self.world().net_entity(entity).unwrap()),
            }),
        };
        let queued = if bound {
            self.server.send_bound_input(self.seat, input)
        } else {
            self.server.send_input(self.seat, input)
        };
        assert_eq!(queued, InputReceipt::Queued);
        self.server.step(1);
    }

    fn use_on(&mut self, target: EntityUid) {
        self.send("Use", ButtonState::Down, Some(target), true);
    }

    fn approach(&mut self) {
        let start = self
            .world()
            .get::<Transform>(self.actor())
            .unwrap()
            .local_position();
        self.send(MOVE_UP, ButtonState::Down, None, true);
        for _ in 0..45 {
            if self
                .world()
                .get::<Transform>(self.actor())
                .unwrap()
                .local_position()
                .y
                >= 44.05
            {
                self.send(MOVE_UP, ButtonState::Up, None, true);
                return;
            }
            self.server.step(1);
        }
        let end = self
            .world()
            .get::<Transform>(self.actor())
            .unwrap()
            .local_position();
        panic!(
            "Research Director could not approach the phase site from {start:?}; stopped at {end:?}"
        );
    }

    fn set_supply(&mut self, available: u64) {
        let feeder = self.site().feeder;
        self.action(
            "operator_power",
            json!({"feeder": self.net(feeder), "available": available}),
        );
        self.world_mut()
            .get_mut::<FixedPowerSource>(feeder)
            .unwrap()
            .available = available;
        self.server.step(2);
    }

    fn reports(&self, message: &str) -> usize {
        self.server
            .client(self.seat)
            .events
            .iter()
            .filter(|event| {
                event.event.name.as_ref() == INTERACTION_FEEDBACK
                    && event.event.value == NeutralValue::str(message)
            })
            .count()
    }

    fn start_contained(&mut self) -> Anomaly {
        let site = self.site();
        assert!(powered(self.world(), site.generator, site));
        assert!(powered(self.world(), site.ape, site));
        self.use_on(site.vessel);
        self.use_on(site.ape);
        assert!(self.site().closed && self.site().armed);
        self.use_on(site.generator);
        let started = self.active();
        assert!(on_vessel_cell(self.world(), started.entity, site));
        assert_eq!(started.load, STARTING_LOAD);
        self.use_on(site.generator);
        assert_eq!(self.active(), started);
        assert_eq!(
            self.world()
                .entities()
                .into_iter()
                .filter(|&entity| {
                    self.world()
                        .entity_meta(entity)
                        .and_then(|meta| meta.prototype())
                        == Some(NODE)
                })
                .count(),
            1
        );
        started
    }
}

#[cfg(test)]
pub(crate) fn check_opt_in(server: &mut TestServer) {
    let shift = Shift::launch(server);
    assert!(shift.world().resource::<Site>().is_none());
    assert!(shift.world().entities().into_iter().all(|entity| {
        shift
            .world()
            .entity_meta(entity)
            .and_then(|meta| meta.prototype())
            != Some(VESSEL)
    }));
}

pub(crate) fn run(
    server: &mut TestServer,
    root: Option<&Path>,
    mut verify_map: impl FnMut(&World) -> MapWitness,
) {
    let mut shift = Shift::launch(server);
    let map = verify_map(shift.world());
    shift.approach();
    let site = shift.site();
    let mut trace = Trace::new(&shift);
    let actor = shift.actor();
    let card = shift.card();
    let slot = equipment_location(shift.world(), card).unwrap().clone();
    shift.action(
        "operator_card",
        json!({"card": shift.net(card), "worn": false}),
    );
    unequip(shift.world_mut(), card, &slot).unwrap();
    shift.use_on(site.vessel);
    shift.use_on(site.ape);
    shift.use_on(site.generator);
    assert!(!shift.site().closed && !shift.site().armed && shift.site().anomaly.is_none());
    trace.observe(&shift, "missing_worn_access_refuses_controls");
    shift.action(
        "operator_card",
        json!({"card": shift.net(card), "worn": true}),
    );
    move_to_slot(shift.world_mut(), card, None, actor, "id").unwrap();
    shift.send("Use", ButtonState::Down, Some(site.generator), false);
    assert!(shift.site().anomaly.is_none());
    trace.observe(&shift, "unbound_use_cannot_generate");
    shift.set_supply(0);
    shift.use_on(site.generator);
    shift.use_on(site.ape);
    assert!(!shift.site().armed && shift.site().anomaly.is_none());
    trace.observe(&shift, "unpowered_start_is_refused");
    shift.set_supply(6);

    let started = shift.start_contained();
    trace.observe(&shift, "one_node_is_generated_in_the_vessel");
    shift.server.step(8 * SAMPLE_INTERVAL);
    let stable = shift.active();
    assert_eq!(stable.entity, started.entity);
    assert!(stable.samples >= 8 && stable.contained && stable.critical_at.is_none());
    assert_eq!(stable.load, 0);
    assert_eq!(shift.reports(STABLE), 1);
    assert_eq!(shift.reports(CRITICAL), 0);
    trace.observe(&shift, "powered_ape_and_vessel_hold_the_node");

    shift.use_on(site.vessel);
    assert!(!shift.site().closed && shift.site().armed && powered(shift.world(), site.ape, site));
    shift.server.step(2 * SAMPLE_INTERVAL);
    assert!(
        shift.active().load > 0
            && !shift.active().contained
            && shift.active().critical_at.is_none()
    );
    trace.observe(&shift, "open_vessel_gains_load_despite_power");
    shift.use_on(site.vessel);
    shift.server.step(4 * SAMPLE_INTERVAL);
    assert!(shift.active().contained && shift.active().critical_at.is_none());
    assert_eq!(shift.active().load, 0);
    trace.observe(&shift, "restored_vessel_recovers_before_threshold");

    shift.use_on(site.vessel);
    shift.server.step(6 * SAMPLE_INTERVAL);
    let open_critical = shift.active();
    assert_eq!(open_critical.entity, started.entity);
    assert!(open_critical.critical_at.is_some() && open_critical.load >= CRITICAL_LOAD);
    assert_eq!(shift.reports(CRITICAL), 1);
    trace.observe(&shift, "open_vessel_triggers_one_critical_alert");
    shift.server.step(2 * SAMPLE_INTERVAL);
    assert_eq!(shift.active(), open_critical);
    assert_eq!(shift.reports(CRITICAL), 1);
    trace.observe(&shift, "terminal_alert_does_not_repeat");

    shift.action("operator_restart", json!({"round": site.round}));
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("I-55 restart control");
    shift.server.step(32);
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(shift.world().resource::<Site>().is_none());
    shift.start();
    let restarted = verify_map(shift.world());
    assert_eq!(map.sha256, restarted.sha256);
    shift.approach();
    let next = shift.site();
    assert_eq!(next.round, site.round + 1);
    assert_ne!(next.generator, site.generator);
    assert!(!next.closed && !next.armed && next.anomaly.is_none());
    trace.observe(&shift, "new_round_resets_the_containment_site");
    let new_node = shift.start_contained();
    assert_ne!(new_node.entity, started.entity);
    shift.server.step(2 * SAMPLE_INTERVAL);
    assert!(shift.active().contained);
    trace.observe(&shift, "second_round_contains_a_distinct_node");
    shift.set_supply(0);
    assert!(shift.site().closed && shift.site().armed && !powered(shift.world(), next.ape, next));
    shift.server.step(9 * SAMPLE_INTERVAL);
    let unpowered_critical = shift.active();
    assert_eq!(unpowered_critical.entity, new_node.entity);
    assert!(unpowered_critical.critical_at.is_some() && !unpowered_critical.contained);
    assert_eq!(shift.reports(CRITICAL), 2);
    trace.observe(&shift, "unpowered_ape_triggers_a_separate_critical_alert");
    println!(
        "I-55 stable samples {}, open vessel alert tick {}, separate no-power alert tick {}",
        stable.samples,
        open_critical.critical_at.unwrap().0,
        unpowered_critical.critical_at.unwrap().0,
    );
    if let Some(root) = root {
        trace.write(root, &shift.actions, map);
    }
}
