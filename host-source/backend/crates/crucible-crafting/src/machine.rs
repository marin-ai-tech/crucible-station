use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::num::NonZeroU32;
use std::sync::Arc;

use crucible_ecs::{Component, EntityUid, Tick, World};
use crucible_ext::{ComponentData, FieldError};
use crucible_interaction::{ActionStage, active_hand_item};
use crucible_items::{Item, Stack, StackWithdrawal, consume_stacks, item_location};
use crucible_players::NetUserId;

use crate::definitions::{Catalog, Recipe, amounts, component_error};
use crate::{CraftingError, Placement, check_action, construction, controller, interaction, live};

type Stock = BTreeMap<String, u32>;

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct OrderId(u64);

impl OrderId {
    pub fn raw(self) -> u64 {
        self.0
    }
}

#[derive(Default)]
pub(crate) struct NextOrder(u64);

#[derive(Clone)]
pub struct MachineOrder {
    id: OrderId,
    actor: EntityUid,
    issuer: Option<NetUserId>,
    recipe: Arc<Recipe>,
    quantity: NonZeroU32,
    duration: u32,
    cost: Stock,
    timing: Option<(Tick, Tick)>,
}

impl MachineOrder {
    pub fn id(&self) -> OrderId {
        self.id
    }
    pub fn actor(&self) -> EntityUid {
        self.actor
    }
    pub fn recipe(&self) -> &str {
        &self.recipe.id
    }
    pub fn quantity(&self) -> u32 {
        self.quantity.get()
    }
    pub fn timing(&self) -> Option<(Tick, Tick)> {
        self.timing
    }
}

pub struct CraftingMachine {
    recipes: Vec<String>,
    available: Stock,
    reserved: Stock,
    waiting: VecDeque<MachineOrder>,
    active: Option<MachineOrder>,
    committing: Option<OrderId>,
    capacity: u32,
    max_quantity: u32,
    enabled: bool,
    external_power: Option<bool>,
}

impl Component for CraftingMachine {}

impl CraftingMachine {
    pub fn recipes(&self) -> &[String] {
        &self.recipes
    }
    pub fn available(&self) -> &BTreeMap<String, u32> {
        &self.available
    }
    pub fn reserved(&self) -> &BTreeMap<String, u32> {
        &self.reserved
    }
    pub fn active(&self) -> Option<&MachineOrder> {
        self.active.as_ref()
    }
    pub fn waiting(&self) -> impl ExactSizeIterator<Item = &MachineOrder> {
        self.waiting.iter()
    }
    pub fn enabled(&self) -> bool {
        self.enabled && self.external_power.unwrap_or(true)
    }

    pub(crate) fn from_prototype(data: &ComponentData<'_>) -> Result<Self, FieldError> {
        let recipes = data.string_list("recipes")?.unwrap_or_default();
        let unique: BTreeSet<_> = recipes.iter().collect();
        if recipes.is_empty()
            || recipes.len() != unique.len()
            || recipes.iter().any(|id| id.trim().is_empty())
        {
            return Err(component_error(
                data,
                "recipes",
                "non-empty unique recipes are required".to_owned(),
            ));
        }
        let read_positive = |name, default: i64| -> Result<u32, FieldError> {
            u32::try_from(data.int(name)?.unwrap_or(default))
                .ok()
                .filter(|n| *n > 0)
                .ok_or_else(|| {
                    component_error(data, name, "a positive quantity is required".to_owned())
                })
        };
        Ok(Self {
            recipes,
            available: amounts(data.get("materials"))
                .map_err(|e| component_error(data, "materials", e))?,
            reserved: Stock::new(),
            waiting: VecDeque::new(),
            active: None,
            committing: None,
            capacity: read_positive("queueCapacity", 1)?,
            max_quantity: read_positive("maxQuantity", 1)?,
            enabled: data.bool("enabled")?.unwrap_or(true),
            external_power: None,
        })
    }

