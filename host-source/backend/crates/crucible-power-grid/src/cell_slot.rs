//! Opt-in, inventory-owned battery slot with one authored initial cell.
use crate::{EnergyCell, PowerCellMount};
use crucible_ecs::{
    Component, ComponentAdd, ComponentLifeStage, ComponentStartup, EntityTerminating, EntityUid,
    System, SystemInit, World,
};
use crucible_ext::{
    ComponentData, ComponentSpec, CoreModule, FieldError, RegisterContext, SpawnExt,
};
use crucible_items::{Item, SLOT_CATEGORY_KIND, equipped_item, has_inventory_slot, move_to_slot};
use crucible_proto::{FieldType, Node, PrototypeSet};
use std::sync::atomic::{AtomicU64, Ordering};

const SLOT: &str = "PowerCellSlot";
static NEXT_SLOT_ID: AtomicU64 = AtomicU64::new(1);

/// Authoritative owner and slot policy. `initial_cell` is spawned once per owner.
#[derive(Clone)]
pub struct PowerCellSlot {
    slot: String,
    category: String,
    initial_cell: Option<String>,
    identity: u64,
}
impl Component for PowerCellSlot {}
struct SeededOnce {
    cell: Option<(EntityUid, u64, String)>,
}
impl Component for SeededOnce {}

/// Permanent fail-closed marker after a slot policy has ever been installed.
#[derive(Default)]
pub(crate) struct SlottedMount;
impl Component for SlottedMount {}

fn read_slot(data: &ComponentData<'_>) -> Result<PowerCellSlot, FieldError> {
    let field = |name: &str| {
        data.string(name)?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| FieldError {
                component: data.component().into(),
                field: name.into(),
                pos: data.get(name).map(|n| n.pos),
                message: "expected a nonempty slot or category".into(),
            })
    };
    Ok(PowerCellSlot {
        slot: field("slot")?,
        category: field("category")?,
        initial_cell: data.string("initialCell")?,
        identity: 0,
    })
}

/// Resolve the actual, live inventory occupant; a stale `mount.cell` is never used.
pub(crate) fn occupant(
    world: &World,
    owner: EntityUid,
    policy: &PowerCellSlot,
) -> Option<EntityUid> {
    if world.terminating_or_deleted(owner)
        || world
            .component_stage::<PowerCellSlot>(owner)
            .is_none_or(|stage| stage >= ComponentLifeStage::Stopping)
        || world
            .component_stage::<PowerCellMount>(owner)
            .is_none_or(|stage| stage >= ComponentLifeStage::Stopping)
    {
        return None;
    }
    let cell = equipped_item(world, owner, &policy.slot)?;
    if world.terminating_or_deleted(cell)
        || world
            .component_stage::<EnergyCell>(cell)
            .is_none_or(|stage| stage >= ComponentLifeStage::Stopping)
        || !world
            .get::<Item>(cell)?
            .categories()
            .iter()
            .any(|category| category == &policy.category)
    {
        return None;
    }
    Some(cell)
}

fn seed(world: &mut World, owner: EntityUid) {
    if world.terminating_or_deleted(owner) || world.has::<SeededOnce>(owner) {
        return;
    }
    let Some(policy) = world.get::<PowerCellSlot>(owner).cloned() else {
        return;
    };
    let Some(prototype) = policy.initial_cell.as_deref() else {
        return;
    };
    if world
        .add_component(owner, SeededOnce { cell: None })
        .is_err()
    {
        return;
    }
    if !world.has::<PowerCellMount>(owner)
        || !has_inventory_slot(world, owner, &policy.slot)
        || equipped_item(world, owner, &policy.slot).is_some()
    {
        return;
    }
    let Ok(cell) = world.spawn_prototype(prototype) else {
        return;
    };
    let identity = world.get::<Item>(cell).map(Item::identity);
    let still_valid = !world.terminating_or_deleted(owner)
        && world
            .get::<PowerCellSlot>(owner)
            .is_some_and(|p| p.identity == policy.identity)
        && world.has::<SeededOnce>(owner)
        && world.has::<PowerCellMount>(owner)
        && has_inventory_slot(world, owner, &policy.slot)
        && equipped_item(world, owner, &policy.slot).is_none()
        && !world.terminating_or_deleted(cell)
        && world
            .component_stage::<EnergyCell>(cell)
            .is_some_and(|stage| stage < ComponentLifeStage::Stopping)
        && world.get::<Item>(cell).is_some_and(|item| {
            item.recorded_unlocated()
                && item
                    .categories()
                    .iter()
                    .any(|category| category == &policy.category)
        });
    if still_valid && move_to_slot(world, cell, None, owner, &policy.slot).is_ok() {
        if let (Some(id), Some(seed)) = (identity, world.get_mut::<SeededOnce>(owner)) {
            seed.cell = Some((cell, id, policy.slot.clone()));
        }
    } else if let Some(id) = identity
        && world
            .get::<Item>(cell)
            .is_some_and(|item| item.identity() == id && item.recorded_unlocated())
    {
        world.queue_delete(cell);
    }
}

