//! Item treatment, custody and receipts shared by the built-in and signed Station runtimes.

use std::num::NonZeroU32;

use crucible_damage::{
    DAMAGE_GROUP_KIND, DAMAGE_TYPE_KIND, DamageAmount, DamageCatalog, DamageChanged,
    DamageSpecifier, Damageable, has_treatable_damage, heal_consuming_stack, read_healing_amount,
    read_healing_damage,
};
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_interaction::{
    AfterInteract, DoAfterFinished, DoAfterId, DoAfterInterruption, DoAfterOutcome,
    DoAfterProgress, Hands, INTERACTION_FEEDBACK, InteractionKind, InteractionRequest,
    active_hand_item, cancel_do_after, check_reach, interact_from_hand, start_do_after,
};
use crucible_items::{Item, ItemLocation, Stack, StackWithdrawal, item_location};
use crucible_loop::{CurrentRoundPhase, RoundPhase, SimTime};
use crucible_players::{ConnectionId, NetUserId, PlayerControlled, PlayerDetached, Players};
use crucible_proto::FieldType;
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, send_network_event,
};
use crucible_roles::{
    AdmissionContext, begin_temporary_observation, is_authoritative, observed_body_is_current,
    return_from_observation, temporary_observation_is_reserved, temporary_observer_for_body,
};
use crucible_vitals::{
    BloodTreatment, VitalState, VitalStateChanged, Vitals, revive_consuming_stack,
    treat_blood_consuming_stack,
};

const RANGE: f32 = 1.5;
const MOVEMENT_LIMIT: f32 = 0.30;
const BRUISE_PACK_STACK: &str = "StationBruisePack";
const BURN_DRESSING_STACK: &str = "CrucibleBurnDressing";
const BURN_GROUP: &str = "Burn";
const GAUZE_STACK: &str = "CrucibleMedicalGauze";
const BLOOD_BAG_STACK: &str = "CrucibleMedicalBloodBag";
const EPINEPHRINE_STACK: &str = "CrucibleEpinephrineDose";
const DEFIBRILLATOR_CHARGE: &str = "CrucibleDefibrillatorCharge";
const ASPHYXIATION: &str = "Asphyxiation";
const EPINEPHRINE_RECOVERY: DamageAmount = DamageAmount::from_raw(-2_000);

pub(crate) struct HealingPolicy {
    pub(crate) enabled: fn(&World) -> bool,
    pub(crate) require_bound_input: bool,
}

fn healing_enabled(world: &World) -> bool {
    world
        .resource::<HealingPolicy>()
        .is_some_and(|policy| (policy.enabled)(world))
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum TreatmentEffect {
    BruisePack(DamageSpecifier),
    BurnDressing(DamageAmount),
    Blood(BloodTreatment),
    Epinephrine,
    Defibrillation,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct HealingDose {
    effect: TreatmentEffect,
    duration_seconds: NonZeroU32,
}

impl Component for HealingDose {}

impl HealingDose {
    fn stack_kind(&self) -> &'static str {
        match &self.effect {
            TreatmentEffect::BruisePack(_) => BRUISE_PACK_STACK,
            TreatmentEffect::BurnDressing(_) => BURN_DRESSING_STACK,
            TreatmentEffect::Blood(BloodTreatment::Stabilize) => GAUZE_STACK,
            TreatmentEffect::Blood(BloodTreatment::Replenish(_)) => BLOOD_BAG_STACK,
            TreatmentEffect::Epinephrine => EPINEPHRINE_STACK,
            TreatmentEffect::Defibrillation => DEFIBRILLATOR_CHARGE,
        }
    }

    fn has_effect(&self, world: &World, target: EntityUid) -> Option<bool> {
        match &self.effect {
            TreatmentEffect::BruisePack(change) => has_treatable_damage(world, target, change),
            TreatmentEffect::BurnDressing(_) => {
                let damage = world.get::<Damageable>(target)?.damage();
                let catalog = world.resource::<DamageCatalog>()?;
                Some(
                    catalog
                        .types_in_group(BURN_GROUP)?
                        .any(|kind| damage.amount(kind) != DamageAmount::ZERO),
                )
            }
            TreatmentEffect::Blood(effect) => Some(effect.effect(world, target)? > 0),
            TreatmentEffect::Epinephrine => Some(
                world.get::<Vitals>(target)?.state() == VitalState::Critical
                    && world
                        .get::<Damageable>(target)?
                        .damage()
                        .amount(ASPHYXIATION)
                        > DamageAmount::ZERO,
            ),
            TreatmentEffect::Defibrillation => {
                let vitals = world.get::<Vitals>(target)?;
                let damage = world.get::<Damageable>(target)?.total();
                Some(
                    vitals.state() == VitalState::Dead
                        && vitals.profile().state_for_damage(damage) != VitalState::Dead,
                )
            }
        }
    }
}

#[derive(Clone)]
struct Treatment {
    request: InteractionRequest,
    actor: AdmissionContext,
    patient: AdmissionContext,
    actor_generation: u64,
    patient_generation: u64,
    item: EntityUid,
    slot: ItemLocation,
    identity: u64,
    revision: u64,
    dose: HealingDose,
}

struct PendingTreatment {
    id: DoAfterId,
    treatment: Treatment,
    source: Option<TreatmentInput>,
}

impl Component for PendingTreatment {}

/// Server-only identity of the accepted input that actually started a treatment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreatmentInput {
    pub connection: ConnectionId,
    pub generation: u64,
    pub round: u32,
    pub sequence: u32,
}

