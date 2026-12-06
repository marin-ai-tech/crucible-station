//! Synchronizes movement and a humanoid collision fixture with vital state.

use crate::{VitalState, VitalStateChanged};
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{ActionStage, check_actor_action};
use crucible_physics::InputMover;
use crucible_physics::ecs::Fixtures;
use crucible_status::StatusChanged;

const STANDING_MASK: u32 = 30;
const DOWNED_MASK: u32 = 26;

struct VitalsMovementSystem(&'static str);

impl System for VitalsMovementSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        let player_prototype = self.0;
        init.subscribe::<InputMover, VitalStateChanged, _>(move |world, entity, state| {
            update_movement_eligibility(world, entity);
            if state.previous == VitalState::Alive || state.current == VitalState::Alive {
                update_human_fixture(
                    world,
                    entity,
                    player_prototype,
                    state.current == VitalState::Alive,
                );
            }
        });
        init.subscribe::<InputMover, StatusChanged, _>(|world, entity, _| {
            update_movement_eligibility(world, entity);
        });
    }
}

pub fn update_movement_eligibility(world: &mut World, entity: EntityUid) {
    let can_move = check_actor_action(world, entity, "move", ActionStage::Start).is_ok();
    if let Some(mover) = world.get_mut::<InputMover>(entity)
        && mover.set_can_move(can_move)
    {
        world.dirty::<InputMover>(entity);
    }
}

fn update_human_fixture(
    world: &mut World,
    entity: EntityUid,
    player_prototype: &str,
    standing: bool,
) {
    if world.entity_meta(entity).and_then(|meta| meta.prototype()) != Some(player_prototype) {
        return;
    }
    let Some(fixtures) = world.get_mut::<Fixtures>(entity) else {
        return;
    };
    let (before, after) = if standing {
        (DOWNED_MASK, STANDING_MASK)
    } else {
        (STANDING_MASK, DOWNED_MASK)
    };
    if let Some((_, fixture)) = fixtures.fixtures.iter_mut().find(|(id, _)| id == "fix1")
        && fixture.collision_mask == before
    {
        fixture.collision_mask = after;
        world.dirty::<Fixtures>(entity);
    }
}

/// Keeps a host's humanoid movement and collision fixture in step with state changes.
pub fn register(ctx: &mut RegisterContext<'_>, player_prototype: &'static str) {
    ctx.system(VitalsMovementSystem(player_prototype));
}
