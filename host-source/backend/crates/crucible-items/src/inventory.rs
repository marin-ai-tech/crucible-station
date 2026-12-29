use std::collections::BTreeSet;
use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use crucible_ecs::{
    Component, ComponentLifeStage, ComponentRemove, EntityUid, System, SystemInit, World,
};

use crate::prototypes::InventoryTemplates;
use crate::{GridPosition, ItemSize, StorageError, StorageGrid};

/// An item, its equipment categories and its current location.
#[derive(Debug)]
pub struct Item {
    size: ItemSize,
    categories: Vec<String>,
    location: Option<ItemLocation>,
    location_revision: u64,
    identity: u64,
}

static NEXT_ITEM_ID: AtomicU64 = AtomicU64::new(1);

impl Item {
    /// Creates a free item of positive size.
    pub fn new(size: ItemSize, categories: Vec<String>) -> Option<Self> {
        (size.width > 0 && size.height > 0).then_some(Self {
            size,
            categories,
            location: None,
            location_revision: 0,
            identity: NEXT_ITEM_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
                .expect("item identity exhausted"),
        })
    }

    pub fn size(&self) -> ItemSize {
        self.size
    }

    pub fn categories(&self) -> &[String] {
        &self.categories
    }

    /// Changes on every move, including a return to the same slot.
    pub fn location_revision(&self) -> u64 {
        self.location_revision
    }

    /// Changes when an Item component is replaced, even with the same location.
    pub fn identity(&self) -> u64 {
        self.identity
    }

    /// Raw recorded ownership for destruction cleanup only. Normal interactions
    /// must use `item_location`, which validates the owner's live inventory.
    pub fn recorded_equipment_is(&self, owner: EntityUid, slot: &str) -> bool {
        matches!(&self.location, Some(ItemLocation::Equipment(location))
            if location.owner == owner && location.slot == slot)
    }

    /// Whether no location was ever assigned or the item has been released.
    /// This is only a raw cleanup check, not an authorization decision.
    pub fn recorded_unlocated(&self) -> bool {
        self.location.is_none()
    }

    fn set_location(&mut self, location: Option<ItemLocation>) {
        if self.location != location {
            self.location = location;
            self.location_revision = self
                .location_revision
                .checked_add(1)
                .expect("item location revision exhausted");
        }
    }
}

impl Component for Item {}

/// A reference to the owner's slot template.
#[derive(Debug)]
pub struct Inventory {
    template: String,
}

impl Inventory {
    pub fn new(template: impl Into<String>) -> Self {
        Self {
            template: template.into(),
        }
    }

    pub fn template(&self) -> &str {
        &self.template
    }
}

impl Component for Inventory {}

/// A component of the owner of grid storage.
#[derive(Debug)]
pub struct StorageContainer {
    grid: StorageGrid,
    viewer: Option<EntityUid>,
    replicate_contents: bool,
}

impl StorageContainer {
    pub fn new(width: u16, height: u16) -> Result<Self, StorageError> {
        Ok(Self {
            grid: StorageGrid::new(width, height)?,
            viewer: None,
            replicate_contents: true,
        })
    }

    pub fn grid(&self) -> &StorageGrid {
        &self.grid
    }

    pub fn viewer(&self) -> Option<EntityUid> {
        self.viewer
    }

    /// Whether this container advertises stored item references in general state replication.
    /// A private container can still deliver contents through an authorized interaction.
    pub fn replicates_contents(&self) -> bool {
        self.replicate_contents
    }

    pub(crate) fn with_replicated_contents(mut self, replicate: bool) -> Self {
        self.replicate_contents = replicate;
        self
    }

    /// Changes access to the storage on behalf of a verified owner.
    pub fn set_viewer(&mut self, viewer: Option<EntityUid>) {
        self.viewer = viewer;
    }
}

impl Component for StorageContainer {}

/// A slot occupied by an item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EquipmentLocation {
    pub owner: EntityUid,
    pub slot: String,
}

/// The position of an item in the storage grid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StorageLocation {
    pub owner: EntityUid,
    pub position: GridPosition,
}

/// The single place that owns an item.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ItemLocation {
    Equipment(EquipmentLocation),
    Storage(StorageLocation),
}

impl ItemLocation {
    fn owner(&self) -> EntityUid {
        match self {
            Self::Equipment(location) => location.owner,
            Self::Storage(location) => location.owner,
        }
    }
}