struct CurrentTreatmentInput {
    actor: EntityUid,
    patient: EntityUid,
    dose: EntityUid,
    input: TreatmentInput,
}

/// Cancel only a treatment started by this exact accepted input and current actor session.
pub fn cancel_treatment_input(
    world: &mut World,
    actor: EntityUid,
    patient: EntityUid,
    dose: EntityUid,
    input: TreatmentInput,
) -> bool {
    let Some(pending) = world.get::<PendingTreatment>(actor) else {
        return false;
    };
    let treatment = &pending.treatment;
    if pending.source != Some(input)
        || treatment.request.target != patient
        || treatment.item != dose
        || !is_authoritative(world, &treatment.actor, actor)
        || world
            .resource::<Players>()
            .and_then(|players| players.session(&treatment.actor.user))
            .is_none_or(|session| {
                session.connection() != input.connection
                    || session.control_generation() != input.generation
            })
        || treatment.actor.round != input.round
    {
        return false;
    }
    let id = pending.id;
    cancel_do_after(world, actor, id)
}

/// Written only after damage and the matching stack withdrawal commit together.
struct CommittedTreatment {
    id: DoAfterId,
    request: InteractionRequest,
    dose_revision: u64,
    round: u32,
}

impl Component for CommittedTreatment {}

/// Identity of an active treatment, for server-side correlation only. This contains no health
/// information and is not a client or agent observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ActiveTreatment {
    pub id: DoAfterId,
    pub actor: EntityUid,
    pub patient: EntityUid,
    pub dose: EntityUid,
    pub dose_revision: u64,
    pub round: u32,
}

/// Capture only a currently pending treatment. The caller must bind it to its own active
/// session and later match the same id and request against `DoAfterProgress`.
pub fn active_treatment(world: &World, actor: EntityUid) -> Option<ActiveTreatment> {
    let pending = world.get::<PendingTreatment>(actor)?;
    let treatment = &pending.treatment;
    Some(ActiveTreatment {
        id: pending.id,
        actor: treatment.request.actor,
        patient: treatment.request.target,
        dose: treatment.item,
        dose_revision: treatment.revision,
        round: treatment.actor.round,
    })
}

