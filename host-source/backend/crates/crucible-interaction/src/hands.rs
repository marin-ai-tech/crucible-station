use std::collections::BTreeSet;

use crucible_ecs::{Component, ComponentLifeStage, EntityUid, World};
use crucible_ext::{ComponentData, FieldError};
use crucible_items::{INVENTORY_TEMPLATE_KIND, equipped_item, has_inventory_slot};
use crucible_proto::{Node, PrototypeSet};

/// Named hand slots and the selected hand. Items are stored in the inventory.
#[derive(Debug)]
pub struct Hands {
    slots: Vec<String>,
    active: usize,
}

impl Hands {
    pub fn slots(&self) -> &[String] {
        &self.slots
    }

    pub fn active_slot(&self) -> &str {
        &self.slots[self.active]
    }

    pub(crate) fn from_prototype(data: &ComponentData<'_>) -> Result<Self, FieldError> {
        let slots = data.string_list("slots")?.unwrap_or_default();
        let mut unique = BTreeSet::new();
        if slots.is_empty()
            || slots
                .iter()
                .any(|slot| slot.trim().is_empty() || !unique.insert(slot))
        {
            return Err(field_error(
                data,
                "slots",
                "specify a non-empty list of unique hand slot names",
            ));
        }
        let active = match data.string("active")? {
            Some(slot) => slots.iter().position(|name| *name == slot).ok_or_else(|| {
                field_error(data, "active", "the active hand must be in the slot list")
            })?,
            None => 0,
        };
        Ok(Self { slots, active })
    }
}

impl Component for Hands {}

/// The reason an active hand operation was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandsError {
    Unavailable,
    UnknownSlot,
    ItemMismatch,
}

/// The name of the hand selection event in the user input queue.
pub const SELECT_ACTIVE_HAND_EVENT: &str = "select-active-hand";

/// Selects an existing hand slot. Item positions do not change.
pub fn select_active_hand(
    world: &mut World,
    actor: EntityUid,
    slot: &str,
) -> Result<(), HandsError> {
    let hands = live_hands(world, actor)?;
    let index = hands
        .slots
        .iter()
        .position(|name| name == slot)
        .filter(|_| has_inventory_slot(world, actor, slot))
        .ok_or(HandsError::UnknownSlot)?;
    world
        .get_mut::<Hands>(actor)
        .ok_or(HandsError::Unavailable)?
        .active = index;
    Ok(())
}

/// Takes the item out of the active inventory slot. An empty hand gives `Ok(None)`.
pub fn active_hand_item(world: &World, actor: EntityUid) -> Result<Option<EntityUid>, HandsError> {
    let slot = live_hands(world, actor)?.active_slot();
    if !has_inventory_slot(world, actor, slot) {
        return Err(HandsError::UnknownSlot);
    }
    Ok(equipped_item(world, actor, slot))
}

fn live_hands(world: &World, actor: EntityUid) -> Result<&Hands, HandsError> {
    if world.terminating_or_deleted(actor)
        || world
            .component_stage::<Hands>(actor)
            .is_none_or(|stage| stage >= ComponentLifeStage::Stopping)
    {
        return Err(HandsError::Unavailable);
    }
    world.get::<Hands>(actor).ok_or(HandsError::Unavailable)
}

pub(crate) fn validate_prototypes(set: &PrototypeSet) -> Vec<String> {
    let mut diagnostics = Vec::new();
    for prototype in set
        .iter_kind("entity")
        .filter(|prototype| !prototype.is_abstract)
    {
        let Some(component) = prototype.component("Hands") else {
            continue;
        };
        let data = ComponentData::new("Hands", &component.data);
        let hands = match Hands::from_prototype(&data) {
            Ok(hands) => hands,
            Err(error) => {
                diagnostics.push(format!("{}: {}: {error}", prototype.file, prototype.id));
                continue;
            }
        };
        let slots = prototype
            .component("Inventory")
            .and_then(|inventory| inventory.data.get("template"))
            .and_then(Node::as_str)
            .and_then(|name| set.get(INVENTORY_TEMPLATE_KIND, name))
            .and_then(|template| template.field("slots"))
            .and_then(Node::as_seq);
        for hand in hands.slots() {
            let contains_hand = slots.is_some_and(|slots| {
                slots
                    .iter()
                    .any(|slot| slot.get("id").and_then(Node::as_str) == Some(hand.as_str()))
            });
            if !contains_hand {
                diagnostics.push(format!(
                    "{}: {}: hand slot «{hand}» is missing from the inventory template",
                    prototype.file, prototype.id,
                ));
            }
        }
    }
    diagnostics
}

fn field_error(data: &ComponentData<'_>, field: &str, message: &str) -> FieldError {
    FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: message.to_owned(),
    }
}
