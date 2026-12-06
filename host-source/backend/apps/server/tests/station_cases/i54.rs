use std::{collections::BTreeMap, path::Path};

use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::{INTERACTION_FEEDBACK, active_hand_item};
use crucible_items::{equipment_location, equipped_item, move_to_slot, unequip};
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::MOVE_DOWN;
use crucible_players::RolePriority;
use crucible_power_grid::{FixedPowerSource, is_load_powered_with_fixed_feeder};
use crucible_replication::{
    ButtonState, InputCommand, InputPayload, InputReceipt, NeutralValue, PlayerInput,
};
use crucible_roles::{RoleDocument, set_preferences};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::map_witness::MapWitness;
use super::station_grand_chemistry::mount;
#[cfg(test)]
use super::station_grand_xenoarch::ARTIFACT;
use super::station_grand_xenoarch::{ACTIVATED, Phase, REPORT, SETTLE_TICKS, Site, current};

#[path = "i54_evidence.rs"]
mod evidence;
pub(crate) use evidence::SEED;
use evidence::{CASE, Trace};

pub(crate) const PRESET: &str = "StationGrand";
const ROLE: &str = "ResearchDirector";
const RESEARCHER: usize = 0;
const OBSERVER: usize = 1;

struct Shift<'server> {
    server: &'server mut TestServer,
    sequence: u32,
    actions: Vec<Value>,
}

impl<'server> Shift<'server> {
    fn launch(server: &'server mut TestServer) -> Self {
        assert_eq!(server.join_lobby("i54-research").unwrap(), RESEARCHER);
        assert_eq!(server.join_lobby("i54-observer").unwrap(), OBSERVER);
        let user = server.user(RESEARCHER).clone();
        let observer = server.user(OBSERVER).clone();
        let world = server.runtime_mut().world_mut();
        set_preferences(
            world,
            &user,
            BTreeMap::from([(ROLE.into(), RolePriority::High)]),
        );
        set_preferences(
            world,
            &observer,
            BTreeMap::from([("Passenger".into(), RolePriority::High)]),
        );
        let mut shift = Self {
            server,
            sequence: 0,
            actions: Vec::new(),
        };
        shift.start();
        shift
    }

    fn start(&mut self) {
        self.server.set_ready(RESEARCHER, true);
        self.server.set_ready(OBSERVER, true);
        self.server.runtime_mut().rounds_mut().request_start();
        self.server.step(2);
        assert_eq!(self.server.runtime().rounds().phase(), RoundPhase::InRound);
        let card = self.card();
        assert_eq!(self.world().get::<RoleDocument>(card).unwrap().role, ROLE);
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    fn actor(&self) -> EntityUid {
        self.server.session(RESEARCHER).unwrap().entity().unwrap()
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

    fn card(&self) -> EntityUid {
        equipped_item(self.world(), self.actor(), "id").unwrap()
    }

    fn site(&self) -> Site {
        current(self.world()).unwrap()
    }

    fn pose(&self) -> Vec2 {
        self.world()
            .get::<Transform>(self.actor())
            .unwrap()
            .local_position()
    }

    fn send(&mut self, function: &str, state: ButtonState, target: Option<EntityUid>, bound: bool) {
        self.sequence += 1;
        let tick = Tick(self.server.tick().0 + 1);
        self.action(
            "input",
            json!({
                "actor": self.net(self.actor()), "bound": bound, "function": function,
                "state": format!("{state:?}"), "target": target.map(|uid| self.net(uid)),
                "client_tick": tick.0, "sequence": self.sequence,
            }),
        );
        let input = PlayerInput {
            client_tick: tick,
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|uid| self.world().net_entity(uid).unwrap()),
            }),
        };
        let submitted = if bound {
            self.server.send_bound_input(RESEARCHER, input)
        } else {
            self.server.send_input(RESEARCHER, input)
        };
        assert_eq!(submitted, InputReceipt::Queued);
        self.server.step(1);
    }

    fn use_on(&mut self, target: EntityUid) {
        self.send("Use", ButtonState::Down, Some(target), true);
    }

    fn approach(&mut self) {
        self.send(MOVE_DOWN, ButtonState::Down, None, true);
        for _ in 0..40 {
            if self.pose().y <= 39.9 {
                self.send(MOVE_DOWN, ButtonState::Up, None, true);
                return;
            }
            self.server.step(1);
        }
        panic!("Research Director could not approach the resonance site from the ordinary spawn");
    }

    fn feedback(&self, seat: usize, text: &str) -> usize {
        self.server
            .client(seat)
            .events
            .iter()
            .filter(|event| {
                event.event.name.as_ref() == INTERACTION_FEEDBACK
                    && event.event.value == NeutralValue::str(text)
            })
            .count()
    }

    fn power(&mut self, available: u64) {
        let feeder = self.site().feeder;
        self.action(
            "operator_power",
            json!({"id": self.net(feeder), "available": available}),
        );
        self.world_mut()
            .get_mut::<FixedPowerSource>(feeder)
            .unwrap()
            .available = available;
        self.server.step(2);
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
            != Some(ARTIFACT)
    }));
}

