//! What a player saw when it acted.
//!
//! A client shows other entities a little in the past: it interpolates between snapshots it
//! already has. Its adapter reports that render delay ([`ViewDelays`]). While a player's input is
//! dispatched, [`active_input_view`] names the player's entity, the tick of its command and its
//! render delay, so a rule that targets a moving entity can look at the target where the player
//! saw it. Replication only carries this moment; the rules decide what to do with it, for
//! example with a position history and a reach check.

use std::collections::BTreeMap;

use crucible_ecs::{EntityUid, Tick, World};
use crucible_players::NetUserId;

/// Render delay of each player's client in milliseconds, as its adapter reports or estimates it.
/// Players without an entry (agents, adapters without a render delay) act on the current tick.
#[derive(Default)]
pub struct ViewDelays(BTreeMap<NetUserId, u16>);

impl ViewDelays {
    /// Sets the render delay of `user`.
    pub fn set(world: &mut World, user: &NetUserId, delay_ms: u16) {
        if world.resource::<Self>().is_none() {
            world.insert_resource(Self::default());
        }
        if let Some(delays) = world.resource_mut::<Self>() {
            delays.0.insert(user.clone(), delay_ms);
        }
    }

    /// Forgets the render delay of `user`, for example when it disconnects.
    pub fn clear(world: &mut World, user: &NetUserId) {
        if let Some(delays) = world.resource_mut::<Self>() {
            delays.0.remove(user);
        }
    }

    /// The render delay of `user`, if its adapter reported one.
    pub fn get(world: &World, user: &NetUserId) -> Option<u16> {
        world.resource::<Self>()?.0.get(user).copied()
    }
}

/// The moment a player acted on: its controlled entity, the client tick of its command and the
/// render delay of its client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputView {
    pub actor: EntityUid,
    pub client_tick: Tick,
    pub delay_ms: u16,
}

#[derive(Default)]
struct ActiveInputView(Option<InputView>);

/// The view of the player whose input is being dispatched or checked now, if its adapter reported
/// a render delay.
pub fn active_input_view(world: &World) -> Option<InputView> {
    world.resource::<ActiveInputView>()?.0
}

/// Runs `f` with `view` as the active input view and restores the previous one afterwards.
pub fn with_input_view<R>(
    world: &mut World,
    view: Option<InputView>,
    f: impl FnOnce(&mut World) -> R,
) -> R {
    let previous = world
        .insert_resource(ActiveInputView(view))
        .and_then(|active| active.0);
    let result = f(world);
    world.insert_resource(ActiveInputView(previous));
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn views_nest_and_restore_and_delays_are_per_user() {
        let (mut world, _) = World::builder().build().unwrap();
        let user = NetUserId::new("viewer");
        assert_eq!(ViewDelays::get(&world, &user), None);
        ViewDelays::set(&mut world, &user, 67);
        assert_eq!(ViewDelays::get(&world, &user), Some(67));
        assert_eq!(ViewDelays::get(&world, &NetUserId::new("other")), None);

        let actor = world.spawn();
        let outer = InputView {
            actor,
            client_tick: Tick(10),
            delay_ms: 67,
        };
        let inner = InputView {
            client_tick: Tick(11),
            ..outer
        };
        assert_eq!(active_input_view(&world), None);
        with_input_view(&mut world, Some(outer), |world| {
            assert_eq!(active_input_view(world), Some(outer));
            with_input_view(world, Some(inner), |world| {
                assert_eq!(active_input_view(world), Some(inner));
            });
            with_input_view(world, None, |world| {
                assert_eq!(active_input_view(world), None);
            });
            assert_eq!(active_input_view(world), Some(outer));
        });
        assert_eq!(active_input_view(&world), None);
        ViewDelays::clear(&mut world, &user);
        assert_eq!(ViewDelays::get(&world, &user), None);
    }
}
