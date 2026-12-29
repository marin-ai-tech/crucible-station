//! Server-side combat intents and results. The direction comes from the simulation transform.

mod collision;
mod guard;
mod hit_status;
mod intents;
mod melee_reaction;
mod profiles;
mod projectile;
mod restraints;
mod shield_action;

use std::fmt;

use crucible_damage::{DamageOutcome, DamageSpecifier};
use crucible_ecs::{Component, EntityUid, Tick, World};
use crucible_map::{MapId, Vec2};
use crucible_players::{ConnectionId, NetUserId};

pub use guard::{GuardChanged, set_guard};

/// Attacker for a synchronous combat damage operation, if one is active on `target`.
pub fn applying_hit_actor(world: &World, target: EntityUid) -> Option<EntityUid> {
    guard::applying_hit_actor(world, target)
}
pub use hit_status::{apply_melee_hit_status, register_melee_hit_status};
pub use intents::submit;
pub use melee_reaction::{
    MeleeReaction, apply_melee_reaction, register_melee_reaction, stop_melee_reaction,
};
pub use profiles::{CombatModule, GuardProfile, MeleeProfile, ProjectileProfile, ShotProfile};
pub use projectile::{Projectile, ProjectileEnd, ProjectileResolved};
pub use restraints::{
    RestraintAction, complete_restraint_action, is_restraint, register_restraints,
    restraint_action, restraints_of, subscribe_restraint_use, subscribe_restraints,
};
pub use shield_action::{
    ShieldAction, register_shield_action, synchronize_shield_action, toggle_shield_action,
};

pub const MODULE_ID: &str = "combat";
pub const ACTION_ATTACK: &str = "attack";
pub const ACTION_BLOCK: &str = "block";
/// Identifier of a normalized intent in the user input queue.
pub const COMBAT_INPUT_EVENT: &str = "combat-input";

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum CombatSource {
    /// A command binding certified by the server-side input adapter.
    Player {
        user: NetUserId,
        connection: ConnectionId,
    },
    /// A call from a server mechanic for an actor without a user session.
    Server,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum MeleeKind {
    Light,
    Heavy,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum AttackKind {
    Light,
    Heavy,
    Shot,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CombatAction {
    /// A light strike picks one target. A heavy strike finds targets itself.
    Melee {
        kind: MeleeKind,
        target: Option<EntityUid>,
    },
    Shoot {
        map: MapId,
        point: Vec2,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct CombatIntent {
    pub id: u64,
    pub source: CombatSource,
    pub actor: EntityUid,
    pub weapon: EntityUid,
    pub action: CombatAction,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CombatReject {
    Unavailable,
    Unauthorized,
    Incapacitated,
    NotHeld,
    InvalidAim,
    NoProfile,
    Cooldown,
    Busy,
    StaleRequest,
    NoAmmunition,
    IncompatibleAmmunition,
    SpawnFailed,
    InvalidTime,
}

impl fmt::Display for CombatReject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for CombatReject {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AppliedDamage {
    Changed(DamageSpecifier),
    Unchanged,
    Cancelled,
    Rejected,
}

impl AppliedDamage {
    fn from_damage(value: Result<DamageOutcome, crucible_damage::DamageError>) -> Self {
        match value {
            Ok(DamageOutcome::Changed(change)) => Self::Changed(change.applied().clone()),
            Ok(DamageOutcome::Unchanged) => Self::Unchanged,
            Ok(DamageOutcome::Cancelled) => Self::Cancelled,
            Err(_) => Self::Rejected,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct BlockImpact {
    pub item: EntityUid,
    pub raised: bool,
    pub item_damage: AppliedDamage,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Impact {
    pub target: EntityUid,
    pub damage: AppliedDamage,
    pub block: Option<BlockImpact>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CombatOutcome {
    Melee {
        kind: MeleeKind,
        contacts: Vec<Impact>,
        ready_at: Tick,
    },
    Shot {
        projectile: EntityUid,
        supplier: EntityUid,
        ready_at: Tick,
    },
    Rejected(CombatReject),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CombatReply {
    Queued { resolves_at: Tick },
    Resolved(CombatOutcome),
}

/// Raised once after a request is authoritatively completed.
#[derive(Clone, Debug, PartialEq)]
pub struct CombatResolved {
    pub request: CombatIntent,
    pub outcome: CombatOutcome,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MeleeWeapon {
    pub(crate) light: Option<String>,
    pub(crate) heavy: Option<String>,
    pub(crate) ready_at: Tick,
}

impl Component for MeleeWeapon {}

impl MeleeWeapon {
    pub fn new(light: Option<String>, heavy: Option<String>) -> Self {
        Self {
            light,
            heavy,
            ready_at: Tick::ZERO,
        }
    }

    pub fn profile(&self, kind: MeleeKind) -> Option<&str> {
        match kind {
            MeleeKind::Light => self.light.as_deref(),
            MeleeKind::Heavy => self.heavy.as_deref(),
        }
    }

    pub fn ready_at(&self) -> Tick {
        self.ready_at
    }
}

/// The profile of strike `kind` of weapon `weapon` from the combat catalogue: what the server applies to the strike.
/// `None` means the entity has no `MeleeWeapon` or no such strike.
pub fn melee_profile_of(
    world: &crucible_ecs::World,
    weapon: EntityUid,
    kind: MeleeKind,
) -> Option<std::sync::Arc<MeleeProfile>> {
    intents::melee_profile(world, weapon, kind).ok()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RangedWeapon {
    pub(crate) profile: String,
    pub(crate) ready_at: Tick,
}

impl Component for RangedWeapon {}

impl RangedWeapon {
    pub fn new(profile: impl Into<String>) -> Self {
        Self {
            profile: profile.into(),
            ready_at: Tick::ZERO,
        }
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    pub fn ready_at(&self) -> Tick {
        self.ready_at
    }
}

/// One uniform provider. Slot placement belongs to the items module.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AmmoSupply {
    pub(crate) ammunition: String,
    pub(crate) rounds: u32,
}

impl Component for AmmoSupply {}

impl AmmoSupply {
    pub fn new(ammunition: impl Into<String>, rounds: u32) -> Self {
        Self {
            ammunition: ammunition.into(),
            rounds,
        }
    }

    pub fn ammunition(&self) -> &str {
        &self.ammunition
    }

    pub fn rounds(&self) -> u32 {
        self.rounds
    }

    /// Adds one round while fewer than `capacity` are left, as a cell that charges itself does.
    /// False when it is full.
    pub fn recharge(&mut self, capacity: u32) -> bool {
        if self.rounds >= capacity {
            return false;
        }
        self.rounds += 1;
        true
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CombatGuard {
    pub(crate) profile: String,
    pub(crate) raised: Option<(EntityUid, CombatSource)>,
}

impl Component for CombatGuard {}

impl CombatGuard {
    pub fn new(profile: impl Into<String>) -> Self {
        Self {
            profile: profile.into(),
            raised: None,
        }
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    pub fn raised_by(&self) -> Option<EntityUid> {
        self.raised.as_ref().map(|(actor, _)| *actor)
    }
}
