use std::collections::{BTreeMap, BTreeSet};

use crucible_ext::{ComponentData, ComponentSpec, ENTITY_KIND, FieldError, RegisterContext};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype, PrototypeSet};

use crate::{MapRoleLayout, ROUND_PRESET_KIND, director::RoundRule, ramping};

const RULE_COMPONENT: &str = "RoundRule";

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.prototype_kind(KindDef::plain(
        ROUND_PRESET_KIND,
        vec![
            FieldDef::new("hub", FieldType::String),
            FieldDef::new("evacuationTicks", FieldType::Int),
            FieldDef::new(
                "mapRoles",
                FieldType::Struct(vec![
                    FieldDef::new(
                        "slotSet",
                        FieldType::Prototype(crucible_roles::ROLE_SLOT_SET_KIND.into()),
                    ),
                    FieldDef::new(
                        "fallback",
                        FieldType::Prototype(crucible_roles::ROLE_KIND.into()),
                    ),
                ]),
            ),
            FieldDef::new("ramping", ramping::field_type()),
            FieldDef::new(
                "rules",
                FieldType::List(Box::new(FieldType::Prototype(ENTITY_KIND.into()))),
            ),
        ],
    ))
    .component(
        ComponentSpec::<RoundRule>::new(RULE_COMPONENT)
            .field("event", FieldType::String)
            .field("afterTicks", FieldType::Int)
            .field("minParticipants", FieldType::Int)
            .field("chanceBasisPoints", FieldType::Int)
            .from_prototype(read_rule),
    );
}

#[derive(Clone)]
pub(crate) struct Preset {
    pub(crate) hub: String,
    pub(crate) evacuation_ticks: u32,
    pub(crate) rules: Vec<String>,
    pub(crate) ramping_offsets: Option<Vec<u32>>,
    pub(crate) map_roles: Option<MapRoleLayout>,
}

pub(crate) struct Catalog {
    pub(crate) presets: BTreeMap<String, Preset>,
}

impl Catalog {
    pub(crate) fn read(set: &PrototypeSet) -> Result<Self, String> {
        let presets = set
            .iter_kind(ROUND_PRESET_KIND)
            .filter(|prototype| !prototype.is_abstract)
            .map(|prototype| {
                read_preset(set, prototype)
                    .map(|preset| (prototype.id.to_string(), preset))
                    .map_err(|error| {
                        format!(
                            "{}: roundPreset «{}»: {error}",
                            prototype.file, prototype.id
                        )
                    })
            })
            .collect::<Result<_, _>>()?;
        Ok(Self { presets })
    }
}

fn read_preset(set: &PrototypeSet, prototype: &Prototype) -> Result<Preset, String> {
    let hub = prototype
        .field("hub")
        .and_then(Node::as_str)
        .filter(|key| !key.trim().is_empty())
        .ok_or("a hub key is required")?;
    let evacuation_ticks = prototype
        .field("evacuationTicks")
        .and_then(Node::as_str)
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|ticks| *ticks > 0)
        .ok_or("evacuationTicks must be a positive integer")?;
    let declared_rules = prototype
        .field("rules")
        .and_then(Node::as_seq)
        .ok_or("rules must be a list in execution order")?;
    let ramping_offsets = prototype
        .field("ramping")
        .map(|config| ramping::read_offsets(config, declared_rules.len()))
        .transpose()?;
    let map_roles = prototype
        .field("mapRoles")
        .map(|layout| read_map_roles(set, hub, layout))
        .transpose()?;
    let mut rules = Vec::with_capacity(declared_rules.len());
    let mut seen = BTreeSet::new();
    for name in declared_rules {
        let name = name
            .as_str()
            .ok_or("a rule must be a prototype identifier")?;
        if !seen.insert(name) {
            return Err(format!("rule «{name}» is listed twice"));
        }
        let entity = set
            .get(ENTITY_KIND, name)
            .ok_or_else(|| format!("rule «{name}» is missing"))?;
        if entity.is_abstract {
            return Err(format!("rule «{name}» is abstract"));
        }
        let component = entity
            .component(RULE_COMPONENT)
            .ok_or_else(|| format!("rule «{name}» must have a RoundRule component"))?;
        let rule = read_rule(&ComponentData::new(RULE_COMPONENT, &component.data))
            .map_err(|error| format!("rule «{name}»: {error}"))?;
        if ramping_offsets.is_some() && rule.after_ticks != 0 {
            return Err(format!("ramping rule {name} cannot also set afterTicks"));
        }
        rules.push(name.to_owned());
    }
    Ok(Preset {
        hub: hub.to_owned(),
        evacuation_ticks,
        rules,
        ramping_offsets,
        map_roles,
    })
}

fn read_map_roles(set: &PrototypeSet, hub: &str, layout: &Node) -> Result<MapRoleLayout, String> {
    let slot_set = layout
        .get("slotSet")
        .and_then(Node::as_str)
        .ok_or("mapRoles.slotSet is required")?;
    let fallback = layout
        .get("fallback")
        .and_then(Node::as_str)
        .ok_or("mapRoles.fallback is required")?;
    let slots = set
        .get(crucible_roles::ROLE_SLOT_SET_KIND, slot_set)
        .filter(|prototype| !prototype.is_abstract)
        .and_then(|prototype| prototype.field("slots"))
        .and_then(Node::as_seq)
        .ok_or("mapRoles.slotSet has no usable role slots")?;
    if !slots
        .iter()
        .any(|slot| slot.get("role").and_then(Node::as_str) == Some(fallback))
    {
        return Err(format!(
            "mapRoles fallback {fallback} is absent from slot set {slot_set}"
        ));
    }
    Ok(MapRoleLayout {
        hub: hub.to_owned(),
        slot_set: slot_set.to_owned(),
        fallback: fallback.to_owned(),
    })
}

fn read_rule(data: &ComponentData<'_>) -> Result<RoundRule, FieldError> {
    let event = data
        .string("event")?
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| field_error(data, "event", "a non-empty event identifier is required"))?;
    let after_ticks = read_unsigned(data, "afterTicks", 0)?;
    let min_participants = read_unsigned(data, "minParticipants", 0)?;
    let chance = read_unsigned(data, "chanceBasisPoints", 10_000)?;
    if chance > 10_000 {
        return Err(field_error(
            data,
            "chanceBasisPoints",
            "the value must be from 0 to 10000",
        ));
    }
    Ok(RoundRule {
        event,
        after_ticks,
        min_participants,
        chance,
    })
}

fn read_unsigned(data: &ComponentData<'_>, field: &str, default: u32) -> Result<u32, FieldError> {
    u32::try_from(data.int(field)?.unwrap_or(i64::from(default)))
        .map_err(|_| field_error(data, field, "a non-negative integer u32 is required"))
}

fn field_error(data: &ComponentData<'_>, field: &str, message: &str) -> FieldError {
    FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|value| value.pos),
        message: message.to_owned(),
    }
}