/// Server-only receipt bound to the exact treatment and the two controlled sessions.
#[derive(Clone)]
pub struct TreatmentReceipt {
    treatment: Treatment,
    id: DoAfterId,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TreatmentReceiptState {
    Pending,
    Committed,
    Interrupted,
}

impl TreatmentReceipt {
    /// Bind a receipt to the exact accepted input, rather than a similar concurrent treatment.
    pub fn capture_for_input(
        world: &World,
        actor: EntityUid,
        patient: EntityUid,
        dose: EntityUid,
        input: TreatmentInput,
    ) -> Option<Self> {
        let pending = world.get::<PendingTreatment>(actor)?;
        if pending.source != Some(input) {
            return None;
        }
        let receipt = Self::capture(world, actor, patient, dose)?;
        if receipt.treatment.actor.connection != input.connection
            || receipt.treatment.actor.round != input.round
            || receipt.treatment.actor_generation != input.generation
        {
            return None;
        }
        Some(receipt)
    }
    /// Capture the actual active request, never a caller-supplied DoAfter identifier.
    pub fn capture(
        world: &World,
        actor: EntityUid,
        patient: EntityUid,
        dose: EntityUid,
    ) -> Option<Self> {
        let pending = world.get::<PendingTreatment>(actor)?;
        let treatment = &pending.treatment;
        let progress = world.get::<DoAfterProgress>(actor)?;
        if treatment.request.target != patient
            || treatment.item != dose
            || progress.id != pending.id
            || progress.request != treatment.request
            || progress.outcome.is_some()
            || !treatment.valid(world)
        {
            return None;
        }
        Some(Self {
            treatment: treatment.clone(),
            id: pending.id,
        })
    }

    /// `Committed` is based on the matching authoritative completion, never feedback text.
    pub fn state(&self, world: &World) -> TreatmentReceiptState {
        let treatment = &self.treatment;
        let actor = treatment.request.actor;
        let Some(progress) = world.get::<DoAfterProgress>(actor) else {
            return TreatmentReceiptState::Interrupted;
        };
        if progress.id != self.id || progress.request != treatment.request {
            return TreatmentReceiptState::Interrupted;
        }
        match progress.outcome {
            Some((_, DoAfterOutcome::Completed))
                if world
                    .get::<CommittedTreatment>(actor)
                    .is_some_and(|commit| {
                        commit.id == self.id
                            && commit.request == treatment.request
                            && commit.dose_revision == treatment.revision
                            && commit.round == treatment.actor.round
                    })
                    && (treatment.controls_current(world)
                        || treatment.restored_patient_current(world)) =>
            {
                TreatmentReceiptState::Committed
            }
            Some((_, DoAfterOutcome::Completed)) => TreatmentReceiptState::Interrupted,
            Some((_, DoAfterOutcome::Interrupted(_))) => TreatmentReceiptState::Interrupted,
            None if world
                .get::<PendingTreatment>(actor)
                .is_some_and(|pending| pending.id == self.id && pending.treatment.valid(world)) =>
            {
                TreatmentReceiptState::Pending
            }
            None => TreatmentReceiptState::Interrupted,
        }
    }
}

struct HealingSystem;

struct MedicalObservation {
    round: u32,
    user: NetUserId,
}

impl Component for MedicalObservation {}

impl System for HealingSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() == "Use"
                && input.state == ButtonState::Down
                && healing_enabled(world)
                && let Some(target) = input.target.and_then(|net| world.entity_by_net(net))
                && target != actor
                && world.has::<Damageable>(target)
                && let Ok(Some(used)) = active_hand_item(world, actor)
                && world.has::<HealingDose>(used)
            {
                let source = input
                    .origin
                    .and_then(|(connection, control)| {
                        let context = context(world, actor)?;
                        let generation = world
                            .resource::<Players>()?
                            .session(&context.user)?
                            .control_generation();
                        (control.entity == actor
                            && control.generation == generation
                            && control.round == context.round
                            && connection == context.connection)
                            .then_some(context)
                    })
                    .and_then(|context| {
                        let session = world.resource::<Players>()?.session(&context.user)?;
                        Some(CurrentTreatmentInput {
                            actor,
                            patient: target,
                            dose: used,
                            input: TreatmentInput {
                                connection: context.connection,
                                generation: session.control_generation(),
                                round: context.round,
                                sequence: input.sequence,
                            },
                        })
                    });
                let previous = world.remove_resource::<CurrentTreatmentInput>();
                if let Some(source) = source {
                    world.insert_resource(source);
                }
                let _ = interact_from_hand(
                    world,
                    InteractionRequest {
                        actor,
                        target,
                        kind: InteractionKind::Using { used },
                        range: RANGE,
                    },
                );
                world.remove_resource::<CurrentTreatmentInput>();
                if let Some(previous) = previous {
                    world.insert_resource(previous);
                }
            }
        });
        init.subscribe::<HealingDose, AfterInteract, _>(|world, item, event| {
            if !event.handled {
                event.handled = begin(world, item, event.request);
            }
        });
        init.subscribe::<PlayerControlled, PlayerDetached, _>(|world, body, _| {
            for actor in world.query::<PendingTreatment>().into_snapshot() {
                if let Some(pending) = world.get::<PendingTreatment>(actor)
                    && (actor == body || pending.treatment.request.target == body)
                {
                    interrupt(world, actor, pending.id);
                }
            }
        });
        init.subscribe_broadcast::<DoAfterFinished, _>(|world, event| finish(world, event));
        init.subscribe::<Vitals, VitalStateChanged, _>(|world, body, event| {
            if event.current == VitalState::Dead
                && healing_enabled(world)
                && crucible_rounds::active_preset(world) == Some("StationGrand")
                && !world.has::<MedicalObservation>(body)
                && let Some(owner) = context(world, body)
                && is_authoritative(world, &owner, body)
            {
                let _ = world.add_component(
                    body,
                    MedicalObservation {
                        round: owner.round,
                        user: owner.user,
                    },
                );
            }
        });
    }

    fn update(&mut self, world: &mut World, _dt: f32) {
        for actor in world.query::<PendingTreatment>().into_snapshot() {
            if let Some(pending) = world.get::<PendingTreatment>(actor)
                && !pending.treatment.valid(world)
            {
                interrupt(world, actor, pending.id);
            }
        }
        for body in world.query::<MedicalObservation>().into_snapshot() {
            update_medical_observation(world, body);
        }
    }
}

