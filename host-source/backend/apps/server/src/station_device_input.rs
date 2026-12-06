//! Timing and provenance for Station controls triggered by player input.

use crucible_ecs::Tick;
use crucible_players::ConnectionId;
use crucible_replication::InputControl;

pub(crate) type Origin = (ConnectionId, InputControl);

/// Input timing for station equipment controls that revalidate the bound actor at execution.
/// Stock ticks include a render delay. Preserve the established AME limit and reject future ticks.
pub(crate) const MAX_BOUND_DEVICE_INPUT_AGE: u32 = 90;

pub(crate) fn device_use_tick_is_current(now: Tick, client_tick: Tick) -> bool {
    now.0
        .checked_sub(client_tick.0)
        .is_some_and(|age| age <= MAX_BOUND_DEVICE_INPUT_AGE)
}
