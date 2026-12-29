//! Grand Revolution from the installed, signed package.

use super::station_grand_antagonists::{
    active_mode, end_round_by, leads_revolution, revolution_cells,
};
use super::station_grand_chemistry::mount;
use super::station_grand_mindshield::{
    FLASH, MEMBER_ID, Recruitment, Revolutionary, StationMindShield, assign, recruit, round_crew,
};
use super::timed_use::feedback;
use crucible_items::move_to_slot;
use crucible_map::set_parent_with;

include!("shared.rs");

pub(super) fn allows_baton(world: &World, actor: EntityUid, weapon: EntityUid) -> bool {
    current(world, RoundPhase::InRound).is_some_and(|route| {
        route.baton == weapon && round_crew(world, route.grid, route.number, actor).is_some()
    })
}

pub(super) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    [FLASH, CUFFS, BATON]
        .into_iter()
        .find(|id| prototypes.get(crucible_ext::ENTITY_KIND, id).is_none())
}

pub(super) fn victory(world: &World) -> Option<&'static str> {
    completion(world)
}

/// Without a leader nobody fought for the station and the results stay silent.
pub(super) fn shift_results(world: &World) -> Vec<ObjectiveOutcome> {
    current(world, RoundPhase::InRound)
        .filter(|route| !route.leaders.is_empty())
        .map_or_else(Vec::new, outcomes)
}

/// The leader of an ordinary shift starts with the flash and learns where the other tools lie.
fn equip_leader(world: &mut World) -> Option<()> {
    let [flash_cell, cuffs, baton] = revolution_cells(world)?;
    let route = current(world, RoundPhase::InRound)?;
    let (round, leader, flash) = (route.number, *route.leaders.first()?, route.flash);
    if world
        .resource::<Equipped>()
        .is_some_and(|equipped| equipped.0 == round)
    {
        return None;
    }
    world.insert_resource(Equipped(round));
    let slot = world.get::<Hands>(leader)?.active_slot().to_owned();
    let held = move_to_slot(world, flash, None, leader, &slot).is_ok()
        && set_parent_with(world, flash, leader, Vec2::ZERO, 0.0).is_ok();
    world.dirty::<Hands>(leader);
    let place = if held {
        "in your hand".to_owned()
    } else {
        format!("at {}, {}", flash_cell.x, flash_cell.y)
    };
    let message = format!(
        "You lead the revolution. Your recruitment flash is {place}: use it on crew members near you. Command and security are protected. Handcuffs lie at {}, {} and a stun baton at {}, {}. Win when every head of the station is dead or handcuffed.",
        cuffs.x, cuffs.y, baton.x, baton.y
    );
    feedback(world, leader, message);
    Some(())
}

/// The round whose leader already has the tools.
struct Equipped(u32);

struct LeaderEquipment;

impl System for LeaderEquipment {}

pub(crate) fn register_signed(ctx: &mut RegisterContext<'_>) {
    register(ctx);
    ctx.system(LeaderEquipment).tick_phase(
        TickPhase::PostPhysics,
        "station.revolution_leader",
        |world, _| {
            equip_leader(world);
        },
    );
}

mod case;
pub(crate) use case::{SEED, run};
