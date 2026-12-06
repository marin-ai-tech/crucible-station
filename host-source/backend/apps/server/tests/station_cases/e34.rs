//! Two ordinary Grand patients enter separate exposure probes and receive matched medicine.

#[path = "e34_evidence.rs"]
mod evidence;

use std::collections::BTreeMap;
use std::path::Path;

use super::map_witness::MapWitness;

use super::station_grand_exposure::{
    GrandExposureClinic, GrandExposureReceipt, grand_exposure_receipts,
    install_grand_exposure_clinic,
};
use super::station_medication::treatments;
use crucible_damage::Damageable;
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::active_hand_item;
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2, set_parent_with};
use crucible_physics::ecs::{MOVE_LEFT, MOVE_RIGHT};
use crucible_players::RolePriority;
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_substances::{Metabolism, Solution};
use crucible_testkit::TestServer;
use crucible_vitals::{VitalState, Vitals};
use serde_json::{Value, json};

use evidence::{Evidence, net};

pub(crate) const PRESET: &str = "StationGrand";
const MEDIC: usize = 0;
const POISONED: usize = 1;
const IRRADIATED: usize = 2;
const DOSE: u32 = 200;
pub(crate) const SEED: u64 = 4134;

struct Seat {
    index: usize,
    body: EntityUid,
    sequence: u32,
}

struct Round<'a> {
    server: &'a mut TestServer,
    seats: [Seat; 3],
    evidence: Option<Evidence>,
}

