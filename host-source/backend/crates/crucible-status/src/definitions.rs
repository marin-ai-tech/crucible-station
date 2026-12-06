use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crucible_ecs::{NetworkPolicy, World};
use crucible_effects::{EffectBlock, EffectRegistry};
use crucible_ext::{ComponentSpec, CoreModule, Prototypes, RegisterContext};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype, PrototypeSet, parse_bool};

use crate::actions::{ActionSystem, TargetRule};
use crate::statuses::StatusSystem;
use crate::{
    ACTIONS_COMPONENT, ACTIVE_ACTION_COMPONENT, ACTIVE_STATUS_COMPONENT, ACTIVE_STATUSES_COMPONENT,
    ActionChecks, Actions, ActiveAction, ActiveStatus, ActiveStatuses,
};

pub const MODULE_ID: &str = "status";
pub const STATUS_DEFINITION_KIND: &str = "statusDefinition";
pub const ACTION_DEFINITION_KIND: &str = "actionDefinition";

/// Registration of the server mechanic and the validated status and action prototypes.
pub struct StatusModule;

impl CoreModule for StatusModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["effects", "interaction", "vitals"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.prototype_kind(KindDef::plain(
            STATUS_DEFINITION_KIND,
            vec![
                FieldDef::new("durationTicks", FieldType::Int),
                FieldDef::new("maxStacks", FieldType::Int),
                FieldDef::new("refresh", FieldType::String),
                FieldDef::new(
                    "blockedActions",
                    FieldType::List(Box::new(FieldType::String)),
                ),
                entity_prototype_field(),
            ],
        ))
        .prototype_kind(KindDef::plain(
            ACTION_DEFINITION_KIND,
            vec![
                FieldDef::new("target", FieldType::String),
                FieldDef::new("range", FieldType::Float),
                FieldDef::new("cooldownTicks", FieldType::Int),
                FieldDef::new("checkConsciousness", FieldType::Bool),
                FieldDef::new("clientExclusive", FieldType::Bool),
                FieldDef::new("checkCanInteract", FieldType::Bool),
                FieldDef::new("effect", EffectRegistry::field_type()),
                entity_prototype_field(),
            ],
        ))
        .component(
            ComponentSpec::<ActiveStatuses>::new(ACTIVE_STATUSES_COMPONENT)
                .from_default()
                .network(NetworkPolicy::AllViewers),
        )
        .component(
            ComponentSpec::<ActiveStatus>::new(ACTIVE_STATUS_COMPONENT)
                .network(NetworkPolicy::AllViewers),
        )
        .component(
            ComponentSpec::<Actions>::new(ACTIONS_COMPONENT)
                .from_default()
                .network(NetworkPolicy::AllViewers),
        )
        .component(
            ComponentSpec::<ActiveAction>::new(ACTIVE_ACTION_COMPONENT)
                .network(NetworkPolicy::AllViewers),
        )
        .system(StatusSystem)
        .system(ActionSystem);
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        let statuses = set
            .iter_kind(STATUS_DEFINITION_KIND)
            .filter_map(|prototype| {
                read_status(set, prototype)
                    .err()
                    .map(|error| diagnostic(prototype, &error))
            });
        let actions = set
            .iter_kind(ACTION_DEFINITION_KIND)
            .filter_map(|prototype| {
                read_action(set, prototype)
                    .err()
                    .map(|error| diagnostic(prototype, &error))
            });
        statuses.chain(actions).collect()
    }

    fn ready(&self, world: &mut World) -> Result<(), String> {
        let set = &world
            .resource::<Prototypes>()
            .ok_or("the world has no prototype set")?
            .set;
        let effects = world
            .resource::<EffectRegistry>()
            .ok_or("there is no effect registry")?;
        let mut catalog = Definitions::default();
        for prototype in set.iter_kind(STATUS_DEFINITION_KIND) {
            let definition =
                read_status(set, prototype).map_err(|error| diagnostic(prototype, &error))?;
            catalog
                .statuses
                .insert(prototype.id.clone(), Arc::new(definition));
        }
        for prototype in set.iter_kind(ACTION_DEFINITION_KIND) {
            let definition = read_action(set, prototype)
                .and_then(|shape| {
                    let effect = prototype
                        .field("effect")
                        .filter(|node| !node.is_null())
                        .map(|node| effects.decode(node))
                        .transpose()?;
                    Ok(ActionDefinition { shape, effect })
                })
                .map_err(|error| diagnostic(prototype, &error))?;
            catalog
                .actions
                .insert(prototype.id.clone(), Arc::new(definition));
        }
        world.insert_resource(catalog);
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Definitions {
    pub(crate) statuses: BTreeMap<Arc<str>, Arc<StatusDefinition>>,
    pub(crate) actions: BTreeMap<Arc<str>, Arc<ActionDefinition>>,
}

pub(crate) struct StatusDefinition {
    pub(crate) id: Arc<str>,
    pub(crate) entity_prototype: Option<Arc<str>>,
    pub(crate) duration_ticks: u32,
    pub(crate) max_stacks: u32,
    pub(crate) extend: bool,
    pub(crate) blocked_actions: BTreeSet<String>,
}

pub(crate) struct ActionDefinition {
    pub(crate) shape: ActionShape,
    pub(crate) effect: Option<EffectBlock>,
}

pub(crate) struct ActionShape {
    pub(crate) id: Arc<str>,
    pub(crate) entity_prototype: Option<Arc<str>>,
    pub(crate) target: TargetRule,
    pub(crate) cooldown_ticks: u32,
    pub(crate) checks: ActionChecks,
    pub(crate) client_exclusive: bool,
}

fn read_status(set: &PrototypeSet, prototype: &Prototype) -> Result<StatusDefinition, String> {
    let duration_ticks = read_u32(prototype, "durationTicks")?
        .filter(|&ticks| ticks > 0)
        .ok_or("durationTicks must be greater than zero")?;
    let max_stacks = read_u32(prototype, "maxStacks")?.unwrap_or(1);
    if max_stacks == 0 {
        return Err("maxStacks must be greater than zero".to_owned());
    }
    let extend = match text(prototype, "refresh").unwrap_or("reset") {
        "reset" => false,
        "extend" => true,
        _ => return Err("refresh must be reset or extend".to_owned()),
    };
    let mut blocked_actions = BTreeSet::new();
    if let Some(node) = prototype
        .field("blockedActions")
        .filter(|node| !node.is_null())
    {
        for action in node.as_seq().ok_or("blockedActions must be a list")? {
            let key = action
                .as_str()
                .filter(|name| !name.trim().is_empty())
                .ok_or("blockedActions contains an empty identifier")?;
            if !blocked_actions.insert(key.to_owned()) {
                return Err(format!("blockedActions repeats {key}"));
            }
        }
    }
    Ok(StatusDefinition {
        id: prototype.id.clone(),
        entity_prototype: entity_prototype(set, prototype)?,
        duration_ticks,
        max_stacks,
        extend,
        blocked_actions,
    })
}

fn read_action(set: &PrototypeSet, prototype: &Prototype) -> Result<ActionShape, String> {
    let range = text(prototype, "range");
    let target = match (text(prototype, "target").unwrap_or("instant"), range) {
        ("instant", None) => TargetRule::Instant,
        ("entity", Some(range)) => {
            let range = range
                .parse::<f32>()
                .ok()
                .filter(|range| range.is_finite() && *range >= 0.0)
                .ok_or("range must be finite and non-negative")?;
            TargetRule::Entity { range }
        }
        _ => {
            return Err("an entity target needs a range, an instant has no range".to_owned());
        }
    };
    let client_exclusive = read_bool(prototype, "clientExclusive", false)?;
    let has_effect = prototype
        .field("effect")
        .is_some_and(|effect| !effect.is_null());
    match (client_exclusive, has_effect) {
        (true, true) => return Err("a client action does not take an effect block".into()),
        (false, false) => return Err("no effect block".into()),
        _ => {}
    }
    Ok(ActionShape {
        id: prototype.id.clone(),
        entity_prototype: entity_prototype(set, prototype)?,
        target,
        cooldown_ticks: read_u32(prototype, "cooldownTicks")?.unwrap_or(0),
        client_exclusive,
        checks: ActionChecks {
            consciousness: read_bool(prototype, "checkConsciousness", true)?,
            can_interact: read_bool(prototype, "checkCanInteract", false)?,
        },
    })
}

fn entity_prototype(set: &PrototypeSet, prototype: &Prototype) -> Result<Option<Arc<str>>, String> {
    text(prototype, "entityPrototype")
        .map(|id| {
            set.instantiable("entity", id)
                .map(|entity| entity.id.clone())
                .map_err(|error| error.to_string())
        })
        .transpose()
}

fn entity_prototype_field() -> FieldDef {
    FieldDef::new("entityPrototype", FieldType::Prototype("entity".to_owned()))
}

fn text<'a>(prototype: &'a Prototype, field: &str) -> Option<&'a str> {
    prototype
        .field(field)
        .filter(|node| !node.is_null())
        .and_then(Node::as_str)
}

fn read_u32(prototype: &Prototype, field: &str) -> Result<Option<u32>, String> {
    text(prototype, field)
        .map(|value| {
            value
                .parse::<u32>()
                .map_err(|_| format!("{field} is outside the u32 range"))
        })
        .transpose()
}

fn read_bool(prototype: &Prototype, field: &str, default: bool) -> Result<bool, String> {
    text(prototype, field).map_or(Ok(default), |value| {
        parse_bool(value).ok_or_else(|| format!("{field} must be true or false"))
    })
}

fn diagnostic(prototype: &Prototype, error: &str) -> String {
    format!("{}: {}: {error}", prototype.file, prototype.id)
}
