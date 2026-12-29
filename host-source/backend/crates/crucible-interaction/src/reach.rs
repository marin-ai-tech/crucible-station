use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::{ComponentData, FieldError};
use crucible_map::{MapId, Transform, Vec2};

use crate::lag_compensation::SeenReach;
use crate::{HandsError, InteractionRequest};

/// An obstacle to interaction. The radius is measured from the entity's world position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InteractionBlocker {
    radius: f32,
}

impl InteractionBlocker {
    /// Creates a circular obstacle with a positive finite radius.
    pub fn new(radius: f32) -> Option<Self> {
        (radius.is_finite() && radius > 0.0).then_some(Self { radius })
    }

    /// Tests the same obstruction used by player interactions.
    pub fn blocks_segment(&self, center: Vec2, from: Vec2, to: Vec2) -> bool {
        segment_intersects_circle(from, to, center, self.radius)
    }

    pub(crate) fn from_prototype(data: &ComponentData<'_>) -> Result<Self, FieldError> {
        let radius = data.float("radius")?.unwrap_or(0.5) as f32;
        Self::new(radius).ok_or_else(|| FieldError {
            component: data.component().to_owned(),
            field: "radius".to_owned(),
            pos: data.get("radius").map(|value| value.pos),
            message: "the radius must be finite and greater than zero".to_owned(),
        })
    }
}

impl Component for InteractionBlocker {}

/// The reason a server-side interaction was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InteractionReject {
    Unavailable(EntityUid),
    NoPosition(EntityUid),
    DifferentMap,
    InvalidRange,
    OutOfRange,
    Blocked,
    Cancelled,
    Incapacitated,
    Hand(HandsError),
}

#[derive(Clone, Copy)]
pub(crate) struct Position {
    pub(crate) map: MapId,
    pub(crate) point: Vec2,
}

pub(crate) fn position(world: &World, entity: EntityUid) -> Result<Position, InteractionReject> {
    if world.terminating_or_deleted(entity) {
        return Err(InteractionReject::Unavailable(entity));
    }
    let transform = world
        .get::<Transform>(entity)
        .ok_or(InteractionReject::NoPosition(entity))?;
    let point = transform.world_position();
    let map = transform.map_id();
    if map == MapId::NULLSPACE || !point.x.is_finite() || !point.y.is_finite() {
        return Err(InteractionReject::NoPosition(entity));
    }
    Ok(Position { map, point })
}

pub(crate) fn distance_squared(a: Vec2, b: Vec2) -> f64 {
    let x = f64::from(a.x) - f64::from(b.x);
    let y = f64::from(a.y) - f64::from(b.y);
    x * x + y * y
}

/// Checks the map, the allowed range and the marked obstacles without raising events.
///
/// While the actor's player input is dispatched, a target out of range now still counts where
/// the player saw it, under the rules of [`crate::lag_compensation`].
pub fn check_reach(world: &World, request: InteractionRequest) -> Result<(), InteractionReject> {
    if !request.range.is_finite() || request.range < 0.0 {
        return Err(InteractionReject::InvalidRange);
    }
    let origin = position(world, request.actor)?;
    let mut target = position(world, request.target)?;
    if let Some(used) = request.used()
        && world.terminating_or_deleted(used)
    {
        return Err(InteractionReject::Unavailable(used));
    }
    let current = origin.map == target.map
        && distance_squared(origin.point, target.point) <= f64::from(request.range).powi(2);
    if !current {
        let used = request.used().unwrap_or(request.target);
        let ignore = [request.actor, request.target, used];
        match crate::lag_compensation::seen_within(
            world,
            request.actor,
            request.target,
            request.range,
            &ignore,
        ) {
            Ok(seen) => target.point = seen,
            Err(SeenReach::Blocked) => return Err(InteractionReject::Blocked),
            Err(SeenReach::NotSeen) if origin.map != target.map => {
                return Err(InteractionReject::DifferentMap);
            }
            Err(SeenReach::NotSeen) => return Err(InteractionReject::OutOfRange),
        }
    }

    let mut blockers = world.query::<(InteractionBlocker, Transform)>();
    while let Some(entity) = blockers.next(world) {
        if entity == request.actor || entity == request.target || Some(entity) == request.used() {
            continue;
        }
        let Ok(obstacle) = position(world, entity) else {
            continue;
        };
        let Some(blocker) = world.get::<InteractionBlocker>(entity) else {
            continue;
        };
        if obstacle.map == origin.map
            && blocker.blocks_segment(obstacle.point, origin.point, target.point)
        {
            return Err(InteractionReject::Blocked);
        }
    }
    Ok(())
}

fn segment_intersects_circle(start: Vec2, end: Vec2, center: Vec2, radius: f32) -> bool {
    let ax = f64::from(start.x) - f64::from(center.x);
    let ay = f64::from(start.y) - f64::from(center.y);
    let dx = f64::from(end.x) - f64::from(start.x);
    let dy = f64::from(end.y) - f64::from(start.y);
    let length = dx * dx + dy * dy;
    let t = if length > 0.0 {
        (-(ax * dx + ay * dy) / length).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let x = ax + t * dx;
    let y = ay + t * dy;
    x * x + y * y <= f64::from(radius).powi(2)
}