struct CellSlotSystem;
impl System for CellSlotSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<PowerCellSlot, ComponentAdd, _>(|world, owner, _| {
            let identity = NEXT_SLOT_ID
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                    value.checked_add(1)
                })
                .expect("power slot identities exhausted");
            if let Some(policy) = world.get_mut::<PowerCellSlot>(owner) {
                policy.identity = identity;
            }
            if !world.has::<SlottedMount>(owner) {
                let _ = world.add_component(owner, SlottedMount);
            }
        });
        init.subscribe::<PowerCellSlot, ComponentStartup, _>(|world, owner, _| seed(world, owner));
        init.subscribe::<SeededOnce, EntityTerminating, _>(|world, owner, _| {
            let Some((cell, identity, slot)) = world
                .get::<SeededOnce>(owner)
                .and_then(|seed| seed.cell.clone())
            else {
                return;
            };
            if world.get::<Item>(cell).is_some_and(|item| {
                item.identity() == identity && item.recorded_equipment_is(owner, &slot)
            }) {
                world.queue_delete(cell);
            }
        });
    }
}

/// Optional module; installations without this module keep their legacy behavior.
pub struct PowerCellSlotModule;
impl CoreModule for PowerCellSlotModule {
    fn id(&self) -> &'static str {
        "power-cell-slot"
    }
    fn dependencies(&self) -> &'static [&'static str] {
        &["power-grid", "items"]
    }
    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.component(
            ComponentSpec::<PowerCellSlot>::new(SLOT)
                .field("slot", FieldType::String)
                .field("category", FieldType::Prototype(SLOT_CATEGORY_KIND.into()))
                .field("initialCell", FieldType::Prototype("entity".into()))
                .from_prototype(read_slot),
        )
        .component(ComponentSpec::<SeededOnce>::new("PowerCellSeededOnce"))
        .component(ComponentSpec::<SlottedMount>::new("PowerCellSlottedMount"))
        .system(CellSlotSystem);
    }
    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        let mut errors = Vec::new();
        for entity in set.iter_kind("entity").filter(|p| !p.is_abstract) {
            let Some(component) = entity.component(SLOT) else {
                continue;
            };
            let valid = (|| {
                let data = ComponentData::new(SLOT, &component.data);
                let policy = read_slot(&data).ok()?;
                entity.component("PowerCellMount")?;
                let inventory = entity.component("Inventory")?;
                let template = inventory.data.get("template")?.as_str()?;
                let template = set.get("inventoryTemplate", template)?;
                let entries = template.field("slots")?.as_seq()?;
                let matched = entries.iter().any(|entry| {
                    entry.get("id").and_then(Node::as_str) == Some(policy.slot.as_str())
                        && entry.get("category").and_then(Node::as_str)
                            == Some(policy.category.as_str())
                });
                if !matched {
                    return None;
                }
                if let Some(initial) = &policy.initial_cell {
                    let cell = set.instantiable("entity", initial).ok()?;
                    cell.component("PowerEnergyCell")?;
                    let item = cell.component("Item")?;
                    let categories = item.data.get("categories")?.as_seq()?;
                    if !categories
                        .iter()
                        .any(|node| node.as_str() == Some(policy.category.as_str()))
                    {
                        return None;
                    }
                }
                Some(())
            })()
            .is_some();
            if !valid {
                errors.push(format!(
                    "{}: {}: invalid power-cell slot, inventory or initial cell",
                    entity.file, entity.id
                ));
            }
        }
        errors
    }
}
