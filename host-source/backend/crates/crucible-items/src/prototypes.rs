use std::collections::BTreeMap;

use crucible_ecs::{NetworkPolicy, World};
use crucible_ext::{
    ComponentData, ComponentSpec, CoreModule, FieldError, Prototypes, RegisterContext,
};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype, PrototypeSet};

use crate::inventory::{InventorySystem, release_invalid_slots};
use crate::{Inventory, Item, ItemSize, StorageContainer};

/// The kind of a slot category prototype.
pub const SLOT_CATEGORY_KIND: &str = "slotCategory";
/// The kind of an inventory template prototype.
pub const INVENTORY_TEMPLATE_KIND: &str = "inventoryTemplate";

/// Server mechanic for items and inventory.
pub struct ItemsModule;

impl CoreModule for ItemsModule {
    fn id(&self) -> &'static str {
        "items"
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.prototype_kind(KindDef::plain(SLOT_CATEGORY_KIND, Vec::new()))
            .prototype_kind(KindDef::plain(
                INVENTORY_TEMPLATE_KIND,
                vec![FieldDef::new(
                    "slots",
                    FieldType::List(Box::new(FieldType::Struct(vec![
                        FieldDef::new("id", FieldType::String),
                        FieldDef::new("category", category_ref()),
                    ]))),
                )],
            ))
            .component(
                ComponentSpec::<Item>::new("Item")
                    .field("width", FieldType::Int)
                    .field("height", FieldType::Int)
                    .field("categories", FieldType::List(Box::new(category_ref())))
                    .from_prototype(read_item),
            )
            .component(
                ComponentSpec::<Inventory>::new("Inventory")
                    .network(NetworkPolicy::AllViewers)
                    .field(
                        "template",
                        FieldType::Prototype(INVENTORY_TEMPLATE_KIND.to_owned()),
                    )
                    .from_prototype(read_inventory),
            )
            .component(
                ComponentSpec::<StorageContainer>::new("StorageContainer")
                    .field("width", FieldType::Int)
                    .field("height", FieldType::Int)
                    .field("replicateContents", FieldType::Bool)
                    .network(NetworkPolicy::AllViewers)
                    .from_prototype(read_storage),
            )
            .system(InventorySystem);
        crate::stack::register(ctx);
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        let mut diagnostics = Vec::new();
        for prototype in set.iter_kind(INVENTORY_TEMPLATE_KIND) {
            if let Err(error) = read_slots(prototype) {
                diagnostics.push(format!("{}: {}: {error}", prototype.file, prototype.id));
            }
        }
        for prototype in set
            .iter_kind("entity")
            .filter(|prototype| !prototype.is_abstract)
        {
            if let Some(component) = prototype.component("Item")
                && let Err(error) = read_item(&ComponentData::new("Item", &component.data))
            {
                diagnostics.push(format!("{}: {}: {error}", prototype.file, prototype.id));
            }
            if let Some(component) = prototype.component("Inventory")
                && let Err(error) =
                    read_inventory(&ComponentData::new("Inventory", &component.data))
            {
                diagnostics.push(format!("{}: {}: {error}", prototype.file, prototype.id));
            }
            if let Some(component) = prototype.component("Stack")
                && let Err(error) =
                    crate::stack::read_stack(&ComponentData::new("Stack", &component.data))
            {
                diagnostics.push(format!("{}: {}: {error}", prototype.file, prototype.id));
            }
            if let Some(component) = prototype.component("StorageContainer")
                && let Err(error) =
                    read_storage(&ComponentData::new("StorageContainer", &component.data))
            {
                diagnostics.push(format!("{}: {}: {error}", prototype.file, prototype.id));
            }
        }
        diagnostics
    }

    fn ready(&self, world: &mut World) -> Result<(), String> {
        let prototypes = world
            .resource::<Prototypes>()
            .ok_or("the world has no prototype set")?;
        let templates = prototypes
            .set
            .iter_kind(INVENTORY_TEMPLATE_KIND)
            .map(|prototype| Ok((prototype.id.to_string(), read_slots(prototype)?)))
            .collect::<Result<BTreeMap<_, _>, String>>()?;
        world.insert_resource(InventoryTemplates(templates));
        release_invalid_slots(world);
        Ok(())
    }
}

pub(crate) struct InventoryTemplates(BTreeMap<String, BTreeMap<String, String>>);

impl InventoryTemplates {
    pub(crate) fn slots(&self, template: &str) -> Option<&BTreeMap<String, String>> {
        self.0.get(template)
    }

    pub(crate) fn category(&self, template: &str, slot: &str) -> Option<&str> {
        self.slots(template)?.get(slot).map(String::as_str)
    }
}

fn category_ref() -> FieldType {
    FieldType::Prototype(SLOT_CATEGORY_KIND.to_owned())
}

fn read_slots(prototype: &Prototype) -> Result<BTreeMap<String, String>, String> {
    let mut slots = BTreeMap::new();
    let Some(node) = prototype.field("slots").filter(|node| !node.is_null()) else {
        return Ok(slots);
    };
    let entries = node
        .as_seq()
        .ok_or_else(|| format!("{}: the slots field must be a list", node.pos))?;
    for entry in entries {
        let id = slot_field(entry, "id")?;
        let category = slot_field(entry, "category")?;
        if slots.insert(id.to_owned(), category.to_owned()).is_some() {
            return Err(format!("{}: duplicate slot name «{id}»", entry.pos));
        }
    }
    Ok(slots)
}

fn slot_field<'a>(entry: &'a Node, field: &str) -> Result<&'a str, String> {
    entry
        .get(field)
        .filter(|node| !node.is_null())
        .and_then(Node::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("{}: a slot must define the {field} field", entry.pos))
}

fn read_item(data: &ComponentData<'_>) -> Result<Item, FieldError> {
    let size = ItemSize {
        width: read_dimension(data, "width")?,
        height: read_dimension(data, "height")?,
    };
    let categories = data.string_list("categories")?.unwrap_or_default();
    Item::new(size, categories)
        .ok_or_else(|| field_error(data, "width", "the item size must be positive"))
}

fn read_inventory(data: &ComponentData<'_>) -> Result<Inventory, FieldError> {
    let template = data
        .string("template")?
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| field_error(data, "template", "specify an inventory template"))?;
    Ok(Inventory::new(template))
}

fn read_storage(data: &ComponentData<'_>) -> Result<StorageContainer, FieldError> {
    let replicate_contents = data.bool("replicateContents")?.unwrap_or(true);
    StorageContainer::new(
        read_dimension(data, "width")?,
        read_dimension(data, "height")?,
    )
    .map(|storage| storage.with_replicated_contents(replicate_contents))
    .map_err(|error| field_error(data, "width", &error.to_string()))
}

fn read_dimension(data: &ComponentData<'_>, field: &str) -> Result<u16, FieldError> {
    data.int(field)?
        .and_then(|value| u16::try_from(value).ok())
        .filter(|&value| value > 0)
        .ok_or_else(|| field_error(data, field, "the size must be an integer from 1 to 65535"))
}

pub(crate) fn field_error(data: &ComponentData<'_>, field: &str, message: &str) -> FieldError {
    FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.node().get(field).map(|node| node.pos),
        message: message.to_owned(),
    }
}
