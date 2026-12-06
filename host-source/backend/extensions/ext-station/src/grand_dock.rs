//! Shared collision and movement checks for a Grand crew gangway.

use crucible_ecs::{EntityUid, World};
use crucible_interaction::Hands;
use crucible_map::{MapGrid, Transform, Vec2, set_parent_with, to_world};
use crucible_physics::ecs::{Fixtures, Physics, to_physics};
use crucible_physics::{InputMover, Transform as BodyTransform, Vec2 as Velocity};

pub(crate) fn landing_is_free(
    world: &World,
    actor: EntityUid,
    grid: EntityUid,
    landing: Vec2,
) -> bool {
    let (Some(fixtures), Some(actor_pose), Some(grid_pose), Some(point)) = (
        world.get::<Fixtures>(actor),
        world.get::<Transform>(actor),
        world.get::<Transform>(grid),
        to_world(world, grid, landing),
    ) else {
        return false;
    };
    let target = BodyTransform::new(to_physics(point), actor_pose.world_rotation() as f32);
    let moving: Vec<_> = fixtures
        .fixtures
        .iter()
        .filter(|(_, fixture)| fixture.hard)
        .map(|(_, fixture)| (fixture, fixture.shape.aabb(target)))
        .collect();
    if moving.is_empty() {
        return false;
    }
    let mut bodies = world.query::<(Physics, Fixtures, Transform)>();
    while let Some(entity) = bodies.next(world) {
        if entity == actor || world.has::<MapGrid>(entity) || world.terminating_or_deleted(entity) {
            continue;
        }
        let pose = world.get::<Transform>(entity).unwrap();
        let body = world.get::<Physics>(entity).unwrap();
        if pose.map_id() != grid_pose.map_id() || !body.can_collide {
            continue;
        }
        let transform = BodyTransform::new(
            to_physics(pose.world_position()),
            pose.world_rotation() as f32,
        );
        let fixtures = world.get::<Fixtures>(entity).unwrap();
        let is_crew_member = world.has::<Hands>(entity);
        if fixtures.fixtures.iter().any(|(_, obstacle)| {
            obstacle.hard
                && moving.iter().any(|(fixture, bounds)| {
                    (fixture.layers_overlap(obstacle) || is_crew_member)
                        && bounds.overlaps(&obstacle.shape.aabb(transform))
                })
        }) {
            return false;
        }
    }
    true
}

/// Moves a body after the caller has confirmed the two dock endpoints and a clear landing.
pub(crate) fn cross(world: &mut World, actor: EntityUid, grid: EntityUid, landing: Vec2) -> bool {
    let (Some(actor_pose), Some(grid_pose)) =
        (world.get::<Transform>(actor), world.get::<Transform>(grid))
    else {
        return false;
    };
    let rotation = actor_pose.world_rotation() - grid_pose.world_rotation();
    if set_parent_with(world, actor, grid, landing, rotation).is_err() {
        return false;
    }
    if let Some(body) = world.get_mut::<Physics>(actor) {
        body.linear_velocity = Velocity::ZERO;
        body.angular_velocity = 0.0;
        world.dirty::<Physics>(actor);
    }
    world.dirty::<InputMover>(actor);
    true
}