/// The transfer target. An empty position selects the first suitable place in the grid.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransferDestination<'a> {
    Free,
    Equipment {
        owner: EntityUid,
        slot: &'a str,
    },
    Storage {
        owner: EntityUid,
        position: Option<GridPosition>,
    },
}

/// The reason an inventory operation was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InventoryError {
    MissingItem,
    SourceChanged,
    MissingInventory,
    MissingSlot,
    IncompatibleCategory,
    OccupiedSlot,
    OwnershipCycle,
    MissingStorage,
    StorageFull,
    StoragePlacement(StorageError),
}

impl fmt::Display for InventoryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::MissingItem => "the item is missing or being removed",
            Self::SourceChanged => "the item's location has changed",
            Self::MissingInventory => "the owner's inventory is unavailable",
            Self::MissingSlot => "the slot is missing from the template",
            Self::IncompatibleCategory => "the slot category does not fit the item",
            Self::OccupiedSlot => "the slot is occupied",
            Self::OwnershipCycle => "the transfer creates an ownership cycle",
            Self::MissingStorage => "the storage is unavailable",
            Self::StorageFull => "the storage has no room for the item",
            Self::StoragePlacement(error) => return fmt::Display::fmt(&error, f),
        })
    }
}

impl std::error::Error for InventoryError {}

/// The current place of a live item. A removed owner releases the item.
pub fn item_location(world: &World, item: EntityUid) -> Option<&ItemLocation> {
    let data = live_item(world, item)?;
    let location = data.location.as_ref()?;
    let valid = match location {
        ItemLocation::Equipment(location) => {
            let category = slot_category(world, location.owner, &location.slot).ok()?;
            allows_category(data, category)
        }
        ItemLocation::Storage(location) => {
            let stored = live_storage(world, location.owner)?.grid.get(item)?;
            stored.position == location.position && stored.size == data.size()
        }
    };
    valid.then_some(location)
}

/// The item's current equipment slot.
pub fn equipment_location(world: &World, item: EntityUid) -> Option<&EquipmentLocation> {
    match item_location(world, item)? {
        ItemLocation::Equipment(location) => Some(location),
        ItemLocation::Storage(_) => None,
    }
}

/// Whether the slot exists in the live owner's current template.
pub fn has_inventory_slot(world: &World, owner: EntityUid, slot: &str) -> bool {
    slot_category(world, owner, slot).is_ok()
}

/// Lists the slots of a live inventory, including empty ones.
pub fn inventory_slots(world: &World, owner: EntityUid) -> impl Iterator<Item = &str> {
    live_inventory(world, owner)
        .and_then(|inventory| {
            world
                .resource::<InventoryTemplates>()?
                .slots(inventory.template())
        })
        .into_iter()
        .flat_map(|slots| slots.keys().map(String::as_str))
}

/// Whether the slot of a live owner accepts the category of a live item. Read-only: slot
/// occupancy and the actor's right are not checked, and nothing changes.
pub fn slot_accepts(world: &World, owner: EntityUid, slot: &str, item: EntityUid) -> bool {
    match (live_item(world, item), slot_category(world, owner, slot)) {
        (Some(data), Ok(category)) => allows_category(data, category),
        _ => false,
    }
}

/// Narrow an immutable snapshot by recorded owner before the more expensive
/// lifecycle and category checks. These candidates alone confer no access.
fn equipment_candidates(
    world: &World,
    owner: EntityUid,
) -> impl Iterator<Item = (EntityUid, &str)> {
    world
        .query::<Item>()
        .into_snapshot()
        .into_iter()
        .filter_map(move |id| {
            let ItemLocation::Equipment(location) = world.get::<Item>(id)?.location.as_ref()?
            else {
                return None;
            };
            (location.owner == owner).then_some((id, location.slot.as_str()))
        })
}

/// The live item in the specified slot.
pub fn equipped_item(world: &World, owner: EntityUid, slot: &str) -> Option<EntityUid> {
    let category = slot_category(world, owner, slot).ok()?;
    equipment_candidates(world, owner).find_map(|(id, name)| {
        (name == slot && live_item(world, id).is_some_and(|item| allows_category(item, category)))
            .then_some(id)
    })
}

