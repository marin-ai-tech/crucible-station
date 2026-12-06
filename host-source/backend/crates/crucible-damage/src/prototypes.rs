use std::collections::{BTreeMap, BTreeSet};

use crucible_ecs::{EntityUid, NetworkPolicy, World};
use crucible_effects::{Effect, EffectRegistry};
use crucible_ext::{
    ComponentData, ComponentSpec, CoreModule, FieldError, Prototypes, RegisterContext,
};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, PrototypeSet};

use crate::amount::scaled_decimal;
use crate::operation::DamageSystem;
use crate::{
    DamageAmount, DamageError, DamageProtection, DamageSpecifier, Damageable, apply_damage,
};

pub const DAMAGE_TYPE_KIND: &str = "damageType";
pub const DAMAGE_GROUP_KIND: &str = "damageGroup";
pub const DAMAGE_MODIFIER_SET_KIND: &str = "damageModifierSet";

const COEFFICIENT_ONE: i32 = 1_000_000;

/// Registration of the damage types, state and change effect.
pub struct DamageModule;

impl CoreModule for DamageModule {
    fn id(&self) -> &'static str {
        "damage"
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["effects", "items"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.prototype_kind(KindDef::plain(DAMAGE_TYPE_KIND, Vec::new()))
            .prototype_kind(KindDef::plain(
                DAMAGE_GROUP_KIND,
                vec![FieldDef::new("types", list(type_ref()))],
            ))
            .prototype_kind(KindDef::plain(
                DAMAGE_MODIFIER_SET_KIND,
                vec![FieldDef::new(
                    "modifiers",
                    list(FieldType::Struct(vec![
                        FieldDef::new("type", type_ref()),
                        FieldDef::new("coefficient", FieldType::Float),
                        FieldDef::new("flat", FieldType::Float),
                    ])),
                )],
            ))
            .component(
                ComponentSpec::<Damageable>::new("Damageable")
                    .field("modifierSet", modifier_set_ref())
                    .field("equipmentSlots", list(FieldType::String))
                    .network(NetworkPolicy::AllViewers)
                    .from_prototype(read_damageable),
            )
            .component(
                ComponentSpec::<DamageProtection>::new("DamageProtection")
                    .field("modifierSet", modifier_set_ref())
                    .from_prototype(read_protection),
            )
            .system(DamageSystem);
        EffectRegistry::register_effect(
            ctx,
            "ChangeDamage",
            vec![FieldDef::new(
                "changes",
                list(FieldType::Struct(vec![
                    FieldDef::new("type", type_ref()),
                    FieldDef::new("amount", FieldType::Float),
                ])),
            )],
            |node| Ok(Box::new(ChangeDamage(read_changes(node)?))),
        );
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        let mut diagnostics = read_catalog(set).err().into_iter().collect::<Vec<_>>();
        for prototype in set.iter_kind("entity").filter(|p| !p.is_abstract) {
            if let Some(component) = prototype.component("Damageable")
                && let Err(error) =
                    read_damageable(&ComponentData::new("Damageable", &component.data))
            {
                diagnostics.push(format!("{}: {}: {error}", prototype.file, prototype.id));
            }
            if let Some(component) = prototype.component("DamageProtection")
                && let Err(error) =
                    read_protection(&ComponentData::new("DamageProtection", &component.data))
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
        let catalog = read_catalog(&prototypes.set)?;
        world.insert_resource(catalog);
        Ok(())
    }
}

#[derive(Debug)]
struct Modifier {
    coefficient: i32,
    flat: DamageAmount,
}

type ModifierSet = BTreeMap<String, Modifier>;

/// Validated damage tables from the active prototype set.
pub struct DamageCatalog {
    types: BTreeSet<String>,
    groups: BTreeMap<String, BTreeSet<String>>,
    modifier_sets: BTreeMap<String, ModifierSet>,
}

impl DamageCatalog {
    pub fn contains_type(&self, id: &str) -> bool {
        self.types.contains(id)
    }

