//! Canonical Grand cloning case against built-in or installed Station.

use std::{collections::BTreeMap, path::Path};

use super::map_witness::MapWitness;
use super::station_grand_cloning::{
    Cloning, EXIT_CELL, INCUBATION, SCAN_IN, SCAN_OUT, SLOT, Site, center, donor, linked,
};
use crucible_damage::{DamageSpecifier, Damageable, apply_damage};
use crucible_device_network::{connect_ports, disconnect_ports};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::active_hand_item;
use crucible_items::{equipment_location, equipped_item, inventory_slots, move_to_slot, unequip};
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2};
use crucible_physics::ecs::{MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{
    AdmissionContext, ObserverActions, PrivateRole, character_info, grant_private_role, resume,
    set_preferences, temporary_observation_is_reserved,
};
use crucible_testkit::TestServer;
use crucible_vitals::{DeathTransition, VitalState, Vitals, kill};
use serde_json::{Value, json};

#[path = "e32_evidence.rs"]
mod evidence;

pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 32_042;
const CREW: [(&str, &str); 2] = [
    ("e32-doctor", "MedicalDoctor"),
    ("e32-intern", "MedicalIntern"),
];

pub(crate) struct Shift<'a> {
    server: &'a mut TestServer,
    seats: [usize; 2],
    sequence: [u32; 2],
    trace: evidence::Trace,
}

