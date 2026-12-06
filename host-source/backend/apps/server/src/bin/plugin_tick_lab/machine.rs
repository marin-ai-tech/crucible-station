use crucible_crafting::{
    CraftingMachine, QUEUE_RECIPE_EVENT, machine_operator_connection, register_machine_windows,
    subscribe_machine_windows, update_machine_windows,
};
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::{RegisterContext, ServerRuntime};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, interact_from_hand,
};
use crucible_players::{NetUserId, Players};
use crucible_power_grid::FixedPowerSource;
use crucible_replication::{
    ButtonState, ClientEvent, ClientEventReceived, InputCommandReceived, NeutralValue,
};

use super::station_grand_research as research;

const RANGE: f32 = 2.0;
const RECIPE: &str = "Screwdriver";

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    register_machine_windows(ctx, "StationLathe");
    ctx.system(InstalledMachine);
}

struct InstalledMachine;

impl System for InstalledMachine {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        subscribe_machine_windows(init, RANGE, |world, actor, recipe, input| {
            recipe == RECIPE
                || (recipe == research::RECIPE
                    && input
                        .origin
                        .and_then(|origin| crucible_roles::bound_input_owner(world, actor, origin))
                        .is_some())
        });
        research::subscribe(init);
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.state != ButtonState::Down
                || input.function.as_ref() != "Use"
                || machine_operator_connection(world, actor).is_none()
            {
                return;
            }
            let Some(target) = input.target.and_then(|net| world.entity_by_net(net)) else {
                return;
            };
            if !research::use_console(world, actor, target, input, RANGE)
                && research::is_fabricator(world, target)
                && let Ok(held) = active_hand_item(world, actor)
            {
                let kind = held.map_or(InteractionKind::Hand, |used| InteractionKind::Using {
                    used,
                });
                let _ = use_target(world, actor, target, kind);
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        update_machine_windows(world, RANGE);
    }
}

pub(crate) fn verify_fixture(runtime: &mut ServerRuntime) -> bool {
    let Some(feeder) = find(runtime.world(), "LabLatheFeeder") else {
        return true;
    };
    run_order_fixture(runtime, feeder).is_some()
}

fn run_order_fixture(runtime: &mut ServerRuntime, feeder: EntityUid) -> Option<()> {
    let world = runtime.world_mut();
    let session = world
        .resource::<Players>()?
        .session(&NetUserId::new("signed-map-player-1"))?;
    let actor = session.entity()?;
    let connection = session.connection().0;
    let machine = find(world, "Autolathe")?;
    let feed = world.get::<FixedPowerSource>(feeder)?.available;
    for prototype in ["SheetSteel10", "SheetPlastic1"] {
        let stock = find(world, prototype)?;
        use_target(world, actor, stock, InteractionKind::Hand)?;
        (active_hand_item(world, actor) == Ok(Some(stock))).then_some(())?;
        use_target(
            world,
            actor,
            machine,
            InteractionKind::Using { used: stock },
        )?;
        (active_hand_item(world, actor) == Ok(None)).then_some(())?;
    }
    let before = world.get::<CraftingMachine>(machine)?.available().clone();
    queue_screwdriver(world, actor, machine, connection)?;
    world.get_mut::<FixedPowerSource>(feeder)?.available = 0;
    runtime.tick();
    let world = runtime.world_mut();
    let state = world.get::<CraftingMachine>(machine)?;
    (!state.enabled() && state.active().is_none() && state.available() == &before).then_some(())?;
    world.get_mut::<FixedPowerSource>(feeder)?.available = feed;
    runtime.tick();
    queue_screwdriver(runtime.world_mut(), actor, machine, connection)?;
    runtime.run_ticks(61);
    let world = runtime.world();
    let machine_state = world.get::<CraftingMachine>(machine)?;
    (find(world, RECIPE).is_some()
        && machine_state.active().is_none()
        && machine_state.available().get("Steel") == Some(&800)
        && machine_state.available().get("Plastic") == Some(&50))
    .then_some(())
}

fn queue_screwdriver(
    world: &mut World,
    actor: EntityUid,
    machine: EntityUid,
    connection: u64,
) -> Option<()> {
    use_target(world, actor, machine, InteractionKind::Hand)?;
    let actor_net = world.net_entity(actor)?;
    let machine_net = world.net_entity(machine)?;
    let source_tick = u64::from(world.current_tick().0);
    world.raise(
        actor,
        &mut ClientEventReceived {
            context_handled: false,
            origin: None,
            event: ClientEvent {
                name: QUEUE_RECIPE_EVENT.into(),
                value: NeutralValue::Struct(vec![
                    ("actor".into(), NeutralValue::Entity(actor_net)),
                    ("machine".into(), NeutralValue::Entity(machine_net)),
                    ("connection".into(), NeutralValue::UInt(connection)),
                    ("source_tick".into(), NeutralValue::UInt(source_tick)),
                    ("recipe".into(), NeutralValue::str(RECIPE)),
                    ("quantity".into(), NeutralValue::UInt(1)),
                ]),
            },
        },
    );
    (world.get::<CraftingMachine>(machine)?.active()?.recipe() == RECIPE).then_some(())
}

fn use_target(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
    kind: InteractionKind,
) -> Option<()> {
    interact_from_hand(
        world,
        InteractionRequest {
            actor,
            target,
            kind,
            range: RANGE,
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
