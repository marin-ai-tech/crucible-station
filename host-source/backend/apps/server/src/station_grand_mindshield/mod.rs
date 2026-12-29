//! Installed Grand MindShield installation and recruitment encounter.

use super::station_grand_chemistry;

mod case;

include!("shared.rs");

pub(crate) use case::{PRESET, SEED, run};

pub(crate) fn select(ctx: &mut RegisterContext<'_>) {
    ctx.resource(Enabled);
}

struct InitialProtection;

impl System for InitialProtection {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<ParticipantAdmitted, _>(|world, event| {
            if super::station_grand_antagonists::active_mode(world).is_some_and(|preset| {
                preset == PRESET || preset == super::station_grand_revolution::PRESET
            }) && let Some(role) = &event.admission.public_role
            {
                apply_initial(world, event.admission.body, role);
            }
        });
    }
}

pub(crate) fn register_signed(ctx: &mut RegisterContext<'_>) {
    register_protection(ctx);
    ctx.system(InitialProtection);
    register(ctx);
}

pub(crate) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    [APPLICATOR, FLASH]
        .into_iter()
        .find(|id| prototypes.get(crucible_ext::ENTITY_KIND, id).is_none())
}
