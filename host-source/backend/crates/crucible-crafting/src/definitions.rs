use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;
use std::sync::Arc;

use crucible_ecs::{NetworkPolicy, World};
use crucible_ext::{
    ComponentData, ComponentSpec, CoreModule, FieldError, Prototypes, RegisterContext,
};
use crucible_loop::TickPhase;
use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype, PrototypeSet};

use crate::action_menu::{ConstructionActionMenu, ConstructionActionSystem};
use crate::construction::{self, ConstructionSystem};
use crate::{
    ConstructionSite, CraftingMachine, TOOL_FLAME_COMPONENT, ToolFlame, ToolQualities, machine,
};

pub const MODULE_ID: &str = "crafting";
pub const CRAFTING_MATERIAL_KIND: &str = "craftingMaterial";
pub const CONSTRUCTION_GRAPH_KIND: &str = "constructionGraph";
pub const CRAFTING_RECIPE_KIND: &str = "craftingRecipe";
pub const CONSTRUCTION_SITE_COMPONENT: &str = "ConstructionSite";
pub const CRAFTING_MACHINE_COMPONENT: &str = "CraftingMachine";
pub const TOOL_QUALITIES_COMPONENT: &str = "ToolQualities";
pub const TOOL_QUALITY_KIND: &str = "toolQuality";

pub struct CraftingModule;

impl CoreModule for CraftingModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["items", "interaction", "substances"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        use FieldType::{Bool, Float, Int, String as Text, Struct};
        let transition = Struct(vec![
            field("from", Text),
            field("to", Text),
            field("durationTicks", Int),
            field("range", Float),
            field("movementLimit", Float),
            field("materials", map(Int)),
            field("returnPreviousMaterials", Bool),
            field("toolQuality", reference(TOOL_QUALITY_KIND)),
            field("anchored", Bool),
            field("minTemperature", Float),
            field("maxTemperature", Float),
        ]);
        ctx.prototype_kind(KindDef::plain(
            CRAFTING_MATERIAL_KIND,
            vec![field("stackKind", Text), field("unitsPerItem", Int)],
        ))
        .prototype_kind(KindDef::plain(TOOL_QUALITY_KIND, vec![]))
        .prototype_kind(KindDef::plain(
            CONSTRUCTION_GRAPH_KIND,
            vec![
                field(
                    "nodes",
                    map(Struct(vec![field("entityPrototype", reference("entity"))])),
                ),
                field("transitions", map(transition)),
            ],
        ))
        .prototype_kind(KindDef::plain(
            CRAFTING_RECIPE_KIND,
            vec![
                field("materials", map(Int)),
                field("durationTicks", Int),
                field("output", reference("entity")),
                field("unlockPolicy", Text),
            ],
        ))
        .component(
            ComponentSpec::<ConstructionSite>::new(CONSTRUCTION_SITE_COMPONENT)
                .field("graph", reference(CONSTRUCTION_GRAPH_KIND))
                .field("node", Text)
                .network(NetworkPolicy::AllViewers)
                .from_prototype(ConstructionSite::from_prototype),
        )
        .component(
            ComponentSpec::<ConstructionActionMenu>::new("ConstructionActionMenu")
                .field("transition", Text)
                .from_prototype(ConstructionActionMenu::from_prototype),
        )
        .component(
            ComponentSpec::<ToolQualities>::new(TOOL_QUALITIES_COMPONENT)
                .field("qualities", list(reference(TOOL_QUALITY_KIND)))
                .from_prototype(ToolQualities::from_prototype),
        )
        .component(
            ComponentSpec::<ToolFlame>::new(TOOL_FLAME_COMPONENT)
                .field("lit", Bool)
                .from_prototype(ToolFlame::from_prototype),
        )
        .component(
            ComponentSpec::<CraftingMachine>::new(CRAFTING_MACHINE_COMPONENT)
                .field("recipes", list(reference(CRAFTING_RECIPE_KIND)))
                .field("materials", map(Int))
                .field("queueCapacity", Int)
                .field("maxQuantity", Int)
                .field("enabled", Bool)
                .network(NetworkPolicy::AllViewers)
                .from_prototype(CraftingMachine::from_prototype),
        )
        .resource(construction::PendingConstruction::default())
        .resource(machine::NextOrder::default())
        .system(ConstructionSystem)
        .system(ConstructionActionSystem)
        .tick_phase(TickPhase::Physics, MODULE_ID, |world, _| {
            construction::maintain(world);
            machine::update(world);
        });
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        let catalog = match Catalog::read(set) {
            Ok(catalog) => catalog,
            Err(error) => return vec![error],
        };
        set.iter_kind("entity")
            .filter(|p| !p.is_abstract)
            .filter_map(|p| catalog.validate_entity(p).err().map(|e| diagnostic(p, &e)))
            .collect()
    }

    fn ready(&self, world: &mut World) -> Result<(), String> {
        let prototypes = world
            .resource::<Prototypes>()
            .ok_or("the world has no prototypes")?;
        let catalog = Catalog::read(&prototypes.set)?;
        world.insert_resource(Arc::new(catalog));
        Ok(())
    }
}