pub(crate) fn release_medical_observation(world: &mut World, body: EntityUid) {
    world.remove_component::<MedicalObservation>(body);
}

fn update_medical_observation(world: &mut World, body: EntityUid) {
    let Some(record) = world.get::<MedicalObservation>(body) else {
        return;
    };
    let Some(phase) = world.resource::<CurrentRoundPhase>() else {
        return;
    };
    let Some(vitals) = world.get::<Vitals>(body) else {
        world.remove_component::<MedicalObservation>(body);
        return;
    };
    if phase.round != record.round || phase.phase != RoundPhase::InRound {
        world.remove_component::<MedicalObservation>(body);
        return;
    }
    if temporary_observation_is_reserved(world, body) {
        if vitals.state() != VitalState::Dead
            && let Some(observer) = temporary_observer_for_body(world, body)
            && observer.user == record.user
            && return_from_observation(world, &observer, body).is_ok()
        {
            world.remove_component::<MedicalObservation>(body);
        }
        return;
    }
    if vitals.state() != VitalState::Dead {
        world.remove_component::<MedicalObservation>(body);
        return;
    }
    if let Some(owner) = context(world, body)
        && owner.user == record.user
        && is_authoritative(world, &owner, body)
        && begin_temporary_observation(world, &owner, body).is_err()
    {
        world.remove_component::<MedicalObservation>(body);
    }
}

impl Treatment {
    fn capture(world: &World, item: EntityUid, request: InteractionRequest) -> Option<Self> {
        let dose = world.get::<HealingDose>(item)?.clone();
        let actor = context(world, request.actor)?;
        let patient = context(world, request.target).or_else(|| {
            if matches!(dose.effect, TreatmentEffect::Defibrillation) {
                temporary_observer_for_body(world, request.target)
            } else {
                None
            }
        })?;
        let players = world.resource::<Players>()?;
        let actor_generation = players.session(&actor.user)?.control_generation();
        let patient_generation = players.session(&patient.user)?.control_generation();
        let held = world.get::<Item>(item)?;
        let treatment = Self {
            request,
            actor,
            patient,
            actor_generation,
            patient_generation,
            item,
            slot: item_location(world, item)?.clone(),
            identity: held.identity(),
            revision: held.location_revision(),
            dose,
        };
        treatment.valid(world).then_some(treatment)
    }

