//! Station's replicated chamber and magazine state.

use crucible_ecs::{Component, ComponentRegistry, NetworkPolicy, Tick};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_items::equipped_item;
use crucible_replication::{
    FieldSelection, NeutralValue as N, ReplicatedComponents, ReplicationError, StateContext,
};

pub(crate) const MAGAZINE: &str = "gun_magazine";
pub(crate) const CHAMBER: &str = "gun_chamber";

#[derive(Default)]
pub(crate) struct GunReaction {
    pub(crate) ready: Tick,
    pub(crate) shots: u32,
}
impl Component for GunReaction {}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<GunReaction>::new("StationGunReaction")
            .network(NetworkPolicy::AllViewers)
            .from_default(),
    );
}

pub(crate) fn register_replicated(
    replicated: &mut ReplicatedComponents,
    registry: &ComponentRegistry,
) -> Result<(), ReplicationError> {
    replicated.register::<GunReaction>(registry, gun_state)
}

fn gun_state(ctx: &StateContext<'_>, reaction: &GunReaction, _: FieldSelection) -> N {
    let world = ctx.world();
    N::Struct(vec![
        ("ready".into(), N::UInt(reaction.ready.0.into())),
        ("shots".into(), N::UInt(reaction.shots.into())),
        (
            MAGAZINE.into(),
            ctx.entity(equipped_item(world, ctx.uid(), MAGAZINE)),
        ),
        (
            CHAMBER.into(),
            ctx.entity(equipped_item(world, ctx.uid(), CHAMBER)),
        ),
    ])
}
