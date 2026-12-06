use std::num::NonZeroU32;

use crucible_damage::{
    DAMAGE_TYPE_KIND, DamageAmount, DamageOutcome, DamageSpecifier, Damageable, apply_damage,
    has_treatable_damage, heal_consuming_stack, read_healing_amount, read_healing_damage,
};
use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::{ComponentSpec, FieldError, RegisterContext, ServerRuntime};
use crucible_interaction::{
    DoAfterOutcome, DoAfterProgress, InteractionKind, InteractionRequest, active_hand_item,
    release_held_at,
};
use crucible_items::{Item, Stack, StackWithdrawal, item_location};
use crucible_loop::SimTime;
use crucible_map::{Transform, Vec2};
use crucible_players::{NetUserId, Players};
use crucible_proto::FieldType;

use super::{queue_bound_use, timed_use::pick_up};

pub(super) const MOVEMENT_LIMIT: f32 = 0.30;
const STACK_KIND: &str = "StationBruisePack";

struct BruisePack {
    change: DamageSpecifier,
    seconds: NonZeroU32,
}

impl Component for BruisePack {}

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<BruisePack>::new("LabHealingDose")
            .field("amount", FieldType::Int)
            .field("durationSeconds", FieldType::Int)
            .field(
                "types",
                FieldType::List(Box::new(FieldType::Prototype(DAMAGE_TYPE_KIND.to_owned()))),
            )
            .from_prototype(|data| {
                let change = read_healing_damage(data, read_healing_amount(data)?)?;
                let seconds = data
                    .int("durationSeconds")?
                    .and_then(|value| u32::try_from(value).ok())
                    .and_then(NonZeroU32::new)
                    .ok_or_else(|| FieldError {
                        component: data.component().to_owned(),
                        field: "durationSeconds".to_owned(),
                        pos: data.get("durationSeconds").map(|entry| entry.pos),
                        message: "expected a positive duration in seconds".to_owned(),
                    })?;
                Ok(BruisePack { change, seconds })
            }),
    );
}

pub(super) fn treatment(world: &World, request: InteractionRequest) -> Option<(EntityUid, u32)> {
    let InteractionKind::Using { used } = request.kind else {
        return None;
    };
    (request.actor != request.target).then_some(())?;
    let profile = world.get::<BruisePack>(used)?;
    let stack = world.get::<Stack>(used)?;
    (stack.kind() == STACK_KIND && stack.count() == 1 && stack.capacity() == 1).then_some(())?;
    has_treatable_damage(world, request.target, &profile.change)?.then_some(())?;
    let ticks = world
        .resource::<SimTime>()?
        .tick_rate()
        .checked_mul(profile.seconds.get())?;
    Some((used, ticks))
}

pub(super) fn apply(
    world: &mut World,
    target: EntityUid,
    item: EntityUid,
    authorized: impl FnOnce(&World) -> bool,
) -> bool {
    let Some((pack, location, inventory_item)) = world
        .get::<BruisePack>(item)
        .zip(item_location(world, item))
        .zip(world.get::<Item>(item))
        .map(|((pack, location), item)| (pack, location.clone(), item))
    else {
        return false;
    };
    let change = pack.change.clone();
    let withdrawal = StackWithdrawal {
        source: item,
        location: &location,
        location_revision: inventory_item.location_revision(),
        kind: STACK_KIND,
        amount: NonZeroU32::MIN,
    };
    let committed = heal_consuming_stack(world, target, change, withdrawal, authorized).is_some();
    if committed
        && world
            .get::<Stack>(item)
            .is_some_and(|stack| stack.count() == 0)
    {
        world.queue_delete(item);
    }
    committed
}

pub(crate) fn verify_fixture(runtime: &mut ServerRuntime) -> bool {
    let world = runtime.world();
    if !world.entities().into_iter().any(|uid| {
        world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some("LabTreatmentProbe")
    }) {
        return true;
    }
    verify_treatment(runtime).is_some()
}

fn verify_treatment(runtime: &mut ServerRuntime) -> Option<()> {
    let medic = NetUserId::new("signed-map-player-1");
    let patient = NetUserId::new("signed-map-player-2");
    let world = runtime.world_mut();
    let players = world.resource::<Players>()?;
    let actor = players.session(&medic)?.entity()?;
    let target = players.session(&patient)?.entity()?;
    let pack = world.entities().into_iter().find(|&uid| {
        world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some("Brutepack1")
    })?;
    pick_up(world, actor, pack)?;

    queue_bound_use(runtime, &medic, target, 1)?;
    runtime.run_ticks(3);
    let world = runtime.world_mut();
    (world.get::<DoAfterProgress>(actor).is_none() && world.get::<Stack>(pack)?.count() == 1)
        .then_some(())?;
    let mut injury = DamageSpecifier::default();
    injury.set("Blunt", DamageAmount::from_raw(1_200));
    injury.set("LabOtherDamage", DamageAmount::from_raw(200));
    matches!(
        apply_damage(world, target, injury).ok()?,
        DamageOutcome::Changed(_)
    )
    .then_some(())?;

    queue_bound_use(runtime, &medic, target, 2)?;
    runtime.run_ticks(3);
    let world = runtime.world_mut();
    world
        .get::<DoAfterProgress>(actor)?
        .outcome
        .is_none()
        .then_some(())?;
    let pose = world.get::<Transform>(actor)?;
    let grid = pose.grid_uid()?;
    let at = pose.local_position() + Vec2::new(0.0, -1.0);
    release_held_at(world, actor, pack, grid, at).then_some(())?;
    pick_up(world, actor, pack)?;
    runtime.run_ticks(3);
    let world = runtime.world();
    matches!(
        world.get::<DoAfterProgress>(actor)?.outcome,
        Some((_, DoAfterOutcome::Interrupted(_)))
    )
    .then_some(())?;
    assert_pending_cost(world, target, pack)?;

    queue_bound_use(runtime, &medic, target, 3)?;
    runtime.run_ticks(3);
    let world = runtime.world();
    let progress = world.get::<DoAfterProgress>(actor)?;
    let ticks = world.resource::<SimTime>()?.tick_rate().checked_mul(3)?;
    (progress.outcome.is_none() && progress.deadline.0 - progress.started_at.0 == ticks)
        .then_some(())?;
    runtime.run_ticks(
        progress
            .deadline
            .0
            .checked_sub(world.current_tick().0)?
            .checked_sub(1)?,
    );
    assert_pending_cost(runtime.world(), target, pack)?;
    runtime.run_ticks(3);
    let world = runtime.world();
    let damage = world.get::<Damageable>(target)?.damage();
    (damage.amount("Blunt") == DamageAmount::from_raw(700)
        && damage.amount("LabOtherDamage") == DamageAmount::from_raw(200)
        && active_hand_item(world, actor) == Ok(None)
        && world.terminating_or_deleted(pack))
    .then_some(())
}

fn assert_pending_cost(world: &World, target: EntityUid, pack: EntityUid) -> Option<()> {
    let damage = world.get::<Damageable>(target)?.damage();
    (damage.amount("Blunt") == DamageAmount::from_raw(1_200)
        && damage.amount("LabOtherDamage") == DamageAmount::from_raw(200)
        && world.get::<Stack>(pack)?.count() == 1)
        .then_some(())
}