/// A live inventory in template order, including empty slots. Match the first
/// valid item per slot just like `equipped_item`, scanning the item set once.
pub fn inventory_contents(world: &World, owner: EntityUid) -> Vec<(&str, Option<EntityUid>)> {
    let mut slots: Vec<_> = inventory_slots(world, owner)
        .map(|slot| (slot, None))
        .collect();
    if slots.is_empty() {
        return slots;
    }
    for (id, name) in equipment_candidates(world, owner) {
        if let Some((_, entry)) = slots.iter_mut().find(|(slot, _)| *slot == name)
            && entry.is_none()
            && equipment_location(world, id).is_some()
        {
            *entry = Some(id);
        }
    }
    slots
}

/// Moves an item into a slot if the source matches the expected one.
///
/// `None` means a free item. The calling system checks access to the owner.
pub fn move_to_slot(
    world: &mut World,
    item: EntityUid,
    expected: Option<&EquipmentLocation>,
    owner: EntityUid,
    slot: &str,
) -> Result<(), InventoryError> {
    let expected = expected.cloned().map(ItemLocation::Equipment);
    transfer(
        world,
        item,
        expected.as_ref(),
        TransferDestination::Equipment { owner, slot },
    )
}

/// Transfers an item if the source location is confirmed and the target is available.
/// The calling system checks the actor's right to transfer.
pub fn transfer(
    world: &mut World,
    item: EntityUid,
    expected: Option<&ItemLocation>,
    destination: TransferDestination<'_>,
) -> Result<(), InventoryError> {
    let data = live_item(world, item).ok_or(InventoryError::MissingItem)?;
    if item_location(world, item) != expected {
        return Err(InventoryError::SourceChanged);
    }
    let previous_storage = match &data.location {
        Some(ItemLocation::Storage(location)) => Some(location.owner),
        _ => None,
    };
    let size = data.size();
    let location = match destination {
        TransferDestination::Free => None,
        TransferDestination::Equipment { owner, slot } => {
            let category = slot_category(world, owner, slot)?;
            if !allows_category(data, category) {
                return Err(InventoryError::IncompatibleCategory);
            }
            if equipped_item(world, owner, slot).is_some_and(|occupied| occupied != item) {
                return Err(InventoryError::OccupiedSlot);
            }
            check_cycle(world, item, owner)?;
            Some(ItemLocation::Equipment(EquipmentLocation {
                owner,
                slot: slot.to_owned(),
            }))
        }
        TransferDestination::Storage { owner, position } => {
            let storage = live_storage(world, owner).ok_or(InventoryError::MissingStorage)?;
            check_cycle(world, item, owner)?;
            let position = position
                .or_else(|| storage.grid.first_fit_except(size, Some(item)))
                .ok_or(InventoryError::StorageFull)?;
            world
                .get_mut::<StorageContainer>(owner)
                .expect("the live storage is already verified")
                .grid
                .place(item, size, position)
                .map_err(InventoryError::StoragePlacement)?;
            Some(ItemLocation::Storage(StorageLocation { owner, position }))
        }
    };
    // After placement in the target grid there are no events or operations here that can fail.
    if let Some(owner) = previous_storage
        && !matches!(&location, Some(ItemLocation::Storage(destination)) if destination.owner == owner)
    {
        remove_from_storage(world, owner, item);
    }
    let previous_owner = match expected {
        Some(ItemLocation::Equipment(location)) => Some(location.owner),
        _ => None,
    };
    let next_owner = match &location {
        Some(ItemLocation::Equipment(location)) => Some(location.owner),
        _ => None,
    };
    world
        .get_mut::<Item>(item)
        .expect("the live item is already verified")
        .set_location(location);
    if let Some(owner) = previous_owner {
        world.dirty::<Inventory>(owner);
    }
    if let Some(owner) = next_owner.filter(|owner| Some(*owner) != previous_owner) {
        world.dirty::<Inventory>(owner);
    }
    Ok(())
}

/// Releases a slot after the owner and the slot name are confirmed.
pub fn unequip(
    world: &mut World,
    item: EntityUid,
    expected: &EquipmentLocation,
) -> Result<(), InventoryError> {
    transfer(
        world,
        item,
        Some(&ItemLocation::Equipment(expected.clone())),
        TransferDestination::Free,
    )
}

