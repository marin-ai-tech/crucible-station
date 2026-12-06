//! Gravity metadata shared by maps and their protocol adapters.

use crucible_ecs::{Component, NetworkPolicy};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_proto::FieldType;

/// Grid gravity metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gravity {
    /// The map marks gravity as enabled.
    pub enabled: bool,
    /// The grid has inherent gravity.
    pub inherent: bool,
}
impl Component for Gravity {}

/// Gravity metadata for an entity that can become weightless.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GravityAffected {
    /// Current weightlessness flag.
    pub weightless: bool,
}
impl Component for GravityAffected {}

/// Registers the gravity metadata accepted in map and entity prototypes.
pub fn register_map_gravity(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<Gravity>::new("Gravity")
            .field("enabled", FieldType::Bool)
            .field("inherent", FieldType::Bool)
            .field("gravityShakeSound", FieldType::Any)
            .network(NetworkPolicy::AllViewers)
            .from_prototype(|d| {
                Ok(Gravity {
                    enabled: d.bool("enabled")?.unwrap_or(false),
                    inherent: d.bool("inherent")?.unwrap_or(false),
                })
            }),
    )
    .component(
        ComponentSpec::<GravityAffected>::new("GravityAffected")
            .network(NetworkPolicy::AllViewers)
            .from_default(),
    );
}