pub(crate) fn run(
    server: &mut TestServer,
    evidence_root: Option<&Path>,
    mut verify_map: impl FnMut(&World) -> MapWitness,
) {
    let mut shift = Shift::launch(server);
    let map = verify_map(shift.world());
    assert!(map.entities > 0);
    let site = shift.site();
    let actor = shift.actor();
    let card = shift.card();
    let mut trace = Trace::new(&shift);
    let plate = shift.net(site.artifact);
    let analyzer = shift.net(site.analyzer);
    let probe = shift.net(site.probe);
    let feeder = shift.net(site.feeder);
    let slot = equipment_location(shift.world(), card).unwrap().clone();
    assert!(is_load_powered_with_fixed_feeder(
        shift.world(),
        site.analyzer,
        site.feeder
    ));
    shift.approach();
    shift.use_on(site.analyzer);
    shift.use_on(site.artifact);
    assert_eq!(shift.site().phase, Phase::Dormant);
    assert_eq!(shift.feedback(RESEARCHER, REPORT), 0);
    trace.observe(&shift, "dormant_analyzer_has_no_result", &analyzer, json!({
        "phase": format!("{:?}", shift.site().phase), "reports": shift.feedback(RESEARCHER, REPORT),
    }));

    let position = shift.pose();
    let other = mount(
        shift.world_mut(),
        &mut Vec::new(),
        site.grid,
        "SheetSteel1",
        position,
        false,
    )
    .unwrap();
    let wrong_item = shift.net(other);
    shift.action("operator_control_item", json!({"item": wrong_item}));
    shift.use_on(other);
    assert_eq!(active_hand_item(shift.world(), actor), Ok(Some(other)));
    shift.use_on(site.artifact);
    assert_eq!(shift.site().phase, Phase::Dormant);
    trace.observe(
        &shift,
        "wrong_item_cannot_activate_plate",
        &plate,
        json!({
            "held": wrong_item, "phase": format!("{:?}", shift.site().phase),
        }),
    );
    shift.send("Drop", ButtonState::Down, None, true);
    assert_eq!(active_hand_item(shift.world(), actor), Ok(None));

    shift.use_on(site.probe);
    assert_eq!(active_hand_item(shift.world(), actor), Ok(Some(site.probe)));
    shift.action(
        "operator_card",
        json!({"id": shift.net(card), "worn": false}),
    );
    unequip(shift.world_mut(), card, &slot).unwrap();
    shift.use_on(site.artifact);
    assert_eq!(shift.site().phase, Phase::Dormant);
    assert!(equipped_item(shift.world(), actor, "id").is_none());
    trace.observe(
        &shift,
        "missing_research_credential_refuses_probe",
        &plate,
        json!({
            "probe": probe, "worn": null, "phase": format!("{:?}", shift.site().phase),
        }),
    );
    shift.action(
        "operator_card",
        json!({"id": shift.net(card), "worn": true}),
    );
    move_to_slot(shift.world_mut(), card, None, actor, "id").unwrap();

    shift.send("Use", ButtonState::Down, Some(site.artifact), false);
    assert_eq!(shift.site().phase, Phase::Dormant);
    trace.observe(
        &shift,
        "unbound_probe_refused",
        &plate,
        json!({
            "probe": probe, "phase": format!("{:?}", shift.site().phase),
        }),
    );
    shift.use_on(site.artifact);
    let Phase::Resonating { started, ready } = shift.site().phase else {
        panic!("bound probe must activate the original node");
    };
    assert_eq!(ready.0 - started.0, SETTLE_TICKS);
    assert_eq!(shift.feedback(RESEARCHER, ACTIVATED), 1);
    trace.observe(&shift, "bound_probe_activates_exact_node", &plate, json!({
        "probe": probe, "analyzer": analyzer, "card": shift.net(shift.card()),
        "started": started.0, "ready": ready.0, "signals": shift.feedback(RESEARCHER, ACTIVATED),
        "node": "outer_seam",
    }));
    shift.use_on(site.artifact);
    assert_eq!(shift.site().phase, Phase::Resonating { started, ready });
    assert_eq!(shift.feedback(RESEARCHER, ACTIVATED), 1);
    trace.observe(&shift, "repeat_preserves_original_pulse", &plate, json!({
        "started": started.0, "ready": ready.0, "signals": shift.feedback(RESEARCHER, ACTIVATED),
    }));

    shift.send("Drop", ButtonState::Down, None, true);
    assert_eq!(active_hand_item(shift.world(), actor), Ok(None));
    shift.use_on(site.analyzer);
    assert!(shift.server.tick() < ready);
    assert_eq!(shift.feedback(RESEARCHER, REPORT), 0);
    trace.observe(
        &shift,
        "unsettled_analyzer_has_no_result",
        &analyzer,
        json!({
            "ready": ready.0, "reports": shift.feedback(RESEARCHER, REPORT),
        }),
    );

    shift.power(0);
    shift.server.step(SETTLE_TICKS);
    assert!(!is_load_powered_with_fixed_feeder(
        shift.world(),
        site.analyzer,
        site.feeder
    ));
    shift.use_on(site.analyzer);
    assert_eq!(shift.site().phase, Phase::Resonating { started, ready });
    assert_eq!(shift.feedback(RESEARCHER, REPORT), 0);
    trace.observe(
        &shift,
        "lost_power_prevents_analysis",
        &analyzer,
        json!({
            "feeder": feeder, "reports": shift.feedback(RESEARCHER, REPORT),
            "powered": is_load_powered_with_fixed_feeder(shift.world(), site.analyzer, site.feeder),
        }),
    );
    shift.power(4);
    shift.use_on(site.analyzer);
    let Phase::Analyzed {
        started: original,
        read,
    } = shift.site().phase
    else {
        panic!("powered analyzer must resolve the stabilized node");
    };
    assert_eq!(original, started);
    assert!(read >= ready);
    assert_eq!(shift.feedback(RESEARCHER, REPORT), 1);
    assert_eq!(shift.feedback(OBSERVER, REPORT), 0);
    trace.observe(
        &shift,
        "powered_analyzer_delivers_private_result",
        &analyzer,
        json!({
            "artifact": plate, "node": "outer_seam", "signature": REPORT, "feeder": feeder,
            "started": original.0, "read": read.0, "reports": shift.feedback(RESEARCHER, REPORT),
            "observer_reports": shift.feedback(OBSERVER, REPORT),
            "powered": is_load_powered_with_fixed_feeder(shift.world(), site.analyzer, site.feeder),
        }),
    );
    shift.use_on(site.analyzer);
    assert_eq!(shift.site().phase, Phase::Analyzed { started, read });
    assert_eq!(shift.feedback(RESEARCHER, REPORT), 1);
    trace.observe(
        &shift,
        "repeat_analysis_has_no_second_report",
        &analyzer,
        json!({
            "started": started.0, "read": read.0, "reports": shift.feedback(RESEARCHER, REPORT),
        }),
    );
    println!(
        "I-54 round {}: {:?} activated tick {}, analyzed tick {}, report addressed privately",
        site.round,
        shift.world().net_entity(site.artifact),
        started.0,
        read.0,
    );

    shift.action("operator_restart", json!({"round": site.round}));
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("I-54 restart control");
    shift.server.step(32);
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(shift.world().resource::<Site>().is_none());
    shift.start();
    let restarted = verify_map(shift.world());
    assert_eq!(map.sha256, restarted.sha256);
    let next = shift.site();
    assert_eq!(next.round, site.round + 1);
    assert_ne!(next.artifact, site.artifact);
    assert_eq!(next.phase, Phase::Dormant);
    shift.approach();
    shift.use_on(next.analyzer);
    assert_eq!(shift.feedback(RESEARCHER, REPORT), 1);
    assert_eq!(shift.site().phase, Phase::Dormant);
    trace.observe(&shift, "new_round_has_dormant_artifact", &analyzer, json!({
        "round": next.round, "artifact": shift.net(next.artifact), "analyzer": shift.net(next.analyzer),
        "actor": shift.net(shift.actor()), "phase": format!("{:?}", shift.site().phase),
        "reports": shift.feedback(RESEARCHER, REPORT),
    }));
    if let Some(root) = evidence_root {
        trace.write(root, &shift.actions, map);
    }
}