type Amounts = BTreeMap<String, u32>;

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) materials: BTreeMap<String, Material>,
    pub(crate) graphs: BTreeMap<String, Arc<Graph>>,
    pub(crate) recipes: BTreeMap<String, Arc<Recipe>>,
}

pub(crate) struct Material {
    pub(crate) stack_kind: String,
    pub(crate) units_per_item: NonZeroU32,
}

pub(crate) struct Graph {
    pub(crate) nodes: BTreeMap<String, Option<String>>,
    pub(crate) transitions: BTreeMap<String, Transition>,
}

#[derive(Clone)]
pub(crate) struct Transition {
    pub(crate) from: String,
    pub(crate) to: String,
    pub(crate) duration: NonZeroU32,
    pub(crate) range: f32,
    pub(crate) movement: f32,
    pub(crate) materials: Amounts,
    pub(crate) return_previous_materials: bool,
    pub(crate) tool: Option<String>,
    pub(crate) anchored: Option<bool>,
    pub(crate) min_temperature: Option<f32>,
    pub(crate) max_temperature: Option<f32>,
}

pub(crate) struct Recipe {
    pub(crate) id: String,
    pub(crate) materials: Amounts,
    pub(crate) duration: NonZeroU32,
    pub(crate) output: String,
    pub(crate) unlock: Option<String>,
}

impl Catalog {
    fn read(set: &PrototypeSet) -> Result<Self, String> {
        let mut catalog = Self::default();
        let mut stack_kinds = BTreeSet::new();
        for p in set.iter_kind(CRAFTING_MATERIAL_KIND) {
            let mut read = || -> Result<Material, String> {
                let material = Material {
                    stack_kind: required_text(p.field("stackKind"), "stackKind")?.to_owned(),
                    units_per_item: positive(p.field("unitsPerItem"), "unitsPerItem")?,
                };
                if !stack_kinds.insert(material.stack_kind.clone()) {
                    return Err(format!("duplicate stackKind {}", material.stack_kind));
                }
                Ok(material)
            };
            catalog
                .materials
                .insert(p.id.to_string(), read().map_err(|e| diagnostic(p, &e))?);
        }
        for p in set.iter_kind(CONSTRUCTION_GRAPH_KIND) {
            let graph = catalog.read_graph(set, p).map_err(|e| diagnostic(p, &e))?;
            catalog.graphs.insert(p.id.to_string(), Arc::new(graph));
        }
        for p in set.iter_kind(CRAFTING_RECIPE_KIND) {
            let recipe = catalog.read_recipe(set, p).map_err(|e| diagnostic(p, &e))?;
            catalog.recipes.insert(p.id.to_string(), Arc::new(recipe));
        }
        Ok(catalog)
    }

