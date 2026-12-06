use std::collections::{BTreeMap, BTreeSet};

use crucible_ecs::{NetworkPolicy, World};
use crucible_ext::{
    ComponentData, ComponentSpec, CoreModule, ENTITY_KIND, FieldError, Prototypes, RegisterContext,
};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype, PrototypeSet};

use crate::{Mind, ObserverActions, RoleHub, RoleSpawnPoint, RolesState, RolesSystem, SpawnKind};

pub const MODULE_ID: &str = "roles";
pub const ROLE_DEPARTMENT_KIND: &str = "roleDepartment";
pub const ROLE_KIND: &str = "role";
pub const ROLE_SLOT_SET_KIND: &str = "roleSlotSet";
pub const ROLE_OBSERVER_KIND: &str = "roleObserver";

pub struct RolesModule;

impl CoreModule for RolesModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["map", "items", "replication"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        use FieldType::{Int, List, Map, String as Text, Struct};
        ctx.prototype_kind(KindDef::plain(ROLE_DEPARTMENT_KIND, vec![]))
            .prototype_kind(KindDef::plain(
                ROLE_KIND,
                vec![
                    FieldDef::new("department", reference(ROLE_DEPARTMENT_KIND)),
                    FieldDef::new("body", reference(ENTITY_KIND)),
                    FieldDef::new("requirements", Map(Box::new(Int))),
                    FieldDef::new("equipment", Map(Box::new(reference(ENTITY_KIND)))),
                    FieldDef::new(
                        "equipmentContents",
                        Map(Box::new(Map(Box::new(reference(ENTITY_KIND))))),
                    ),
                    FieldDef::new(
                        "equipmentStorage",
                        Map(Box::new(List(Box::new(reference(ENTITY_KIND))))),
                    ),
                ],
            ))
            .prototype_kind(KindDef::plain(
                ROLE_SLOT_SET_KIND,
                vec![
                    FieldDef::new("observer", reference(ROLE_OBSERVER_KIND)),
                    FieldDef::new("limit", Int),
                    FieldDef::new(
                        "slots",
                        List(Box::new(Struct(vec![
                            FieldDef::new("role", reference(ROLE_KIND)),
                            FieldDef::new("capacity", Int),
                        ]))),
                    ),
                ],
            ))
            .prototype_kind(KindDef::plain(
                ROLE_OBSERVER_KIND,
                vec![
                    FieldDef::new("body", reference(ENTITY_KIND)),
                    FieldDef::new("actions", List(Box::new(Text))),
                ],
            ))
            .component(
                ComponentSpec::<RoleHub>::new("RoleHub")
                    .field("key", Text)
                    .field("slotSet", reference(ROLE_SLOT_SET_KIND))
                    .from_prototype(|data| {
                        Ok(RoleHub::new(
                            component_text(data, "key")?,
                            component_text(data, "slotSet")?,
                        ))
                    }),
            )
            .component(
                ComponentSpec::<RoleSpawnPoint>::new("RoleSpawnPoint")
                    .field("hub", Text)
                    .field("kind", Text)
                    .field("role", reference(ROLE_KIND))
                    .from_prototype(spawn_point),
            )
            .component(
                ComponentSpec::<Mind>::new("RoleMind")
                    .network(NetworkPolicy::ServerOnly)
                    .persisted(false),
            )
            .component(
                ComponentSpec::<ObserverActions>::new("ObserverActions")
                    .network(NetworkPolicy::ServerOnly)
                    .persisted(false),
            )
            .resource(RolesState::default())
            .system(RolesSystem);
        crate::input::register(ctx);
        crate::document::register(ctx);
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        Catalog::read(set).err().into_iter().collect()
    }

    fn ready(&self, world: &mut World) -> Result<(), String> {
        let prototypes = world
            .resource::<Prototypes>()
            .ok_or("the world has no prototype set")?;
        let catalog = Catalog::read(&prototypes.set)?;
        crate::validate_reload(world, &catalog)?;
        world.insert_resource(catalog);
        Ok(())
    }
}

