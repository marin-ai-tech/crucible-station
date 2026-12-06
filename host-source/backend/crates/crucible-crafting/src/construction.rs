use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::Arc;

use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentData, FieldError, Prototypes};
use crucible_interaction::{
    ACTION_DO_AFTER, ActionStage, DoAfterFinished, DoAfterId, DoAfterInterruption, DoAfterOutcome,
    DoAfterProgress, InteractionRequest, active_hand_item, cancel_do_after, check_reach,
    start_do_after_for,
};
use crucible_items::{Item, ItemLocation, Stack, StackWithdrawal, consume_stacks, item_location};
use crucible_loop::{RoundEnded, RoundRestartCleanup};
use crucible_map::{MapId, Transform, Vec2, place, set_parent_with};
use crucible_players::{PlayerControlled, PlayerDetached};
use crucible_substances::Solution;

use crate::definitions::{Catalog, Graph, Transition, component_error};
use crate::{
    Controller, CraftingError, Placement, check_action, controller, interaction, live, machine,
};

#[derive(Clone, Debug)]
pub struct ConstructionSite {
    graph: String,
    node: String,
    receipt: Option<ConstructionReceipt>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ConstructionReceipt {
    from: String,
    materials: Vec<ReturnedStack>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ReturnedStack {
    prototype: String,
    kind: String,
    amount: u32,
}

// Like map loading, insert components before initialization. The Stack starts
// empty, so lifecycle and placement subscribers cannot observe an award before
// the construction transaction commits.
fn prepare_returned_stack(
    world: &mut World,
    material: &ReturnedStack,
    placement: Placement,
) -> Result<EntityUid, CraftingError> {
    let prototypes = world
        .resource::<Prototypes>()
        .cloned()
        .ok_or(CraftingError::ModuleUnavailable)?;
    let proto = prototypes
        .set
        .instantiable("entity", &material.prototype)
        .map_err(|error| CraftingError::SpawnFailed(error.to_string()))?;
    let stack_proto = proto
        .component("Stack")
        .ok_or(CraftingError::PlacementFailed)?;
    let data = ComponentData::new("Stack", &stack_proto.data);
    let kind = data
        .string("kind")
        .map_err(|_| CraftingError::PlacementFailed)?
        .ok_or(CraftingError::PlacementFailed)?;
    let capacity = data
        .int("capacity")
        .map_err(|_| CraftingError::PlacementFailed)?
        .and_then(|n| u32::try_from(n).ok())
        .ok_or(CraftingError::PlacementFailed)?;
    if kind != material.kind || capacity < material.amount || capacity == 0 {
        return Err(CraftingError::PlacementFailed);
    }
    let uid = world.spawn_uninitialized();
    world.set_entity_prototype(uid, Some(Arc::clone(&proto.id)));
    let insert = (|| {
        for component in &proto.components {
            if component.name.as_ref() == "Stack" {
                world
                    .add_component(
                        uid,
                        Stack::new(kind.clone(), 0, capacity)
                            .ok_or(CraftingError::PlacementFailed)?,
                    )
                    .map_err(|_| CraftingError::PlacementFailed)?;
            } else if !prototypes
                .factories
                .add_component(world, uid, &component.name, &component.data)
                .map_err(|_| CraftingError::PlacementFailed)?
            {
                return Err(CraftingError::PlacementFailed);
            }
        }
        if !world.initialize_entity(uid) || world.terminating_or_deleted(uid) {
            return Err(CraftingError::PlacementFailed);
        }
        let placed = if world.has::<Transform>(uid) {
            set_parent_with(
                world,
                uid,
                placement.parent,
                placement.position,
                placement.rotation,
            )
        } else {
            place(
                world,
                uid,
                Some(placement.parent),
                placement.position,
                placement.rotation,
            )
        };
        placed.map_err(|_| CraftingError::PlacementFailed)?;
        Ok(())
    })();
    if let Err(error) = insert {
        world.delete(uid);
        return Err(error);
    }
    Ok(uid)
}

impl Component for ConstructionSite {}

impl ConstructionSite {
    pub fn graph(&self) -> &str {
        &self.graph
    }
    pub fn node(&self) -> &str {
        &self.node
    }

    pub(crate) fn from_prototype(data: &ComponentData<'_>) -> Result<Self, FieldError> {
        let read = |name| {
            data.string(name)?
                .filter(|id| !id.trim().is_empty())
                .ok_or_else(|| component_error(data, name, "an identifier is required".to_owned()))
        };
        Ok(Self {
            graph: read("graph")?,
            node: read("node")?,
            receipt: None,
        })
    }
}

#[derive(Debug)]
pub struct ToolQualities(BTreeSet<String>);

impl Component for ToolQualities {}

impl ToolQualities {
    pub fn provides(&self, quality: &str) -> bool {
        self.0.contains(quality)
    }

    pub(crate) fn from_prototype(data: &ComponentData<'_>) -> Result<Self, FieldError> {
        let names = data.string_list("qualities")?.unwrap_or_default();
        let mut qualities = BTreeSet::new();
        if names.is_empty()
            || names
                .into_iter()
                .any(|name| name.trim().is_empty() || !qualities.insert(name))
        {
            return Err(component_error(
                data,
                "qualities",
                "non-empty unique qualities are required".to_owned(),
            ));
        }
        Ok(Self(qualities))
    }
}

/// A trusted server request. Expense sources are checked against the actor's slots.
pub struct ConstructionRequest<'a> {
    pub actor: EntityUid,
    pub site: EntityUid,
    pub transition: &'a str,
    pub sources: &'a [EntityUid],
}

#[derive(Debug)]
pub struct ConstructionFinished {
    pub id: DoAfterId,
    pub actor: EntityUid,
    pub site: EntityUid,
    pub result: Result<EntityUid, CraftingError>,
}

#[derive(Default)]
pub(crate) struct PendingConstruction(BTreeMap<EntityUid, Work>);

type ConstructionGuard =
    Arc<dyn Fn(&World, InteractionRequest, Option<EntityUid>) -> bool + Send + Sync>;

#[derive(Clone)]
struct Work {
    id: Option<DoAfterId>,
    finishing: bool,
    interaction: InteractionRequest,
    graph_id: String,
    graph: Arc<Graph>,
    transition: Transition,
    placement: Placement,
    held: Option<(EntityUid, u64)>,
    costs: Vec<ReservedStack>,
    controlled: Controller,
    receipt: Option<ConstructionReceipt>,
    guard: Option<ConstructionGuard>,
}

#[derive(Clone)]
struct ReservedStack {
    source: EntityUid,
    location: ItemLocation,
    location_revision: u64,
    kind: String,
    amount: NonZeroU32,
}

/// Starts an ordinary long action with a reservation of the selected sources.
pub fn begin_construction(
    world: &mut World,
    request: ConstructionRequest<'_>,
) -> Result<DoAfterId, CraftingError> {
    begin(world, request, None)
}

/// Adds a read-only gameplay policy to the ordinary construction transaction.
/// The policy sees the provisional output at the final validation, before materials are spent.
pub fn begin_guarded_construction(
    world: &mut World,
    request: ConstructionRequest<'_>,
    guard: impl Fn(&World, InteractionRequest, Option<EntityUid>) -> bool + Send + Sync + 'static,
) -> Result<DoAfterId, CraftingError> {
    begin(world, request, Some(Arc::new(guard)))
}

fn begin(
    world: &mut World,
    request: ConstructionRequest<'_>,
    guard: Option<ConstructionGuard>,
) -> Result<DoAfterId, CraftingError> {
    let candidate = read_work(world, &request, guard.clone())?;
    check_action(world, candidate.interaction, ActionStage::Start)?;
    let current = read_work(world, &request, guard)?;
    if current.interaction != candidate.interaction
        || current.placement != candidate.placement
        || current.controlled != candidate.controlled
        || !Arc::ptr_eq(&current.graph, &candidate.graph)
    {
        return Err(CraftingError::StaleSite);
    }
    let action = current.interaction;
    let duration = current.transition.duration;
    let tolerance = current.transition.movement;
    let pending = world
        .resource_mut::<PendingConstruction>()
        .ok_or(CraftingError::ModuleUnavailable)?;
    pending.0.insert(request.site, current);
    let result = start_do_after_for(world, action, ACTION_DO_AFTER, duration, tolerance)
        .map_err(CraftingError::Action);
    let pending = world
        .resource_mut::<PendingConstruction>()
        .expect("module resource");
    let work = pending.0.get_mut(&request.site);
    match (result, work) {
        (Ok(id), Some(work)) if work.id.is_none() && work.interaction == action => {
            work.id = Some(id);
            let work = work.clone();
            if let Err(error) = revalidate(world, &work) {
                cancel_do_after(world, request.actor, id);
                return Err(error);
            }
            Ok(id)
        }
        (Ok(id), _) => {
            cancel_do_after(world, request.actor, id);
            Err(CraftingError::StaleSite)
        }
        (Err(error), Some(work)) if work.id.is_none() && work.interaction == action => {
            pending.0.remove(&request.site);
            Err(error)
        }
        (Err(error), _) => Err(error),
    }
}

pub(crate) fn can_begin(world: &World, request: &ConstructionRequest<'_>) -> bool {
    read_work(world, request, None).is_ok_and(|work| check_reach(world, work.interaction).is_ok())
}

fn read_work(
    world: &World,
    request: &ConstructionRequest<'_>,
    guard: Option<ConstructionGuard>,
) -> Result<Work, CraftingError> {
    if world
        .resource::<PendingConstruction>()
        .is_some_and(|pending| pending.0.contains_key(&request.site))
    {
        return Err(CraftingError::BusySite);
    }
    let site = live::<ConstructionSite>(world, request.site).ok_or(CraftingError::Unavailable)?;
    let placement = Placement::at(world, request.site).ok_or(CraftingError::Unavailable)?;
    let catalog = world
        .resource::<Arc<Catalog>>()
        .ok_or(CraftingError::ModuleUnavailable)?;
    let graph = catalog
        .graphs
        .get(site.graph())
        .ok_or(CraftingError::StaleSite)?;
    let transition = graph
        .transitions
        .get(request.transition)
        .filter(|step| step.from == site.node())
        .ok_or(CraftingError::UnknownTransition)?;
    if transition.return_previous_materials
        && !site
            .receipt
            .as_ref()
            .is_some_and(|receipt| receipt.from == transition.to && !receipt.materials.is_empty())
    {
        return Err(CraftingError::Requirements);
    }
    check_conditions(world, request.site, placement, transition)?;
    let held = held_item(world, request.actor, transition)?;
    let input =
        if transition.tool.is_some() || held.is_some_and(|uid| request.sources.contains(&uid)) {
            held
        } else {
            None
        };
    let costs = select_costs(world, catalog, request, transition)?;
    let action = interaction(request.actor, request.site, input, transition.range);
    if guard
        .as_ref()
        .is_some_and(|guard| !guard(world, action, None))
    {
        return Err(CraftingError::Requirements);
    }
    let held = input
        .map(|uid| {
            world
                .get::<Item>(uid)
                .map(|item| (uid, item.location_revision()))
                .ok_or(CraftingError::Requirements)
        })
        .transpose()?;
    Ok(Work {
        id: None,
        finishing: false,
        interaction: action,
        graph_id: site.graph.clone(),
        graph: Arc::clone(graph),
        transition: transition.clone(),
        placement,
        held,
        costs,
        controlled: controller(world, request.actor)?,
        receipt: site.receipt.clone(),
        guard,
    })
}

fn check_conditions(
    world: &World,
    site: EntityUid,
    placement: Placement,
    step: &Transition,
) -> Result<(), CraftingError> {
    if step
        .anchored
        .is_some_and(|value| value != placement.anchored)
    {
        return Err(CraftingError::Requirements);
    }
    if step.min_temperature.is_some() || step.max_temperature.is_some() {
        let temperature = live::<Solution>(world, site)
            .ok_or(CraftingError::Requirements)?
            .temperature();
        if step.min_temperature.is_some_and(|min| temperature < min)
            || step.max_temperature.is_some_and(|max| temperature > max)
        {
            return Err(CraftingError::Requirements);
        }
    }
    Ok(())
}

fn held_item(
    world: &World,
    actor: EntityUid,
    step: &Transition,
) -> Result<Option<EntityUid>, CraftingError> {
    let held = active_hand_item(world, actor).ok().flatten();
    if let Some(quality) = &step.tool
        && !held
            .and_then(|tool| live::<ToolQualities>(world, tool))
            .is_some_and(|tool| tool.provides(quality))
    {
        return Err(CraftingError::WrongTool);
    }
    Ok(held)
}

fn select_costs(
    world: &World,
    catalog: &Catalog,
    request: &ConstructionRequest<'_>,
    step: &Transition,
) -> Result<Vec<ReservedStack>, CraftingError> {
    let mut available = Vec::new();
    let mut seen = BTreeSet::new();
    for &source in request.sources {
        let Some(location @ ItemLocation::Equipment(slot)) = item_location(world, source) else {
            return Err(CraftingError::Requirements);
        };
        if slot.owner != request.actor || !seen.insert(source) {
            return Err(CraftingError::Requirements);
        }
        let stack = live::<Stack>(world, source).ok_or(CraftingError::Requirements)?;
        let revision = world
            .get::<Item>(source)
            .ok_or(CraftingError::Requirements)?
            .location_revision();
        let count = stack.count().saturating_sub(reserved(world, source));
        available.push((source, location, revision, stack.kind(), count));
    }
    let mut costs = Vec::new();
    for (material, &required) in &step.materials {
        let kind = &catalog.materials[material].stack_kind;
        let mut remaining = required;
        for &(source, location, revision, stack_kind, count) in &available {
            if stack_kind != kind {
                continue;
            }
            if let Some(amount) = NonZeroU32::new(remaining.min(count)) {
                costs.push(ReservedStack {
                    source,
                    location: location.clone(),
                    location_revision: revision,
                    kind: kind.clone(),
                    amount,
                });
                remaining -= amount.get();
            }
        }
        if remaining != 0 {
            return Err(CraftingError::InsufficientMaterials);
        }
    }
    Ok(costs)
}

pub(crate) fn reserved(world: &World, source: EntityUid) -> u32 {
    world
        .resource::<PendingConstruction>()
        .into_iter()
        .flat_map(|pending| pending.0.values())
        .flat_map(|work| &work.costs)
        .filter(|entry| entry.source == source)
        .fold(0u32, |total, entry| {
            total.saturating_add(entry.amount.get())
        })
}

fn revalidate(world: &World, work: &Work) -> Result<(), CraftingError> {
    check_reach(world, work.interaction).map_err(CraftingError::Interaction)?;
    validate_inputs(world, work, None)
}

fn validate_inputs(
    world: &World,
    work: &Work,
    output: Option<EntityUid>,
) -> Result<(), CraftingError> {
    let actor = work.interaction.actor;
    let site = work.interaction.target;
    if controller(world, actor)? != work.controlled || world.terminating_or_deleted(actor) {
        return Err(CraftingError::Unavailable);
    }
    if !live::<ConstructionSite>(world, site).is_some_and(|current| {
        current.graph() == work.graph_id
            && current.node() == work.transition.from
            && current.receipt == work.receipt
    }) || Placement::at(world, site) != Some(work.placement)
        || !world
            .resource::<Arc<Catalog>>()
            .and_then(|c| c.graphs.get(&work.graph_id))
            .is_some_and(|graph| Arc::ptr_eq(graph, &work.graph))
    {
        return Err(CraftingError::StaleSite);
    }
    check_conditions(world, site, work.placement, &work.transition)?;
    if work
        .guard
        .as_ref()
        .is_some_and(|guard| !guard(world, work.interaction, output))
    {
        return Err(CraftingError::Requirements);
    }
    if let Some((expected, revision)) = work.held
        && (held_item(world, actor, &work.transition)? != Some(expected)
            || world
                .get::<Item>(expected)
                .is_none_or(|item| item.location_revision() != revision))
    {
        return Err(CraftingError::Requirements);
    }
    for cost in &work.costs {
        if item_location(world, cost.source) != Some(&cost.location)
            || world
                .get::<Item>(cost.source)
                .is_none_or(|item| item.location_revision() != cost.location_revision)
            || !live::<Stack>(world, cost.source).is_some_and(|stack| {
                stack.kind() == cost.kind && stack.count() >= cost.amount.get()
            })
        {
            return Err(CraftingError::Requirements);
        }
    }
    Ok(())
}

pub(crate) fn maintain(world: &mut World) {
    let Some(pending) = world.resource::<PendingConstruction>() else {
        return;
    };
    let stale: Vec<_> = pending
        .0
        .values()
        .filter(|work| !work.finishing)
        .filter_map(|work| {
            let id = work.id?;
            let actor = work.interaction.actor;
            let missing = world
                .get::<DoAfterProgress>(actor)
                .is_none_or(|current| current.id != id || current.outcome.is_some());
            (missing || revalidate(world, work).is_err()).then_some((
                actor,
                work.interaction.target,
                id,
            ))
        })
        .collect();
    for (actor, site, id) in stale {
        if !cancel_do_after(world, actor, id) {
            let pending = world
                .resource_mut::<PendingConstruction>()
                .expect("module resource");
            if pending.0.get(&site).is_some_and(|work| work.id == Some(id)) {
                pending.0.remove(&site);
            }
        }
    }
}

fn finish(world: &mut World, event: &DoAfterFinished) {
    let actor = event.request.actor;
    let site = event.request.target;
    if !world.get::<DoAfterProgress>(actor).is_some_and(|progress| {
        progress.id == event.id
            && progress.request == event.request
            && progress.outcome == Some((event.tick, event.outcome))
    }) {
        return;
    }
    let Some(work) = world
        .resource_mut::<PendingConstruction>()
        .and_then(|pending| pending.0.get_mut(&site))
    else {
        return;
    };
    if work.finishing || work.id != Some(event.id) || work.interaction != event.request {
        return;
    }
    work.finishing = true;
    let work = work.clone();
    let result = match event.outcome {
        DoAfterOutcome::Completed => commit(world, &work),
        DoAfterOutcome::Interrupted(reason) => Err(CraftingError::Interrupted(reason)),
    };
    if result.is_err()
        && event.outcome == DoAfterOutcome::Completed
        && let Some(progress) = world.get_mut::<DoAfterProgress>(actor)
        && progress.id == event.id
    {
        progress.outcome = Some((
            event.tick,
            DoAfterOutcome::Interrupted(DoAfterInterruption::Cancelled),
        ));
        world.dirty::<DoAfterProgress>(actor);
    }
    let pending = world
        .resource_mut::<PendingConstruction>()
        .expect("module resource");
    if pending
        .0
        .get(&site)
        .is_some_and(|work| work.id == Some(event.id))
    {
        pending.0.remove(&site);
    }
    world.raise_broadcast(&mut ConstructionFinished {
        id: event.id,
        actor,
        site,
        result,
    });
}

fn commit(world: &mut World, work: &Work) -> Result<EntityUid, CraftingError> {
    check_action(world, work.interaction, ActionStage::Finish)?;
    revalidate(world, work)?;
    let site = work.interaction.target;
    let actor_position = live::<Transform>(world, work.interaction.actor)
        .map(|transform| (transform.map_id(), transform.world_position()));
    let node = &work.transition.to;
    let replacement = work.graph.nodes[node]
        .as_ref()
        .map(|prototype| {
            work.placement
                .spawn(world, prototype, work.placement.anchored)
        })
        .transpose()?;
    let mut returned = Vec::new();
    if work.transition.return_previous_materials {
        let receipt = work.receipt.as_ref().ok_or(CraftingError::Requirements)?;
        for material in &receipt.materials {
            let prepared = prepare_returned_stack(world, material, work.placement);
            match prepared {
                Ok(entity) => returned.push(entity),
                Err(error) => {
                    for entity in returned {
                        world.delete(entity);
                    }
                    if let Some(output) = replacement {
                        world.delete(output);
                    }
                    return Err(error);
                }
            }
        }
    }
    if work.transition.return_previous_materials
        && returned
            .iter()
            .zip(&work.receipt.as_ref().expect("receipt checked").materials)
            .any(|(&entity, material)| {
                Placement::at(world, entity).is_none_or(|placement| {
                    placement.parent != work.placement.parent
                        || placement.position != work.placement.position
                        || placement.anchored
                        || placement.map != work.placement.map
                }) || item_location(world, entity).is_some()
                    || !live::<Stack>(world, entity).is_some_and(|stack| {
                        stack.kind() == material.kind
                            && stack.count() == 0
                            && stack.capacity() >= material.amount
                    })
            })
    {
        for entity in returned {
            world.delete(entity);
        }
        if let Some(output) = replacement {
            world.delete(output);
        }
        return Err(CraftingError::PlacementFailed);
    }
    let result = commit_inputs(world, work, replacement, actor_position, &returned);
    if result.is_err() {
        for entity in returned {
            world.delete(entity);
        }
    }
    if let (Err(_), Some(output)) = (&result, replacement) {
        world.delete(output);
    }
    result.map(|()| replacement.unwrap_or(site))
}

fn commit_inputs(
    world: &mut World,
    work: &Work,
    replacement: Option<EntityUid>,
    actor_position: Option<(MapId, Vec2)>,
    returned: &[EntityUid],
) -> Result<(), CraftingError> {
    let site = work.interaction.target;
    let receipt = if work.transition.return_previous_materials || work.costs.is_empty() {
        None
    } else {
        let materials: Option<Vec<_>> = work
            .costs
            .iter()
            .map(|cost| {
                Some(ReturnedStack {
                    prototype: world.entity_meta(cost.source)?.prototype()?.to_owned(),
                    kind: cost.kind.clone(),
                    amount: cost.amount.get(),
                })
            })
            .collect();
        materials.map(|materials| ConstructionReceipt {
            from: work.transition.from.clone(),
            materials,
        })
    };
    if let Some(output) = replacement {
        let node = &work.transition.to;
        if !world.has::<ConstructionSite>(output) {
            world
                .add_component(
                    output,
                    ConstructionSite {
                        graph: work.graph_id.clone(),
                        node: node.clone(),
                        receipt: receipt.clone(),
                    },
                )
                .map_err(|_| CraftingError::PlacementFailed)?;
        }
        if let Some(output_site) = world.get_mut::<ConstructionSite>(output) {
            output_site.receipt = receipt.clone();
        }
        if Placement::at(world, output) != Some(work.placement)
            || item_location(world, output).is_some()
        {
            return Err(CraftingError::PlacementFailed);
        }
    }
    let current_position = live::<Transform>(world, work.interaction.actor)
        .map(|transform| (transform.map_id(), transform.world_position()));
    if current_position != actor_position {
        return Err(CraftingError::StaleSite);
    }
    validate_inputs(world, work, replacement)?;
    if !world
        .resource::<PendingConstruction>()
        .and_then(|pending| pending.0.get(&site))
        .is_some_and(|pending| pending.id == work.id && pending.finishing)
    {
        return Err(CraftingError::StaleSite);
    }
    if work.transition.return_previous_materials {
        let materials = &work
            .receipt
            .as_ref()
            .ok_or(CraftingError::Requirements)?
            .materials;
        if returned.len() != materials.len()
            || returned.iter().zip(materials).any(|(&uid, material)| {
                Placement::at(world, uid).is_none_or(|p| {
                    p.parent != work.placement.parent
                        || p.position != work.placement.position
                        || p.map != work.placement.map
                        || p.anchored
                }) || item_location(world, uid).is_some()
                    || !live::<Stack>(world, uid).is_some_and(|s| {
                        s.kind() == material.kind
                            && s.count() == 0
                            && s.capacity() >= material.amount
                    })
            })
        {
            return Err(CraftingError::PlacementFailed);
        }
    }
    let withdrawals: Vec<_> = work
        .costs
        .iter()
        .map(|cost| StackWithdrawal {
            source: cost.source,
            location: &cost.location,
            location_revision: cost.location_revision,
            kind: &cost.kind,
            amount: cost.amount,
        })
        .collect();
    consume_stacks(world, &withdrawals).map_err(CraftingError::Stack)?;
    match replacement {
        Some(_) => {
            world.queue_delete(site);
        }
        None => {
            world
                .get_mut::<ConstructionSite>(site)
                .expect("verified site")
                .node
                .clone_from(&work.transition.to);
            world
                .get_mut::<ConstructionSite>(site)
                .expect("verified site")
                .receipt = receipt;
            world.dirty::<ConstructionSite>(site);
        }
    }
    if work.transition.return_previous_materials {
        for (&uid, material) in returned
            .iter()
            .zip(&work.receipt.as_ref().expect("receipt checked").materials)
        {
            let stack = world
                .get_mut::<Stack>(uid)
                .expect("prepared stack validated");
            *stack = Stack::new(&material.kind, material.amount, stack.capacity())
                .expect("validated stack amount");
            world.dirty::<Stack>(uid);
        }
    }
    for cost in &work.costs {
        if world
            .get::<Stack>(cost.source)
            .is_some_and(|stack| stack.count() == 0)
        {
            world.queue_delete(cost.source);
        }
    }
    Ok(())
}

pub(crate) struct ConstructionSystem;

impl System for ConstructionSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<DoAfterFinished, _>(|world, event| finish(world, event));
        init.subscribe::<PlayerControlled, PlayerDetached, _>(|world, actor, _| {
            let Some(pending) = world.resource::<PendingConstruction>() else {
                return;
            };
            let held: Vec<_> = pending
                .0
                .iter()
                .filter(|(_, work)| work.interaction.actor == actor)
                .map(|(&site, work)| (site, work.id, work.finishing))
                .collect();
            for (site, id, finishing) in held {
                if !finishing
                    && let Some(id) = id
                    && cancel_do_after(world, actor, id)
                {
                    continue;
                }
                if let Some(pending) = world.resource_mut::<PendingConstruction>()
                    && pending
                        .0
                        .get(&site)
                        .is_some_and(|work| work.interaction.actor == actor && work.id == id)
                {
                    pending.0.remove(&site);
                }
            }
        });
        init.subscribe_broadcast::<RoundEnded, _>(|world, _| clear_work(world));
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| clear_work(world));
    }
}

fn clear_work(world: &mut World) {
    let mut sites = world.query::<ConstructionSite>();
    while let Some(site) = sites.next(world) {
        if let Some(state) = world.get_mut::<ConstructionSite>(site) {
            state.receipt = None;
        }
    }
    if let Some(pending) = world.resource_mut::<PendingConstruction>() {
        let pending = std::mem::take(&mut pending.0);
        for work in pending.into_values() {
            if let Some(id) = work.id {
                cancel_do_after(world, work.interaction.actor, id);
            }
        }
    }
    machine::clear_orders(world);
}