impl<'a> Shift<'a> {
    pub(crate) fn start(server: &'a mut TestServer) -> Self {
        let seats = CREW.map(|(name, role)| {
            let seat = server.join_lobby(name).unwrap();
            let user = server.user(seat).clone();
            set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.into(), RolePriority::High)]),
            );
            seat
        });
        let mut shift = Self {
            server,
            seats,
            sequence: [0; 2],
            trace: evidence::Trace::default(),
        };
        shift.start_round();
        shift.trace.admit(shift.server, shift.seats);
        shift
    }

    fn start_round(&mut self) {
        for seat in self.seats {
            self.server.set_ready(seat, true);
        }
        self.action("operator_start");
        self.server.runtime_mut().rounds_mut().request_start();
        self.server.step(2);
        assert_eq!(
            self.server.runtime().rounds().phase(),
            RoundPhase::InRound,
            "Grand admission did not start at tick {:?}",
            self.server.tick()
        );
    }

    pub(crate) fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    fn body(&self, index: usize) -> EntityUid {
        self.server
            .session(self.seats[index])
            .unwrap()
            .entity()
            .unwrap()
    }

    fn context(&self, index: usize) -> AdmissionContext {
        let session = self.server.session(self.seats[index]).unwrap();
        AdmissionContext::capture(self.world(), session.user(), session.connection()).unwrap()
    }

    pub(crate) fn state(&self) -> &Cloning {
        self.world().resource::<Cloning>().unwrap()
    }

    fn position(&self, body: EntityUid) -> Vec2 {
        self.world()
            .get::<Transform>(body)
            .unwrap()
            .local_position()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn action(&mut self, operation: &str) {
        self.trace.action(self.server, operation);
    }

    fn observe(&mut self, id: &str, target: &str, details: Value) {
        self.trace.observe(self.server, id, target, details);
    }

    fn button(
        &mut self,
        index: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.sequence[index] += 1;
        let tick = self.server.tick().0 + 1;
        let command = InputCommand {
            function: function.into(),
            state,
            coordinates: None,
            target: target.map(|entity| self.world().net_entity(entity).unwrap()),
        };
        let seat = self.seats[index];
        self.trace.input(
            self.server,
            seat,
            tick,
            self.sequence[index],
            &command,
            bound,
        );
        let input = PlayerInput {
            client_tick: Tick(tick),
            sub_tick: 0,
            sequence: self.sequence[index],
            payload: InputPayload::Command(command),
        };
        let receipt = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        self.server.step(1);
    }

    fn use_device(&mut self, target: EntityUid, bound: bool) {
        self.button(0, "Use", ButtonState::Down, Some(target), bound);
    }

    fn disconnect_scanner(&mut self, site: Site) {
        self.action("disconnect_scanner");
        assert!(
            disconnect_ports(
                self.world_mut(),
                site.scanner,
                SCAN_OUT,
                site.console,
                SCAN_IN
            )
            .unwrap()
        );
    }

    fn connect_scanner(&mut self, site: Site) {
        self.action("connect_scanner");
        assert!(
            connect_ports(
                self.world_mut(),
                site.scanner,
                SCAN_OUT,
                site.console,
                SCAN_IN
            )
            .unwrap()
        );
    }

    fn approach_medbay(&mut self) {
        let doctor = self.body(0);
        for (direction, horizontal, limit) in [(MOVE_RIGHT, true, 15.4), (MOVE_UP, false, 44.2)] {
            self.button(0, direction, ButtonState::Down, None, true);
            for _ in 0..150 {
                let at = self.position(doctor);
                if (if horizontal { at.x } else { at.y }) >= limit {
                    break;
                }
                self.server.step(1);
            }
            self.button(0, direction, ButtonState::Up, None, true);
            let at = self.position(doctor);
            assert!((if horizontal { at.x } else { at.y }) >= limit);
        }
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: Option<&Path>,
    mut verify_map: impl FnMut(&World) -> MapWitness,
) {
    let mut shift = Shift::start(server);
    let map = verify_map(shift.world());
    assert!(map.entities > 0);
    let site = shift.state().site;
    let doctor = shift.body(0);
    let original = shift.body(1);
    let original_net = shift.net(original);
    let scanner = shift.net(site.scanner);
    let console = shift.net(site.console);
    let pod = shift.net(site.pod);
    let pack = shift.net(site.biomass);
    let patient = shift.context(1);
    let original_equipment: BTreeMap<_, _> = inventory_slots(shift.world(), original)
        .filter_map(|slot| {
            let item = equipped_item(shift.world(), original, slot)?;
            Some((slot.to_owned(), item))
        })
        .collect();
    assert!(original_equipment.contains_key("id"));
    let worn_before: Vec<_> = original_equipment
        .values()
        .map(|&item| shift.net(item))
        .collect();
    let original_mind = resume(shift.world_mut(), &patient).unwrap().mind;
    grant_private_role(
        shift.world_mut(),
        &patient,
        PrivateRole {
            id: "Medical continuity".into(),
            briefing: "Coordinate with the Medbay staff.".into(),
            objectives: Vec::new(),
        },
    )
    .unwrap();
    assert_eq!(shift.position(original), Vec2::new(14.5, 44.5));
    shift.observe(
        "ordinary_medical_crew_at_linked_workstation",
        &scanner,
        json!({"scanner": scanner, "console": console, "pod": pod, "pack": pack,
               "corpse": original_net, "mind": format!("{original_mind:?}"),
               "linked": linked(shift.world(), site), "original_equipment": worn_before}),
    );
    shift.approach_medbay();

    shift.action("apply_recoverable_death");
    assert_eq!(kill(shift.world_mut(), original), DeathTransition::Died);
    shift.server.step(2);
    let observer = shift.body(1);
    let observer_net = shift.net(observer);
    assert!(shift.world().has::<ObserverActions>(observer));
    shift.use_device(site.scanner, true);
    assert!(
        shift.state().sample.is_none(),
        "recoverable cadaver needs ordinary care"
    );
    let recoverable_refused = shift.state().sample.is_none();

    shift.action("apply_unrecoverable_damage");
    let mut loss = DamageSpecifier::default();
    let threshold = shift
        .world()
        .get::<Vitals>(original)
        .unwrap()
        .profile()
        .dead_at();
    loss.set("Blunt", threshold);
    apply_damage(shift.world_mut(), original, loss).unwrap();
    shift.use_device(site.scanner, false);
    assert!(shift.state().sample.is_none());
    let unbound_refused = shift.state().sample.is_none();

    let medical_id = equipped_item(shift.world(), doctor, "id").unwrap();
    let worn = equipment_location(shift.world(), medical_id)
        .unwrap()
        .clone();
    shift.action("remove_medical_credential");
    unequip(shift.world_mut(), medical_id, &worn).unwrap();
    shift.use_device(site.scanner, true);
    assert!(
        shift.state().sample.is_none(),
        "the active doctor still needs the worn Medical credential"
    );
    let unworn_refused = shift.state().sample.is_none();
    shift.action("restore_medical_credential");
    move_to_slot(shift.world_mut(), medical_id, None, doctor, &worn.slot).unwrap();
    shift.observe(
        "scanner_refuses_recoverable_unbound_and_unworn",
        &scanner,
        json!({"observer": observer_net, "recoverable_refused": recoverable_refused,
               "unbound_refused": unbound_refused, "unworn_refused": unworn_refused,
               "original_state": format!("{:?}", shift.world().get::<Vitals>(original).unwrap().state()),
               "damage_at_or_past_cutoff": donor(shift.world(), site, original).is_some()}),
    );

    shift.use_device(site.scanner, true);
    assert!(!shift.state().sample.as_ref().unwrap().delivered);
    let queued_tick = shift.server.tick().0;
    shift.disconnect_scanner(site);
    shift.server.step(2);
    assert!(shift.state().sample.is_none());
    let queued_lost = shift.state().sample.is_none();
    shift.use_device(site.console, true);
    assert!(shift.state().incubation.is_none());
    shift.connect_scanner(site);
    shift.use_device(site.scanner, true);
    shift.server.step(2);
    let scan_tick = shift.server.tick().0;
    assert!(shift.state().sample.as_ref().unwrap().delivered);
    assert_eq!(shift.state().sample.as_ref().unwrap().donor, original);
    shift.use_device(site.console, true);
    assert!(
        shift.state().incubation.is_none(),
        "a scan alone cannot spend biomass"
    );
    shift.disconnect_scanner(site);
    shift.server.step(1);
    assert!(
        shift.state().sample.is_none(),
        "an idle console discards an already delivered scan when the link fails"
    );
    let delivered_lost = shift.state().sample.is_none();
    shift.connect_scanner(site);
    shift.observe(
        "link_loss_invalidates_queued_and_delivered_scans",
        &console,
        json!({"queued_tick": queued_tick, "delivered_tick": scan_tick,
               "queued_lost": queued_lost, "delivered_lost": delivered_lost,
               "linked_again": linked(shift.world(), site)}),
    );

    shift.use_device(site.biomass, true);
    assert_eq!(
        active_hand_item(shift.world(), doctor),
        Ok(Some(site.biomass))
    );
    shift.use_device(site.pod, true);
    let supply_tick = shift.server.tick().0;
    assert_eq!(
        equipped_item(shift.world(), site.pod, SLOT),
        Some(site.biomass)
    );
    assert_eq!(active_hand_item(shift.world(), doctor), Ok(None));
    shift.use_device(site.console, true);
    assert!(
        shift.state().incubation.is_none(),
        "reconnecting and supplying biomass cannot restore the discarded scan"
    );
    shift.observe(
        "physical_pack_loaded_missing_scan_refused",
        &pod,
        json!({"pack": pack, "load_tick": supply_tick,
               "slot_item": equipped_item(shift.world(), site.pod, SLOT).map(|item| shift.net(item)),
               "pack_parent": shift.world().get::<Transform>(site.biomass).unwrap().parent().map(|parent| shift.net(parent)),
               "cycle_started": shift.state().incubation.is_some()}),
    );
    shift.use_device(site.scanner, true);
    shift.server.step(2);
    shift.use_device(site.console, true);
    assert!(shift.state().incubation.is_some());
    shift.disconnect_scanner(site);
    shift.server.step(1);
    assert!(shift.state().incubation.is_none());
    assert!(shift.state().sample.is_none());
    assert_eq!(
        equipped_item(shift.world(), site.pod, SLOT),
        Some(site.biomass)
    );
    assert_eq!(shift.body(1), observer);
    shift.observe(
        "interrupted_cycle_preserves_observer_and_pack",
        &pod,
        json!({"observer": shift.net(shift.body(1)),
               "slot_item": equipped_item(shift.world(), site.pod, SLOT).map(|item| shift.net(item)),
               "cycle_active": shift.state().incubation.is_some(), "scan_retained": shift.state().sample.is_some()}),
    );
    shift.connect_scanner(site);
    shift.use_device(site.scanner, true);
    shift.server.step(2);
    shift.use_device(site.console, true);
    let finish = shift.state().incubation.unwrap().finishes;
    shift.use_device(site.console, true);
    assert_eq!(shift.state().incubation.unwrap().finishes, finish);
    assert_eq!(shift.body(1), observer);
    assert!(shift.world().exists(site.biomass));
    let corpse_position = shift.position(original);
    let corpse_damage = shift.world().get::<Damageable>(original).unwrap().total();
    for _ in 0..INCUBATION + 2 {
        shift.server.step(1);
        if shift.state().incubation.is_none() {
            break;
        }
    }
    let cloned = shift.body(1);
    let cloned_net = shift.net(cloned);
    assert_ne!(cloned, original);
    assert_ne!(cloned, observer);
    assert_eq!(shift.position(cloned), center(EXIT_CELL));
    assert!(shift.world().terminating_or_deleted(observer));
    assert!(shift.world().terminating_or_deleted(site.biomass));
    assert!(shift.state().sample.is_none());
    assert_eq!(
        shift.world().get::<Vitals>(original).unwrap().state(),
        VitalState::Dead
    );
    assert_eq!(
        shift.world().get::<Vitals>(cloned).unwrap().state(),
        VitalState::Alive
    );
    let mut worn_after = Vec::new();
    for (slot, &item) in &original_equipment {
        let current = equipped_item(shift.world(), original, slot);
        assert_eq!(current, Some(item));
        assert_eq!(
            shift.world().get::<Transform>(item).unwrap().parent(),
            Some(original)
        );
        worn_after.push(shift.net(current.unwrap()));
    }
    assert_eq!(shift.position(original), corpse_position);
    assert_eq!(
        shift.world().get::<Damageable>(original).unwrap().total(),
        corpse_damage
    );
    assert!(equipped_item(shift.world(), cloned, "id").is_none());
    assert!(!temporary_observation_is_reserved(shift.world(), original));
    let resumed = resume(shift.world_mut(), &patient).unwrap();
    assert_eq!((resumed.mind, resumed.body), (original_mind, cloned));
    let character = character_info(shift.world(), &patient, cloned).unwrap();
    assert_eq!(character.job.as_deref(), Some(CREW[1].1));
    assert_eq!(character.private_roles[0].id, "Medical continuity");
    shift.server.step(1);
    let round_player = shift
        .server
        .runtime()
        .rounds()
        .participants()
        .iter()
        .find(|part| part.player == patient.user)
        .unwrap();
    assert_eq!(round_player.entity, Some(cloned));
    shift.button(1, MOVE_LEFT, ButtonState::Down, None, true);
    shift.server.step(8);
    shift.button(1, MOVE_LEFT, ButtonState::Up, None, true);
    assert!(shift.position(cloned).x < center(EXIT_CELL).x - 0.15);
    shift.use_device(site.console, true);
    assert!(shift.state().incubation.is_none());
    shift.observe(
        "completed_clone_restores_mind_roles_and_control",
        &cloned_net,
        json!({"corpse": original_net, "observer": observer_net, "clone": cloned_net,
               "mind": format!("{:?}", resumed.mind), "job": character.job,
               "private_role": character.private_roles[0].id, "finish_tick": finish.0,
               "controlled": shift.net(shift.body(1)), "equipped_corpse": worn_after,
               "corpse_dead": shift.world().get::<Vitals>(original).unwrap().state() == VitalState::Dead,
               "corpse_position_preserved": shift.position(original) == corpse_position,
               "corpse_damage_preserved": shift.world().get::<Damageable>(original).unwrap().total() == corpse_damage,
               "observer_retired": shift.world().terminating_or_deleted(observer),
               "pack_spent": shift.world().terminating_or_deleted(site.biomass),
               "clone_alive": shift.world().get::<Vitals>(cloned).unwrap().state() == VitalState::Alive,
               "clone_has_id": equipped_item(shift.world(), cloned, "id").is_some(),
               "new_cycle_started": shift.state().incubation.is_some()}),
    );

    shift.action("operator_end");
    shift
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("E-32 route complete");
    for _ in 0..90 {
        shift.server.step(1);
        if shift.server.runtime().rounds().phase() == RoundPhase::Lobby {
            break;
        }
    }
    assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(shift.world().resource::<Cloning>().is_none());
    assert!(shift.world().terminating_or_deleted(site.scanner));
    shift.start_round();
    let reloaded_map = verify_map(shift.world());
    assert_eq!(reloaded_map.sha256, map.sha256);
    assert_eq!(reloaded_map.version, map.version);
    assert_eq!(reloaded_map.entities, map.entities);
    let fresh = shift.state().site;
    assert_ne!(fresh.round, site.round);
    assert_ne!(fresh.biomass, site.biomass);
    assert!(shift.state().sample.is_none());
    let fresh_id = shift.net(fresh.biomass);
    shift.observe(
        "normal_restart_replaces_clean_cloning_workstation",
        &fresh_id,
        json!({"new_round": fresh.round, "pack": fresh_id, "scanner": shift.net(fresh.scanner),
               "console": shift.net(fresh.console), "pod": shift.net(fresh.pod),
               "old_scanner_gone": shift.world().terminating_or_deleted(site.scanner),
               "old_console_gone": shift.world().terminating_or_deleted(site.console),
               "old_pod_gone": shift.world().terminating_or_deleted(site.pod),
               "sample_present": shift.state().sample.is_some(), "cycle_present": shift.state().incubation.is_some(),
               "loaded_pack": equipped_item(shift.world(), fresh.pod, SLOT).map(|item| shift.net(item)),
               "linked": linked(shift.world(), fresh)}),
    );
    eprintln!(
        "E32 round={} scan={scan_tick} loaded={supply_tick} cloned={} mind={original_mind:?} next_round={}",
        site.round,
        finish.0,
        shift.state().site.round,
    );
    if let Some(root) = root {
        shift.trace.write(shift.server, root, map);
    }
}