    fn reserve(&mut self, cost: &Stock) {
        for (id, &count) in cost {
            subtract(&mut self.available, id, count);
            *self.reserved.entry(id.clone()).or_default() += count;
        }
    }

    fn settle(&mut self, cost: &Stock, refund: bool) {
        for (id, &count) in cost {
            subtract(&mut self.reserved, id, count);
            if refund {
                *self.available.entry(id.clone()).or_default() += count;
            }
        }
    }

    fn horizon(&self, now: Tick, duration: u32) -> Result<(), CraftingError> {
        let start = self
            .active
            .as_ref()
            .and_then(|job| job.timing)
            .map_or(now.0, |(_, deadline)| deadline.0.max(now.0));
        self.waiting
            .iter()
            .map(|job| job.duration)
            .chain([duration])
            .try_fold(start, |tick, duration| tick.checked_add(duration))
            .map(|_| ())
            .ok_or(CraftingError::DeadlineOverflow)
    }

    fn clear(&mut self) {
        for (material, count) in std::mem::take(&mut self.reserved) {
            *self.available.entry(material).or_default() += count;
        }
        self.waiting.clear();
        self.active = None;
        self.committing = None;
    }
}

fn subtract(stock: &mut Stock, id: &str, amount: u32) {
    let value = stock.get_mut(id).expect("verified stock");
    *value -= amount;
    if *value == 0 {
        stock.remove(id);
    }
}

/// A policy from the prototype allows an order through a trusted server handler.
pub struct RecipeUnlockRequested {
    pub actor: EntityUid,
    pub machine: EntityUid,
    recipe: Arc<Recipe>,
    allowed: bool,
}

impl RecipeUnlockRequested {
    pub fn recipe(&self) -> &str {
        &self.recipe.id
    }
    pub fn policy(&self) -> Option<&str> {
        self.recipe.unlock.as_deref()
    }
    pub fn allow(&mut self) {
        self.allowed = true;
    }
}

#[derive(Clone, Debug)]
pub struct MachineOrderFinished {
    pub machine: EntityUid,
    pub actor: EntityUid,
    pub id: OrderId,
    pub result: Result<Vec<EntityUid>, CraftingError>,
}

fn enabled_machine(world: &World, machine: EntityUid) -> Result<&CraftingMachine, CraftingError> {
    let machine = live::<CraftingMachine>(world, machine).ok_or(CraftingError::Unavailable)?;
    if !machine.enabled() {
        return Err(CraftingError::MachineDisabled);
    }
    Ok(machine)
}

/// Moves stacks from the current hand into the machine's local storage.
pub fn load_material(
    world: &mut World,
    actor: EntityUid,
    machine: EntityUid,
    held: EntityUid,
    range: f32,
) -> Result<u32, CraftingError> {
    check_action(
        world,
        interaction(actor, machine, Some(held), range),
        ActionStage::Start,
    )?;
    if active_hand_item(world, actor).ok().flatten() != Some(held)
        || construction::reserved(world, held) != 0
    {
        return Err(CraftingError::Requirements);
    }
    let location = item_location(world, held)
        .ok_or(CraftingError::Requirements)?
        .clone();
    let location_revision = world
        .get::<Item>(held)
        .ok_or(CraftingError::Requirements)?
        .location_revision();
    let stack = live::<Stack>(world, held).ok_or(CraftingError::Requirements)?;
    let amount = NonZeroU32::new(stack.count()).ok_or(CraftingError::Requirements)?;
    let kind = stack.kind().to_owned();
    let catalog = world
        .resource::<Arc<Catalog>>()
        .ok_or(CraftingError::ModuleUnavailable)?;
    let (material, definition) = catalog
        .materials
        .iter()
        .find(|(_, definition)| definition.stack_kind == kind)
        .ok_or(CraftingError::UnknownMaterial)?;
    let material = material.clone();
    let amount_in_units = amount
        .get()
        .checked_mul(definition.units_per_item.get())
        .ok_or(CraftingError::InvalidQuantity)?;
    let state = enabled_machine(world, machine)?;
    let available = state.available.get(&material).copied().unwrap_or(0);
    let new_available = available
        .checked_add(amount_in_units)
        .filter(|&amount| {
            amount
                .checked_add(state.reserved.get(&material).copied().unwrap_or(0))
                .is_some()
        })
        .ok_or(CraftingError::InvalidQuantity)?;
    consume_stacks(
        world,
        &[StackWithdrawal {
            source: held,
            location: &location,
            location_revision,
            kind: &kind,
            amount,
        }],
    )
    .map_err(CraftingError::Stack)?;
    world
        .get_mut::<CraftingMachine>(machine)
        .expect("verified machine")
        .available
        .insert(material, new_available);
    world.dirty::<CraftingMachine>(machine);
    world.queue_delete(held);
    Ok(amount_in_units)
}