fn reference(kind: &str) -> FieldType {
    FieldType::Prototype(kind.to_owned())
}

fn field_error(data: &ComponentData<'_>, field: &str, message: &str) -> FieldError {
    FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: message.to_owned(),
    }
}

pub(crate) fn component_text(data: &ComponentData<'_>, field: &str) -> Result<String, FieldError> {
    data.string(field)?
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| field_error(data, field, "a non-empty identifier is required"))
}

fn spawn_point(data: &ComponentData<'_>) -> Result<RoleSpawnPoint, FieldError> {
    let kind = match component_text(data, "kind")?.as_str() {
        "start" => SpawnKind::RoundStart,
        "lateJoin" => SpawnKind::LateJoin,
        "observe" => SpawnKind::Observe,
        _ => {
            return Err(field_error(
                data,
                "kind",
                "start, lateJoin and observe are allowed",
            ));
        }
    };
    let role = data.string("role")?;
    if kind == SpawnKind::Observe && role.is_some() {
        return Err(field_error(
            data,
            "role",
            "an observation point does not assign a game role",
        ));
    }
    Ok(RoleSpawnPoint::new(
        component_text(data, "hub")?,
        kind,
        role,
    ))
}

pub(crate) struct RoleDefinition {
    pub(crate) department: Option<String>,
    pub(crate) body: String,
    pub(crate) requirements: BTreeMap<String, u32>,
    pub(crate) equipment: BTreeMap<String, String>,
    pub(crate) equipment_contents: BTreeMap<String, BTreeMap<String, String>>,
    pub(crate) equipment_storage: BTreeMap<String, Vec<String>>,
}

pub(crate) struct SlotSet {
    pub(crate) slots: BTreeMap<String, Option<u32>>,
    pub(crate) observer: Option<String>,
    /// The shared limit of occupied game vacancies of the hub in the round. An observer does not take one.
    pub(crate) limit: Option<u32>,
}

pub(crate) struct ObserverDefinition {
    pub(crate) body: String,
    pub(crate) actions: Vec<String>,
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) roles: BTreeMap<String, RoleDefinition>,
    pub(crate) slot_sets: BTreeMap<String, SlotSet>,
    pub(crate) observers: BTreeMap<String, ObserverDefinition>,
}

impl Catalog {
    fn read(set: &PrototypeSet) -> Result<Self, String> {
        let mut catalog = Self::default();
        for prototype in set.iter_kind(ROLE_KIND) {
            let role = read_role(set, prototype).map_err(|error| diagnostic(prototype, error))?;
            catalog.roles.insert(prototype.id.to_string(), role);
        }
        for prototype in set.iter_kind(ROLE_OBSERVER_KIND) {
            let observer =
                read_observer(set, prototype).map_err(|error| diagnostic(prototype, error))?;
            catalog.observers.insert(prototype.id.to_string(), observer);
        }
        for prototype in set.iter_kind(ROLE_SLOT_SET_KIND) {
            let slots = read_slots(prototype).map_err(|error| diagnostic(prototype, error))?;
            catalog.slot_sets.insert(prototype.id.to_string(), slots);
        }
        Ok(catalog)
    }
}

