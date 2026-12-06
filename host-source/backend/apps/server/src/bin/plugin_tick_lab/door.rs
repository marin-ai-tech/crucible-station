use crucible_access::{
    AccessDoor, PoweredDoor, door_service_action, door_welded, register_door_service,
    register_powered_door, subscribe_powered_door_inputs, subscribe_powered_door_limits,
    toggle_powered_door, update_powered_doors,
};
use crucible_crafting::TOOL_QUALITY_KIND;
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::{RegisterContext, ServerRuntime};
use crucible_interaction::{
    InteractHand, InteractUsing, InteractionKind, InteractionRequest, interact_from_hand,
};
use crucible_players::{NetUserId, Players};
use crucible_power_grid::{FixedPowerSource, door_wiring::reserves_wire_tool};

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    register_powered_door(ctx, "StationAirlock");
    register_door_service(ctx, "StationDoorService", TOOL_QUALITY_KIND);
    ctx.system(InstalledDoor);
}

struct InstalledDoor;

impl System for InstalledDoor {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        subscribe_powered_door_limits(init, door_welded);
        subscribe_powered_door_inputs(init, reserves_tool);
        init.subscribe::<PoweredDoor, InteractHand, _>(|world, _, event| {
            if !event.handled {
                event.handled = toggle_powered_door(world, event.request).is_some();
            }
        });
        init.subscribe::<PoweredDoor, InteractUsing, _>(|world, target, event| {
            if !event.handled {
                event.handled = matches!(event.request.kind, InteractionKind::Using { used }
                    if reserves_tool(world, target, Some(used)))
                    || toggle_powered_door(world, event.request).is_some();
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        update_powered_doors(world);
    }
}

fn reserves_tool(world: &World, target: EntityUid, held: Option<EntityUid>) -> bool {
    reserves_wire_tool(world, target, held)
        || held.is_some_and(|tool| door_service_action(world, target, tool).is_some())
}

pub(crate) fn verify_fixture(runtime: &mut ServerRuntime) -> bool {
    let Some(feeder) = find(runtime.world(), "LabDoorFeeder") else {
        return true;
    };
    verify_transitions(runtime, feeder).is_some()
}

fn verify_transitions(runtime: &mut ServerRuntime, feeder: EntityUid) -> Option<()> {
    let world = runtime.world_mut();
    let door = find(world, "Airlock")?;
    let players = world.resource::<Players>()?;
    let denied = players
        .session(&NetUserId::new("signed-map-player-2"))?
        .entity()?;
    let permitted = players
        .session(&NetUserId::new("signed-map-player-1"))?
        .entity()?;
    let supply = world.get::<FixedPowerSource>(feeder)?.available;

    use_door(world, denied, door)?;
    (!world.get::<AccessDoor>(door)?.is_open() && world.get::<PoweredDoor>(door)?.denying())
        .then_some(())?;
    world.get_mut::<FixedPowerSource>(feeder)?.available = 0;
    runtime.tick();
    let world = runtime.world_mut();
    (!world.get::<PoweredDoor>(door)?.powered()).then_some(())?;
    use_door(world, permitted, door)?;
    (!world.get::<AccessDoor>(door)?.is_open()).then_some(())?;
    world.get_mut::<FixedPowerSource>(feeder)?.available = supply;
    runtime.tick();
    let world = runtime.world_mut();
    use_door(world, permitted, door)?;
    (world.get::<AccessDoor>(door)?.is_open() && !world.get::<PoweredDoor>(door)?.denying())
        .then_some(())?;
    runtime.run_ticks(151);
    (!runtime.world().get::<AccessDoor>(door)?.is_open()).then_some(())
}

fn use_door(world: &mut World, actor: EntityUid, door: EntityUid) -> Option<()> {
    interact_from_hand(
        world,
        InteractionRequest {
            actor,
            target: door,
            kind: InteractionKind::Hand,
            range: 2.0,
        },
    )
    .ok()?
    .then_some(())
}

fn find(world: &World, prototype: &str) -> Option<EntityUid> {
    world.entities().into_iter().find(|&uid| {
        !world.terminating_or_deleted(uid)
            && world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(prototype)
    })
}