/// Accepts an order only if the server allowed the recipe and the whole cost could be reserved.
pub fn queue_recipe(
    world: &mut World,
    actor: EntityUid,
    machine: EntityUid,
    recipe: &str,
    quantity: u32,
    range: f32,
) -> Result<OrderId, CraftingError> {
    let request = interaction(actor, machine, None, range);
    let qty = NonZeroU32::new(quantity).ok_or(CraftingError::InvalidQuantity)?;
    check_action(world, request, ActionStage::Start)?;
    let definition = current_recipe(world, machine, recipe)?;
    let controlled = controller(world, actor)?;
    if definition.unlock.is_some() {
        let mut unlock = RecipeUnlockRequested {
            actor,
            machine,
            recipe: Arc::clone(&definition),
            allowed: false,
        };
        world.raise_broadcast(&mut unlock);
        if !unlock.allowed {
            return Err(CraftingError::RecipeLocked);
        }
        check_action(world, request, ActionStage::Start)?;
        if controller(world, actor)? != controlled {
            return Err(CraftingError::Unavailable);
        }
        if !Arc::ptr_eq(&definition, &current_recipe(world, machine, recipe)?) {
            return Err(CraftingError::UnknownRecipe);
        }
    }
    let state = enabled_machine(world, machine)?;
    if quantity > state.max_quantity {
        return Err(CraftingError::InvalidQuantity);
    }
    if state.waiting.len() + usize::from(state.active.is_some()) >= state.capacity as usize {
        return Err(CraftingError::QueueFull);
    }
    let duration = definition
        .duration
        .get()
        .checked_mul(quantity)
        .ok_or(CraftingError::DeadlineOverflow)?;
    let now = world.current_tick();
    state.horizon(now, duration)?;
    let cost = definition
        .materials
        .iter()
        .map(|(material, amount)| {
            let amount = amount
                .checked_mul(quantity)
                .ok_or(CraftingError::InvalidQuantity)?;
            if amount > state.available.get(material).copied().unwrap_or(0) {
                return Err(CraftingError::InsufficientMaterials);
            }
            Ok((material.clone(), amount))
        })
        .collect::<Result<Stock, CraftingError>>()?;
    let next = world
        .resource_mut::<NextOrder>()
        .ok_or(CraftingError::ModuleUnavailable)?;
    next.0 = next.0.checked_add(1).ok_or(CraftingError::IdExhausted)?;
    let id = OrderId(next.0);
    let state = world
        .get_mut::<CraftingMachine>(machine)
        .expect("verified machine");
    state.reserve(&cost);
    let mut order = MachineOrder {
        id,
        actor,
        issuer: controlled.map(|(user, _)| user),
        recipe: definition,
        quantity: qty,
        duration,
        cost,
        timing: None,
    };
    if state.active.is_none() && state.waiting.is_empty() {
        order.timing = Some((now, Tick(now.0 + duration)));
        state.active = Some(order);
    } else {
        state.waiting.push_back(order);
    }
    world.dirty::<CraftingMachine>(machine);
    Ok(id)
}

