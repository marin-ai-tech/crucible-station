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
    /// Where the sun stands now in tenths of a degree, counterclockwise from east, moving
    /// steadily through the day: it rises at 315.0, stands east at 0.0, north at 90.0, west at
    /// 180.0 and sets at 225.0, in the middle of each sector of [`Self::side`]. `None` at night.
    pub fn angle_tenths(self, tick: Tick) -> Option<u32> {
        let period = u64::from(self.period_ticks);
        let position = (u64::from(tick.0) + u64::from(self.phase_offset)) % period;
        if position * 4 / period >= 3 {
            return None;
        }
        let tenths = (position * 3600 / period) as i64 - 450;
        Some(tenths.rem_euclid(3600) as u32)
    }
    /// How fast the sun moves, in hundredths of a degree a tick.
    pub fn speed_hundredths_per_tick(self) -> u32 {
        (36_000 / self.period_ticks).max(1)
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

/// The live sun of a map, when there is exactly one.
pub fn map_sun(world: &World, map: EntityUid) -> Option<SolarSun> {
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
    selected
}

/// Direction if the map has exactly one live sun and it is not night.
pub fn map_sun_direction(world: &World, map: EntityUid, tick: Tick) -> Option<Side> {
    map_sun_state(world, map, tick).flatten()
}

/// A panel's local surface normal. Its world orientation follows Transform.
/// A future authoritative tracker may set this value; this creates no client control.
/// A tracker also tilts the panel inside its bracket, at most 45 degrees either way; a tilted
/// panel takes the light of the sun's exact angle instead of its sector.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SolarMount {
    facing: Side,
    tilt_tenths: Option<i16>,
}
impl SolarMount {
    pub fn new(facing: Side) -> Self {
        Self {
            facing,
            tilt_tenths: None,
        }
    }
    pub fn facing(&self) -> Side {
        self.facing
    }
    /// Turns the bracket by hand; the panel loses the tracker's tilt.
    pub fn set_facing(&mut self, facing: Side) {
        self.facing = facing;
        self.tilt_tenths = None;
    }
    /// The tracker's tilt inside the bracket in tenths of a degree; `None` for an untracked panel.
    pub fn tilt_tenths(&self) -> Option<i16> {
        self.tilt_tenths
    }
    /// Sets the bracket and the tilt the tracker chose.
    pub fn set_tracked(&mut self, facing: Side, tilt_tenths: i16) {
        self.facing = facing;
        self.tilt_tenths = Some(tilt_tenths.clamp(-MAX_TILT_TENTHS, MAX_TILT_TENTHS));
    }
}

/// The farthest a tracker tilts a panel inside its bracket.
pub const MAX_TILT_TENTHS: i16 = 450;

/// The local angle of a side in tenths of a degree, counterclockwise from east.
pub fn side_tenths(side: Side) -> i32 {
    match side {
        Side::East => 0,
        Side::North => 900,
        Side::West => 1800,
        Side::South => 2700,
    }
}

/// The world angle a panel faces, in tenths of a degree 0..3600: its bracket turned by the
/// panel's rotation, plus the tracker's tilt.
pub fn panel_tenths(mount: &SolarMount, rotation: f64) -> i32 {
    let turned = if rotation.is_finite() {
        (rotation.to_degrees() * 10.0).round() as i32
    } else {
        0
    };
    (side_tenths(mount.facing) + turned + i32::from(mount.tilt_tenths.unwrap_or(0)))
        .rem_euclid(3600)
}

/// The signed difference b - a between two angles in tenths, in -1800..1800.
pub fn angle_between(a: i32, b: i32) -> i32 {
    (b - a + 1800).rem_euclid(3600) - 1800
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
        if mount.tilt_tenths.is_some() {
            return self.tracked_incident(panel, mount, t, sun, tick);
        }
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

    /// A tracked panel takes light by the angle between its face and the sun's exact angle.
    fn tracked_incident(
        &self,
        panel: EntityUid,
        mount: &SolarMount,
        t: &Transform,
        sun: SolarSun,
        tick: Tick,
    ) -> Option<SolarIncident> {
        let Some(sun_tenths) = sun.angle_tenths(tick) else {
            return SolarIncident::new(0);
        };
        let origin = t.world_position();
        let rotation = t.world_rotation();
        if !origin.x.is_finite() || !origin.y.is_finite() || !rotation.is_finite() {
            return SolarIncident::new(0);
        }
        let difference = angle_between(panel_tenths(mount, rotation), sun_tenths as i32);
        let normal = (f64::from(difference) / 10.0)
            .to_radians()
            .cos()
            .clamp(0.0, 1.0);
        if normal <= 0.0 {
            return SolarIncident::new(0);
        }
        let (dy, dx) = (f64::from(sun_tenths) / 10.0).to_radians().sin_cos();
        let map = t.map_uid()?;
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