impl<'a> Round<'a> {
    fn start(server: &'a mut TestServer, root: Option<&Path>) -> Self {
        let roles = [
            ("e34-medic", "MedicalDoctor"),
            ("e34-poison", "Chemist"),
            ("e34-radiation", "MedicalIntern"),
        ];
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
        let active = server.runtime().rounds();
        assert_eq!(active.phase(), RoundPhase::InRound);
        assert_eq!(active.participants().len(), 3);
        let seats = std::array::from_fn(|slot| {
            let index = indices[slot];
            let body = server.session(index).unwrap().entity().unwrap();
            assert!(
                active
                    .participants()
                    .iter()
                    .any(|p| &p.player == server.user(index)
                        && p.role == roles[slot].1
                        && p.entity == Some(body))
            );
            Seat {
                index,
                body,
                sequence: 0,
            }
        });
        Self {
            server,
            seats,
            evidence: root.map(Evidence::open),
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn body(&self, seat: usize) -> EntityUid {
        self.seats[seat].body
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

    fn stage(&mut self) -> GrandExposureClinic {
        let grid = self
            .world()
            .get::<Transform>(self.body(POISONED))
            .unwrap()
            .grid_uid()
            .unwrap();
        let world = self.server.runtime_mut().world_mut();
        let clinic = install_grand_exposure_clinic(world, grid).unwrap();
        // Controlled staging beside the probes only. Subsequent exposure, pickup,
        // disposal and treatment all come from the ordinary bound input flow.
        let setup = [
            Vec2::new(27.50, 41.50),
            Vec2::new(26.90, 41.50),
            Vec2::new(28.10, 41.50),
        ];
        for (seat, position) in self.seats.iter().zip(setup) {
            set_parent_with(world, seat.body, grid, position, 0.0).unwrap();
        }
        println!(
            "e34 setup seed={SEED} grid={grid:?} clinic={clinic:?} controlled_positions={setup:?}"
        );
        self.action(
            "controlled_clinic_setup",
            json!({
                "grid": self.identity(grid),
                "placements": std::array::from_fn::<_, 3, _>(|i| json!({
                    "actor": self.identity(self.body(i)), "local_xy": [setup[i].x, setup[i].y],
                })),
                "sources": clinic.sources.map(|entity| self.identity(entity)),
                "syringes": clinic.syringes.map(|entity| self.identity(entity)),
            }),
        );
        self.server.step(2);
        assert_eq!(grand_exposure_receipts(self.world()), [None; 2]);
        for patient in [POISONED, IRRADIATED] {
            assert_eq!(self.injuries(patient), [0, 0]);
        }
        self.observe(MEDIC, clinic.sources[0], ("grand_clinic_and_admission", "three_live_roles_and_zero_initial_exposure"), json!({
            "sources": clinic.sources.map(|entity| self.identity(entity)),
            "syringes": clinic.syringes.map(|entity| self.identity(entity)),
            "poison_patient_damage": self.injuries(POISONED), "radiation_patient_damage": self.injuries(IRRADIATED),
        }));
        clinic
    }

    fn input(
        &mut self,
        slot: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        let target = target.map(|entity| self.world().net_entity(entity).unwrap());
        let tick = Tick(self.server.tick().0 + 1);
        let seat = &mut self.seats[slot];
        seat.sequence += 1;
        let input = PlayerInput {
            client_tick: tick,
            sequence: seat.sequence,
            sub_tick: 0,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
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
            "e34 input {function} actor={:?} target={target:?} state={state:?} bound={bound} tick={}",
            actor, tick.0
        );
        self.action("player_input_queued", json!({
            "actor": self.identity(actor), "seat": index, "target": target.map(|entity| entity.to_string()),
            "function": function, "state": match state { ButtonState::Down => "down", ButtonState::Up => "up" },
            "bound": bound, "client_tick": tick.0, "sequence": sequence,
        }));
        self.server.step(1);
    }

    fn use_medic(&mut self, target: EntityUid, bound: bool) {
        self.input(MEDIC, "Use", ButtonState::Down, Some(target), bound);
    }

    fn walk_into(&mut self, seat: usize, direction: &str, source: usize) -> GrandExposureReceipt {
        assert!(grand_exposure_receipts(self.world())[source].is_none());
        let body = self.body(seat);
        let before = self
            .world()
            .get::<Transform>(body)
            .unwrap()
            .local_position();
        self.input(seat, direction, ButtonState::Down, None, true);
        for _ in 0..20 {
            if let Some(receipt) = grand_exposure_receipts(self.world())[source] {
                let contact = self
                    .world()
                    .get::<Transform>(body)
                    .unwrap()
                    .local_position();
                assert_eq!(receipt.tick, self.server.tick());
                assert_eq!(receipt.patient, body);
                let check = if source == 0 {
                    (
                        "ordinary_walk_triggers_poison",
                        "committed_poison_from_first_probe",
                    )
                } else {
                    (
                        "ordinary_walk_triggers_radiation",
                        "committed_radiation_from_second_probe",
                    )
                };
                self.observe(seat, receipt.source, check, json!({
                    "patient": self.identity(body), "source": self.identity(receipt.source),
                    "before_xy": [before.x, before.y], "contact_xy": [contact.x, contact.y],
                    "damage_type": receipt.damage_type, "applied": receipt.amount.raw(), "commit_tick": receipt.tick.0,
                }));
                self.input(seat, direction, ButtonState::Up, None, true);
                let after = self
                    .world()
                    .get::<Transform>(body)
                    .unwrap()
                    .local_position();
                assert!((after - before).length() > 0.15);
                println!("e34 exposure {receipt:?} from={before:?} to={after:?}");
                return receipt;
            }
            self.server.step(1);
        }
        panic!(
            "ordinary movement did not reach probe {source}: pose={:?}",
            self.world()
                .get::<Transform>(body)
                .unwrap()
                .local_position()
        );
    }

    fn injuries(&self, seat: usize) -> [i32; 2] {
        let damage = self
            .world()
            .get::<Damageable>(self.body(seat))
            .unwrap()
            .damage();
        ["Poison", "Radiation"].map(|kind| damage.amount(kind).raw())
    }

    fn volume(&self, syringe: EntityUid) -> u32 {
        self.world()
            .get::<Solution>(syringe)
            .unwrap()
            .volume()
            .raw()
    }

    fn hand(&self) -> Option<EntityUid> {
        active_hand_item(self.world(), self.body(MEDIC)).unwrap()
    }

    fn administer(&mut self, patient: usize, syringe: EntityUid, medicine: &str, injury: &str) {
        let target = self.body(patient);
        let before = self.injuries(patient);
        assert_eq!(self.hand(), Some(syringe));
        assert_eq!(self.volume(syringe), DOSE);
        assert_eq!(
            self.world()
                .get::<Solution>(syringe)
                .unwrap()
                .contents()
                .amount(medicine)
                .raw(),
            DOSE
        );
        self.use_medic(target, true);
        let entered = self.server.tick().0;
        assert_eq!(self.volume(syringe), 0);
        assert!(self.world().has::<Metabolism>(target));
        let (intake, healing) = if patient == POISONED {
            (
                (
                    "dylovene_enters_metabolism",
                    "dylovene_debited_from_held_syringe",
                ),
                (
                    "dylovene_resolves_poison",
                    "one_dylovene_commit_clears_poison",
                ),
            )
        } else {
            (
                (
                    "hyronalin_enters_metabolism",
                    "hyronalin_debited_from_held_syringe",
                ),
                (
                    "hyronalin_resolves_radiation",
                    "one_hyronalin_commit_clears_radiation",
                ),
            )
        };
        self.observe(
            MEDIC,
            target,
            intake,
            json!({
                "syringe": self.identity(syringe), "medicine": medicine,
                "before_dose": DOSE, "after_dose": self.volume(syringe), "before_damage": before,
            }),
        );
        self.server.step(3);
        assert_eq!(self.injuries(patient), before);
        assert!(treatments(self.world(), target).is_empty());
        self.server.step(1);
        assert_eq!(self.injuries(patient), [0, 0]);
        assert_eq!(
            self.world().get::<Vitals>(target).unwrap().state(),
            VitalState::Alive
        );
        let records = treatments(self.world(), target);
        assert_eq!(records.len(), 1);
        let treatment = &records[0];
        assert_eq!(treatment.substance, medicine);
        assert_eq!(treatment.damage_type, injury);
        assert_eq!(treatment.processed, DOSE);
        assert_eq!(treatment.healed, 200);
        assert_eq!(treatment.tick.0, entered + 4);
        assert!(!self.world().has::<Metabolism>(target));
        self.observe(MEDIC, target, healing, json!({
            "syringe": self.identity(syringe), "medicine": treatment.substance,
            "damage_type": treatment.damage_type, "processed": treatment.processed, "healed": treatment.healed,
            "injury_before": before, "injury_after": self.injuries(patient),
            "intake_tick": entered, "commit_tick": treatment.tick.0,
        }));
        println!(
            "e34 administered tick={entered} syringe={syringe:?} target={target:?} resolved={treatment:?}"
        );
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: Option<&Path>,
    verify_map: impl FnOnce(&World) -> MapWitness,
) {
    let mut round = Round::start(server, root);
    let witness = verify_map(round.world());
    assert!(witness.entities > 0);
    let clinic = round.stage();
    let poison = round.walk_into(POISONED, MOVE_LEFT, 0);
    let radiation = round.walk_into(IRRADIATED, MOVE_RIGHT, 1);
    assert_eq!(
        (poison.source, radiation.source),
        (clinic.sources[0], clinic.sources[1])
    );
    assert_eq!(
        (poison.damage_type, radiation.damage_type),
        ("Poison", "Radiation")
    );
    assert_eq!((poison.amount.raw(), radiation.amount.raw()), (200, 200));
    assert_eq!(round.injuries(POISONED), [200, 0]);
    assert_eq!(round.injuries(IRRADIATED), [0, 200]);

    let [dylovene, hyronalin] = clinic.syringes;
    let poisoned = round.body(POISONED);
    let irradiated = round.body(IRRADIATED);
    round.observe(MEDIC, irradiated, ("different_injuries_on_distinct_patients", "poison_and_radiation_separated"), json!({
        "poison_patient": round.identity(poisoned), "poison_patient_damage": round.injuries(POISONED),
        "radiation_patient": round.identity(irradiated), "radiation_patient_damage": round.injuries(IRRADIATED),
    }));
    round.use_medic(dylovene, true);
    assert_eq!(round.hand(), Some(dylovene));
    round.use_medic(irradiated, true);
    assert_eq!(round.volume(dylovene), DOSE);
    assert_eq!(round.injuries(IRRADIATED), [0, 200]);
    assert!(!round.world().has::<Metabolism>(irradiated));
    round.observe(MEDIC, irradiated, ("wrong_indication_refused", "dylovene_and_radiation_damage_unchanged"), json!({
        "syringe": round.identity(dylovene), "dose": round.volume(dylovene), "patient_damage": round.injuries(IRRADIATED),
    }));
    round.use_medic(poisoned, false);
    assert_eq!(round.volume(dylovene), DOSE);
    assert_eq!(round.injuries(POISONED), [200, 0]);
    assert!(!round.world().has::<Metabolism>(poisoned));
    round.observe(MEDIC, poisoned, ("unbound_injection_refused", "dylovene_and_poison_damage_unchanged"), json!({
        "syringe": round.identity(dylovene), "dose": round.volume(dylovene), "patient_damage": round.injuries(POISONED),
    }));
    round.administer(POISONED, dylovene, "Dylovene", "Poison");
    assert_eq!(round.injuries(IRRADIATED), [0, 200]);

    round.input(MEDIC, "Drop", ButtonState::Down, None, true);
    assert_eq!(round.hand(), None);
    round.use_medic(hyronalin, true);
    assert_eq!(round.hand(), Some(hyronalin));
    round.administer(IRRADIATED, hyronalin, "Hyronalin", "Radiation");
    round.use_medic(irradiated, true);
    round.server.step(5);
    assert_eq!(round.volume(hyronalin), 0);
    assert_eq!(
        grand_exposure_receipts(round.world()),
        [Some(poison), Some(radiation)]
    );
    for slot in [POISONED, IRRADIATED] {
        assert_eq!(round.injuries(slot), [0, 0]);
        assert_eq!(treatments(round.world(), round.body(slot)).len(), 1);
        assert_eq!(
            round
                .server
                .session(round.seats[slot].index)
                .unwrap()
                .entity(),
            Some(round.body(slot))
        );
    }
    round.observe(MEDIC, irradiated, ("patients_stable_after_spent_repeat", "same_patients_no_repeat_exposure_or_treatment"), json!({
        "poison_patient": round.identity(poisoned), "poison_patient_damage": round.injuries(POISONED),
        "radiation_patient_damage": round.injuries(IRRADIATED), "repeat_syringe": round.identity(hyronalin),
        "remaining": round.volume(hyronalin), "poison_exposure_tick": poison.tick.0, "radiation_exposure_tick": radiation.tick.0,
    }));
    if let Some(evidence) = &round.evidence {
        evidence.finish(&round, witness);
    }
}
