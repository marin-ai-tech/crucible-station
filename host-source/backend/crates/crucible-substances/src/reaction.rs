use std::sync::Arc;

use crucible_ecs::{ComponentLifeStage, EntityUid, Tick, World};

use crate::definitions::{Catalog, Reaction};
use crate::mixture::valid_temperature;
use crate::{Mixture, Quantity, Solution, SubstanceError};

/// The maximum number of consecutive recipe applications per operation.
pub const REACTION_LIMIT: usize = 64;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReactionApplication {
    pub id: String,
    pub consumed: Mixture,
    pub produced: Mixture,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ReactionOutcome {
    pub applications: Vec<ReactionApplication>,
}

/// One directed effect after the whole result is written, including both sides of a transfer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ReactionCommitted {
    pub vessel: EntityUid,
    pub tick: Tick,
    pub outcome: ReactionOutcome,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct TransferOutcome {
    pub moved: Mixture,
    pub reactions: ReactionOutcome,
}

pub fn transfer(
    world: &mut World,
    source: EntityUid,
    destination: EntityUid,
    requested: Quantity,
) -> Result<TransferOutcome, SubstanceError> {
    if source == destination {
        return Err(SubstanceError::SameVessel);
    }
    let catalog = world
        .resource::<Arc<Catalog>>()
        .ok_or(SubstanceError::ModuleUnavailable)?;
    let mut origin = solution(world, source)?.clone();
    let mut target = solution(world, destination)?.clone();
    catalog.check_contents(origin.contents())?;
    catalog.check_contents(target.contents())?;

    let space = target.capacity().raw() - target.volume().raw();
    let moved = origin
        .contents
        .portion(requested.min(Quantity::from_raw(space)));
    if moved.is_empty() {
        return Ok(TransferOutcome::default());
    }
    let original = target.volume().raw();
    let incoming = moved.volume().raw();
    target.temperature = ((f64::from(target.temperature) * f64::from(original)
        + f64::from(origin.temperature) * f64::from(incoming))
        / (f64::from(original) + f64::from(incoming))) as f32;
    origin.contents.subtract(&moved);
    target.contents.add(&moved)?;
    let reactions = plan_reactions(catalog, &mut target)?;

    write_solution(world, source, origin);
    write_solution(world, destination, target);
    notify(world, destination, &reactions);
    Ok(TransferOutcome { moved, reactions })
}

/// Remove a bounded mixture from a vessel and return the exact disposed amount.
/// The caller is responsible for validating the actor, sink and interaction.
pub fn dispose(
    world: &mut World,
    source: EntityUid,
    requested: Quantity,
) -> Result<Mixture, SubstanceError> {
    let catalog = world
        .resource::<Arc<Catalog>>()
        .ok_or(SubstanceError::ModuleUnavailable)?;
    let mut origin = solution(world, source)?.clone();
    catalog.check_contents(origin.contents())?;
    let removed = origin.contents.portion(requested);
    if !removed.is_empty() {
        origin.contents.subtract(&removed);
        write_solution(world, source, origin);
    }
    Ok(removed)
}

/// A fixed dose from a vessel containing only the named substance.
pub struct SolutionWithdrawal<'a> {
    pub vessel: EntityUid,
    pub substance: &'a str,
    pub quantity: Quantity,
}

/// Withdraws a full pure dose without events. A rejected withdrawal leaves the
/// vessel unchanged and can serve as the cost of a larger atomic operation.
pub fn withdraw_pure_solution(world: &mut World, withdrawal: SolutionWithdrawal<'_>) -> bool {
    let Ok(origin) = solution(world, withdrawal.vessel) else {
        return false;
    };
    let present = origin.contents().amount(withdrawal.substance);
    if withdrawal.quantity == Quantity::ZERO
        || present < withdrawal.quantity
        || present != origin.volume()
    {
        return false;
    }
    dispose(world, withdrawal.vessel, withdrawal.quantity).is_ok()
}

/// Explicitly checks the recipes suitable for the current composition and temperature.
pub fn react(world: &mut World, vessel: EntityUid) -> Result<ReactionOutcome, SubstanceError> {
    let temperature = solution(world, vessel)?.temperature();
    set_temperature(world, vessel, temperature)
}

/// Checks the whole pipeline before the temperature, the composition and the effect call change.
pub fn set_temperature(
    world: &mut World,
    vessel: EntityUid,
    kelvin: f32,
) -> Result<ReactionOutcome, SubstanceError> {
    if !valid_temperature(kelvin) {
        return Err(SubstanceError::InvalidTemperature);
    }
    let catalog = world
        .resource::<Arc<Catalog>>()
        .ok_or(SubstanceError::ModuleUnavailable)?;
    let mut planned = solution(world, vessel)?.clone();
    catalog.check_contents(planned.contents())?;
    planned.temperature = kelvin;
    let reactions = plan_reactions(catalog, &mut planned)?;
    write_solution(world, vessel, planned);
    notify(world, vessel, &reactions);
    Ok(reactions)
}

pub(crate) fn solution(world: &World, vessel: EntityUid) -> Result<&Solution, SubstanceError> {
    if world.terminating_or_deleted(vessel)
        || world
            .component_stage::<Solution>(vessel)
            .is_none_or(|stage| stage >= ComponentLifeStage::Stopping)
    {
        return Err(SubstanceError::Unavailable);
    }
    Ok(world
        .get::<Solution>(vessel)
        .expect("the vessel is available"))
}

pub(crate) fn write_solution(world: &mut World, uid: EntityUid, solution: Solution) {
    let current = world
        .get_mut::<Solution>(uid)
        .expect("the vessel is verified before the write");
    if *current != solution {
        *current = solution;
        world.dirty::<Solution>(uid);
    }
}

fn plan_reactions(
    catalog: &Catalog,
    solution: &mut Solution,
) -> Result<ReactionOutcome, SubstanceError> {
    let mut outcome = ReactionOutcome::default();
    loop {
        let next = catalog.reactions.iter().find_map(|recipe| {
            let extent = reaction_extent(recipe, solution);
            (extent != 0).then_some((recipe, extent))
        });
        let Some((recipe, extent)) = next else {
            return Ok(outcome);
        };
        if outcome.applications.len() == REACTION_LIMIT {
            return Err(SubstanceError::ReactionBudgetExhausted);
        }

        let consumed = recipe.inputs.scaled(extent)?;
        let occupied = solution.volume().raw() - consumed.volume().raw();
        let produced = u64::from(recipe.products.volume().raw()) * u64::from(extent);
        if produced + u64::from(occupied) > u64::from(solution.capacity().raw()) {
            return Err(SubstanceError::CapacityExceeded);
        }
        let produced = recipe.products.scaled(extent)?;
        solution.contents.subtract(&consumed);
        solution.contents.add(&produced)?;
        outcome.applications.push(ReactionApplication {
            id: recipe.id.clone(),
            consumed,
            produced,
        });
    }
}

fn reaction_extent(recipe: &Reaction, solution: &Solution) -> u32 {
    if solution.temperature() < recipe.minimum_temperature
        || solution.temperature() > recipe.maximum_temperature
    {
        return 0;
    }
    recipe
        .inputs
        .iter()
        .map(|(id, needed)| solution.contents().amount(id).raw() / needed.raw())
        .min()
        .unwrap_or(0)
}

fn notify(world: &mut World, vessel: EntityUid, outcome: &ReactionOutcome) {
    if !outcome.applications.is_empty() {
        let mut event = ReactionCommitted {
            vessel,
            tick: world.current_tick(),
            outcome: outcome.clone(),
        };
        world.raise(vessel, &mut event);
    }
}
