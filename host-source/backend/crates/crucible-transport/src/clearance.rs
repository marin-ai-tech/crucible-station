//! Conservative ECS geometry for a synchronous transport translation.

use std::collections::HashSet;

use crucible_ecs::{EntityUid, World};
use crucible_map::{
    Map, MapGrid, Transform as MapTransform, Vec2 as MapVec2, Vector2i, map_entity,
};
use crucible_physics::ecs::{Fixtures, Physics, to_physics};
use crucible_physics::{Aabb, Shape, Transform};

pub(crate) fn translation_is_clear(
    world: &World,
    grid: EntityUid,
    from: MapVec2,
    to: MapVec2,
) -> bool {
    check_translation(world, grid, from, to).unwrap_or(false)
}

fn check_translation(world: &World, grid: EntityUid, from: MapVec2, to: MapVec2) -> Option<bool> {
    let transform = world.get::<MapTransform>(grid)?;
    let map_id = transform.map_id();
    let map = map_entity(world, map_id)?;
    let delta = to_physics(to) - to_physics(from);
    if transform.parent() != Some(map)
        || world.get::<Map>(map)?.paused()
        || world.terminating_or_deleted(map)
        || transform.world_position() != from
        || !delta.is_finite()
    {
        return None;
    }
    // An authored hull needs floor geometry even if it also carries solid fixtures.
    world.get::<MapGrid>(grid)?.tiles().next()?;
    let owned = grid_tree(world, grid, map)?;
    let mut moving = Vec::new();
    let mut stationary = Vec::new();

    for uid in world.query::<(MapGrid, MapTransform)>().into_snapshot() {
        let spatial = world.get::<MapTransform>(uid)?;
        if spatial.map_id() != map_id {
            continue;
        }
        if spatial.map_uid() != Some(map) || world.terminating_or_deleted(uid) {
            return None;
        }
        let destination = if owned.contains(&uid) {
            &mut moving
        } else {
            &mut stationary
        };
        for (tile, _) in world.get::<MapGrid>(uid)?.tiles() {
            destination.push(tile_bounds(spatial, tile)?);
        }
    }

    for uid in world
        .query::<(Physics, Fixtures, MapTransform)>()
        .into_snapshot()
    {
        let spatial = world.get::<MapTransform>(uid)?;
        let physics = world.get::<Physics>(uid)?;
        if spatial.map_id() != map_id || !physics.can_collide {
            continue;
        }
        if spatial.map_uid() != Some(map) || world.terminating_or_deleted(uid) {
            return None;
        }
        let destination = if owned.contains(&uid) {
            &mut moving
        } else {
            &mut stationary
        };
        let pose = world_pose(spatial)?;
        for (_, fixture) in &world.get::<Fixtures>(uid)?.fixtures {
            if fixture.hard {
                destination.push(fixture_bounds(pose, &fixture.shape)?);
            }
        }
    }

    let mut swept = Vec::with_capacity(moving.len());
    for bounds in moving {
        let end = Aabb::new(bounds.lower + delta, bounds.upper + delta);
        swept.push(padded(bounds.union(&end))?);
    }
    let area = swept.iter().copied().reduce(|a, b| a.union(&b))?;
    Some(
        !stationary
            .iter()
            .filter(|bounds| area.overlaps(bounds))
            .any(|bounds| swept.iter().any(|part| part.overlaps(bounds))),
    )
}

fn grid_tree(world: &World, grid: EntityUid, map: EntityUid) -> Option<HashSet<EntityUid>> {
    let mut owned = HashSet::new();
    let mut pending = vec![(grid, map)];
    while let Some((uid, parent)) = pending.pop() {
        let transform = world.get::<MapTransform>(uid)?;
        if !owned.insert(uid)
            || world.terminating_or_deleted(uid)
            || transform.parent() != Some(parent)
            || transform.map_uid() != Some(map)
        {
            return None;
        }
        pending.extend(transform.children().iter().map(|&child| (child, uid)));
    }
    Some(owned)
}

fn world_pose(transform: &MapTransform) -> Option<Transform> {
    let position = to_physics(transform.world_position());
    let rotation = transform.world_rotation() as f32;
    (position.is_finite() && rotation.is_finite()).then(|| Transform::new(position, rotation))
}

fn tile_bounds(spatial: &MapTransform, tile: Vector2i) -> Option<Aabb> {
    let x = tile.x as f32;
    let y = tile.y as f32;
    if x + 1.0 <= x || y + 1.0 <= y {
        return None;
    }
    let corners = [
        MapVec2::new(x, y),
        MapVec2::new(x + 1.0, y),
        MapVec2::new(x, y + 1.0),
        MapVec2::new(x + 1.0, y + 1.0),
    ];
    let mut projected = corners.into_iter().map(|corner| {
        to_physics(spatial.world_position() + corner.rotated(spatial.world_rotation()))
    });
    let first = projected.next()?;
    if !first.is_finite() {
        return None;
    }
    let mut bounds = Aabb::new(first, first);
    for corner in projected {
        if !corner.is_finite() {
            return None;
        }
        bounds = bounds.union(&Aabb::new(corner, corner));
    }
    padded(bounds)
}

fn fixture_bounds(pose: Transform, shape: &Shape) -> Option<Aabb> {
    let radius = match shape {
        Shape::Circle(circle) if pose.apply(circle.position).is_finite() => circle.radius,
        Shape::Polygon(poly)
            if poly
                .vertices()
                .iter()
                .all(|point| pose.apply(*point).is_finite()) =>
        {
            poly.radius
        }
        _ => return None,
    };
    if !radius.is_finite() || radius < 0.0 {
        return None;
    }
    padded(shape.aabb(pose))
}

fn padded(bounds: Aabb) -> Option<Aabb> {
    if !bounds.lower.is_finite() || !bounds.upper.is_finite() {
        return None;
    }
    // Account for accumulated float rounding when projecting and translating corners.
    let scale = bounds
        .lower
        .x
        .abs()
        .max(bounds.lower.y.abs())
        .max(bounds.upper.x.abs())
        .max(bounds.upper.y.abs())
        .max(1.0);
    let expanded = bounds.enlarged(16.0 * f32::EPSILON * scale);
    (expanded.lower.is_finite() && expanded.upper.is_finite()).then_some(expanded)
}
