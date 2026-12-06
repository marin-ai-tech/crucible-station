use crucible_ecs::{Component, EntityUid, NetworkPolicy, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext};

use crate::{CombatOutcome, CombatResolved, CombatSource, MeleeKind};

#[derive(Default)]
pub struct MeleeReaction {
    pub ready: Tick,
    pub attacking: bool,
    pub swing_left: bool,
    stop: Option<(CombatSource, u64)>,
}

impl Component for MeleeReaction {}

pub fn register_melee_reaction(ctx: &mut RegisterContext<'_>, name: &'static str) {
    ctx.component(
        ComponentSpec::<MeleeReaction>::new(name)
            .network(NetworkPolicy::AllViewers)
            .from_default(),
    );
}

/// Records the stop only after the caller authorizes the input.
pub fn stop_melee_reaction(world: &mut World, weapon: EntityUid, source: CombatSource, id: u64) {
    if let Some(state) = world.get_mut::<MeleeReaction>(weapon) {
        state.stop = Some((source, id));
        if state.attacking {
            state.attacking = false;
            world.dirty::<MeleeReaction>(weapon);
        }
    }
}

pub fn apply_melee_reaction(world: &mut World, event: &CombatResolved) {
    let CombatOutcome::Melee { kind, ready_at, .. } = event.outcome else {
        return;
    };
    let weapon = event.request.weapon;
    if let Some(state) = world.get_mut::<MeleeReaction>(weapon) {
        state.ready = ready_at;
        if kind == MeleeKind::Heavy {
            state.attacking = !state.stop.as_ref().is_some_and(|(source, sequence)| {
                source == &event.request.source && *sequence > event.request.id
            });
            state.swing_left = !state.swing_left;
        }
        world.dirty::<MeleeReaction>(weapon);
    }
}
