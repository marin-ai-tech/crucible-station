//! The opt-in Grand changeling rule for an installed Station package.

use crucible_roles::ParticipantAdmitted;

use super::station_body_appearance::{OrganProfile, spawn_organs};
use super::station_classic_dynamic::{consented_connection, hidden_role_permitted};
use super::station_grand_antagonists::{active_mode, least_crew};
use super::station_grand_shift;
use super::timed_use::feedback;

include!("shared.rs");

mod case;
pub(crate) use case::{SEED, run};

pub(super) fn shift_results(world: &World) -> Vec<ObjectiveOutcome> {
    ResultProvider.objectives(world)
}

struct CrewAppearance;

impl System for CrewAppearance {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<ParticipantAdmitted, _>(|world, event| {
            // The shift gives every person a body by itself.
            if active_mode(world) == Some(PRESET)
                && !station_grand_shift::enabled(world)
                && !event.admission.reused
            {
                spawn_organs(world, event.admission.body, &OrganProfile::default());
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    register_changeling(ctx);
    ctx.system(CrewAppearance);
}
