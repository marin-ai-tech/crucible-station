//! Event-time receipt for an item put down by a bound player input.

use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::release_held_at;
use crucible_items::{Item, item_location};
use crucible_map::{Transform, Vec2};
use crucible_players::{ConnectionId, Players};
use crucible_replication::{ButtonState, InputCommandReceived};

use crate::{AdmissionContext, is_authoritative};

/// Server-only identity of an accepted Drop input.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GroundDropInput {
    pub connection: ConnectionId,
    pub generation: u64,
    pub round: u32,
    pub sequence: u32,
}

struct CommittedGroundDrop {
    item: EntityUid,
    parent: EntityUid,
    position: Vec2,
    revision: u64,
    input: GroundDropInput,
}
impl Component for CommittedGroundDrop {}

#[derive(Clone)]
pub struct GroundDropReceipt {
    actor: AdmissionContext,
    input: GroundDropInput,
    item: EntityUid,
    parent: EntityUid,
    position: Vec2,
    revision: u64,
}

pub fn session_context(world: &World, actor: EntityUid) -> Option<(AdmissionContext, u64)> {
    let players = world.resource::<Players>()?;
    let user = players.user_of(actor)?;
    let session = players.session(user)?;
    Some((
        AdmissionContext::capture(world, user, session.connection()).ok()?,
        session.control_generation(),
    ))
}

impl GroundDropReceipt {
    /// Capture only a committed Drop matching this exact accepted input and item.
    pub fn capture(
        world: &World,
        actor: EntityUid,
        item: EntityUid,
        input: GroundDropInput,
    ) -> Option<Self> {
        let (context, generation) = session_context(world, actor)?;
        if context.connection != input.connection
            || context.round != input.round
            || generation != input.generation
        {
            return None;
        }
        let marker = world.get::<CommittedGroundDrop>(actor)?;
        if marker.input != input || marker.item != item {
            return None;
        }
        Some(Self {
            actor: context,
            input,
            item,
            parent: marker.parent,
            position: marker.position,
            revision: marker.revision,
        })
    }
    /// Check identity, current controlled session and that the same item still rests at the committed location.
    pub fn committed(&self, world: &World, actor: EntityUid) -> bool {
        is_authoritative(world, &self.actor, actor)
            && session_context(world, actor)
                .is_some_and(|(_, generation)| generation == self.input.generation)
            && world.get::<CommittedGroundDrop>(actor).is_some_and(|m| {
                m.input == self.input
                    && m.item == self.item
                    && m.parent == self.parent
                    && m.position == self.position
                    && m.revision == self.revision
            })
            && !world.terminating_or_deleted(self.item)
            && world
                .get::<Item>(self.item)
                .is_some_and(|item| item.location_revision() == self.revision)
            && item_location(world, self.item).is_none()
            && world.get::<Transform>(self.item).is_some_and(|t| {
                t.parent() == Some(self.parent) && t.local_position() == self.position
            })
    }
    pub fn location(&self) -> (EntityUid, Vec2) {
        (self.parent, self.position)
    }
}

/// Identify a bound Drop while its actor still controls the originating session.
pub fn identify(
    world: &World,
    actor: EntityUid,
    input: &InputCommandReceived,
) -> Option<GroundDropInput> {
    let (connection, control) = input.origin?;
    if input.function.as_ref() != "Drop"
        || input.state != ButtonState::Down
        || control.entity != actor
    {
        return None;
    }
    let (context, generation) = session_context(world, actor)?;
    (context.connection == connection
        && context.round == control.round
        && generation == control.generation)
        .then_some(GroundDropInput {
            connection,
            generation,
            round: context.round,
            sequence: input.sequence,
        })
}

/// Records the accepted input after the item was released onto the floor.
pub fn record(
    world: &mut World,
    actor: EntityUid,
    item: EntityUid,
    placement: (EntityUid, Vec2),
    input: GroundDropInput,
) {
    let (parent, position) = placement;
    if session_context(world, actor).is_some_and(|(context, generation)| {
        context.connection == input.connection
            && context.round == input.round
            && generation == input.generation
    }) {
        let Some(revision) = world.get::<Item>(item).map(Item::location_revision) else {
            return;
        };
        let marker = CommittedGroundDrop {
            item,
            parent,
            position,
            revision,
            input,
        };
        if let Some(existing) = world.get_mut::<CommittedGroundDrop>(actor) {
            *existing = marker;
        } else {
            let _ = world.add_component(actor, marker);
        }
    }
}

pub fn release_from_input(
    world: &mut World,
    actor: EntityUid,
    item: EntityUid,
    parent: EntityUid,
    position: Vec2,
    input: &InputCommandReceived,
) -> bool {
    let source = identify(world, actor, input);
    if !release_held_at(world, actor, item, parent, position) {
        return false;
    }
    if let Some(source) = source {
        record(world, actor, item, (parent, position), source);
    }
    true
}

pub fn register(ctx: &mut RegisterContext<'_>, component: &'static str) {
    ctx.component(ComponentSpec::<CommittedGroundDrop>::new(component));
}