    fn controls_current(&self, world: &World) -> bool {
        let Some(players) = world.resource::<Players>() else {
            return false;
        };
        self.actor_current(world)
            && (is_authoritative(world, &self.patient, self.request.target)
                || matches!(self.dose.effect, TreatmentEffect::Defibrillation)
                    && observed_body_is_current(world, &self.patient, self.request.target))
            && players
                .session(&self.patient.user)
                .is_some_and(|session| session.control_generation() == self.patient_generation)
    }

    fn actor_current(&self, world: &World) -> bool {
        is_authoritative(world, &self.actor, self.request.actor)
            && world
                .resource::<Players>()
                .and_then(|players| players.session(&self.actor.user))
                .is_some_and(|session| session.control_generation() == self.actor_generation)
    }

    fn restored_patient_current(&self, world: &World) -> bool {
        matches!(self.dose.effect, TreatmentEffect::Defibrillation)
            && self.actor_current(world)
            && is_authoritative(world, &self.patient, self.request.target)
    }

    fn valid(&self, world: &World) -> bool {
        let InteractionRequest { actor, target, .. } = self.request;
        actor != target
            && healing_enabled(world)
            && world.resource::<CurrentRoundPhase>().is_some_and(|phase| {
                phase.phase == RoundPhase::InRound
                    && phase.round == self.actor.round
                    && phase.round == self.patient.round
            })
            && self.controls_current(world)
            && self.dose.has_effect(world, target).is_some()
            && check_reach(world, self.request).is_ok()
            && active_hand_item(world, actor) == Ok(Some(self.item))
            && item_location(world, self.item) == Some(&self.slot)
            && world.get::<Item>(self.item).is_some_and(|item| {
                item.identity() == self.identity && item.location_revision() == self.revision
            })
            && world.get::<HealingDose>(self.item) == Some(&self.dose)
            && world.get::<Stack>(self.item).is_some_and(|stack| {
                stack.kind() == self.dose.stack_kind()
                    && stack.count() == 1
                    && stack.capacity() == 1
            })
    }
}

fn context(world: &World, body: EntityUid) -> Option<AdmissionContext> {
    let players = world.resource::<Players>()?;
    let user = players.user_of(body)?;
    AdmissionContext::capture(world, user, players.session(user)?.connection()).ok()
}

fn begin(world: &mut World, item: EntityUid, request: InteractionRequest) -> bool {
    let request = InteractionRequest {
        range: RANGE,
        ..request
    };
    if !matches!(request.kind, InteractionKind::Using { used } if used == item)
        || world.has::<PendingTreatment>(request.actor)
    {
        return false;
    }
    let Some(treatment) = Treatment::capture(world, item, request) else {
        return false;
    };
    let source = world
        .resource::<CurrentTreatmentInput>()
        .filter(|source| {
            source.actor == request.actor && source.patient == request.target && source.dose == item
        })
        .map(|source| source.input);
    let requires_binding = world
        .resource::<HealingPolicy>()
        .is_some_and(|policy| policy.require_bound_input)
        || !matches!(&treatment.dose.effect, TreatmentEffect::BruisePack(_));
    if requires_binding && source.is_none() {
        return false;
    }
    if treatment.dose.has_effect(world, request.target) == Some(false) {
        let message = match &treatment.dose.effect {
            TreatmentEffect::BruisePack(_) => "There are no injuries this pack can treat.",
            TreatmentEffect::BurnDressing(_) => "There are no burns this dressing can treat.",
            TreatmentEffect::Blood(BloodTreatment::Stabilize) => "The patient is not bleeding.",
            TreatmentEffect::Blood(BloodTreatment::Replenish(_)) => {
                "The patient does not need blood."
            }
            TreatmentEffect::Epinephrine => "The patient cannot benefit from epinephrine.",
            TreatmentEffect::Defibrillation => "The patient is not eligible for defibrillation.",
        };
        feedback(world, &treatment.actor.user, message);
        return true;
    }
    let Some(duration) = world
        .resource::<SimTime>()
        .and_then(|clock| {
            clock
                .tick_rate()
                .checked_mul(treatment.dose.duration_seconds.get())
        })
        .and_then(NonZeroU32::new)
    else {
        return false;
    };
    let Ok(id) = start_do_after(world, request, duration, MOVEMENT_LIMIT) else {
        return false;
    };
    if !treatment.valid(world)
        || world
            .add_component(
                request.actor,
                PendingTreatment {
                    id,
                    treatment,
                    source,
                },
            )
            .is_err()
    {
        cancel_do_after(world, request.actor, id);
        return false;
    }
    if world
        .get::<HealingDose>(item)
        .is_some_and(|dose| dose.stack_kind() == BRUISE_PACK_STACK)
    {
        tracing::info!(
            target: "ext_station",
            actor = ?world.net_entity(request.actor),
            patient = ?world.net_entity(request.target),
            dose = ?world.net_entity(item),
            action = id.raw(),
            tick = ?world.current_tick(),
            "Station bruise-pack treatment started"
        );
    }
    true
}