    fn read_graph(&self, set: &PrototypeSet, p: &Prototype) -> Result<Graph, String> {
        let mut nodes = BTreeMap::new();
        for (name, node) in mapping(p.field("nodes"), "nodes")? {
            if name.trim().is_empty() {
                return Err("empty node name".to_owned());
            }
            let output = optional_text(node.get("entityPrototype"), "entityPrototype")?;
            if let Some(id) = output {
                let output = set.instantiable("entity", id).map_err(|e| e.to_string())?;
                if let Some(c) = output.component(CONSTRUCTION_SITE_COMPONENT) {
                    let site = ConstructionSite::from_prototype(&ComponentData::new(
                        CONSTRUCTION_SITE_COMPONENT,
                        &c.data,
                    ))
                    .map_err(|e| e.to_string())?;
                    if site.graph() != &*p.id || site.node() != name {
                        return Err(format!(
                            "node {name} does not match the construction site of prototype {id}"
                        ));
                    }
                }
            }
            nodes.insert(name.to_owned(), output.map(str::to_owned));
        }
        let mut transitions = BTreeMap::new();
        for (name, node) in mapping(p.field("transitions"), "transitions")? {
            let from = required_text(node.get("from"), "from")?;
            let to = required_text(node.get("to"), "to")?;
            if name.trim().is_empty() || !nodes.contains_key(from) || !nodes.contains_key(to) {
                return Err(format!("invalid transition {name} from {from} to {to}"));
            }
            let data = ComponentData::new(name, node);
            let materials = self.read_materials(node.get("materials"))?;
            let return_previous_materials = data
                .bool("returnPreviousMaterials")
                .map_err(|e| e.to_string())?
                .unwrap_or(false);
            if return_previous_materials && !materials.is_empty() {
                return Err(format!(
                    "transition {name}: the refund is incompatible with the material cost"
                ));
            }
            let min_temperature = number(node.get("minTemperature"), "minTemperature")?;
            let max_temperature = number(node.get("maxTemperature"), "maxTemperature")?;
            if min_temperature
                .zip(max_temperature)
                .is_some_and(|(min, max)| min > max)
            {
                return Err(format!(
                    "the minimum temperature of transition {name} is above the maximum"
                ));
            }
            transitions.insert(
                name.to_owned(),
                Transition {
                    from: from.to_owned(),
                    to: to.to_owned(),
                    duration: positive(node.get("durationTicks"), "durationTicks")?,
                    range: number(node.get("range"), "range")?
                        .ok_or("the range field is required")?,
                    movement: number(node.get("movementLimit"), "movementLimit")?
                        .ok_or("the movementLimit field is required")?,
                    materials,
                    return_previous_materials,
                    tool: optional_text(node.get("toolQuality"), "toolQuality")?.map(str::to_owned),
                    anchored: data.bool("anchored").map_err(|e| e.to_string())?,
                    min_temperature,
                    max_temperature,
                },
            );
        }
        if nodes.is_empty() || transitions.is_empty() {
            return Err("the graph needs nodes and transitions".to_owned());
        }
        Ok(Graph { nodes, transitions })
    }

    fn read_recipe(&self, set: &PrototypeSet, p: &Prototype) -> Result<Recipe, String> {
        let output = required_text(p.field("output"), "output")?;
        set.instantiable("entity", output)
            .map_err(|e| e.to_string())?;
        Ok(Recipe {
            id: p.id.to_string(),
            materials: self.read_materials(p.field("materials"))?,
            duration: positive(p.field("durationTicks"), "durationTicks")?,
            output: output.to_owned(),
            unlock: optional_text(p.field("unlockPolicy"), "unlockPolicy")?.map(str::to_owned),
        })
    }

    fn read_materials(&self, node: Option<&Node>) -> Result<Amounts, String> {
        let materials = amounts(node)?;
        for material in materials.keys() {
            if !self.materials.contains_key(material) {
                return Err(format!("material {material} does not exist"));
            }
        }
        Ok(materials)
    }

