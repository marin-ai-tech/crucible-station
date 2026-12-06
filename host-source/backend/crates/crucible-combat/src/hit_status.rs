use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::{ComponentSpec, FieldError, RegisterContext};
use crucible_proto::FieldType;
use crucible_status::{STATUS_DEFINITION_KIND, StatusError, apply_status};

use crate::{AppliedDamage, CombatOutcome, CombatResolved, MeleeKind};

struct MeleeHitStatus {
    status: String,
}

impl Component for MeleeHitStatus {}

pub fn register_melee_hit_status(ctx: &mut RegisterContext<'_>, name: &'static str) {
    ctx.component(
        ComponentSpec::<MeleeHitStatus>::new(name)
            .field(
                "status",
                FieldType::Prototype(STATUS_DEFINITION_KIND.to_owned()),
            )
            .from_prototype(|data| {
                let status = data
                    .string("status")?
                    .filter(|value| !value.trim().is_empty())
                    .ok_or_else(|| FieldError {
                        component: data.component().to_owned(),
                        field: "status".to_owned(),
                        pos: data.get("status").map(|node| node.pos),
                        message: "expected a melee hit status".to_owned(),
                    })?;
                Ok(MeleeHitStatus { status })
            }),
    );
}

pub fn apply_melee_hit_status(
    world: &mut World,
    event: &CombatResolved,
    mut report: impl FnMut(&World, EntityUid, Result<EntityUid, StatusError>),
) {
    let CombatOutcome::Melee {
        kind: MeleeKind::Light,
        contacts,
        ..
    } = &event.outcome
    else {
        return;
    };
    let Some(status) = world
        .get::<MeleeHitStatus>(event.request.weapon)
        .map(|effect| effect.status.clone())
    else {
        return;
    };
    for impact in contacts {
        if matches!(
            impact.damage,
            AppliedDamage::Changed(_) | AppliedDamage::Unchanged
        ) && impact.block.as_ref().is_none_or(|block| !block.raised)
        {
            let result = apply_status(world, impact.target, &status);
            report(world, impact.target, result);
        }
    }
}
