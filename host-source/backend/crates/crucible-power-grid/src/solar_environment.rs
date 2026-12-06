//! Opt-in, authored server sun and bounded optical shadows.
use crate::{Side, SolarIncident};
use crucible_ecs::{Component, EntityUid, Tick, World};
use crucible_map::Transform;
use std::collections::BTreeMap;

/// A single authored sun entity per map. Four equal sectors progress east,
/// north, west, and night in simulation ticks. This is not physical astronomy.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SolarSun {
    period_ticks: u32,
    phase_offset: u32,
    intensity: u16,
}
impl SolarSun {
    pub fn new(period_ticks: u32, phase_offset: u32, intensity: u16) -> Option<Self> {
        (period_ticks >= 4
            && period_ticks.is_multiple_of(4)
            && phase_offset < period_ticks
            && intensity <= 1000)
            .then_some(Self {
                period_ticks,
                phase_offset,
                intensity,
            })
    }
    fn side(self, tick: Tick) -> Option<Side> {
        let position =
            (u64::from(tick.0) + u64::from(self.phase_offset)) % u64::from(self.period_ticks);
        match position * 4 / u64::from(self.period_ticks) {
            0 => Some(Side::East),
            1 => Some(Side::North),
            2 => Some(Side::West),
            _ => None,
        }
    }
    fn direction(self, tick: Tick) -> Option<(f64, f64)> {
        Some(match self.side(tick)? {
            Side::East => (1.0, 0.0),
            Side::North => (0.0, 1.0),
            Side::West => (-1.0, 0.0),
            Side::South => (0.0, -1.0),
        })
    }
}
impl Component for SolarSun {}

/// Returns a cardinal sun direction for exactly one live authored source on a map.
/// No source, an ambiguous source, or night returns None.
pub fn map_sun_state(world: &World, map: EntityUid, tick: Tick) -> Option<Option<Side>> {
    let mut selected = None;
    for uid in world.query::<(SolarSun, Transform)>().into_snapshot() {
        if world.terminating_or_deleted(uid)
            || world.get::<Transform>(uid).and_then(Transform::map_uid) != Some(map)
        {
            continue;
        }
        if selected.is_some() {
            return None;
        }
        selected = world.get::<SolarSun>(uid).copied();
    }
    Some(selected?.side(tick))
}

/// Direction if the map has exactly one live sun and it is not night.
pub fn map_sun_direction(world: &World, map: EntityUid, tick: Tick) -> Option<Side> {
    map_sun_state(world, map, tick).flatten()
}

/// A panel's local surface normal. Its world orientation follows Transform.
/// A future authoritative tracker may set this value; this creates no client control.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SolarMount {
    facing: Side,
}
impl SolarMount {
    pub fn new(facing: Side) -> Self {
        Self { facing }
    }
    pub fn facing(&self) -> Side {
        self.facing
    }
    pub fn set_facing(&mut self, facing: Side) {
        self.facing = facing;
    }
}
impl Component for SolarMount {}

/// Authored circular optical blocker, with radius in thousandths of a map unit.
/// It is separate from physics: only explicitly authored blockers cast shadows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SolarOccluder {
    radius_milli: u16,
}
impl SolarOccluder {
    pub fn new(radius_milli: u16) -> Option<Self> {
        (radius_milli > 0 && radius_milli <= 4000).then_some(Self { radius_milli })
    }
}
impl Component for SolarOccluder {}

#[derive(Clone, Copy)]
struct Shadow {
    uid: EntityUid,
    x: f64,
    y: f64,
    radius: f64,
}
#[derive(Default)]
pub(crate) struct SolarSky {
    suns: BTreeMap<EntityUid, Option<SolarSun>>,
    blockers: BTreeMap<EntityUid, Vec<Shadow>>,
}
impl SolarSky {
    pub(crate) fn capture(world: &World) -> Self {
        let mut sky = Self::default();
        if world.query::<SolarMount>().into_snapshot().is_empty() {
            return sky;
        }
        for uid in world.query::<(SolarSun, Transform)>().into_snapshot() {
            if world.terminating_or_deleted(uid) {
                continue;
            }
            let Some(map) = world.get::<Transform>(uid).and_then(Transform::map_uid) else {
                continue;
            };
            if world.terminating_or_deleted(map) {
                continue;
            }
            let Some(sun) = world.get::<SolarSun>(uid).copied() else {
                continue;
            };
            sky.suns
                .entry(map)
                .and_modify(|entry| *entry = None)
                .or_insert(Some(sun));
        }
        for uid in world.query::<(SolarOccluder, Transform)>().into_snapshot() {
            if world.terminating_or_deleted(uid) {
                continue;
            }
            let Some(t) = world.get::<Transform>(uid) else {
                continue;
            };
            let Some(map) = t.map_uid() else {
                continue;
            };
            let Some(shape) = world.get::<SolarOccluder>(uid) else {
                continue;
            };
            let point = t.world_position();
            if !point.x.is_finite() || !point.y.is_finite() {
                continue;
            }
            sky.blockers.entry(map).or_default().push(Shadow {
                uid,
                x: f64::from(point.x),
                y: f64::from(point.y),
                radius: f64::from(shape.radius_milli) / 1000.0,
            });
        }
        sky
    }

    /// At most 16 world units toward the sun. Geometry is a ray against explicitly
    /// authored circular blockers on the same map, with endpoint-inclusive tangency.
    pub(crate) fn incident(
        &self,
        world: &World,
        panel: EntityUid,
        tick: Tick,
    ) -> Option<SolarIncident> {
        let mount = world.get::<SolarMount>(panel)?;
        let t = world.get::<Transform>(panel)?;
        let map = t.map_uid()?;
        let sun = self.suns.get(&map).copied().flatten()?;
        let Some((dx, dy)) = sun.direction(tick) else {
            return SolarIncident::new(0);
        };
        let origin = t.world_position();
        let angle = t.world_rotation();
        if !origin.x.is_finite() || !origin.y.is_finite() || !angle.is_finite() {
            return SolarIncident::new(0);
        }
        let (lx, ly) = match mount.facing {
            Side::North => (0.0, 1.0),
            Side::East => (1.0, 0.0),
            Side::South => (0.0, -1.0),
            Side::West => (-1.0, 0.0),
        };
        let (sin, cos) = angle.sin_cos();
        let normal = ((lx * cos - ly * sin) * dx + (lx * sin + ly * cos) * dy).clamp(0.0, 1.0);
        if normal <= 0.0 {
            return SolarIncident::new(0);
        }
        let (x, y) = (f64::from(origin.x), f64::from(origin.y));
        if self.blockers.get(&map).is_some_and(|blockers| {
            blockers.iter().any(|b| {
                if b.uid == panel {
                    return false;
                }
                let (rx, ry) = (b.x - x, b.y - y);
                let along = (rx * dx + ry * dy).clamp(0.0, 16.0);
                let (ex, ey) = (rx - along * dx, ry - along * dy);
                ex * ex + ey * ey <= b.radius * b.radius
            })
        }) {
            return SolarIncident::new(0);
        }
        SolarIncident::new((normal * f64::from(sun.intensity)).floor() as u16)
    }
}