fn current_recipe(
    world: &World,
    machine: EntityUid,
    id: &str,
) -> Result<Arc<Recipe>, CraftingError> {
    let state = enabled_machine(world, machine)?;
    if !state.recipes.iter().any(|recipe| recipe == id) {
        return Err(CraftingError::UnknownRecipe);
    }
    world
        .resource::<Arc<Catalog>>()
        .ok_or(CraftingError::ModuleUnavailable)?
        .recipes
        .get(id)
        .cloned()
        .ok_or(CraftingError::UnknownRecipe)
}

/// Cancels the owner's waiting or running order before the result is committed.
pub fn cancel_order(
    world: &mut World,
    actor: EntityUid,
    machine: EntityUid,
    id: OrderId,
    range: f32,
) -> Result<(), CraftingError> {
    check_action(
        world,
        interaction(actor, machine, None, range),
        ActionStage::Start,
    )?;
    let state = live::<CraftingMachine>(world, machine).ok_or(CraftingError::Unavailable)?;
    let order = state
        .active
        .iter()
        .chain(&state.waiting)
        .find(|order| order.id == id)
        .ok_or(CraftingError::UnknownOrder)?;
    let issuer = controller(world, actor)?.map(|(user, _)| user);
    if order.actor != actor || order.issuer != issuer {
        return Err(CraftingError::WrongOrderOwner);
    }
    if state.committing == Some(id) {
        return Err(CraftingError::UnknownOrder);
    }
    let state = world
        .get_mut::<CraftingMachine>(machine)
        .expect("verified machine");
    let order = if state.active().is_some_and(|order| order.id == id) {
        state.active.take().expect("verified active order")
    } else {
        let index = state
            .waiting
            .iter()
            .position(|order| order.id == id)
            .expect("verified waiting order");
        state.waiting.remove(index).expect("verified index")
    };
    state.settle(&order.cost, true);
    world.dirty::<CraftingMachine>(machine);
    publish_finished(world, machine, &order, Err(CraftingError::Cancelled));
    Ok(())
}

/// A trusted control input. Disabling returns the reserved materials.
pub fn set_machine_enabled(
    world: &mut World,
    machine: EntityUid,
    enabled: bool,
) -> Result<(), CraftingError> {
    live::<CraftingMachine>(world, machine).ok_or(CraftingError::Unavailable)?;
    let state = world
        .get_mut::<CraftingMachine>(machine)
        .expect("verified machine");
    state.enabled = enabled;
    if !enabled {
        state.clear();
    }
    world.dirty::<CraftingMachine>(machine);
    Ok(())
}

/// Set the external supply independently of the machine's manual setting.
/// Loss of power releases the same reservations as manual shutdown.
pub fn set_machine_external_power(
    world: &mut World,
    machine: EntityUid,
    available: bool,
) -> Result<(), CraftingError> {
    let was_enabled = live::<CraftingMachine>(world, machine)
        .ok_or(CraftingError::Unavailable)?
        .enabled();
    let state = world
        .get_mut::<CraftingMachine>(machine)
        .expect("checked machine");
    state.external_power = Some(available);
    let enabled = state.enabled();
    if enabled != was_enabled {
        if !enabled {
            state.clear();
        }
        world.dirty::<CraftingMachine>(machine);
    }
    Ok(())
}

fn publish_finished(
    world: &mut World,
    machine: EntityUid,
    order: &MachineOrder,
    result: Result<Vec<EntityUid>, CraftingError>,
) {
    world.raise_broadcast(&mut MachineOrderFinished {
        machine,
        actor: order.actor,
        id: order.id,
        result,
    });
}