    /// The registered member types of a group in deterministic order.
    pub fn types_in_group(&self, group: &str) -> Option<impl Iterator<Item = &str>> {
        self.groups
            .get(group)
            .map(|types| types.iter().map(String::as_str))
    }

    /// Sum over the registered members of the group. Each type is counted once.
    pub fn group_total(&self, group: &str, target: &Damageable) -> Option<DamageAmount> {
        let total = self
            .types_in_group(group)?
            .map(|id| target.damage().amount(id).raw())
            .sum();
        Some(DamageAmount::from_raw(total))
    }

    /// All registered damage groups with totals for this target, in catalog order.
    pub fn group_totals<'a>(
        &'a self,
        target: &'a Damageable,
    ) -> impl Iterator<Item = (&'a str, DamageAmount)> + 'a {
        self.groups.keys().filter_map(move |id| {
            self.group_total(id, target)
                .map(|amount| (id.as_str(), amount))
        })
    }

    pub(crate) fn validate_damage(&self, damage: &DamageSpecifier) -> Result<(), DamageError> {
        if let Some((id, _)) = damage.iter().find(|(id, _)| !self.contains_type(id)) {
            return Err(DamageError::UnknownType(id.to_owned()));
        }
        Ok(())
    }

    pub(crate) fn apply_modifiers(
        &self,
        set: &str,
        damage: &mut DamageSpecifier,
    ) -> Result<(), DamageError> {
        let modifiers = self
            .modifier_sets
            .get(set)
            .ok_or_else(|| DamageError::UnknownModifierSet(set.to_owned()))?;
        for (id, modifier) in modifiers {
            let raw = damage.amount(id).raw();
            if raw > 0 {
                let remaining = i64::from((raw - modifier.flat.raw()).max(0));
                let value =
                    remaining * i64::from(modifier.coefficient) / i64::from(COEFFICIENT_ONE);
                damage.set(
                    id.clone(),
                    DamageAmount::from_raw(
                        i32::try_from(value).map_err(|_| DamageError::Overflow)?,
                    ),
                );
            }
        }
        Ok(())
    }
}

fn read_catalog(set: &PrototypeSet) -> Result<DamageCatalog, String> {
    let types = set
        .iter_kind(DAMAGE_TYPE_KIND)
        .map(|p| p.id.to_string())
        .collect();
    let groups = set
        .iter_kind(DAMAGE_GROUP_KIND)
        .map(|prototype| {
            let group = unique_strings(prototype.field("types"), "types")
                .map_err(|error| format!("{}: {}: {error}", prototype.file, prototype.id))?;
            Ok((prototype.id.to_string(), group))
        })
        .collect::<Result<_, String>>()?;
    let modifier_sets = set
        .iter_kind(DAMAGE_MODIFIER_SET_KIND)
        .map(|prototype| {
            let modifiers = read_modifiers(prototype.field("modifiers"))
                .map_err(|error| format!("{}: {}: {error}", prototype.file, prototype.id))?;
            Ok((prototype.id.to_string(), modifiers))
        })
        .collect::<Result<_, String>>()?;
    Ok(DamageCatalog {
        types,
        groups,
        modifier_sets,
    })
}

fn read_modifiers(node: Option<&Node>) -> Result<ModifierSet, String> {
    let mut modifiers = ModifierSet::new();
    for entry in entries(node, "modifiers")? {
        let id = entry_type(entry)?;
        let coefficient = nonnegative(entry, "coefficient", 6, COEFFICIENT_ONE)?;
        let flat = DamageAmount::from_raw(nonnegative(entry, "flat", 2, 0)?);
        if modifiers
            .insert(id.to_owned(), Modifier { coefficient, flat })
            .is_some()
        {
            return Err(format!("{}: duplicate modifier of type «{id}»", entry.pos));
        }
    }
    Ok(modifiers)
}

fn read_damageable(data: &ComponentData<'_>) -> Result<Damageable, FieldError> {
    let slots = data.string_list("equipmentSlots")?.unwrap_or_default();
    let unique: BTreeSet<_> = slots.iter().collect();
    if unique.len() != slots.len() || slots.iter().any(|slot| slot.trim().is_empty()) {
        return Err(component_error(
            data,
            "Damageable",
            "equipmentSlots",
            "slot names must be non-empty and unique",
        ));
    }
    Ok(Damageable::new(data.string("modifierSet")?, slots))
}

fn read_protection(data: &ComponentData<'_>) -> Result<DamageProtection, FieldError> {
    let modifier_set = data.string("modifierSet")?.ok_or_else(|| {
        component_error(
            data,
            "DamageProtection",
            "modifierSet",
            "specify a defence set",
        )
    })?;
    Ok(DamageProtection { modifier_set })
}

fn component_error(
    data: &ComponentData<'_>,
    component: &str,
    field: &str,
    message: &str,
) -> FieldError {
    FieldError {
        component: component.to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: message.to_owned(),
    }
}

fn entries<'a>(node: Option<&'a Node>, field: &str) -> Result<&'a [Node], String> {
    node.filter(|node| !node.is_null()).map_or(Ok(&[]), |node| {
        node.as_seq()
            .ok_or_else(|| format!("{}: field {field} must be a list", node.pos))
    })
}