    fn validate_entity(&self, p: &Prototype) -> Result<(), String> {
        if let Some(c) = p.component(CONSTRUCTION_SITE_COMPONENT) {
            let site = ConstructionSite::from_prototype(&ComponentData::new(
                CONSTRUCTION_SITE_COMPONENT,
                &c.data,
            ))
            .map_err(|e| e.to_string())?;
            if !self
                .graphs
                .get(site.graph())
                .is_some_and(|g| g.nodes.contains_key(site.node()))
            {
                return Err(format!(
                    "graph {} has no node {}",
                    site.graph(),
                    site.node()
                ));
            }
        }
        if let Some(c) = p.component("ConstructionActionMenu") {
            let menu = ConstructionActionMenu::from_prototype(&ComponentData::new(
                "ConstructionActionMenu",
                &c.data,
            ))
            .map_err(|e| e.to_string())?;
            let component = p
                .component(CONSTRUCTION_SITE_COMPONENT)
                .ok_or("ConstructionActionMenu requires ConstructionSite")?;
            let site = ConstructionSite::from_prototype(&ComponentData::new(
                CONSTRUCTION_SITE_COMPONENT,
                &component.data,
            ))
            .map_err(|e| e.to_string())?;
            let valid = self
                .graphs
                .get(site.graph())
                .and_then(|graph| graph.transitions.get(menu.transition()))
                .is_some_and(|edge| edge.from == site.node());
            if !valid {
                return Err(
                    "ConstructionActionMenu transition must start at the site's initial node"
                        .into(),
                );
            }
        }
        if let Some(c) = p.component(CRAFTING_MACHINE_COMPONENT) {
            let data = ComponentData::new(CRAFTING_MACHINE_COMPONENT, &c.data);
            CraftingMachine::from_prototype(&data).map_err(|e| e.to_string())?;
            self.read_materials(data.get("materials"))?;
        }
        if let Some(c) = p.component(TOOL_QUALITIES_COMPONENT) {
            ToolQualities::from_prototype(&ComponentData::new(TOOL_QUALITIES_COMPONENT, &c.data))
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

pub(crate) fn amounts(node: Option<&Node>) -> Result<Amounts, String> {
    let Some(node) = node.filter(|node| !node.is_null()) else {
        return Ok(Amounts::new());
    };
    mapping(Some(node), "materials")?
        .into_iter()
        .map(|(material, amount)| {
            positive(Some(amount), material).map(|amount| (material.to_owned(), amount.get()))
        })
        .collect()
}

fn mapping<'a>(node: Option<&'a Node>, field: &str) -> Result<Vec<(&'a str, &'a Node)>, String> {
    let node = node
        .and_then(Node::as_map)
        .ok_or_else(|| format!("{field} must be a mapping"))?;
    node.iter()
        .map(|(key, value)| {
            key.as_str()
                .map(|key| (key, value))
                .ok_or_else(|| format!("{field} needs a string key"))
        })
        .collect()
}

fn required_text<'a>(node: Option<&'a Node>, field: &str) -> Result<&'a str, String> {
    optional_text(node, field)?.ok_or_else(|| format!("the {field} field is required"))
}

fn optional_text<'a>(node: Option<&'a Node>, field: &str) -> Result<Option<&'a str>, String> {
    node.filter(|node| !node.is_null())
        .map(|node| {
            node.as_str()
                .filter(|text| !text.trim().is_empty())
                .ok_or_else(|| format!("empty field {field}"))
        })
        .transpose()
}

fn positive(node: Option<&Node>, field: &str) -> Result<NonZeroU32, String> {
    node.and_then(Node::as_str)
        .and_then(|n| n.parse::<u32>().ok())
        .and_then(NonZeroU32::new)
        .ok_or_else(|| format!("{field} must be a positive integer quantity"))
}

fn number(node: Option<&Node>, field: &str) -> Result<Option<f32>, String> {
    node.filter(|node| !node.is_null())
        .map(|node| {
            node.as_str()
                .and_then(|n| n.parse::<f32>().ok())
                .filter(|n| n.is_finite() && *n >= 0.0)
                .ok_or_else(|| format!("{field} must be a finite non-negative number"))
        })
        .transpose()
}

pub(crate) fn component_error(
    data: &ComponentData<'_>,
    field: &str,
    message: String,
) -> FieldError {
    FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message,
    }
}

fn diagnostic(p: &Prototype, error: &str) -> String {
    format!("{}: {}: {error}", p.file, p.id)
}

fn field(name: &str, ty: FieldType) -> FieldDef {
    FieldDef::new(name, ty)
}

fn map(ty: FieldType) -> FieldType {
    FieldType::Map(Box::new(ty))
}

fn list(ty: FieldType) -> FieldType {
    FieldType::List(Box::new(ty))
}

fn reference(kind: &str) -> FieldType {
    FieldType::Prototype(kind.to_owned())
}
