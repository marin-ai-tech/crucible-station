use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crucible_ecs::World;
use crucible_effects::{EffectBlock, EffectRegistry};
use crucible_ext::{
    ComponentData, ComponentSpec, CoreModule, FieldError, Prototypes, RegisterContext,
};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype, PrototypeSet};

use crate::runtime::{
    AI_COMPONENT, AiController, AiFactions, AiSystem, AiTickStats, TileRevisions,
};

pub const MODULE_ID: &str = "ai";
pub const AI_FACTION_KIND: &str = "aiFaction";
pub const AI_TASK_KIND: &str = "aiTask";
pub const AI_BUDGET_KIND: &str = "aiBudget";
pub const FACTIONS_COMPONENT: &str = "AiFactions";
const MAX_NODES: u32 = 65_536;
const MAX_DEPTH: u32 = 64;

pub struct AiModule;

impl CoreModule for AiModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &[
            "effects",
            "map",
            "physics",
            "interaction",
            "vitals",
            "status",
        ]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        use FieldType::{Float, Int, String as Text};
        let factions = list(FieldType::Prototype(AI_FACTION_KIND.to_owned()));
        let step_fields = vec![
            field("task", FieldType::Prototype(AI_TASK_KIND.to_owned())),
            field("operator", Text),
            field("range", Float),
            field("ticks", Int),
            field("effect", EffectRegistry::field_type()),
        ];
        let method = FieldType::Struct(vec![
            field("when", Text),
            field("steps", list(FieldType::Struct(step_fields))),
        ]);
        ctx.prototype_kind(KindDef::plain(
            AI_FACTION_KIND,
            vec![field("relations", FieldType::Map(Box::new(Text)))],
        ))
        .prototype_kind(KindDef::plain(
            AI_TASK_KIND,
            vec![field("methods", list(method))],
        ))
        .prototype_kind(KindDef::plain(
            AI_BUDGET_KIND,
            vec![field("planPerTick", Int), field("pathPerTick", Int)],
        ))
        .component(
            ComponentSpec::<AiFactions>::new(FACTIONS_COMPONENT)
                .field("factions", factions)
                .from_prototype(|data| {
                    AiFactions::new(data.string_list("factions")?.unwrap_or_default())
                        .map_err(|message| component_error(data, "factions", message))
                }),
        )
        .component(
            ComponentSpec::<AiController>::new(AI_COMPONENT)
                .field("task", FieldType::Prototype(AI_TASK_KIND.to_owned()))
                .field("sightRange", Float)
                .field("memoryTicks", Int)
                .field("replanTicks", Int)
                .field("planNodes", Int)
                .field("planDepth", Int)
                .field("pathNodes", Int)
                .field(
                    "blockedTiles",
                    list(FieldType::Prototype("tile".to_owned())),
                )
                .from_prototype(|data| read_controller(data).map(AiController::new)),
        )
        .resource(AiTickStats::default())
        .resource(TileRevisions::default())
        .system(AiSystem::default());
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        validate(set).err().into_iter().collect()
    }

    fn ready(&self, world: &mut World) -> Result<(), String> {
        let set = &world
            .resource::<Prototypes>()
            .ok_or("the world has no prototypes")?
            .set;
        let effects = world
            .resource::<EffectRegistry>()
            .ok_or("the world has no effect registry")?;
        let mut tasks = BTreeMap::new();
        for prototype in set.iter_kind(AI_TASK_KIND) {
            let task = read_methods(prototype, |node| effects.decode(node).map(Arc::new))
                .map_err(|error| diagnostic(prototype, error))?;
            tasks.insert(prototype.id.to_string(), task);
        }
        let mut factions = BTreeMap::new();
        for prototype in set.iter_kind(AI_FACTION_KIND) {
            let hostile =
                read_faction(set, prototype).map_err(|error| diagnostic(prototype, error))?;
            factions.insert(prototype.id.to_string(), hostile);
        }
        let budget = read_budget(set)?;
        world.insert_resource(Arc::new(Catalog {
            tasks,
            factions,
            budget,
        }));
        Ok(())
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ControllerProfile {
    pub(crate) task: String,
    pub(crate) sight_range: f32,
    pub(crate) memory_ticks: u32,
    pub(crate) replan_ticks: u32,
    pub(crate) plan_nodes: u32,
    pub(crate) plan_depth: u32,
    pub(crate) path_nodes: u32,
    pub(crate) blocked_tiles: Vec<String>,
}

pub(crate) struct Catalog {
    pub(crate) tasks: BTreeMap<String, Vec<Method<Arc<EffectBlock>>>>,
    pub(crate) factions: BTreeMap<String, BTreeSet<String>>,
    pub(crate) budget: WorkLimits,
}

#[derive(Clone, Copy)]
pub(crate) struct WorkLimits {
    pub(crate) plan: u32,
    pub(crate) path: u32,
}

#[derive(Clone, Copy)]
pub(crate) enum When {
    Always,
    Target,
    VisibleTarget,
    NoTarget,
}

pub(crate) struct Method<E> {
    pub(crate) condition: When,
    pub(crate) steps: Vec<Step<E>>,
}

pub(crate) enum Step<E> {
    Task(String),
    Operator(Arc<Operator<E>>),
}

pub(crate) enum Operator<E = Arc<EffectBlock>> {
    Approach { range: f32 },
    Contact { range: f32, effect: E },
    Wait { ticks: u32 },
}

fn validate(set: &PrototypeSet) -> Result<(), String> {
    read_budget(set)?;
    for prototype in set.iter_kind(AI_FACTION_KIND) {
        read_faction(set, prototype).map_err(|error| diagnostic(prototype, error))?;
    }
    for prototype in set.iter_kind(AI_TASK_KIND) {
        let methods =
            read_methods(prototype, |_| Ok(())).map_err(|error| diagnostic(prototype, error))?;
        for method in methods {
            for step in method.steps {
                if let Step::Task(id) = step
                    && set.get(AI_TASK_KIND, &id).is_none()
                {
                    return Err(diagnostic(prototype, format!("unknown task {id}")));
                }
            }
        }
    }
    for prototype in set.iter_kind("entity") {
        for component in &prototype.components {
            let data = ComponentData::new(&component.name, &component.data);
            let error = match component.name.as_ref() {
                AI_COMPONENT => read_controller(&data).err(),
                FACTIONS_COMPONENT => data
                    .string_list("factions")
                    .and_then(|ids| {
                        AiFactions::new(ids.unwrap_or_default())
                            .map_err(|error| component_error(&data, "factions", error))
                    })
                    .err(),
                _ => None,
            };
            if let Some(error) = error {
                return Err(diagnostic(prototype, error.to_string()));
            }
        }
    }
    Ok(())
}

fn read_faction(set: &PrototypeSet, prototype: &Prototype) -> Result<BTreeSet<String>, String> {
    let mut hostiles = BTreeSet::new();
    if let Some(node) = prototype.field("relations").filter(|node| !node.is_null()) {
        for (id, relation) in node.as_map().ok_or("relations must be a mapping")? {
            let id = text(Some(id)).ok_or("relations has no faction ID")?;
            if set.get(AI_FACTION_KIND, id).is_none() {
                return Err(format!("unknown faction {id}"));
            }
            match text(Some(relation)) {
                Some("hostile") => {
                    hostiles.insert(id.to_owned());
                }
                Some("neutral" | "friendly") => {}
                _ => return Err(format!("invalid relation to {id}")),
            }
        }
    }
    Ok(hostiles)
}

fn read_methods<E>(
    prototype: &Prototype,
    effect: impl Fn(&Node) -> Result<E, String>,
) -> Result<Vec<Method<E>>, String> {
    let methods = sequence(prototype.field("methods"), "methods")?;
    let mut decoded = Vec::new();
    for method in methods {
        let condition = match text(method.get("when")).unwrap_or("always") {
            "always" => When::Always,
            "target" => When::Target,
            "visibleTarget" => When::VisibleTarget,
            "noTarget" => When::NoTarget,
            other => return Err(format!("unknown condition {other}")),
        };
        let steps = sequence(method.get("steps"), "steps")?
            .iter()
            .map(|node| read_step(node, &effect))
            .collect::<Result<_, _>>()?;
        decoded.push(Method { condition, steps });
    }
    Ok(decoded)
}

fn read_step<E>(
    node: &Node,
    effect: &impl Fn(&Node) -> Result<E, String>,
) -> Result<Step<E>, String> {
    let task = text(node.get("task"));
    let operator = text(node.get("operator"));
    let range = text(node.get("range"));
    let ticks = text(node.get("ticks"));
    let effects = node.get("effect").filter(|value| !value.is_null());
    let operator = match (task, operator, range, ticks, effects) {
        (Some(id), None, None, None, None) => return Ok(Step::Task(id.to_owned())),
        (None, Some("approach"), Some(range), None, None) => Operator::Approach {
            range: parse_range(range)?,
        },
        (None, Some("contact"), Some(range), None, Some(block)) => Operator::Contact {
            range: parse_range(range)?,
            effect: effect(block)?,
        },
        (None, Some("wait"), None, Some(ticks), None) => Operator::Wait {
            ticks: bounded(ticks, u32::MAX)?,
        },
        _ => {
            return Err("use a single task or a registered operator with its parameters".into());
        }
    };
    Ok(Step::Operator(Arc::new(operator)))
}

fn read_controller(data: &ComponentData<'_>) -> Result<ControllerProfile, FieldError> {
    let task = data
        .string("task")?
        .ok_or_else(|| component_error(data, "task", "a root task is required"))?;
    let sight_range = data.float("sightRange")?.unwrap_or(10.0) as f32;
    if !valid_range(sight_range) {
        return Err(component_error(
            data,
            "sightRange",
            "the radius must be greater than 0 and at most 256",
        ));
    }
    let int = |key, default, maximum| {
        let value = data.int(key)?.unwrap_or(default);
        u32::try_from(value)
            .ok()
            .filter(|value| (1..=maximum).contains(value))
            .ok_or_else(|| component_error(data, key, "integer value is out of the allowed range"))
    };
    Ok(ControllerProfile {
        task,
        sight_range,
        memory_ticks: int("memoryTicks", 90, u32::MAX)?,
        replan_ticks: int("replanTicks", 3, u32::MAX)?,
        plan_nodes: int("planNodes", 32, MAX_NODES)?,
        plan_depth: int("planDepth", 8, MAX_DEPTH)?,
        path_nodes: int("pathNodes", 256, MAX_NODES)?,
        blocked_tiles: data.string_list("blockedTiles")?.unwrap_or_default(),
    })
}

fn read_budget(set: &PrototypeSet) -> Result<WorkLimits, String> {
    let mut entries = set.iter_kind(AI_BUDGET_KIND);
    let Some(prototype) = entries.next() else {
        return Ok(WorkLimits {
            plan: 128,
            path: 1024,
        });
    };
    if entries.next().is_some() {
        return Err("only one aiBudget prototype is allowed".to_owned());
    }
    let read = |key, default| {
        bounded(text(prototype.field(key)).unwrap_or(default), MAX_NODES)
            .map_err(|error| diagnostic(prototype, format!("{key}: {error}")))
    };
    Ok(WorkLimits {
        plan: read("planPerTick", "128")?,
        path: read("pathPerTick", "1024")?,
    })
}

fn sequence<'a>(node: Option<&'a Node>, field: &str) -> Result<&'a [Node], String> {
    node.and_then(Node::as_seq)
        .filter(|items| !items.is_empty() && items.len() <= 64)
        .ok_or_else(|| format!("{field} must contain from 1 to 64 entries"))
}
fn text(node: Option<&Node>) -> Option<&str> {
    node.filter(|node| !node.is_null()).and_then(Node::as_str)
}
fn parse_range(value: &str) -> Result<f32, String> {
    value
        .parse::<f32>()
        .ok()
        .filter(|value| valid_range(*value))
        .ok_or_else(|| "the range must be greater than 0 and at most 256".to_owned())
}
fn valid_range(value: f32) -> bool {
    value > 0.0 && value <= 256.0
}
fn bounded(text: &str, maximum: u32) -> Result<u32, String> {
    text.parse::<u32>()
        .ok()
        .filter(|value| (1..=maximum).contains(value))
        .ok_or_else(|| "integer value is out of the allowed range".to_owned())
}
fn field(name: &str, ty: FieldType) -> FieldDef {
    FieldDef::new(name, ty)
}
fn list(ty: FieldType) -> FieldType {
    FieldType::List(Box::new(ty))
}
fn diagnostic(prototype: &Prototype, error: String) -> String {
    format!("{}: {}: {error}", prototype.file, prototype.id)
}
fn component_error(
    data: &ComponentData<'_>,
    field: &str,
    message: impl Into<String>,
) -> FieldError {
    FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: message.into(),
    }
}
