use std::f64::consts::TAU;

use crucible_damage::Damageable;
use crucible_ecs::{EntityUid, World};
use crucible_interaction::{InteractionKind, InteractionRequest, check_reach};
use crucible_map::{Map, MapId, Transform, Vec2};
use crucible_physics::Shape;
use crucible_physics::ecs::{Fixtures, Physics};

use crate::profiles::MeleeProfile;

#[derive(Clone, Copy)]
pub(crate) struct Pose {
    pub(crate) map: MapId,
    pub(crate) map_entity: EntityUid,
    pub(crate) point: Vec2,
    pub(crate) angle: f64,
}

pub(crate) fn pose(world: &World, entity: EntityUid) -> Option<Pose> {
    let transform = world.get::<Transform>(entity)?;
    let map_entity = transform.map_uid()?;
    let point = transform.world_position();
    let angle = transform.world_rotation();
    if world.terminating_or_deleted(entity)
        || !finite(point)
        || !angle.is_finite()
        || world.get::<Map>(map_entity).is_none_or(Map::paused)
    {
        return None;
    }
    Some(Pose {
        map: transform.map_id(),
        map_entity,
        point,
        angle,
    })
}

pub(crate) fn finite(point: Vec2) -> bool {
    point.x.is_finite() && point.y.is_finite()
}

pub(crate) fn dot(a: Vec2, b: Vec2) -> f64 {
    f64::from(a.x) * f64::from(b.x) + f64::from(a.y) * f64::from(b.y)
}

pub(crate) fn distance(a: Vec2, b: Vec2) -> f64 {
    let dx = f64::from(a.x) - f64::from(b.x);
    let dy = f64::from(a.y) - f64::from(b.y);
    dx.hypot(dy)
}

pub(crate) fn within_arc(facing: f64, offset: Vec2, width: f64) -> bool {
    let length = dot(offset, offset).sqrt();
    if width == TAU || length == 0.0 {
        return true;
    }
    // A zero transform rotation faces south, like the movement system.
    let forward = Vec2::new(0.0, -1.0).rotated(facing);
    dot(forward, offset) >= length * (width / 2.0).cos() - 1.0e-7
}

pub(crate) fn melee_contact(
    world: &World,
    actor: EntityUid,
    weapon: EntityUid,
    target: EntityUid,
    origin: Pose,
    profile: &MeleeProfile,
) -> Option<Pose> {
    if actor == target || weapon == target || !world.has::<Damageable>(target) {
        return None;
    }
    let target_pose = pose(world, target)?;
    if !within_arc(origin.angle, target_pose.point - origin.point, profile.arc)
        || check_reach(
            world,
            InteractionRequest {
                actor,
                target,
                kind: InteractionKind::Using { used: weapon },
                range: profile.range,
            },
        )
        .is_err()
        || first_contact(
            world,
            origin.map,
            origin.point,
            target_pose.point,
            profile.blocking_mask,
            profile.blocking_mask,
            &[actor, weapon, target],
        )
        .is_some()
    {
        return None;
    }
    Some(target_pose)
}

#[derive(Clone, Copy)]
pub(crate) struct Contact {
    pub(crate) entity: EntityUid,
    pub(crate) fraction: f64,
    pub(crate) obstacle: bool,
}

pub(crate) fn first_contact(
    world: &World,
    map: MapId,
    a: Vec2,
    b: Vec2,
    mask: u32,
    obstacle_mask: u32,
    ignore: &[EntityUid],
) -> Option<Contact> {
    if mask == 0 {
        return None;
    }
    let mut first: Option<Contact> = None;
    let mut candidates = world.query::<(Transform, Physics, Fixtures)>();
    while let Some(uid) = candidates.next(world) {
        if ignore.contains(&uid)
            || world.terminating_or_deleted(uid)
            || world
                .get::<Physics>(uid)
                .is_none_or(|physics| !physics.can_collide)
        {
            continue;
        }
        let Some(pose) = pose(world, uid).filter(|p| p.map == map) else {
            continue;
        };
        let fixtures = world
            .get::<Fixtures>(uid)
            .expect("the query includes fixtures");
        for (_, fixture) in &fixtures.fixtures {
            if !fixture.hard || fixture.collision_layer & mask == 0 {
                continue;
            }
            let from = (a - pose.point).rotated(-pose.angle);
            let to = (b - pose.point).rotated(-pose.angle);
            let Some(fraction) = intersection(fixture.shape, from, to) else {
                continue;
            };
            let obstacle =
                fixture.collision_layer & obstacle_mask != 0 || !world.has::<Damageable>(uid);
            let hit = Contact {
                entity: uid,
                fraction,
                obstacle,
            };
            if first.is_none_or(|old| {
                fraction
                    .total_cmp(&old.fraction)
                    .then_with(|| old.obstacle.cmp(&obstacle))
                    .then_with(|| uid.cmp(&old.entity))
                    .is_lt()
            }) {
                first = Some(hit);
            }
        }
    }
    first
}

fn intersection(shape: Shape, from: Vec2, to: Vec2) -> Option<f64> {
    let direction = to - from;
    match shape {
        Shape::Circle(circle) => {
            let center = from - Vec2::new(circle.position.x, circle.position.y);
            let c = dot(center, center) - f64::from(circle.radius).powi(2);
            if c <= 0.0 {
                return Some(0.0);
            }
            let a = dot(direction, direction);
            let b = dot(center, direction);
            let discriminant = b * b - a * c;
            if a == 0.0 || discriminant < 0.0 {
                return None;
            }
            let t = (-b - discriminant.sqrt()) / a;
            (0.0..=1.0).contains(&t).then_some(t)
        }
        Shape::Polygon(polygon) => {
            let (mut low, mut high) = (0.0_f64, 1.0_f64);
            // Narrow the interval by intersecting the segment with each half-plane.
            for (vertex, normal) in polygon.vertices().iter().zip(polygon.normals()) {
                let normal = Vec2::new(normal.x, normal.y);
                let offset = from - Vec2::new(vertex.x, vertex.y);
                let start = dot(offset, normal) - f64::from(polygon.radius);
                let rate = dot(direction, normal);
                if rate < 0.0 {
                    low = low.max(-start / rate);
                } else if rate > 0.0 {
                    high = high.min(-start / rate);
                } else if start > 0.0 {
                    return None;
                }
                if low > high {
                    return None;
                }
            }
            Some(low)
        }
    }
}