fn interrupt(world: &mut World, actor: EntityUid, id: DoAfterId) {
    if !cancel_do_after(world, actor, id) {
        world.remove_component::<PendingTreatment>(actor);
    }
}

enum TreatmentApplied {
    Damage(DamageChanged),
    Defibrillation,
    Blood {
        treatment: BloodTreatment,
        amount: u32,
    },
}

fn commit_treatment(world: &mut World, treatment: &Treatment) -> Option<TreatmentApplied> {
    let target = treatment.request.target;
    let withdrawal = StackWithdrawal {
        source: treatment.item,
        location: &treatment.slot,
        location_revision: treatment.revision,
        kind: treatment.dose.stack_kind(),
        amount: NonZeroU32::MIN,
    };
    let change = match &treatment.dose.effect {
        TreatmentEffect::BruisePack(change) => change.clone(),
        TreatmentEffect::BurnDressing(amount) => {
            let catalog = world.resource::<DamageCatalog>()?;
            let mut change = DamageSpecifier::default();
            for kind in catalog.types_in_group(BURN_GROUP)? {
                change.set(kind, *amount);
            }
            change
        }
        TreatmentEffect::Blood(effect) => {
            let amount = treat_blood_consuming_stack(world, target, *effect, withdrawal)?;
            return (amount > 0).then_some(TreatmentApplied::Blood {
                treatment: *effect,
                amount,
            });
        }
        TreatmentEffect::Epinephrine => {
            let mut change = DamageSpecifier::default();
            change.set(ASPHYXIATION, EPINEPHRINE_RECOVERY);
            change
        }
        TreatmentEffect::Defibrillation => {
            return revive_consuming_stack(world, target, withdrawal)
                .then_some(TreatmentApplied::Defibrillation);
        }
    };
    heal_consuming_stack(world, target, change, withdrawal, |world| {
        treatment.valid(world)
            && (!matches!(treatment.dose.effect, TreatmentEffect::Epinephrine)
                || treatment.dose.has_effect(world, target) == Some(true))
    })
    .map(TreatmentApplied::Damage)
}

