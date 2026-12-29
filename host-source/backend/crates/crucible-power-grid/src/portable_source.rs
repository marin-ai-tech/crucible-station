//! Ordinary bound controls for explicitly configured portable generators.

use crate::{
    CablePosition, MeteredPowerSource, PowerCable, attach_metered_source, detach_metered_source,
    metered_source_connected,
};
use crucible_access::{check_access, check_worn_access};
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_items::Item;
use crucible_map::{Map, MapGrid, Transform, Vec2, anchor, anchored_entities, get_tile, unanchor};
use crucible_replication::{ButtonState, InputCommandReceived};

use crucible_roles::bound_input_owner;

/// Prototype names supplied by the setting that owns the portable generator.
#[derive(Clone, Copy)]
pub struct PortableSourceControl {
    pub source_prototypes: &'static [&'static str],
    pub socket_prototype: &'static str,
    pub tool_prototype: &'static str,
    pub range: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Action {
    Switch,
    Attach(EntityUid),
    Detach,
}

#[derive(PartialEq)]
struct Operation {
    request: InteractionRequest,
    action: Action,
    terminal: CablePosition,
    meter: MeteredPowerSource,
    tool: Option<(u64, u64)>,
}

fn outlet(
    world: &World,
    source: EntityUid,
    terminal: CablePosition,
    prototype: &str,
) -> Option<EntityUid> {
    let mut socket = None;
    for entity in anchored_entities(world, terminal.grid, terminal.cell) {
        if entity == source || world.terminating_or_deleted(entity) {
            continue;
        }
        if world.has::<MeteredPowerSource>(entity) {
            return None;
        }
        if world.entity_meta(entity).and_then(|meta| meta.prototype()) != Some(prototype)
            || world
                .get::<PowerCable>(entity)
                .is_none_or(|cable| cable.layer != terminal.layer || !cable.intact)
        {
            continue;
        }
        if socket.replace(entity).is_some() {
            return None;
        }
    }
    socket
}

fn capture(
    world: &World,
    actor: EntityUid,
    source: EntityUid,
    control: PortableSourceControl,
) -> Option<Operation> {
    if world.terminating_or_deleted(source)
        || !world
            .entity_meta(source)?
            .prototype()
            .is_some_and(|id| control.source_prototypes.contains(&id))
    {
        return None;
    }
    let meter = *world.get::<MeteredPowerSource>(source)?;
    let pose = world.get::<Transform>(source)?;
    let grid = pose.grid_uid()?;
    let point = pose.local_position();
    let cell = MapGrid::tile_indices(point);
    let center = Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5);
    if pose.parent() != Some(grid)
        || world.get::<Transform>(actor)?.grid_uid() != Some(grid)
        || world.get::<Map>(pose.map_uid()?).is_none_or(Map::paused)
        || point != center
        || get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
    {
        return None;
    }
    let terminal = CablePosition {
        grid,
        layer: meter.layer(),
        cell,
    };
    let held = active_hand_item(world, actor).ok()?;
    let (action, kind, tool) = if let Some(item) = held {
        if world.entity_meta(item)?.prototype() != Some(control.tool_prototype)
            || world.get::<Transform>(item)?.parent() != Some(actor)
        {
            return None;
        }
        let wrench = world.get::<Item>(item)?;
        let action = if meter.has_socket_claim() {
            Action::Detach
        } else {
            if pose.anchored() {
                return None;
            }
            Action::Attach(outlet(world, source, terminal, control.socket_prototype)?)
        };
        (
            action,
            InteractionKind::Using { used: item },
            Some((wrench.identity(), wrench.location_revision())),
        )
    } else {
        if !metered_source_connected(world, source) || (!meter.enabled() && meter.reserve() == 0) {
            return None;
        }
        (Action::Switch, InteractionKind::Hand, None)
    };
    let request = InteractionRequest {
        actor,
        target: source,
        kind,
        range: control.range,
    };
    check_reach(world, request).ok()?;
    Some(Operation {
        request,
        action,
        terminal,
        meter,
        tool,
    })
}

fn operate(
    world: &mut World,
    actor: EntityUid,
    input: &InputCommandReceived,
    control: PortableSourceControl,
) -> Option<()> {
    let origin = input.origin?;
    let user = bound_input_owner(world, actor, origin)?.clone();
    let source = input
        .target
        .and_then(|entity| world.entity_by_net(entity))?;
    let operation = capture(world, actor, source, control)?;
    check_hand_interaction(world, operation.request).ok()?;
    if !check_access(world, actor, source)
        || bound_input_owner(world, actor, origin) != Some(&user)
        || capture(world, actor, source, control).as_ref() != Some(&operation)
    {
        return None;
    }
    match operation.action {
        Action::Switch => {
            let meter = world.get_mut::<MeteredPowerSource>(source)?;
            meter.set_enabled(!operation.meter.enabled());
            world.dirty::<MeteredPowerSource>(source);
        }
        Action::Attach(socket) => {
            if anchor(world, source).ok()? != operation.terminal.cell
                || !attach_metered_source(world, source, socket)
            {
                unanchor(world, source);
                return None;
            }
        }
        Action::Detach => {
            if !detach_metered_source(world, source) {
                return None;
            }
            unanchor(world, source);
        }
    }
    Some(())
}

/// Switches a portable generator on or off the way `Use` with an empty hand does, for a controller
/// that bound the user itself, such as the engine console window. False when the actor may not
/// switch it from where they stand.
pub fn switch_portable_source(
    world: &mut World,
    actor: EntityUid,
    source: EntityUid,
    control: PortableSourceControl,
) -> bool {
    let Some(operation) = capture(world, actor, source, control) else {
        return false;
    };
    if operation.action != Action::Switch
        || check_hand_interaction(world, operation.request).is_err()
        || !check_access(world, actor, source)
        || capture(world, actor, source, control).as_ref() != Some(&operation)
    {
        return false;
    }
    let Some(meter) = world.get_mut::<MeteredPowerSource>(source) else {
        return false;
    };
    meter.set_enabled(!operation.meter.enabled());
    world.dirty::<MeteredPowerSource>(source);
    true
}

/// Whether the actor could switch the portable generator now, without doing it.
pub fn may_switch_portable_source(
    world: &World,
    actor: EntityUid,
    source: EntityUid,
    control: PortableSourceControl,
) -> bool {
    capture(world, actor, source, control).is_some_and(|operation| {
        operation.action == Action::Switch && check_worn_access(world, actor, source)
    })
}

/// Whether `entity` is one of the configured portable generators.
pub fn is_portable_source(
    world: &World,
    entity: EntityUid,
    control: PortableSourceControl,
) -> bool {
    !world.terminating_or_deleted(entity)
        && world
            .entity_meta(entity)
            .and_then(|meta| meta.prototype())
            .is_some_and(|id| control.source_prototypes.contains(&id))
}

struct PortableGeneratorSystem(PortableSourceControl);

impl System for PortableGeneratorSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        let control = self.0;
        init.subscribe::<Hands, InputCommandReceived, _>(move |world, actor, input| {
            if input.function.as_ref() == "Use" && input.state == ButtonState::Down {
                let _ = operate(world, actor, input, control);
            }
        });
    }
}

/// Registers socket claims and switching for the selected portable sources.
pub fn register(ctx: &mut RegisterContext<'_>, control: PortableSourceControl) {
    ctx.system(PortableGeneratorSystem(control));
}