pub(crate) fn update(world: &mut World) {
    let now = world.current_tick();
    let mut query = world.query::<CraftingMachine>();
    while let Some(machine) = query.next(world) {
        let Ok(state) = enabled_machine(world, machine) else {
            continue;
        };
        let due = state
            .active
            .as_ref()
            .and_then(|job| job.timing)
            .is_some_and(|(_, deadline)| now >= deadline);
        if due {
            complete(world, machine);
        }
        start_next(world, machine, now);
    }
}

fn start_next(world: &mut World, machine: EntityUid, now: Tick) {
    let Ok(state) = enabled_machine(world, machine) else {
        return;
    };
    if state.active.is_some() || state.waiting.is_empty() {
        return;
    }
    let state = world
        .get_mut::<CraftingMachine>(machine)
        .expect("verified machine");
    let mut order = state.waiting.pop_front().expect("verified queue");
    if let Some(deadline) = now.0.checked_add(order.duration).map(Tick) {
        order.timing = Some((now, deadline));
        state.active = Some(order);
        world.dirty::<CraftingMachine>(machine);
    } else {
        state.settle(&order.cost, true);
        world.dirty::<CraftingMachine>(machine);
        publish_finished(world, machine, &order, Err(CraftingError::DeadlineOverflow));
    }
}

fn complete(world: &mut World, machine: EntityUid) {
    let Some(state) = world.get_mut::<CraftingMachine>(machine) else {
        return;
    };
    let Some(order) = state.active.clone() else {
        return;
    };
    if state.committing.is_some() {
        return;
    }
    state.committing = Some(order.id);
    let result = produce(world, machine, &order);
    if let Some(state) = world.get_mut::<CraftingMachine>(machine)
        && state.committing == Some(order.id)
        && state.active().is_some_and(|active| active.id == order.id)
    {
        state.committing = None;
        state.active = None;
        state.settle(&order.cost, result.is_err());
        world.dirty::<CraftingMachine>(machine);
    }
    publish_finished(world, machine, &order, result);
}

fn produce(
    world: &mut World,
    machine: EntityUid,
    order: &MachineOrder,
) -> Result<Vec<EntityUid>, CraftingError> {
    let placement = Placement::at(world, machine).ok_or(CraftingError::Unavailable)?;
    verify_order(world, machine, order, placement)?;
    let mut outputs = Vec::new();
    let result = (|| {
        for _ in 0..order.quantity.get() {
            outputs.push(placement.spawn(world, &order.recipe.output, false)?);
            verify_order(world, machine, order, placement)?;
        }
        let expected = Placement {
            anchored: false,
            ..placement
        };
        if outputs.iter().any(|&output| {
            Placement::at(world, output) != Some(expected) || item_location(world, output).is_some()
        }) {
            return Err(CraftingError::PlacementFailed);
        }
        Ok(())
    })();
    if let Err(error) = result {
        for output in outputs {
            world.delete(output);
        }
        return Err(error);
    }
    Ok(outputs)
}

fn verify_order(
    world: &World,
    machine: EntityUid,
    order: &MachineOrder,
    placement: Placement,
) -> Result<(), CraftingError> {
    let recipe = current_recipe(world, machine, order.recipe())?;
    if !Arc::ptr_eq(&recipe, &order.recipe) {
        return Err(CraftingError::UnknownRecipe);
    }
    if Placement::at(world, machine) != Some(placement) {
        return Err(CraftingError::PlacementFailed);
    }
    if world
        .get::<CraftingMachine>(machine)
        .is_none_or(|state| state.committing != Some(order.id))
    {
        return Err(CraftingError::UnknownOrder);
    }
    Ok(())
}

pub(crate) fn clear_orders(world: &mut World) {
    let mut query = world.query::<CraftingMachine>();
    while let Some(machine) = query.next(world) {
        if let Some(state) = world.get_mut::<CraftingMachine>(machine) {
            state.clear();
        }
        world.dirty::<CraftingMachine>(machine);
    }
}