fn finish(world: &mut World, event: &DoAfterFinished) {
    let actor = event.request.actor;
    let Some(pending) = world
        .get::<PendingTreatment>(actor)
        .filter(|pending| pending.id == event.id && pending.treatment.request == event.request)
    else {
        return;
    };
    if !world.get::<DoAfterProgress>(actor).is_some_and(|progress| {
        progress.id == event.id
            && progress.request == event.request
            && progress.outcome == Some((event.tick, event.outcome))
    }) {
        return;
    }

    let treatment = pending.treatment.clone();
    world.remove_component::<PendingTreatment>(actor);
    let result = match event.outcome {
        DoAfterOutcome::Completed if treatment.valid(world) => commit_treatment(world, &treatment),
        _ => None,
    };
    if let Some(applied) = result {
        let commit = CommittedTreatment {
            id: event.id,
            request: treatment.request,
            dose_revision: treatment.revision,
            round: treatment.actor.round,
        };
        if let Some(previous) = world.get_mut::<CommittedTreatment>(actor) {
            *previous = commit;
        } else {
            // Fail closed: an unavailable marker cannot report a successful receipt.
            let _ = world.add_component(actor, commit);
        }
        let message = match applied {
            TreatmentApplied::Damage(change) => {
                let (log, feedback) = match treatment.dose.effect {
                    TreatmentEffect::BurnDressing(_) => (
                        "Station burn-dressing treatment committed",
                        "You apply the burn dressing.",
                    ),
                    TreatmentEffect::Epinephrine => (
                        "Station epinephrine treatment committed",
                        "You administer epinephrine.",
                    ),
                    _ => (
                        "Station bruise-pack treatment committed",
                        "You apply the bruise pack.",
                    ),
                };
                tracing::info!(
                    target: "ext_station",
                    actor = ?world.net_entity(actor),
                    patient = ?world.net_entity(event.request.target),
                    dose = ?world.net_entity(treatment.item),
                    change = ?change.applied(),
                    total = change.total().raw(),
                    action = event.id.raw(),
                    tick = ?event.tick,
                    "{log}"
                );
                feedback
            }
            TreatmentApplied::Defibrillation => {
                tracing::info!(
                    target: "ext_station",
                    actor = ?world.net_entity(actor),
                    patient = ?world.net_entity(event.request.target),
                    device = ?world.net_entity(treatment.item),
                    action = event.id.raw(),
                    tick = ?event.tick,
                    "Station defibrillation committed"
                );
                "You revive the patient."
            }
            TreatmentApplied::Blood {
                treatment: effect,
                amount,
            } => {
                tracing::info!(
                    target: "ext_station",
                    actor = ?world.net_entity(actor),
                    patient = ?world.net_entity(event.request.target),
                    ?effect, amount,
                    action = event.id.raw(),
                    tick = ?event.tick,
                    "Station blood treatment committed"
                );
                match effect {
                    BloodTreatment::Stabilize => "You stop the bleeding with gauze.",
                    BloodTreatment::Replenish(_) => "You replenish the patient's blood.",
                }
            }
        };
        if !matches!(treatment.dose.effect, TreatmentEffect::Defibrillation)
            && world.get::<Stack>(treatment.item).is_some_and(|stack| {
                stack.kind() == treatment.dose.stack_kind()
                    && stack.count() == 0
                    && stack.capacity() == 1
            })
        {
            world.queue_delete(treatment.item);
        }
        if treatment.controls_current(world) {
            feedback(world, &treatment.actor.user, message);
        }
    } else {
        if event.outcome == DoAfterOutcome::Completed
            && let Some(progress) = world.get_mut::<DoAfterProgress>(actor)
            && progress.id == event.id
        {
            progress.outcome = Some((
                event.tick,
                DoAfterOutcome::Interrupted(DoAfterInterruption::Cancelled),
            ));
            world.dirty::<DoAfterProgress>(actor);
        }
        let message = match &treatment.dose.effect {
            TreatmentEffect::BruisePack(_) => {
                "Station bruise-pack treatment finished without consumption"
            }
            TreatmentEffect::BurnDressing(_) => {
                "Station burn-dressing treatment finished without consumption"
            }
            TreatmentEffect::Blood(_) => "Station blood treatment finished without consumption",
            TreatmentEffect::Epinephrine | TreatmentEffect::Defibrillation => {
                "Station resuscitation finished without consumption"
            }
        };
        tracing::info!(
            target: "ext_station",
            actor = ?world.net_entity(actor),
            patient = ?world.net_entity(event.request.target),
            dose = ?world.net_entity(treatment.item),
            action = event.id.raw(),
            outcome = ?event.outcome,
            tick = ?event.tick,
            "{message}"
        );
    }
}

fn feedback(world: &mut World, user: &NetUserId, text: &'static str) {
    send_network_event(
        world,
        EventTarget::Player(user.clone()),
        INTERACTION_FEEDBACK,
        NeutralValue::str(text),
    );
}

