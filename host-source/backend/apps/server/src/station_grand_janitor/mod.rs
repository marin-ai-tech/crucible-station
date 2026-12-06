//! Grand liquid spills and conservation of mixtures on the installed Station.

use crucible_ecs::{EntityUid, World};
use crucible_ext::RegisterContext;

use super::station_device_input;

mod case;

pub(crate) use case::{PRESET, SEED, run};

pub(crate) mod spill {
    use crucible_interaction::INTERACTION_FEEDBACK;
    use crucible_replication::{EventTarget, NeutralValue, send_network_event};

    const RANGE: f32 = 1.5;
    const EXPANDED_IN_ROUND: Option<fn(&World) -> bool> = None;
    const EXPANDED_SPILL_CLEANED: Option<fn(&mut World, u32)> = None;

    include!("spill.rs");

    use super::grand_active;

    fn feedback(world: &mut World, actor: EntityUid, text: &'static str) {
        let Some(user) = world
            .resource::<Players>()
            .and_then(|players| players.user_of(actor))
            .cloned()
        else {
            return;
        };
        send_network_event(
            world,
            EventTarget::Player(user),
            INTERACTION_FEEDBACK,
            NeutralValue::str(text),
        );
    }
}

mod transfer {
    use super::grand_active;

    include!("transfer.rs");
}

struct GrandLiquidGrid {
    round: u32,
    grid: EntityUid,
}

fn grand_active(world: &World) -> bool {
    world.resource::<GrandLiquidGrid>().is_some_and(|state| {
        world
            .resource::<crucible_loop::CurrentRoundPhase>()
            .is_some_and(|phase| phase.round == state.round)
            && !world.terminating_or_deleted(state.grid)
    })
}

pub(crate) fn install(
    world: &mut World,
    grid: EntityUid,
    entities: &[EntityUid],
    round: u32,
) -> Result<(), String> {
    spill::compose_grand_map_mops(world, grid, entities)?;
    world.insert_resource(GrandLiquidGrid { round, grid });
    Ok(())
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    spill::register(ctx);
    transfer::register(ctx);
}
