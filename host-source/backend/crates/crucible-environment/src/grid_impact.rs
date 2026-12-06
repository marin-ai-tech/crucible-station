//! Starts an authored moving fragment on a grid.

use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::{ComponentSpec, RegisterContext, SpawnExt};
use crucible_map::{Vec2, Vector2i, place};
use crucible_physics::ecs::{Physics, to_physics};

#[derive(Default)]
pub struct FragmentMarker;

impl Component for FragmentMarker {}

pub fn register_fragment_marker(ctx: &mut RegisterContext<'_>, name: &str) {
    ctx.component(ComponentSpec::<FragmentMarker>::new(name).from_default());
}

pub fn launch_fragment(
    world: &mut World,
    prototype: &str,
    grid: EntityUid,
    launch_cell: Vector2i,
) -> Option<EntityUid> {
    let fragment = world.spawn_prototype(prototype).ok()?;
    let entrance = Vec2::new(launch_cell.x as f32 + 0.875, launch_cell.y as f32 + 0.5);
    if place(world, fragment, Some(grid), entrance, 0.0).is_err() {
        world.delete(fragment);
        return None;
    }
    let Some(physics) = world.get_mut::<Physics>(fragment) else {
        world.delete(fragment);
        return None;
    };
    physics.linear_velocity = to_physics(Vec2::new(5.0, 0.0));
    Some(fragment)
}
