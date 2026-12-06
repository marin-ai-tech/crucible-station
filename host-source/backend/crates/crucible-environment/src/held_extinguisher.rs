//! Ordinary bound use of an explicitly configured, held game extinguisher.

use crate::{FireCooling, FireScopeId, owns_fire_observer, queue_fire_cooling};
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_items::Item;
use crucible_map::Transform;
use crucible_players::{ConnectionId, NetUserId};
use crucible_replication::{ButtonState, InputCommandReceived, InputControl, ReplicationState};
use crucible_vitals::{VitalState, Vitals};

type Origin = (ConnectionId, InputControl);

#[derive(Clone, Copy)]
pub struct ExtinguisherPolicy {
    pub tool: &'static str,
    pub target: &'static str,
    pub owner: fn(&World, EntityUid, Origin) -> Option<&NetUserId>,
    pub visible: fn(&World, EntityUid, EntityUid) -> bool,
}

/// Reach in tiles for a held extinguisher.
pub const REACH: f32 = 1.5;

#[derive(Clone, Copy, PartialEq, Eq)]
struct HeldPermit {
    request: FireCooling,
    origin: Origin,
    identity: u64,
    revision: u64,
    teleport: u32,
}

#[derive(Default)]
struct Extinguisher(Option<HeldPermit>);
impl Component for Extinguisher {}

struct Target(FireScopeId);
impl Component for Target {}

/// Make the existing mounted fire observer an opt-in player target.
pub fn install_fire_extinguisher_target(
    world: &mut World,
    target: EntityUid,
    scope: FireScopeId,
) -> bool {
    owns_fire_observer(world, scope, target) && world.add_component(target, Target(scope)).is_ok()
}

fn interaction(request: FireCooling) -> InteractionRequest {
    InteractionRequest {
        actor: request.actor,
        target: request.target,
        kind: InteractionKind::Using {
            used: request.suppressant,
        },
        range: REACH,
    }
}

fn permit(world: &World, request: FireCooling, origin: Origin) -> Option<HeldPermit> {
    let policy = world.resource::<ExtinguisherPolicy>()?;
    let user = (policy.owner)(world, request.actor, origin)?;
    let actor = world.get::<Transform>(request.actor)?;
    let target = world.get::<Transform>(request.target)?;
    let tool = world.get::<Transform>(request.suppressant)?;
    let item = world.get::<Item>(request.suppressant)?;
    let replication = world.resource::<ReplicationState>()?.lock();
    if replication.controlled_entity(user) != Some(request.actor)
        || !replication.is_visible(user, request.target)
    {
        return None;
    }
    drop(replication);
    let grid = actor.grid_uid()?;
    if target.grid_uid() != Some(grid)
        || tool.parent() != Some(request.actor)
        || world.get::<Target>(request.target)?.0 != request.scope
        || active_hand_item(world, request.actor) != Ok(Some(request.suppressant))
        || world.get::<Vitals>(request.actor)?.state() != VitalState::Alive
        || check_reach(world, interaction(request)).is_err()
        || !(policy.visible)(world, request.actor, request.target)
    {
        return None;
    }
    Some(HeldPermit {
        request,
        origin,
        identity: item.identity(),
        revision: item.location_revision(),
        teleport: actor.teleport_count(),
    })
}

fn allowed(world: &World, request: FireCooling) -> bool {
    world
        .get::<Extinguisher>(request.suppressant)
        .and_then(|tool| tool.0)
        .is_some_and(|saved| {
            saved.request == request && permit(world, request, saved.origin) == Some(saved)
        })
}

fn use_extinguisher(
    world: &mut World,
    actor: EntityUid,
    input: &InputCommandReceived,
) -> Option<()> {
    let origin = input.origin?;
    let target = world.entity_by_net(input.target?)?;
    let suppressant = active_hand_item(world, actor).ok()??;
    let previous = world.get::<Extinguisher>(suppressant)?.0;
    let scope = world.get::<Target>(target)?.0;
    let request = FireCooling {
        scope,
        target,
        actor,
        suppressant,
    };
    let prepared = permit(world, request, origin)?;
    check_hand_interaction(world, interaction(request)).ok()?;
    if permit(world, request, origin) != Some(prepared) {
        return None;
    }
    world.get_mut::<Extinguisher>(suppressant)?.0 = Some(prepared);
    if queue_fire_cooling(world, request, allowed).is_err() {
        world.get_mut::<Extinguisher>(suppressant)?.0 = previous;
        return None;
    }
    Some(())
}

struct ExtinguisherSystem(ExtinguisherPolicy);

impl System for ExtinguisherSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.insert_resource(self.0);
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() == "Use" && input.state == ButtonState::Down {
                let _ = use_extinguisher(world, actor, input);
            }
        });
    }
}

pub fn register(ctx: &mut RegisterContext<'_>, policy: ExtinguisherPolicy) {
    ctx.component(ComponentSpec::<Extinguisher>::new(policy.tool).from_default())
        .component(ComponentSpec::<Target>::new(policy.target))
        .system(ExtinguisherSystem(policy));
}
