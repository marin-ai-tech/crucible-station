use super::{queue_bound_use, timed_use};
use crucible_combat::{MeleeKind, MeleeReaction, melee_profile_of};
use crucible_ecs::{EntityUid, World};
use crucible_ext::{RegisterContext, ServerRuntime};
use crucible_interaction::{
    InteractionKind, InteractionRequest, active_hand_item, interact_from_hand, release_held_at,
};
use crucible_map::{Transform, Vec2};
use crucible_players::{NetUserId, Players};
use crucible_power_grid::{
    GridPanelAction, PowerRelay, grid_panel_action, is_load_powered,
    register_grid_panel_input_with, register_grid_service_panel, register_sector_panel_service,
};

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    register_grid_service_panel(ctx, "StationGridServicePanel");
    register_sector_panel_service(ctx, "StationPanelService");
    register_grid_panel_input_with(ctx, 1.5, timed_use::feedback);
}

pub(crate) fn verify_fixture(runtime: &mut ServerRuntime) -> bool {
    let Some(load) = find(runtime.world(), "LabApcLoad") else {
        return true;
    };
    verify_breaker_cycle(runtime, load).is_some()
}

fn verify_breaker_cycle(runtime: &mut ServerRuntime, load: EntityUid) -> Option<()> {
    let operator = NetUserId::new("signed-map-player-1");
    let visitor = NetUserId::new("signed-map-player-2");
    let world = runtime.world();
    let panel = find(world, "APCBasic")?;
    let actor = world.resource::<Players>()?.session(&operator)?.entity()?;
    let tool = active_hand_item(world, actor).ok()??;
    (is_load_powered(world, load) && world.get::<PowerRelay>(panel)?.closed).then_some(())?;
    queue_bound_use(runtime, &operator, panel, 1)?;
    runtime.run_ticks(32);
    let world = runtime.world_mut();
    matches!(
        grid_panel_action(world, panel, None),
        Some((GridPanelAction::Breaker { was_closed: true }, _))
    )
    .then_some(())?;
    let pose = world.get::<Transform>(actor)?;
    let grid = pose.grid_uid()?;
    let at = pose.local_position() + Vec2::new(-0.5, 0.0);
    release_held_at(world, actor, tool, grid, at).then_some(())?;

    queue_bound_use(runtime, &visitor, panel, 1)?;
    runtime.run_ticks(17);
    let world = runtime.world();
    (is_load_powered(world, load) && world.get::<PowerRelay>(panel)?.closed).then_some(())?;

    queue_bound_use(runtime, &operator, panel, 2)?;
    runtime.run_ticks(17);
    let world = runtime.world();
    (!is_load_powered(world, load) && !world.get::<PowerRelay>(panel)?.closed).then_some(())?;

    repair_relay(runtime, &operator, actor, panel, load)?;
    queue_bound_use(runtime, &operator, panel, 4)?;
    runtime.run_ticks(17);
    let world = runtime.world();
    (is_load_powered(world, load) && world.get::<PowerRelay>(panel)?.closed).then_some(())
}

fn repair_relay(
    runtime: &mut ServerRuntime,
    operator: &NetUserId,
    actor: EntityUid,
    panel: EntityUid,
    load: EntityUid,
) -> Option<()> {
    let world = runtime.world_mut();
    let wrench = find(world, "Wrench")?;
    world.get::<MeleeReaction>(wrench)?;
    melee_profile_of(world, wrench, MeleeKind::Light)?;
    melee_profile_of(world, wrench, MeleeKind::Heavy)?;
    // Start this part of the fixture with a failed relay after opening the breaker.
    world.get_mut::<PowerRelay>(panel)?.intact = false;
    interact_from_hand(
        world,
        InteractionRequest {
            actor,
            target: wrench,
            kind: InteractionKind::Hand,
            range: 2.0,
        },
    )
    .ok()?
    .then_some(())?;
    (active_hand_item(world, actor).ok()?? == wrench).then_some(())?;
    let (GridPanelAction::Repair, ticks) = grid_panel_action(world, panel, Some(wrench))? else {
        return None;
    };
    queue_bound_use(runtime, operator, panel, 3)?;
    runtime.run_ticks(ticks.checked_sub(1)?);
    (!runtime.world().get::<PowerRelay>(panel)?.intact).then_some(())?;
    runtime.run_ticks(3);
    let world = runtime.world_mut();
    let relay = world.get::<PowerRelay>(panel)?;
    (relay.intact && !relay.closed && !is_load_powered(world, load)).then_some(())?;
    let pose = world.get::<Transform>(actor)?;
    let grid = pose.grid_uid()?;
    let at = pose.local_position() + Vec2::new(-0.5, 0.0);
    release_held_at(world, actor, wrench, grid, at).then_some(())
}

fn find(world: &World, prototype: &str) -> Option<EntityUid> {
    world.entities().into_iter().find(|&uid| {
        !world.terminating_or_deleted(uid)
            && world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(prototype)
    })
}
