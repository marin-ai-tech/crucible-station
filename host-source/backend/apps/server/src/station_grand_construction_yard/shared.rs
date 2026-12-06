use crucible_access::check_worn_access;
use crucible_crafting::{
    ConstructionFinished, ConstructionRequest, ConstructionSite, begin_guarded_construction,
};
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{Hands, InteractionRequest, active_hand_item};
use crucible_items::{Item, ServerOnlyStack, Stack};
use crucible_loop::RoundRestartCleanup;
use crucible_map::{TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile};
use crucible_physics::ecs::Fixtures;
use crucible_replication::{AuthoritativeStaticPhysics, ButtonState, InputCommandReceived};
use crucible_transport::supply::present;

use crucible_roles::bound_input_owner as bound_owner;

use self::station_device_input::Origin;
use self::station_grand_chemistry::{current_round, mount};

const GRAPH: &str = "StationGrandConstructionYard";
pub(crate) const WALL_FRAME: &str = "CrucibleGrandYardWallFrame";
const WINDOW_FRAME: &str = "CrucibleGrandYardWindowFrame";
const DOOR_FRAME: &str = "CrucibleGrandYardAirlockFrame";
const RAPID_PAD: &str = "CrucibleGrandYardRapidPad";
const RAPID_WALL: &str = "CrucibleGrandYardRapidWall";
const STEEL: &str = "SheetSteel1";
const GLASS: &str = "CrucibleStationPressureGlass";
const BOARD: &str = "CrucibleGrandEngineeringBoard";
const RCD: &str = "CrucibleGrandRapidConstructor";
const WALL: &str = "WallSolid";
const WINDOW: &str = "CrucibleStationPressureWindow";
const AIRLOCK: &str = "CrucibleGrandYardAirlock";

const WALL_CELL: Vector2i = Vector2i::new(13, 28);
const WINDOW_CELL: Vector2i = Vector2i::new(15, 28);
const AIRLOCK_CELL: Vector2i = Vector2i::new(15, 30);
const RAPID_CELL: Vector2i = Vector2i::new(13, 30);
const LAYOUT: [(&str, Vector2i, bool); 8] = [
    (WALL_FRAME, WALL_CELL, true),
    (WINDOW_FRAME, WINDOW_CELL, true),
    (DOOR_FRAME, AIRLOCK_CELL, true),
    (RAPID_PAD, RAPID_CELL, true),
    (STEEL, Vector2i::new(14, 27), false),
    (GLASS, Vector2i::new(14, 29), false),
    (BOARD, Vector2i::new(14, 30), false),
    (RCD, Vector2i::new(13, 29), false),
];

#[derive(Clone, Copy, PartialEq, Eq)]
struct Yard {
    grid: EntityUid,
    round: u32,
}

struct Assembly {
    cell: Vector2i,
    transition: &'static str,
    output: &'static str,
    material: bool,
}

impl Assembly {
    fn for_use(node: &str, held: &str) -> Option<Self> {
        let (cell, transition, output, material) = match (node, held) {
            ("wall-frame", STEEL | "SheetSteel10") => (WALL_CELL, "wall", WALL, true),
            ("window-frame", GLASS) => (WINDOW_CELL, "window", WINDOW, true),
            ("door-frame", BOARD) => (AIRLOCK_CELL, "airlock", AIRLOCK, true),
            ("rapid-pad", RCD) => (RAPID_CELL, "rapid-build", RAPID_WALL, false),
            ("rapid-wall", RCD) => (RAPID_CELL, "rapid-remove", RAPID_PAD, false),
            _ => return None,
        };
        Some(Self {
            cell,
            transition,
            output,
            material,
        })
    }
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand construction needs FloorSteel")?;
    for (_, cell, workpiece) in LAYOUT {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
            || entities_on_tile(world, grid, cell)
                .into_iter()
                .any(|entity| {
                    workpiece || world.has::<Fixtures>(entity) || world.has::<Item>(entity)
                })
        {
            return Err(format!(
                "Grand construction needs a clear deck tile at {cell:?}"
            ));
        }
    }
    let mut created = Vec::new();
    for (prototype, cell, anchored) in LAYOUT {
        let result = mount(world, &mut created, grid, prototype, center(cell), anchored)
            .and_then(|entity| present_yard_entity(world, entity));
        if let Err(error) = result {
            for entity in created {
                world.delete(entity);
            }
            return Err(error);
        }
    }
    world.insert_resource(Yard { grid, round });
    Ok(())
}