fn unique_strings(node: Option<&Node>, field: &str) -> Result<BTreeSet<String>, String> {
    let mut values = BTreeSet::new();
    for entry in entries(node, field)? {
        let value = entry
            .as_str()
            .ok_or_else(|| format!("{}: field {field} requires an identifier", entry.pos))?;
        if !values.insert(value.to_owned()) {
            return Err(format!(
                "{}: duplicate value «{value}» in {field}",
                entry.pos
            ));
        }
    }
    Ok(values)
}

fn entry_type(node: &Node) -> Result<&str, String> {
    node.get("type")
        .and_then(Node::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| format!("{}: specify a damage type", node.pos))
}

fn nonnegative(entry: &Node, field: &str, places: i64, default: i32) -> Result<i32, String> {
    entry
        .get(field)
        .filter(|value| !value.is_null())
        .map_or(Ok(default), |value| {
            value
                .as_str()
                .filter(|text| !text.starts_with('-'))
                .and_then(|text| scaled_decimal(text, places))
                .ok_or_else(|| {
                    format!(
                        "{}: field {field} requires a representable non-negative number",
                        value.pos
                    )
                })
        })
}

fn list(field: FieldType) -> FieldType {
    FieldType::List(Box::new(field))
}

fn type_ref() -> FieldType {
    FieldType::Prototype(DAMAGE_TYPE_KIND.to_owned())
}

fn modifier_set_ref() -> FieldType {
    FieldType::Prototype(DAMAGE_MODIFIER_SET_KIND.to_owned())
}

fn read_changes(node: &Node) -> Result<DamageSpecifier, String> {
    let mut seen = BTreeSet::new();
    let mut result = DamageSpecifier::default();
    for entry in entries(node.get("changes"), "changes")? {
        let id = entry_type(entry)?;
        if !seen.insert(id) {
            return Err(format!("{}: duplicate change of type «{id}»", entry.pos));
        }
        let amount = entry
            .get("amount")
            .and_then(Node::as_str)
            .and_then(DamageAmount::from_decimal)
            .ok_or_else(|| format!("{}: specify a representable damage amount", entry.pos))?;
        result.set(id, amount);
    }
    Ok(result)
}

struct ChangeDamage(DamageSpecifier);

impl Effect for ChangeDamage {
    fn apply(&self, world: &mut World, target: EntityUid) {
        let _ = apply_damage(world, target, self.0.clone());
    }
}
