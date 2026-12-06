//! Server-side damage types, defence and an atomic state change.

mod amount;
mod healing;
mod operation;
mod prototypes;

pub use amount::{DamageAmount, DamageSpecifier};
pub use healing::{
    has_treatable_damage, heal_consuming_stack, read_healing_amount, read_healing_damage,
};
pub use operation::{
    BeforeDamageChanged, DamageChanged, DamageError, DamageModify, DamageOutcome, DamageProtection,
    Damageable, apply_damage, apply_damage_committing, apply_damage_consuming_solution,
    apply_damage_consuming_stack,
};
pub use prototypes::{
    DAMAGE_GROUP_KIND, DAMAGE_MODIFIER_SET_KIND, DAMAGE_TYPE_KIND, DamageCatalog, DamageModule,
};