fn prototype(data: &ComponentData<'_>) -> Result<HealingDose, FieldError> {
    let field_error = |field: &str, message: &str| FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|value| value.pos),
        message: message.to_owned(),
    };
    let duration_seconds = data
        .int("durationSeconds")?
        .and_then(|value| u32::try_from(value).ok())
        .and_then(NonZeroU32::new)
        .ok_or_else(|| field_error("durationSeconds", "specify a positive duration in seconds"))?;
    if let Some(kind) = data.string("resuscitationEffect")? {
        if [
            "amount",
            "types",
            "damageGroup",
            "bloodEffect",
            "bloodVolume",
        ]
        .iter()
        .any(|field| data.get(field).is_some())
        {
            return Err(field_error(
                "resuscitationEffect",
                "a resuscitation item cannot be combined with other healing effects",
            ));
        }
        let effect = match kind.as_str() {
            "epinephrine" => TreatmentEffect::Epinephrine,
            "defibrillation" => TreatmentEffect::Defibrillation,
            _ => {
                return Err(field_error(
                    "resuscitationEffect",
                    "specify epinephrine or defibrillation",
                ));
            }
        };
        return Ok(HealingDose {
            effect,
            duration_seconds,
        });
    }
    if let Some(kind) = data.string("bloodEffect")? {
        if data.get("amount").is_some()
            || data.get("types").is_some()
            || data.get("damageGroup").is_some()
        {
            return Err(field_error(
                "bloodEffect",
                "cannot be combined with damage healing",
            ));
        }
        let volume = data.int("bloodVolume")?;
        let effect = match (kind.as_str(), volume) {
            ("stabilize", None) => BloodTreatment::Stabilize,
            ("replenish", Some(raw)) => {
                let volume = u32::try_from(raw)
                    .ok()
                    .and_then(NonZeroU32::new)
                    .ok_or_else(|| field_error("bloodVolume", "specify a positive game volume"))?;
                BloodTreatment::Replenish(volume.get())
            }
            _ => {
                return Err(field_error(
                    "bloodEffect",
                    "specify stabilize or replenish with a volume",
                ));
            }
        };
        return Ok(HealingDose {
            effect: TreatmentEffect::Blood(effect),
            duration_seconds,
        });
    }
    if data.get("bloodVolume").is_some() {
        return Err(field_error(
            "bloodVolume",
            "the volume applies only to replenishing",
        ));
    }
    let amount = read_healing_amount(data)?;
    if let Some(group) = data.string("damageGroup")? {
        if group != BURN_GROUP || data.get("types").is_some() {
            return Err(field_error(
                "damageGroup",
                "a bandage uses the Burn group without a separate list of types",
            ));
        }
        return Ok(HealingDose {
            effect: TreatmentEffect::BurnDressing(amount),
            duration_seconds,
        });
    }
    let change = read_healing_damage(data, amount)?;
    Ok(HealingDose {
        effect: TreatmentEffect::BruisePack(change),
        duration_seconds,
    })
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>, policy: HealingPolicy) {
    ctx.resource(policy)
        .component(
            ComponentSpec::<HealingDose>::new("StationHealingDose")
                .field("amount", FieldType::Int)
                .field("durationSeconds", FieldType::Int)
                .field("bloodEffect", FieldType::String)
                .field("bloodVolume", FieldType::Int)
                .field("resuscitationEffect", FieldType::String)
                .field(
                    "damageGroup",
                    FieldType::Prototype(DAMAGE_GROUP_KIND.to_owned()),
                )
                .field(
                    "types",
                    FieldType::List(Box::new(FieldType::Prototype(DAMAGE_TYPE_KIND.to_owned()))),
                )
                .from_prototype(prototype),
        )
        .component(ComponentSpec::<PendingTreatment>::new(
            "StationPendingTreatment",
        ))
        .component(ComponentSpec::<CommittedTreatment>::new(
            "StationCommittedTreatment",
        ))
        .system(HealingSystem);
}
