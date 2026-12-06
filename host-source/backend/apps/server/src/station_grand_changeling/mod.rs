//! The opt-in Grand changeling rule for an installed Station package.

use crucible_roles::ParticipantAdmitted;

use super::station_body_appearance::{OrganProfile, spawn_organs};
use super::station_classic_dynamic::{consented_connection, hidden_role_permitted};
use super::timed_use::feedback;

include!("shared.rs");

mod case;
pub(crate) use case::{SEED, run};

struct CrewAppearance;

impl System for CrewAppearance {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<ParticipantAdmitted, _>(|world, event| {
            if active_preset(world) == Some(PRESET) && !event.admission.reused {
                spawn_organs(world, event.admission.body, &OrganProfile::default());
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    register_changeling(ctx);
    ctx.system(CrewAppearance);
}