/// Delivers an event to the items in the owner's specified slots.
/// After each call, a recipient not yet handled is checked again.
pub fn relay_equipment_event<E: 'static>(
    world: &mut World,
    owner: EntityUid,
    slots: &[&str],
    event: &mut E,
) {
    let mut seen = BTreeSet::new();
    let recipients: Vec<_> = slots
        .iter()
        .copied()
        .filter(|slot| seen.insert(*slot))
        .filter_map(|slot| equipped_item(world, owner, slot).map(|item| (slot, item)))
        .collect();
    for (slot, item) in recipients {
        if equipped_item(world, owner, slot) == Some(item) {
            world.raise(item, event);
        }
    }
}

fn check_cycle(world: &World, item: EntityUid, owner: EntityUid) -> Result<(), InventoryError> {
    let mut ancestor = Some(owner);
    while let Some(entity) = ancestor {
        if entity == item {
            return Err(InventoryError::OwnershipCycle);
        }
        ancestor = item_location(world, entity).map(ItemLocation::owner);
    }
    Ok(())
}

fn live_item(world: &World, entity: EntityUid) -> Option<&Item> {
    if world.terminating_or_deleted(entity)
        || world.component_stage::<Item>(entity)? >= ComponentLifeStage::Stopping
    {
        return None;
    }
    world.get::<Item>(entity)
}

fn live_storage(world: &World, entity: EntityUid) -> Option<&StorageContainer> {
    if world.terminating_or_deleted(entity)
        || world.component_stage::<StorageContainer>(entity)? >= ComponentLifeStage::Stopping
    {
        return None;
    }
    world.get::<StorageContainer>(entity)
}

fn remove_from_storage(world: &mut World, owner: EntityUid, item: EntityUid) {
    if let Some(storage) = world.get_mut::<StorageContainer>(owner) {
        storage.grid.remove(item);
    }
}

fn slot_category<'w>(
    world: &'w World,
    owner: EntityUid,
    slot: &str,
) -> Result<&'w str, InventoryError> {
    let inventory = live_inventory(world, owner).ok_or(InventoryError::MissingInventory)?;
    world
        .resource::<InventoryTemplates>()
        .and_then(|templates| templates.category(inventory.template(), slot))
        .ok_or(InventoryError::MissingSlot)
}

fn live_inventory(world: &World, owner: EntityUid) -> Option<&Inventory> {
    if world.terminating_or_deleted(owner)
        || world
            .component_stage::<Inventory>(owner)
            .is_none_or(|stage| stage >= ComponentLifeStage::Stopping)
    {
        return None;
    }
    world.get::<Inventory>(owner)
}

fn allows_category(item: &Item, category: &str) -> bool {
    item.categories().iter().any(|allowed| allowed == category)
}

/// Releases positions after a template is removed or changed.
pub(crate) fn release_invalid_slots(world: &mut World) {
    let mut items = world.query::<Item>();
    while let Some(id) = items.next(world) {
        if equipment_location(world, id).is_none()
            && let Some(item) = world.get_mut::<Item>(id)
            && matches!(item.location, Some(ItemLocation::Equipment(_)))
        {
            item.set_location(None);
        }
    }
}

pub(crate) struct InventorySystem;

impl System for InventorySystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Inventory, ComponentRemove, _>(|world, owner, _| {
            release_children(world, |location| {
                matches!(location, ItemLocation::Equipment(location) if location.owner == owner)
            });
        });
        init.subscribe::<StorageContainer, ComponentRemove, _>(|world, owner, _| {
            release_children(world, |location| {
                matches!(location, ItemLocation::Storage(location) if location.owner == owner)
            });
        });
        init.subscribe::<Item, ComponentRemove, _>(|world, item, _| {
            match world
                .get::<Item>(item)
                .and_then(|data| data.location.as_ref())
            {
                Some(ItemLocation::Storage(location)) => {
                    remove_from_storage(world, location.owner, item);
                }
                Some(ItemLocation::Equipment(location)) => {
                    world.dirty::<Inventory>(location.owner);
                }
                None => {}
            }
        });
    }
}

fn release_children(world: &mut World, affected: impl Fn(&ItemLocation) -> bool) {
    let mut items = world.query::<Item>();
    while let Some(id) = items.next(world) {
        if let Some(item) = world.get_mut::<Item>(id)
            && item.location.as_ref().is_some_and(&affected)
        {
            item.set_location(None);
        }
    }
}
