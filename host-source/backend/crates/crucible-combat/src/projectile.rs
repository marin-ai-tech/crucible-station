use std::f64::consts::FRAC_PI_2;
use std::sync::Arc;

use crucible_damage::Damageable;
use crucible_ecs::{Component, EntityUid, Tick, World};
use crucible_ext::SpawnExt;
use crucible_items::equipped_item;
use crucible_map::{MapId, Transform, Vec2, place, set_parent_with, set_world_position, to_local};

use crate::collision::{Pose, distance, finite, first_contact, pose};
use crate::guard::apply_hit;
use crate::intents::{active_weapon, authorized, set_ready};
use crate::profiles::{Catalog, ProjectileProfile, ShotProfile};
use crate::{
    AmmoSupply, AttackKind, CombatIntent, CombatOutcome, CombatReject, Impact, RangedWeapon,
};

#[derive(Clone, Debug)]
pub struct Projectile {
    shooter: EntityUid,
    weapon: EntityUid,
    map: MapId,
    velocity: Vec2,
    born: Tick,
    expires: Tick,
    last_step: Tick,
    profile: Arc<ProjectileProfile>,
}

impl Component for Projectile {}

impl Projectile {
    pub fn shooter(&self) -> EntityUid {
        self.shooter
    }
    pub fn weapon(&self) -> EntityUid {
        self.weapon
    }
    pub fn velocity(&self) -> Vec2 {
        self.velocity
    }
    pub fn born_at(&self) -> Tick {
        self.born
    }
    pub fn expires_at(&self) -> Tick {
        self.expires
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProjectileEnd {
    Contact {
        collider: EntityUid,
        obstacle: bool,
        damage: Option<Impact>,
    },
    Expired,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProjectileResolved {
    pub projectile: EntityUid,
    pub shooter: EntityUid,
    pub weapon: EntityUid,
    pub map: MapId,
    pub point: Vec2,
    pub result: ProjectileEnd,
}

pub(crate) fn shot_profile(
    world: &World,
    weapon: EntityUid,
) -> Result<Arc<ShotProfile>, CombatReject> {
    let definition = world
        .get::<RangedWeapon>(weapon)
        .ok_or(CombatReject::NoProfile)?;
    if definition.ready_at > world.current_tick() {
        return Err(CombatReject::Cooldown);
    }
    world
        .resource::<Catalog>()
        .and_then(|c| c.shots.get(&definition.profile))
        .cloned()
        .ok_or(CombatReject::NoProfile)
}

pub(crate) fn firing_vector(
    origin: Pose,
    map: MapId,
    point: Vec2,
    range: f32,
) -> Result<Vec2, CombatReject> {
    let length = distance(origin.point, point);
    if origin.map != map || !finite(point) || length <= 0.0 || length > f64::from(range) {
        return Err(CombatReject::InvalidAim);
    }
    Ok(Vec2::new(
        ((f64::from(point.x) - f64::from(origin.point.x)) / length) as f32,
        ((f64::from(point.y) - f64::from(origin.point.y)) / length) as f32,
    ))
}

fn supplier(
    world: &World,
    weapon: EntityUid,
    profile: &ShotProfile,
) -> Result<EntityUid, CombatReject> {
    let uid = if let Some(slot) = &profile.supplier_slot {
        equipped_item(world, weapon, slot).ok_or(CombatReject::NoAmmunition)?
    } else {
        weapon
    };
    let ammo = world
        .get::<AmmoSupply>(uid)
        .filter(|_| !world.terminating_or_deleted(uid))
        .ok_or(CombatReject::NoAmmunition)?;
    if ammo.ammunition != profile.ammunition {
        return Err(CombatReject::IncompatibleAmmunition);
    }
    if ammo.rounds == 0 {
        return Err(CombatReject::NoAmmunition);
    }
    Ok(uid)
}

pub(crate) fn fire(
    world: &mut World,
    request: &CombatIntent,
    origin: Pose,
    map: MapId,
    point: Vec2,
) -> Result<CombatOutcome, CombatReject> {
    let shot = shot_profile(world, request.weapon)?;
    let direction = firing_vector(origin, map, point, shot.aim_range)?;
    let ammo = supplier(world, request.weapon, &shot)?;
    let projectile = world
        .resource::<Catalog>()
        .filter(|catalog| catalog.ammo.contains(&shot.ammunition))
        .and_then(|catalog| catalog.projectiles.get(&shot.projectile))
        .cloned()
        .ok_or(CombatReject::NoProfile)?;
    let born = world.current_tick();
    let ready_at = later(born, shot.interval_ticks)?;
    let expires = later(born, projectile.life_ticks)?;
    let local =
        to_local(world, origin.map_entity, origin.point).ok_or(CombatReject::SpawnFailed)?;
    let map_angle = world
        .get::<Transform>(origin.map_entity)
        .ok_or(CombatReject::SpawnFailed)?
        .world_rotation();
    let angle = f64::from(direction.y).atan2(f64::from(direction.x)) + FRAC_PI_2 - map_angle;
    let uid = match &projectile.entity_prototype {
        Some(id) => world
            .spawn_prototype(id)
            .map_err(|_| CombatReject::SpawnFailed)?,
        None => world.spawn(),
    };

    let placed = if world.has::<Transform>(uid) {
        set_parent_with(world, uid, origin.map_entity, local, angle)
    } else {
        place(world, uid, Some(origin.map_entity), local, angle)
    };
    let velocity = direction * projectile.speed;
    let result = placed.map_err(|_| CombatReject::SpawnFailed).and_then(|_| {
        world
            .add_component(
                uid,
                Projectile {
                    shooter: request.actor,
                    weapon: request.weapon,
                    map,
                    velocity,
                    born,
                    expires,
                    last_step: born,
                    profile: projectile,
                },
            )
            .map_err(|_| CombatReject::SpawnFailed)?;
        // The factory and the transform setup raise synchronous events.
        if world.terminating_or_deleted(uid)
            || !world.has::<Projectile>(uid)
            || pose(world, uid).is_none_or(|actual| actual.map != map)
            || !authorized(world, &request.source, request.actor)
            || !active_weapon(world, request.actor, request.weapon)
            || !Arc::ptr_eq(&shot_profile(world, request.weapon)?, &shot)
            || supplier(world, request.weapon, &shot)? != ammo
        {
            return Err(CombatReject::SpawnFailed);
        }
        Ok(())
    });
    if let Err(error) = result {
        world.delete(uid);
        return Err(error);
    }

    world.get_mut::<AmmoSupply>(ammo).unwrap().rounds -= 1;
    set_ready(world, request.weapon, ready_at);
    world.dirty::<AmmoSupply>(ammo);
    Ok(CombatOutcome::Shot {
        projectile: uid,
        supplier: ammo,
        ready_at,
    })
}

pub(crate) fn later(tick: Tick, delay: u32) -> Result<Tick, CombatReject> {
    tick.0
        .checked_add(delay)
        .map(Tick)
        .ok_or(CombatReject::InvalidTime)
}

pub(crate) fn advance(world: &mut World, frame_time: f32) {
    let mut ids = world.query::<Projectile>().into_snapshot();
    ids.sort_unstable();
    for uid in ids {
        step(world, uid, frame_time);
    }
}

fn step(world: &mut World, uid: EntityUid, frame_time: f32) {
    let Some(projectile) = world.get::<Projectile>(uid).cloned() else {
        return;
    };
    let tick = world.current_tick();
    if world.terminating_or_deleted(uid) || projectile.last_step >= tick {
        return;
    }
    world.get_mut::<Projectile>(uid).unwrap().last_step = tick;
    let Some(origin) = pose(world, uid).filter(|origin| origin.map == projectile.map) else {
        end(world, uid, &projectile, Vec2::ZERO, ProjectileEnd::Expired);
        return;
    };
    let next = origin.point + projectile.velocity * frame_time;
    if tick > projectile.expires || !finite(next) {
        end(
            world,
            uid,
            &projectile,
            origin.point,
            ProjectileEnd::Expired,
        );
        return;
    }
    if let Some(contact) = first_contact(
        world,
        projectile.map,
        origin.point,
        next,
        projectile.profile.collision_mask,
        projectile.profile.obstacle_mask,
        &[uid, projectile.shooter, projectile.weapon],
    ) {
        let point = origin.point + (next - origin.point) * contact.fraction as f32;
        // Mark completion before the damage events, which may trigger other mechanics.
        if !world.queue_delete(uid) {
            return;
        }
        let damage = world.has::<Damageable>(contact.entity).then(|| {
            apply_hit(
                world,
                projectile.shooter,
                contact.entity,
                AttackKind::Shot,
                -projectile.velocity,
                &projectile.profile.damage,
            )
        });
        report(
            world,
            uid,
            &projectile,
            point,
            ProjectileEnd::Contact {
                collider: contact.entity,
                obstacle: contact.obstacle,
                damage,
            },
        );
    } else if tick == projectile.expires || set_world_position(world, uid, next).is_err() {
        end(world, uid, &projectile, next, ProjectileEnd::Expired);
    }
}

fn end(
    world: &mut World,
    uid: EntityUid,
    projectile: &Projectile,
    point: Vec2,
    result: ProjectileEnd,
) {
    if world.queue_delete(uid) {
        report(world, uid, projectile, point, result);
    }
}

fn report(
    world: &mut World,
    uid: EntityUid,
    projectile: &Projectile,
    point: Vec2,
    result: ProjectileEnd,
) {
    world.raise_broadcast(&mut ProjectileResolved {
        projectile: uid,
        shooter: projectile.shooter,
        weapon: projectile.weapon,
        map: projectile.map,
        point,
        result,
    });
}
