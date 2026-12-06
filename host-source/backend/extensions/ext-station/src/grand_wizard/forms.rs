//! Temporary physical bodies with the original equipment held off-map.

use std::collections::BTreeMap;

use crucible_damage::{Damageable, apply_damage};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_ext::SpawnExt;
use crucible_map::{Map, MapGrid, Transform, Vec2, create_map, get_tile, place, set_parent_with};
use crucible_physics::ecs::Physics;
use crucible_players::Players;
use crucible_roles::{AdmissionContext, Mind, is_authoritative, replace_body};
use crucible_vitals::{VitalState, Vitals};

const MOTH: &str = "CrucibleWizardMothBody";
const DURATION: u32 = 120;

#[derive(Clone, Copy)]
struct Transformation {
    mind: EntityUid,
    original: EntityUid,
    temporary: EntityUid,
    original_grid: EntityUid,
    original_point: Vec2,
    original_rotation: f64,
    until: Tick,
}

pub(super) struct Forms {
    vault: EntityUid,
    pending: BTreeMap<EntityUid, Transformation>,
}

impl Forms {
    pub(super) fn new(world: &mut World) -> Self {
        let (vault, map) = create_map(world);
        Map::set_map_paused(world, map, true);
        Self {
            vault,
            pending: BTreeMap::new(),
        }
    }

    pub(super) fn clean_up(self, world: &mut World) {
        for form in self.pending.into_values() {
            world.delete(form.temporary);
            world.delete(form.original);
        }
        world.delete(self.vault);
    }
}

fn admission(world: &World, mind: EntityUid, actor: EntityUid) -> Option<AdmissionContext> {
    let binding = world.get::<Mind>(mind)?;
    let connection = world
        .resource::<Players>()?
        .session(binding.user())?
        .connection();
    let context = AdmissionContext::capture(world, binding.user(), connection).ok()?;
    is_authoritative(world, &context, actor).then_some(context)
}

pub(super) fn change(world: &mut World, original: EntityUid) -> Option<()> {
    let run = super::current(world, crucible_loop::RoundPhase::InRound)?;
    let vault = run.forms.vault;
    let now = world.current_tick();
    let until = Tick(now.0.checked_add(DURATION)?);
    let mind = world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .find(|&uid| {
            world
                .get::<Mind>(uid)
                .is_some_and(|mind| mind.body() == original && mind.round() == run.round)
        })?;
    if run.forms.pending.contains_key(&mind) {
        return None;
    }
    let context = admission(world, mind, original)?;
    let start = world.get::<Transform>(original)?;
    let (original_grid, original_point, original_rotation) = (
        start.grid_uid()?,
        start.local_position(),
        start.local_rotation(),
    );
    let temporary = world.spawn_prototype(MOTH).ok()?;
    if place(
        world,
        temporary,
        Some(original_grid),
        original_point,
        original_rotation,
    )
    .is_err()
        || set_parent_with(world, original, vault, Vec2::ZERO, 0.0).is_err()
    {
        world.delete(temporary);
        return None;
    }
    if replace_body(world, &context, temporary).is_err() {
        let _ = set_parent_with(
            world,
            original,
            original_grid,
            original_point,
            original_rotation,
        );
        world.delete(temporary);
        return None;
    }
    world
        .resource_mut::<super::WizardRun>()?
        .forms
        .pending
        .insert(
            mind,
            Transformation {
                mind,
                original,
                temporary,
                original_grid,
                original_point,
                original_rotation,
                until,
            },
        );
    Some(())
}

fn position(world: &World, form: Transformation) -> (EntityUid, Vec2, f64) {
    let previous = (
        form.original_grid,
        form.original_point,
        form.original_rotation,
    );
    world
        .get::<Transform>(form.temporary)
        .and_then(|pose| {
            Some((
                pose.grid_uid()?,
                pose.local_position(),
                pose.local_rotation(),
            ))
        })
        .unwrap_or(previous)
}

fn complete(world: &mut World, form: Transformation, vault: EntityUid) -> Option<()> {
    let context = admission(world, form.mind, form.temporary)?;
    let (grid, at, rotation) = position(world, form);
    let collidable = world.get::<Physics>(form.temporary)?.can_collide;
    world.get_mut::<Physics>(form.temporary)?.can_collide = false;
    let mut result = None;
    if get_tile(world, grid, MapGrid::tile_indices(at)).is_some_and(|tile| !tile.is_empty())
        && super::grand_dock::landing_is_free(world, form.original, grid, at)
        && set_parent_with(world, form.original, grid, at, rotation).is_ok()
    {
        if replace_body(world, &context, form.original).is_ok() {
            result = Some(());
        } else {
            let _ = set_parent_with(world, form.original, vault, Vec2::ZERO, 0.0);
        }
    }
    if result.is_some() {
        if let Some(damage) = world
            .get::<Damageable>(form.temporary)
            .map(|body| body.damage().clone())
        {
            let _ = apply_damage(world, form.original, damage);
        }
        world.delete(form.temporary);
    } else if let Some(body) = world.get_mut::<Physics>(form.temporary) {
        body.can_collide = collidable;
    }
    result
}

pub(super) fn restore_due(world: &mut World) {
    let Some(run) = super::current(world, crucible_loop::RoundPhase::InRound) else {
        return;
    };
    let vault = run.forms.vault;
    let now = world.current_tick();
    let pending: Vec<_> = run
        .forms
        .pending
        .values()
        .copied()
        .filter(|form| {
            now >= form.until
                || world
                    .get::<Vitals>(form.temporary)
                    .is_some_and(|vital| vital.state() == VitalState::Dead)
        })
        .collect();
    for form in pending {
        if complete(world, form, vault).is_some() {
            world
                .resource_mut::<super::WizardRun>()
                .unwrap()
                .forms
                .pending
                .remove(&form.mind);
        }
    }
}
