//! Presentation prototype selection for a full replication frame.

use std::sync::Arc;

use crucible_ecs::Component;

/// Overrides the prototype sent when an entity first enters a recipient's view.
///
/// The authoritative entity prototype is unchanged. `None` sends an entity without
/// a client prototype. Replication captures this selection when it first tracks the
/// entity. Later additions, changes, or removal do not alter the selection during
/// that entity's lifetime. Install it before the first replication update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrototypeOverride(pub Option<Arc<str>>);

impl Component for PrototypeOverride {}

/// A fixed player-facing label for a client presentation fixture.
///
/// Protocol adapters may send this with full metadata. It does not change the
/// authoritative prototype, interaction target, or access rules.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresentationName(pub Arc<str>);

impl Component for PresentationName {}

/// A presentation override whose stationary body must use server collision.
/// Without a server body, the client must disable collision for the stock fixture.
/// Install this before the entity first becomes visible to a client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuthoritativeStaticPhysics;

impl Component for AuthoritativeStaticPhysics {}
