use std::collections::BTreeMap;

use crucible_ecs::{Component, EntityUid, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    Hands, InteractHand, InteractUsing, InteractionKind, InteractionRequest, check_reach,
};
use crucible_players::{ConnectionId, PlayerControlled, PlayerDetached, Players, SessionStatus};
use crucible_replication::{ClientEventReceived, NeutralValue};

use crate::{
    CLOSE_MACHINE_EVENT, CraftingMachine, QUEUE_RECIPE_EVENT, load_material, queue_recipe,
};

#[derive(Clone, Copy)]
struct Window {
    connection: ConnectionId,
    opened_at: Tick,
}

/// Records the authentic session that opened each machine window.
#[derive(Default)]
pub struct MachineWindows(BTreeMap<EntityUid, Window>);

impl Component for MachineWindows {}

impl MachineWindows {
    pub fn viewers<'a>(&'a self, world: &'a World) -> impl Iterator<Item = EntityUid> + 'a {
        self.0.iter().filter_map(|(&actor, window)| {
            (machine_operator_connection(world, actor) == Some(window.connection)).then_some(actor)
        })
    }
}

pub fn register_machine_windows(ctx: &mut RegisterContext<'_>, name: &'static str) {
    ctx.component(ComponentSpec::<MachineWindows>::new(name).from_default());
}

/// Registers the normal use and window events. The extension selects the recipes it exposes.
pub fn subscribe_machine_windows(
    init: &mut SystemInit<'_>,
    range: f32,
    permits_recipe: fn(&World, EntityUid, &str, &ClientEventReceived) -> bool,
) {
    init.subscribe::<MachineWindows, InteractHand, _>(move |world, machine, event| {
        if !event.handled {
            event.handled = open_window(world, event.request.actor, machine, range);
        }
    });
    init.subscribe::<MachineWindows, InteractUsing, _>(move |world, machine, event| {
        if event.handled {
            return;
        }
        let InteractionKind::Using { used } = event.request.kind else {
            return;
        };
        let actor = event.request.actor;
        if let Ok(amount) = load_material(world, actor, machine, used, range) {
            world.dirty::<Hands>(actor);
            event.handled = true;
            tracing::info!(machine = ?world.net_entity(machine), item = ?world.net_entity(used),
                amount, tick = world.current_tick().0, "crafting machine loaded");
        }
    });
    init.subscribe::<Hands, ClientEventReceived, _>(move |world, actor, input| {
        handle_window_input(world, actor, input, range, permits_recipe);
    });
    init.subscribe::<PlayerControlled, PlayerDetached, _>(|world, actor, _| {
        let mut machines = world.query::<MachineWindows>();
        while let Some(machine) = machines.next(world) {
            close_window(world, actor, machine);
        }
    });
}

pub fn update_machine_windows(world: &mut World, range: f32) {
    let mut machines = world.query::<MachineWindows>();
    while let Some(machine) = machines.next(world) {
        let windows = world
            .get::<MachineWindows>(machine)
            .expect("query matched machine window");
        let stale: Vec<_> = windows
            .0
            .iter()
            .filter_map(|(&actor, window)| {
                (machine_operator_connection(world, actor) != Some(window.connection)
                    || !can_use(world, actor, machine, range))
                .then_some(actor)
            })
            .collect();
        for actor in stale {
            close_window(world, actor, machine);
        }
    }
}

pub fn machine_operator_connection(world: &World, actor: EntityUid) -> Option<ConnectionId> {
    if world.terminating_or_deleted(actor) {
        return None;
    }
    let user = &world.get::<PlayerControlled>(actor)?.user;
    let session = world.resource::<Players>()?.session(user)?;
    (session.status() == SessionStatus::InGame && session.entity() == Some(actor))
        .then_some(session.connection())
}

fn can_use(world: &World, actor: EntityUid, machine: EntityUid, range: f32) -> bool {
    world
        .get::<CraftingMachine>(machine)
        .is_some_and(CraftingMachine::enabled)
        && check_reach(
            world,
            InteractionRequest {
                actor,
                target: machine,
                kind: InteractionKind::Hand,
                range,
            },
        )
        .is_ok()
}

fn open_window(world: &mut World, actor: EntityUid, machine: EntityUid, range: f32) -> bool {
    let Some(connection) = machine_operator_connection(world, actor) else {
        return false;
    };
    if !can_use(world, actor, machine, range) {
        return false;
    }
    let opened_at = world.current_tick();
    let Some(state) = world.get_mut::<MachineWindows>(machine) else {
        return false;
    };
    if state
        .0
        .get(&actor)
        .is_some_and(|window| window.connection == connection)
    {
        return true;
    }
    state.0.insert(
        actor,
        Window {
            connection,
            opened_at,
        },
    );
    world.dirty::<CraftingMachine>(machine);
    tracing::info!(machine = ?world.net_entity(machine), actor = ?world.net_entity(actor),
        tick = opened_at.0, "crafting machine opened");
    true
}

fn close_window(world: &mut World, actor: EntityUid, machine: EntityUid) {
    if let Some(state) = world.get_mut::<MachineWindows>(machine)
        && state.0.remove(&actor).is_some()
    {
        world.dirty::<CraftingMachine>(machine);
    }
}

fn handle_window_input(
    world: &mut World,
    actor: EntityUid,
    input: &ClientEventReceived,
    range: f32,
    permits_recipe: fn(&World, EntityUid, &str, &ClientEventReceived) -> bool,
) {
    let name = input.event.name.as_ref();
    if !matches!(name, QUEUE_RECIPE_EVENT | CLOSE_MACHINE_EVENT) {
        return;
    }
    let value = &input.event.value;
    let (
        Some(NeutralValue::Entity(actor_net)),
        Some(NeutralValue::Entity(machine_net)),
        Some(NeutralValue::UInt(connection)),
        Some(NeutralValue::UInt(source_tick)),
    ) = (
        value.field("actor"),
        value.field("machine"),
        value.field("connection"),
        value.field("source_tick"),
    )
    else {
        return;
    };
    if world.net_entity(actor) != Some(*actor_net)
        || machine_operator_connection(world, actor) != Some(ConnectionId(*connection))
    {
        return;
    }
    let Some(machine) = world.entity_by_net(*machine_net) else {
        return;
    };
    let Some(window) = world
        .get::<MachineWindows>(machine)
        .and_then(|state| state.0.get(&actor))
    else {
        return;
    };
    if window.connection != ConnectionId(*connection)
        || u64::from(window.opened_at.0) > *source_tick
    {
        return;
    }
    if name == CLOSE_MACHINE_EVENT || !can_use(world, actor, machine, range) {
        close_window(world, actor, machine);
        return;
    }
    let (Some(NeutralValue::Str(recipe)), Some(NeutralValue::UInt(quantity))) =
        (value.field("recipe"), value.field("quantity"))
    else {
        return;
    };
    let Ok(quantity) = u32::try_from(*quantity) else {
        return;
    };
    if !permits_recipe(world, actor, recipe, input) {
        return;
    }
    let result = queue_recipe(world, actor, machine, recipe, quantity, range);
    tracing::info!(
        machine = machine_net.raw(),
        actor = actor_net.raw(),
        ?result,
        tick = world.current_tick().0,
        "crafting machine request resolved"
    );
}