fn present_yard_entity(world: &mut World, entity: EntityUid) -> Result<(), String> {
    let (model, name, stationary) = match prototype(world, entity) {
        Some(WALL_FRAME) => ("Girder", "steel wall frame", true),
        Some(WINDOW_FRAME) => ("Girder", "window frame", true),
        Some(DOOR_FRAME) => ("AirlockAssembly", "Engineering airlock frame", true),
        Some(RAPID_PAD) => ("Girder", "rapid construction pad", true),
        Some(RAPID_WALL) => ("WallSolid", "rapid construction wall", true),
        Some(WINDOW) => ("ReinforcedWindow", "interior pressure window", true),
        Some(AIRLOCK) => ("Airlock", "Engineering yard airlock", true),
        Some(GLASS) => ("SheetGlass1", "pressure window glass sheets", false),
        Some(BOARD) => {
            // The stock electronics are a single item without a stack component.
            world
                .add_component(entity, ServerOnlyStack)
                .map_err(|error| error.to_string())?;
            ("DoorElectronics", "Engineering access electronics", false)
        }
        Some(RCD) => ("RCD", "rapid construction device", false),
        _ => return Ok(()),
    };
    present(world, entity, Some(model), name)?;
    if stationary {
        world
            .add_component(entity, AuthoritativeStaticPhysics)
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn prototype(world: &World, entity: EntityUid) -> Option<&str> {
    world.entity_meta(entity)?.prototype()
}

fn fixed(world: &World, yard: Yard, entity: EntityUid, cell: Vector2i) -> bool {
    !world.terminating_or_deleted(entity)
        && world.get::<Transform>(entity).is_some_and(|pose| {
            pose.anchored()
                && pose.parent() == Some(yard.grid)
                && pose.local_position() == center(cell)
        })
}

fn allowed(
    world: &World,
    yard: Yard,
    assembly: &Assembly,
    origin: Origin,
    request: InteractionRequest,
    output: Option<EntityUid>,
) -> bool {
    world.resource::<Yard>() == Some(&yard)
        && current_round(world) == Some(yard.round)
        && bound_owner(world, request.actor, origin).is_some()
        && check_worn_access(world, request.actor, request.target)
        && fixed(world, yard, request.target, assembly.cell)
        && get_tile(world, yard.grid, assembly.cell).is_some_and(|tile| !tile.is_empty())
        && output.is_none_or(|entity| {
            fixed(world, yard, entity, assembly.cell)
                && prototype(world, entity) == Some(assembly.output)
        })
        && entities_on_tile(world, yard.grid, assembly.cell)
            .into_iter()
            .all(|entity| {
                entity == request.target
                    || Some(entity) == output
                    || world.terminating_or_deleted(entity)
                    || !world.has::<Fixtures>(entity)
            })
}

fn use_workpiece(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let origin = input.origin?;
    bound_owner(world, actor, origin)?;
    let target = world.entity_by_net(input.target?)?;
    let workpiece = world.get::<ConstructionSite>(target)?;
    if workpiece.graph() != GRAPH {
        return None;
    }
    let yard = *world.resource::<Yard>()?;
    let held = active_hand_item(world, actor).ok()??;
    let assembly = Assembly::for_use(workpiece.node(), prototype(world, held)?)?;
    let sources = if assembly.material {
        std::slice::from_ref(&held)
    } else {
        &[]
    };
    begin_guarded_construction(
        world,
        ConstructionRequest {
            actor,
            site: target,
            transition: assembly.transition,
            sources,
        },
        move |world, request, output| allowed(world, yard, &assembly, origin, request, output),
    )
    .ok()?;
    Some(())
}

fn retire_spent_input(world: &mut World, finished: &ConstructionFinished) -> Option<()> {
    let entity = finished.result.as_ref().ok().copied()?;
    let output = world.get::<ConstructionSite>(entity)?;
    if output.graph() != GRAPH {
        return None;
    }
    let node = output.node().to_owned();
    if let Err(error) = present_yard_entity(world, entity) {
        tracing::warn!(%error, ?entity, "could not present Grand construction output");
    }
    let spent = match node.as_str() {
        "wall" => &[STEEL, "SheetSteel10"][..],
        "airlock" => &[BOARD][..],
        "window" => &[GLASS][..],
        _ => return None,
    };
    let held = active_hand_item(world, finished.actor).ok()??;
    if spent.contains(&prototype(world, held)?)
        && world
            .get::<Stack>(held)
            .is_some_and(|stack| stack.count() == 0)
    {
        world.queue_delete(held);
    }
    Some(())
}

struct GrandConstructionYard;

impl System for GrandConstructionYard {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = use_workpiece(world, actor, input);
        });
        init.subscribe_broadcast::<ConstructionFinished, _>(|world, event| {
            let _ = retire_spent_input(world, event);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Yard>()
                .is_some_and(|yard| yard.round == event.round)
            {
                world.remove_resource::<Yard>();
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(GrandConstructionYard);
}
