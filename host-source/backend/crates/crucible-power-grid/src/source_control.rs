//! Bound, empty-hand toggles for explicitly selected metered equipment.

use crucible_access::check_worn_access;
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_map::{Map, Transform};
use crucible_replication::{ButtonState, InputCommandReceived};
use crucible_roles::bound_input_owner;

use crate::{MeteredPowerSource, metered_source_connected};

fn source_at_control(
    world: &World,
    request: InteractionRequest,
    prototype: &str,
) -> Option<MeteredPowerSource> {
    if world.terminating_or_deleted(request.target)
        || world.entity_meta(request.target)?.prototype() != Some(prototype)
        || !metered_source_connected(world, request.target)
        || active_hand_item(world, request.actor) != Ok(None)
        || !check_worn_access(world, request.actor, request.target)
        || check_reach(world, request).is_err()
    {
        return None;
    }
    let pose = world.get::<Transform>(request.target)?;
    if world.get::<Map>(pose.map_uid()?)?.paused()
        || world.get::<Transform>(request.actor)?.grid_uid()? != pose.grid_uid()?
    {
        return None;
    }
    let meter = *world.get::<MeteredPowerSource>(request.target)?;
    (meter.enabled() || meter.reserve() > 0).then_some(meter)
}

fn operate(
    world: &mut World,
    actor: EntityUid,
    input: &InputCommandReceived,
    policy: SourceControl,
) -> Option<()> {
    let target = world.entity_by_net(input.target?)?;
    if world.entity_meta(target)?.prototype() != Some(policy.prototype)
        || !world
            .current_tick()
            .0
            .checked_sub(input.client_tick.0)
            .is_some_and(|age| age <= policy.max_input_age)
    {
        return None;
    }
    let origin = input.origin?;
    let user = bound_input_owner(world, actor, origin)?.clone();
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: policy.range,
    };
    let meter = source_at_control(world, request, policy.prototype)?;
    check_hand_interaction(world, request).ok()?;
    if bound_input_owner(world, actor, origin) != Some(&user)
        || source_at_control(world, request, policy.prototype) != Some(meter)
    {
        return None;
    }
    world
        .get_mut::<MeteredPowerSource>(target)?
        .set_enabled(!meter.enabled());
    world.dirty::<MeteredPowerSource>(target);
    Some(())
}

/// Switches an authored metered source of `prototype` on or off the way `Use` with an empty hand
/// does, for a controller that bound the user itself, such as the engine console window. False
/// when the actor may not switch it from where they stand.
pub fn switch_metered_source(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
    prototype: &str,
    range: f32,
) -> bool {
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range,
    };
    let Some(meter) = source_at_control(world, request, prototype) else {
        return false;
    };
    if check_hand_interaction(world, request).is_err()
        || source_at_control(world, request, prototype) != Some(meter)
    {
        return false;
    }
    let Some(source) = world.get_mut::<MeteredPowerSource>(target) else {
        return false;
    };
    source.set_enabled(!meter.enabled());
    world.dirty::<MeteredPowerSource>(target);
    true
}

/// Whether the actor could switch the metered source now, without doing it.
pub fn may_switch_metered_source(
    world: &World,
    actor: EntityUid,
    target: EntityUid,
    prototype: &str,
    range: f32,
) -> bool {
    source_at_control(
        world,
        InteractionRequest {
            actor,
            target,
            kind: InteractionKind::Hand,
            range,
        },
        prototype,
    )
    .is_some()
}

#[derive(Clone, Copy)]
struct SourceControl {
    prototype: &'static str,
    range: f32,
    max_input_age: u32,
}

impl System for SourceControl {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        let policy = *self;
        init.subscribe::<Hands, InputCommandReceived, _>(move |world, actor, input| {
            if input.function.as_ref() == "Use" && input.state == ButtonState::Down {
                let _ = operate(world, actor, input, policy);
            }
        });
    }
}

/// Enables authenticated on/off control for one authored metered source prototype.
pub fn register_source_control(
    ctx: &mut RegisterContext<'_>,
    prototype: &'static str,
    range: f32,
    max_input_age: u32,
) {
    ctx.system(SourceControl {
        prototype,
        range,
        max_input_age,
    });
}