fn read_role(set: &PrototypeSet, prototype: &Prototype) -> Result<RoleDefinition, String> {
    let body = entity_reference(set, prototype.field("body"), "body")?;
    let department = prototype
        .field("department")
        .and_then(Node::as_str)
        .map(str::to_owned);
    let mut requirements = BTreeMap::new();
    for (key, value) in map_field(prototype, "requirements") {
        let key = text(Some(key), "requirement key")?;
        let value = unsigned(value, "requirement")?;
        if requirements.insert(key, value).is_some() {
            return Err("the requirement key is listed twice".into());
        }
    }
    let mut equipment = BTreeMap::new();
    for (key, value) in map_field(prototype, "equipment") {
        let key = text(Some(key), "kit slot")?;
        let value = entity_reference(set, Some(value), "kit item")?;
        if equipment.insert(key, value).is_some() {
            return Err("the kit slot is listed twice".into());
        }
    }
    let mut equipment_contents = BTreeMap::new();
    for (key, value) in map_field(prototype, "equipmentContents") {
        let carrier_slot = text(Some(key), "carrier slot")?;
        if !equipment.contains_key(&carrier_slot) {
            return Err(format!(
                "the kit does not define an item for slot {carrier_slot}"
            ));
        }
        let mut contents = BTreeMap::new();
        for (nested_slot, prototype) in value.as_map().ok_or("the contents must be a mapping")? {
            let slot = text(Some(nested_slot), "nested slot")?;
            let item = entity_reference(set, Some(prototype), "nested item")?;
            if contents.insert(slot, item).is_some() {
                return Err("the nested slot is listed twice".into());
            }
        }
        if equipment_contents.insert(carrier_slot, contents).is_some() {
            return Err("the carrier slot is listed twice".into());
        }
    }
    let mut equipment_storage = BTreeMap::new();
    for (slot, contents) in map_field(prototype, "equipmentStorage") {
        let slot = text(Some(slot), "storage slot")?;
        if !equipment.contains_key(&slot) {
            return Err(format!("the kit does not define an item for slot {slot}"));
        }
        let items = contents
            .as_seq()
            .ok_or("the storage stock must be a list")?
            .iter()
            .map(|item| entity_reference(set, Some(item), "storage item"))
            .collect::<Result<Vec<_>, _>>()?;
        if equipment_storage.insert(slot, items).is_some() {
            return Err("the storage slot is listed twice".into());
        }
    }
    Ok(RoleDefinition {
        department,
        body,
        requirements,
        equipment,
        equipment_contents,
        equipment_storage,
    })
}

fn read_observer(set: &PrototypeSet, prototype: &Prototype) -> Result<ObserverDefinition, String> {
    let body = entity_reference(set, prototype.field("body"), "body")?;
    let actions: Vec<String> = prototype
        .field("actions")
        .and_then(Node::as_seq)
        .unwrap_or_default()
        .iter()
        .map(|node| text(Some(node), "observer action"))
        .collect::<Result<_, _>>()?;
    if actions.is_empty() || actions.iter().collect::<BTreeSet<_>>().len() != actions.len() {
        return Err("unique observer actions are required".into());
    }
    Ok(ObserverDefinition { body, actions })
}

fn read_slots(prototype: &Prototype) -> Result<SlotSet, String> {
    let observer = prototype
        .field("observer")
        .and_then(Node::as_str)
        .map(str::to_owned);
    let mut slots = BTreeMap::new();
    for slot in prototype
        .field("slots")
        .and_then(Node::as_seq)
        .unwrap_or_default()
    {
        let role = text(slot.get("role"), "vacancy role")?;
        let capacity = slot
            .get("capacity")
            .map(|node| unsigned(node, "capacity"))
            .transpose()?;
        if slots.insert(role, capacity).is_some() {
            return Err("the vacancy role is listed twice".into());
        }
    }
    let limit = prototype
        .field("limit")
        .map(|node| unsigned(node, "limit"))
        .transpose()?;
    Ok(SlotSet {
        slots,
        observer,
        limit,
    })
}

fn map_field<'a>(prototype: &'a Prototype, name: &str) -> &'a [(Node, Node)] {
    prototype
        .field(name)
        .and_then(Node::as_map)
        .unwrap_or_default()
}

fn text(node: Option<&Node>, name: &str) -> Result<String, String> {
    node.and_then(Node::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| format!("a non-empty identifier is required for {name}"))
}

fn unsigned(node: &Node, name: &str) -> Result<u32, String> {
    node.as_str()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| format!("{name} is outside the range of non-negative integers"))
}

fn entity_reference(set: &PrototypeSet, node: Option<&Node>, name: &str) -> Result<String, String> {
    let id = text(node, name)?;
    set.instantiable(ENTITY_KIND, &id)
        .map_err(|error| error.to_string())?;
    Ok(id)
}

fn diagnostic(prototype: &Prototype, error: String) -> String {
    format!("{}: {}: {error}", prototype.file, prototype.id)
}
