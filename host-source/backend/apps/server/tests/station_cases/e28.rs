//! Two ordinary Grand roles make and administer one fictional metered dose.

#[path = "e28/evidence.rs"]
mod evidence;

use std::collections::BTreeMap;
use std::path::Path;

use super::map_witness::MapWitness;
use super::station_grand_chemistry::{GrandChemistryLab, install_grand_chemistry_lab};
use super::station_medication::treatments;
use crucible_access::check_worn_access;
use crucible_damage::{DamageAmount, DamageSpecifier, Damageable, apply_damage};
use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_ext::RegisterContext;
use crucible_interaction::active_hand_item;
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2, set_parent_with};
use crucible_players::RolePriority;
use crucible_power_grid::{FixedPowerSource, is_load_powered_with_fixed_feeder};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_substances::{Metabolism, ReactionCommitted, Solution};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use evidence::{Evidence, net};

pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4128;
const BASE: &str = "StationMedicalBase";
const REAGENT: &str = "StationMedicalReagent";
const MEDICINE: &str = "StationMedicalSolution";
const CHEMIST: usize = 0;
const MEDIC: usize = 1;

#[derive(Default)]
struct CommittedReactions(Vec<ReactionCommitted>);

struct ReactionProbe;

impl System for ReactionProbe {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Solution, ReactionCommitted, _>(|world, _, event| {
            world
                .resource_mut::<CommittedReactions>()
                .unwrap()
                .0
                .push(event.clone());
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.resource(CommittedReactions::default())
        .system(ReactionProbe);
}

struct Seat {
    index: usize,
    body: EntityUid,
    sequence: u32,
}

struct Round<'a> {
    server: &'a mut TestServer,
    seats: [Seat; 2],
    evidence: Option<Evidence>,
}

impl<'a> Round<'a> {
    fn launch(server: &'a mut TestServer, root: Option<&Path>) -> Self {
        let roles = [("e28-chemist", "Chemist"), ("e28-medic", "MedicalDoctor")];
        let indices = roles.map(|(name, role)| {
            let index = server.join_lobby(name).unwrap();
            let user = server.user(index).clone();
            crucible_roles::set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.to_owned(), RolePriority::High)]),
            );
            server.set_ready(index, true);
            index
        });
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        let round = server.runtime().rounds();
        assert_eq!(round.phase(), RoundPhase::InRound);
        let seats = std::array::from_fn(|slot| {
            let index = indices[slot];
            let body = server.session(index).unwrap().entity().unwrap();
            assert!(round.participants().iter().any(|entry| {
                &entry.player == server.user(index)
                    && entry.role == roles[slot].1
                    && entry.entity == Some(body)
            }));
            Seat {
                index,
                body,
                sequence: 0,
            }
        });
        assert_ne!(seats[CHEMIST].body, seats[MEDIC].body);
        Self {
            server,
            seats,
            evidence: root.map(Evidence::new),
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn body(&self, slot: usize) -> EntityUid {
        self.seats[slot].body
    }

    fn round_id(&self) -> String {
        self.server.runtime().rounds().round().to_string()
    }

    fn identity(&self, entity: EntityUid) -> String {
        net(self.world(), entity)
    }

    fn action(&mut self, operation: &str, parameters: Value) {
        let round = self.round_id();
        let tick = self.server.tick().0;
        if let Some(evidence) = &mut self.evidence {
            evidence.action(round, tick, operation, parameters);
        }
    }

    fn observe(&mut self, actor: usize, target: EntityUid, check: (&str, &str), details: Value) {
        let round = self.round_id();
        let tick = self.world().current_tick().0;
        let scope = (self.identity(self.body(actor)), self.identity(target));
        if let Some(evidence) = &mut self.evidence {
            evidence.observe(round, tick, scope, check, details);
        }
    }

    fn hand(&self, slot: usize) -> Option<EntityUid> {
        active_hand_item(self.world(), self.body(slot)).unwrap()
    }

    fn use_on(&mut self, slot: usize, target: EntityUid, bound: bool) {
        self.input(slot, "Use", Some(target), bound);
    }

    fn input(&mut self, slot: usize, function: &str, target: Option<EntityUid>, bound: bool) {
        let target = target.map(|entity| self.world().net_entity(entity).unwrap());
        let client_tick = Tick(self.server.tick().0 + 1);
        let seat = &mut self.seats[slot];
        seat.sequence += 1;
        let input = PlayerInput {
            client_tick,
            sequence: seat.sequence,
            sub_tick: 0,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state: ButtonState::Down,
                coordinates: None,
                target,
            }),
        };
        let receipt = if bound {
            self.server.send_bound_input(seat.index, input)
        } else {
            self.server.send_input(seat.index, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        let actor = seat.body;
        let sequence = seat.sequence;
        let index = seat.index;
        println!(
            "e28 input {function} actor={:?} target={target:?} bound={bound} tick={}",
            actor, client_tick.0
        );
        self.action(
            "player_input_queued",
            json!({
                "seat": index, "actor": self.identity(actor), "function": function,
                "target": target.map(|entity| entity.to_string()), "bound": bound,
                "state": "down", "sequence": sequence, "client_tick": client_tick.0,
            }),
        );
        self.server.step(1);
    }

    fn set_power(&mut self, lab: GrandChemistryLab, available: u64) {
        self.server
            .runtime_mut()
            .world_mut()
            .get_mut::<FixedPowerSource>(lab.feeder)
            .unwrap()
            .available = available;
        self.action(
            "controlled_feeder_capacity",
            json!({"feeder": self.identity(lab.feeder), "available": available}),
        );
    }

    fn solution(&self, entity: EntityUid) -> &Solution {
        self.world().get::<Solution>(entity).unwrap()
    }

    fn portion(&self, entity: EntityUid, substance: &str) -> u32 {
        self.solution(entity).contents().amount(substance).raw()
    }

    fn volume(&self, entity: EntityUid) -> u32 {
        self.solution(entity).volume().raw()
    }

    fn blunt(&self, body: EntityUid) -> i32 {
        self.world()
            .get::<Damageable>(body)
            .unwrap()
            .damage()
            .amount("Blunt")
            .raw()
    }

    fn reactions(&self) -> &[ReactionCommitted] {
        &self.world().resource::<CommittedReactions>().unwrap().0
    }

    fn stage(&mut self) -> GrandChemistryLab {
        let chemist = self.body(CHEMIST);
        let medic = self.body(MEDIC);
        let pose = self.world().get::<Transform>(chemist).unwrap();
        let grid = pose.grid_uid().unwrap();
        let position = pose.local_position();
        assert!(
            (position - Vec2::new(27.5, 41.5)).length() < 0.2,
            "ordinary Chemist spawn: {position:?}"
        );
        let world = self.server.runtime_mut().world_mut();
        // The ordinary shift has already placed the same route.
        let lab = world
            .resource::<GrandChemistryLab>()
            .copied()
            .unwrap_or_else(|| install_grand_chemistry_lab(world, grid).unwrap());
        assert!(install_grand_chemistry_lab(world, grid).is_err());
        // Controlled lab-side arrival and damage. Supply handoffs, machine
        // operation, patient selection and treatment below all use player input.
        set_parent_with(world, medic, grid, Vec2::new(28.75, 41.5), 0.0).unwrap();
        let mut injury = DamageSpecifier::default();
        injury.set("Blunt", DamageAmount::from_raw(800));
        apply_damage(world, chemist, injury).unwrap();
        println!(
            "e28 setup seed={SEED} grid={grid:?} chemist={chemist:?} medic={medic:?} injury_blunt=800"
        );
        self.action("controlled_lab_setup", json!({
            "grid": self.identity(grid), "chemist": self.identity(chemist), "medic": self.identity(medic),
            "medic_setup_tile": [28.75, 41.5], "chemist_spawn": [position.x, position.y],
            "injury_target": self.identity(chemist), "blunt_before_treatment": self.blunt(chemist),
            "outlets": lab.outlets.map(|entity| self.identity(entity)), "packer": self.identity(lab.packer),
            "beaker": self.identity(lab.vessel), "syringe": self.identity(lab.syringe), "feeder": self.identity(lab.feeder),
        }));
        self.server.step(2);
        assert_eq!(self.blunt(chemist), 800);
        assert!(!self.world().has::<Metabolism>(chemist));
        lab
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: Option<&Path>,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut round = Round::launch(server, root);
    let map = verify_map(round.world());
    let lab = round.stage();
    let [base, reagent] = lab.outlets;
    let patient = round.body(CHEMIST);
    let medic = round.body(MEDIC);
    assert!(is_load_powered_with_fixed_feeder(
        round.world(),
        base,
        lab.feeder
    ));
    assert!(check_worn_access(round.world(), patient, reagent));
    assert!(!check_worn_access(round.world(), medic, reagent));
    assert!(check_worn_access(round.world(), medic, lab.syringe));
    round.observe(CHEMIST, lab.packer, ("grand_lab_and_admission", "chemist_and_medic_ready_on_powered_grand"), json!({
        "chemist": round.identity(patient), "medic": round.identity(medic), "feeder": round.identity(lab.feeder),
        "baseline_blunt": round.blunt(patient), "syringe": round.identity(lab.syringe),
    }));

    round.use_on(MEDIC, lab.vessel, true);
    assert_eq!(round.hand(MEDIC), Some(lab.vessel));
    round.use_on(MEDIC, reagent, true);
    assert_eq!(round.volume(lab.vessel), 0);
    assert_eq!(round.portion(reagent, REAGENT), 100);
    round.observe(MEDIC, reagent, ("wrong_dispenser_access_refused", "reagent_and_held_beaker_unchanged"), json!({
        "beaker": round.identity(lab.vessel), "reagent_before_and_after": round.portion(reagent, REAGENT),
        "beaker_volume": round.volume(lab.vessel),
    }));
    round.input(MEDIC, "Drop", None, true);
    assert_eq!(round.hand(MEDIC), None);

    round.use_on(CHEMIST, lab.vessel, true);
    assert_eq!(round.hand(CHEMIST), Some(lab.vessel));
    round.use_on(CHEMIST, base, false);
    assert_eq!(round.volume(lab.vessel), 0);
    assert_eq!(round.portion(base, BASE), 100);
    round.observe(
        CHEMIST,
        base,
        (
            "unbound_dispense_refused",
            "ingredient_and_beaker_unchanged",
        ),
        json!({
            "beaker": round.identity(lab.vessel), "base_remaining": round.portion(base, BASE),
            "beaker_volume": round.volume(lab.vessel),
        }),
    );

    round.set_power(lab, 0);
    round.use_on(CHEMIST, base, true);
    assert!(!is_load_powered_with_fixed_feeder(
        round.world(),
        base,
        lab.feeder
    ));
    assert_eq!(round.portion(base, BASE), 100);
    assert_eq!(round.volume(lab.vessel), 0);
    round.observe(CHEMIST, base, ("unpowered_dispense_refused", "no_live_grant_or_transfer"), json!({
        "feeder": round.identity(lab.feeder), "base_remaining": round.portion(base, BASE), "beaker_volume": round.volume(lab.vessel),
    }));
    round.set_power(lab, 6);

    round.use_on(CHEMIST, base, true);
    assert_eq!(round.volume(base), 0);
    assert_eq!(round.portion(lab.vessel, BASE), 100);
    round.observe(CHEMIST, base, ("bound_dispensing_fills_held_beaker", "one_measured_ingredient_transferred"), json!({
        "beaker": round.identity(lab.vessel), "ingredient": BASE, "amount": round.portion(lab.vessel, BASE),
        "source_remaining": round.volume(base),
    }));
    round.use_on(CHEMIST, lab.packer, true);
    assert_eq!(round.portion(lab.vessel, BASE), 100);
    assert_eq!(round.volume(lab.syringe), 0);
    assert!(round.reactions().is_empty());
    round.observe(CHEMIST, lab.packer, ("unmixed_portion_refused", "base_preserved_syringe_empty"), json!({
        "beaker_base": round.portion(lab.vessel, BASE), "syringe": round.identity(lab.syringe), "syringe_volume": round.volume(lab.syringe),
    }));

    round.use_on(CHEMIST, reagent, true);
    assert_eq!(round.volume(reagent), 0);
    assert_eq!(round.portion(lab.vessel, BASE), 0);
    assert_eq!(round.portion(lab.vessel, REAGENT), 0);
    assert_eq!(round.portion(lab.vessel, MEDICINE), 200);
    assert_eq!(round.volume(lab.vessel), 200);
    let [reaction] = round.reactions() else {
        panic!(
            "expected one committed beaker reaction, observed {:?}",
            round.reactions()
        );
    };
    assert_eq!(reaction.vessel, lab.vessel);
    assert_eq!(reaction.tick, round.server.tick());
    let [application] = reaction.outcome.applications.as_slice() else {
        panic!(
            "unexpected recipe applications: {:?}",
            reaction.outcome.applications
        );
    };
    assert_eq!(application.id, MEDICINE);
    assert_eq!(application.consumed.amount(BASE).raw(), 100);
    assert_eq!(application.consumed.amount(REAGENT).raw(), 100);
    assert_eq!(application.produced.amount(MEDICINE).raw(), 200);
    let reaction_details = json!({
        "recipe": application.id, "solver_tick": reaction.tick.0, "reagent_outlet": round.identity(reagent),
        "base_consumed": application.consumed.amount(BASE).raw(), "reagent_consumed": application.consumed.amount(REAGENT).raw(),
        "medicine_produced": application.produced.amount(MEDICINE).raw(), "beaker_volume": round.volume(lab.vessel),
    });
    round.observe(
        CHEMIST,
        lab.vessel,
        (
            "committed_beaker_reaction",
            "two_ingredients_react_into_fictional_medicine",
        ),
        reaction_details,
    );
    println!(
        "e28 reacted tick={} vessel={:?} medicine=200",
        round.server.tick().0,
        lab.vessel
    );

    round.use_on(CHEMIST, lab.packer, true);
    assert_eq!(round.volume(lab.vessel), 0);
    assert_eq!(round.portion(lab.syringe, MEDICINE), 200);
    round.observe(
        CHEMIST,
        lab.syringe,
        (
            "chemmaster_meters_the_syringe",
            "one_exact_dose_from_the_reacted_beaker",
        ),
        json!({
            "packer": round.identity(lab.packer), "beaker": round.identity(lab.vessel),
            "beaker_volume": round.volume(lab.vessel), "dose": round.portion(lab.syringe, MEDICINE),
        }),
    );
    round.use_on(CHEMIST, lab.packer, true);
    assert_eq!(round.portion(lab.syringe, MEDICINE), 200);
    round.observe(
        CHEMIST,
        lab.syringe,
        (
            "repeat_metering_refused",
            "same_syringe_and_one_dose_preserved",
        ),
        json!({
            "beaker_volume": round.volume(lab.vessel), "dose": round.portion(lab.syringe, MEDICINE),
        }),
    );

    round.use_on(MEDIC, lab.syringe, true);
    assert_eq!(round.hand(MEDIC), Some(lab.syringe));
    round.use_on(MEDIC, patient, false);
    assert_eq!(round.portion(lab.syringe, MEDICINE), 200);
    assert_eq!(round.blunt(patient), 800);
    assert!(treatments(round.world(), patient).is_empty());
    round.observe(MEDIC, patient, ("unbound_injection_refused", "held_dose_and_patient_damage_unchanged"), json!({
        "syringe": round.identity(lab.syringe), "held": round.hand(MEDIC).map(|entity| round.identity(entity)),
        "dose": round.portion(lab.syringe, MEDICINE), "blunt": round.blunt(patient),
    }));

    round.use_on(MEDIC, patient, true);
    let injected = round.server.tick().0;
    assert_eq!(round.volume(lab.syringe), 0);
    assert!(round.world().has::<Metabolism>(patient));
    assert_eq!(round.blunt(patient), 800);
    round.observe(MEDIC, patient, ("bound_injection_debits_exact_dose", "same_syringe_empty_and_metabolism_pending"), json!({
        "syringe": round.identity(lab.syringe), "syringe_volume": round.volume(lab.syringe), "blunt": round.blunt(patient),
    }));
    round.server.step(3);
    assert_eq!(round.blunt(patient), 800);
    round.server.step(1);
    assert_eq!(round.blunt(patient), 600);
    assert!(!round.world().has::<Metabolism>(patient));
    let committed = treatments(round.world(), patient);
    assert_eq!(committed.len(), 1);
    let result = &committed[0];
    assert_eq!(result.substance, MEDICINE);
    assert_eq!(result.damage_type, "Blunt");
    assert_eq!((result.processed, result.healed), (200, 200));
    assert_eq!(result.tick.0, injected + 4);
    round.observe(MEDIC, patient, ("metabolism_commits_healing", "one_committed_treatment_reduces_blunt_damage"), json!({
        "syringe": round.identity(lab.syringe), "commit_tick": result.tick.0, "injected_tick": injected,
        "medicine": result.substance, "processed": result.processed, "healed": result.healed,
        "blunt_after": round.blunt(patient), "blunt_before": round.blunt(patient) + result.healed,
    }));
    println!(
        "e28 treated tick={} patient={patient:?} syringe={:?} damage_before=800 damage_after=600 dose=200",
        result.tick.0, lab.syringe
    );

    round.use_on(MEDIC, patient, true);
    round.server.step(4);
    assert_eq!(round.blunt(patient), 600);
    assert_eq!(treatments(round.world(), patient), committed);
    assert_eq!(round.hand(MEDIC), Some(lab.syringe));
    assert_eq!(round.reactions().len(), 1);
    round.observe(MEDIC, patient, ("empty_syringe_repeat_refused", "same_patient_and_no_second_treatment"), json!({
        "syringe": round.identity(lab.syringe), "syringe_volume": round.volume(lab.syringe),
        "blunt": round.blunt(patient), "committed_treatments": committed.len(), "committed_reactions": round.reactions().len(),
    }));
    if let Some(evidence) = &round.evidence {
        evidence.finish(&round, map);
    }
}
