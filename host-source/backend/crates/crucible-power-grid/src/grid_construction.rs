//! Guarded construction of transmission equipment on prepared tiles.

use crate::{PowerCable, PowerRelay, VoltageLayer, VoltageStep};
use crucible_access::check_worn_access;
use crucible_crafting::{ConstructionRequest, ConstructionSite, begin_guarded_construction};
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, FieldError, RegisterContext};
use crucible_interaction::{Hands, InteractionRequest, active_hand_item};
use crucible_map::{Map, MapGrid, Transform, anchored_entities, get_tile};
use crucible_players::ConnectionId;
use crucible_proto::FieldType;
use crucible_replication::{ButtonState, InputCommandReceived, InputControl};
use crucible_roles::bound_input_owner;

type Origin = (ConnectionId, InputControl);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mount {
    HighCable,
    MediumCable,
    Substation,
}

impl Component for Mount {}

impl Mount {
    fn transition(self) -> &'static str {
        match self {
            Self::HighCable => "lay-hv",
            Self::MediumCable => "lay-mv",
            Self::Substation => "mount-substation",
        }
    }

    fn channel(self, world: &World, entity: EntityUid) -> bool {
        match self {
            Self::HighCable => world
                .get::<PowerCable>(entity)
                .is_some_and(|cable| cable.layer == VoltageLayer::High),
            Self::MediumCable => world
                .get::<PowerCable>(entity)
                .is_some_and(|cable| cable.layer == VoltageLayer::Medium),
            Self::Substation => world.has::<PowerRelay>(entity),
        }
    }

    fn output(self, world: &World, entity: EntityUid) -> bool {
        match self {
            Self::HighCable | Self::MediumCable => {
                self.channel(world, entity)
                    && world
                        .get::<PowerCable>(entity)
                        .is_some_and(|cable| cable.intact)
            }
            Self::Substation => world.get::<PowerRelay>(entity).is_some_and(|relay| {
                relay.step == VoltageStep::HighToMedium && relay.intact && relay.capacity > 0
            }),
        }
    }
}

fn allowed(
    world: &World,
    origin: Origin,
    mount: Mount,
    request: InteractionRequest,
    output: Option<EntityUid>,
) -> bool {
    let site = request.target;
    if bound_input_owner(world, request.actor, origin).is_none()
        || !check_worn_access(world, request.actor, site)
        || world.get::<Mount>(site) != Some(&mount)
        || output.is_some_and(|entity| !mount.output(world, entity))
    {
        return false;
    }
    let Some(pose) = world.get::<Transform>(site) else {
        return false;
    };
    let Some(grid) = pose.grid_uid() else {
        return false;
    };
    let cell = MapGrid::tile_indices(pose.local_position());
    if !pose.anchored()
        || pose.parent() != Some(grid)
        || pose
            .map_uid()
            .and_then(|uid| world.get::<Map>(uid))
            .is_none_or(Map::paused)
        || get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
    {
        return false;
    }
    anchored_entities(world, grid, cell)
        .into_iter()
        .all(|entity| {
            entity == site
                || Some(entity) == output
                || world.terminating_or_deleted(entity)
                || !mount.channel(world, entity)
        })
}

fn start(
    world: &mut World,
    actor: EntityUid,
    input: &InputCommandReceived,
    graph: &str,
) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let origin = input.origin?;
    let site = world.entity_by_net(input.target?)?;
    let mount = *world.get::<Mount>(site)?;
    if world.get::<ConstructionSite>(site)?.graph() != graph {
        return None;
    }
    let material = active_hand_item(world, actor).ok()??;
    begin_guarded_construction(
        world,
        ConstructionRequest {
            actor,
            site,
            transition: mount.transition(),
            sources: &[material],
        },
        move |world, request, output| allowed(world, origin, mount, request, output),
    )
    .ok()?;
    Some(())
}

struct GridConstruction {
    graph: &'static str,
}

impl System for GridConstruction {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        let graph = self.graph;
        init.subscribe::<Hands, InputCommandReceived, _>(move |world, actor, input| {
            start(world, actor, input, graph);
        });
    }
}

pub fn register_grid_construction(
    ctx: &mut RegisterContext<'_>,
    component: &'static str,
    graph: &'static str,
) {
    ctx.component(
        ComponentSpec::<Mount>::new(component)
            .field("mount", FieldType::String)
            .from_prototype(|data| match data.string("mount")?.as_deref() {
                Some("hv") => Ok(Mount::HighCable),
                Some("mv") => Ok(Mount::MediumCable),
                Some("substation") => Ok(Mount::Substation),
                _ => Err(FieldError {
                    component: data.component().to_owned(),
                    field: "mount".into(),
                    pos: data.get("mount").map(|node| node.pos),
                    message: "Expected hv, mv, or substation".into(),
                }),
            }),
    )
    .system(GridConstruction { graph });
}
