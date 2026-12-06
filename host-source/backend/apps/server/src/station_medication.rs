//! Applied medication and the Station treatment receipt.

use crucible_damage::{DamageAmount, DamageOutcome, DamageSpecifier, apply_damage};
use crucible_ecs::{Component, EntityUid, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::INTERACTION_FEEDBACK;
use crucible_players::Players;
use crucible_replication::{EventTarget, NeutralValue, send_network_event};

/// One completed application and its actual effect in hundredths of a point.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Treatment {
    pub substance: String,
    pub damage_type: String,
    pub processed: u32,
    pub healed: i32,
    pub tick: Tick,
}

/// Completed medication applications on this body.
#[derive(Default)]
struct TreatmentLog(Vec<Treatment>);

impl Component for TreatmentLog {}

/// Medication applied to this body during the current round.
pub fn treatments(world: &World, body: EntityUid) -> Vec<Treatment> {
    world
        .get::<TreatmentLog>(body)
        .map(|log| log.0.clone())
        .unwrap_or_default()
}

pub(crate) fn apply_metabolized_medicine(
    world: &mut World,
    actor: EntityUid,
    substance: &str,
    damage_type: &str,
    processed: u32,
    tick: Tick,
) {
    let mut change = DamageSpecifier::default();
    change.set(
        damage_type,
        DamageAmount::from_raw(-(processed.min(i32::MAX as u32) as i32)),
    );
    let healed = match apply_damage(world, actor, change) {
        Ok(DamageOutcome::Changed(change)) => -change.applied().amount(damage_type).raw(),
        Ok(_) => 0,
        Err(error) => {
            tracing::warn!(target: "ext_station", ?actor, %error, "the medication was not applied");
            return;
        }
    };
    let treatment = Treatment {
        substance: substance.to_owned(),
        damage_type: damage_type.to_owned(),
        processed,
        healed,
        tick,
    };
    tracing::info!(target: "ext_station", actor = ?world.net_entity(actor),
        substance, damage = damage_type, processed, healed, tick = tick.0, "Station medicine applied");
    if !world.has::<TreatmentLog>(actor)
        && world.add_component(actor, TreatmentLog::default()).is_err()
    {
        return;
    }
    if let Some(log) = world.get_mut::<TreatmentLog>(actor) {
        log.0.push(treatment);
    }
    if healed > 0 {
        let user = world
            .resource::<Players>()
            .and_then(|players| players.user_of(actor))
            .cloned();
        if let Some(user) = user {
            send_network_event(
                world,
                EventTarget::Player(user),
                INTERACTION_FEEDBACK,
                NeutralValue::str("The medicine eases your wounds."),
            );
        }
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<TreatmentLog>::new("StationTreatmentLog"));
}
