use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crucible_ecs::{NetworkPolicy, World};
use crucible_ext::{
    ComponentData, ComponentSpec, CoreModule, FieldError, Prototypes, RegisterContext,
};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype, PrototypeSet};

use crate::metabolism::MetabolismSystem;
use crate::mixture::valid_temperature;
use crate::{
    METABOLISM_COMPONENT, Metabolism, Mixture, Quantity, SOLUTION_COMPONENT, Solution,
    SubstanceError,
};

pub const MODULE_ID: &str = "substances";
pub const SUBSTANCE_KIND: &str = "substance";
pub const REACTION_KIND: &str = "substanceReaction";
pub const METABOLISM_PROFILE_KIND: &str = "metabolismProfile";
pub(crate) const NEED_SCALE: i64 = 10_000;

pub struct SubstancesModule;

impl CoreModule for SubstancesModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["interaction"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        use FieldType::{Float, Int, String as Text};
        let threshold = FieldType::Struct(vec![
            field("id", Text),
            field("minimum", Float),
            field("rate", Float),
        ]);
        let need = FieldType::Struct(vec![
            field("initial", Float),
            field("maximum", Float),
            field("rate", Float),
            field("thresholds", list(threshold)),
        ]);
        let stage = FieldType::Struct(vec![
            field("id", Text),
            field("intervalTicks", Int),
            field("portion", Int),
        ]);
        let metabolism = FieldType::Struct(vec![
            field("stage", Text),
            field("needs", map(Float)),
            field("metabolites", map(Int)),
        ]);

        ctx.prototype_kind(KindDef::plain(
            SUBSTANCE_KIND,
            vec![field("metabolism", list(metabolism))],
        ))
        .prototype_kind(KindDef::plain(
            REACTION_KIND,
            vec![
                field("inputs", map(Int)),
                field("products", map(Int)),
                field("priority", Int),
                field("minTemperature", Float),
                field("maxTemperature", Float),
            ],
        ))
        .prototype_kind(KindDef::plain(
            METABOLISM_PROFILE_KIND,
            vec![
                field("stages", list(stage)),
                field("needs", map(need)),
                field("capacity", Int),
            ],
        ))
        .component(
            ComponentSpec::<Solution>::new(SOLUTION_COMPONENT)
                .field("capacity", Int)
                .field("temperature", Float)
                .field("contents", map(Int))
                .network(NetworkPolicy::AllViewers)
                .from_prototype(read_solution),
        )
        .component(
            ComponentSpec::<Metabolism>::new(METABOLISM_COMPONENT)
                .field(
                    "profile",
                    FieldType::Prototype(METABOLISM_PROFILE_KIND.to_owned()),
                )
                .network(NetworkPolicy::OwnerOnly)
                .from_prototype(|data| {
                    let id = data
                        .string("profile")?
                        .ok_or_else(|| component_error(data, "profile", "a profile is required"))?;
                    Ok(Metabolism::pending_profile(id))
                }),
        )
        .system(MetabolismSystem);
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        let catalog = match Catalog::read(set) {
            Ok(catalog) => catalog,
            Err(error) => return vec![error],
        };
        set.iter_kind("entity")
            .filter_map(|prototype| {
                let component = prototype.component(SOLUTION_COMPONENT)?;
                let result =
                    read_solution(&ComponentData::new(SOLUTION_COMPONENT, &component.data))
                        .map_err(|error| error.to_string())
                        .and_then(|solution| {
                            catalog
                                .check_contents(solution.contents())
                                .map_err(|error| error.to_string())
                        });
                result.err().map(|error| diagnostic(prototype, error))
            })
            .collect()
    }

    fn ready(&self, world: &mut World) -> Result<(), String> {
        let set = &world
            .resource::<Prototypes>()
            .ok_or("the world has no prototype set")?
            .set;
        let catalog = Catalog::read(set)?;
        world.insert_resource(Arc::new(catalog));
        Ok(())
    }
}

fn field(name: &str, ty: FieldType) -> FieldDef {
    FieldDef::new(name, ty)
}
fn list(ty: FieldType) -> FieldType {
    FieldType::List(Box::new(ty))
}
fn map(ty: FieldType) -> FieldType {
    FieldType::Map(Box::new(ty))
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) substances: BTreeMap<String, BTreeMap<String, MetabolicEffect>>,
    pub(crate) reactions: Vec<Reaction>,
    pub(crate) profiles: BTreeMap<String, Arc<MetabolismProfile>>,
}

pub(crate) struct Reaction {
    pub(crate) id: String,
    pub(crate) priority: i32,
    pub(crate) minimum_temperature: f32,
    pub(crate) maximum_temperature: f32,
    pub(crate) inputs: Mixture,
    pub(crate) products: Mixture,
}

pub(crate) struct MetabolicEffect {
    pub(crate) needs: BTreeMap<String, i64>,
    pub(crate) metabolites: Mixture,
}

#[derive(Debug)]
pub(crate) struct MetabolismProfile {
    pub(crate) capacity: Quantity,
    pub(crate) stages: Vec<MetabolismStage>,
    pub(crate) needs: BTreeMap<String, Arc<NeedProfile>>,
}

#[derive(Debug)]
pub(crate) struct MetabolismStage {
    pub(crate) id: String,
    pub(crate) interval: u32,
    pub(crate) portion: Quantity,
}

#[derive(Debug)]
pub(crate) struct NeedProfile {
    pub(crate) start: i64,
    pub(crate) maximum: i64,
    pub(crate) rate: i64,
    pub(crate) thresholds: Vec<NeedThreshold>,
}

#[derive(Debug)]
pub(crate) struct NeedThreshold {
    pub(crate) minimum: i64,
    pub(crate) id: Arc<str>,
    pub(crate) rate: Option<i64>,
}

impl Catalog {
    fn read(set: &PrototypeSet) -> Result<Self, String> {
        let mut catalog = Catalog::default();
        for prototype in set.iter_kind(SUBSTANCE_KIND) {
            let effects =
                read_substance(prototype).map_err(|error| diagnostic(prototype, error))?;
            for effect in effects.values() {
                for (id, _) in effect.metabolites.iter() {
                    if set.get(SUBSTANCE_KIND, id).is_none() {
                        return Err(diagnostic(
                            prototype,
                            SubstanceError::UnknownSubstance(id.to_owned()).to_string(),
                        ));
                    }
                }
            }
            catalog.substances.insert(prototype.id.to_string(), effects);
        }
        for prototype in set.iter_kind(REACTION_KIND) {
            let recipe = read_reaction(prototype).map_err(|error| diagnostic(prototype, error))?;
            for mixture in [&recipe.inputs, &recipe.products] {
                catalog
                    .check_contents(mixture)
                    .map_err(|error| diagnostic(prototype, error.to_string()))?;
            }
            catalog.reactions.push(recipe);
        }
        catalog.reactions.sort_unstable_by(|a, b| {
            (Reverse(a.priority), &a.id).cmp(&(Reverse(b.priority), &b.id))
        });
        for prototype in set.iter_kind(METABOLISM_PROFILE_KIND) {
            let profile = read_profile(prototype).map_err(|error| diagnostic(prototype, error))?;
            catalog
                .profiles
                .insert(prototype.id.to_string(), Arc::new(profile));
        }
        Ok(catalog)
    }

    pub(crate) fn check_contents(&self, mixture: &Mixture) -> Result<(), SubstanceError> {
        for (id, _) in mixture.iter() {
            if !self.substances.contains_key(id) {
                return Err(SubstanceError::UnknownSubstance(id.to_owned()));
            }
        }
        Ok(())
    }
}

fn read_solution(data: &ComponentData<'_>) -> Result<Solution, FieldError> {
    let capacity =
        quantity(data.get("capacity")).map_err(|e| component_error(data, "capacity", e))?;
    let kelvin = temperature(data.get("temperature"), 293.15)
        .map_err(|e| component_error(data, "temperature", e))?;
    let contents =
        mixture(data.get("contents")).map_err(|e| component_error(data, "contents", e))?;
    Solution::new(capacity, kelvin, contents)
        .map_err(|e| component_error(data, "contents", e.to_string()))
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

fn read_substance(prototype: &Prototype) -> Result<BTreeMap<String, MetabolicEffect>, String> {
    let mut result = BTreeMap::new();
    for stage in items(prototype.field("metabolism"))? {
        let id = identifier(stage.get("stage"))?;
        let mut needs = BTreeMap::new();
        for (need, value) in pairs(stage.get("needs"))? {
            let key = identifier(Some(need))?;
            needs.insert(key.to_owned(), fixed(Some(value), None)?);
        }
        let effect = MetabolicEffect {
            needs,
            metabolites: mixture(stage.get("metabolites"))?,
        };
        if result.insert(id.to_owned(), effect).is_some() {
            return Err(format!("stage {id} is listed twice"));
        }
    }
    Ok(result)
}

fn read_reaction(prototype: &Prototype) -> Result<Reaction, String> {
    let inputs = mixture(prototype.field("inputs"))?;
    let products = mixture(prototype.field("products"))?;
    if inputs.is_empty() || inputs == products {
        return Err(
            "a non-empty input and a recipe that changes the composition are required".to_owned(),
        );
    }
    if prototype.field("products").is_none_or(Node::is_null) {
        return Err("the products field is required".to_owned());
    }
    let minimum_temperature = temperature(prototype.field("minTemperature"), 0.0)?;
    let maximum_temperature = temperature(prototype.field("maxTemperature"), f32::MAX)?;
    if minimum_temperature > maximum_temperature {
        return Err("the minimum temperature is greater than the maximum".to_owned());
    }
    // Divide the stoichiometry by the common divisor. The minimum step keeps all fractions in hundredths.
    let quantum = inputs
        .iter()
        .chain(products.iter())
        .map(|(_, amount)| amount.raw())
        .reduce(gcd)
        .unwrap_or(1);
    let ratio = |terms: &Mixture| {
        Mixture::try_from_parts(
            terms
                .iter()
                .map(|(id, amount)| (id, Quantity::from_raw(amount.raw() / quantum))),
        )
        .map_err(|error| error.to_string())
    };
    Ok(Reaction {
        id: prototype.id.to_string(),
        priority: text(prototype.field("priority"))
            .unwrap_or("0")
            .parse::<i32>()
            .map_err(|_| "priority is outside the i32 range")?,
        minimum_temperature,
        maximum_temperature,
        inputs: ratio(&inputs)?,
        products: ratio(&products)?,
    })
}

fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        (a, b) = (b, a % b);
    }
    a
}

fn read_profile(prototype: &Prototype) -> Result<MetabolismProfile, String> {
    let capacity = prototype
        .field("capacity")
        .filter(|node| !node.is_null())
        .map_or(Ok(Quantity::from_raw(20_000)), |node| quantity(Some(node)))?;
    let mut stages = Vec::new();
    let mut ids = BTreeSet::new();
    for stage in items(prototype.field("stages"))? {
        let id = identifier(stage.get("id"))?;
        let interval = quantity(stage.get("intervalTicks"))?.raw();
        let portion = quantity(stage.get("portion"))?;
        if !ids.insert(id) || interval == 0 || portion == Quantity::ZERO {
            return Err(format!("invalid or repeated stage {id}"));
        }
        stages.push(MetabolismStage {
            id: id.to_owned(),
            interval,
            portion,
        });
    }
    if capacity == Quantity::ZERO || stages.is_empty() {
        return Err("a profile needs a non-zero capacity and stages".to_owned());
    }
    let mut needs = BTreeMap::new();
    for (id, need) in pairs(prototype.field("needs"))? {
        let id = identifier(Some(id))?;
        let maximum = fixed(need.get("maximum"), None)?;
        let start = fixed(need.get("initial"), None)?;
        let rate = fixed(need.get("rate"), Some(0))?;
        if maximum <= 0 || !(0..=maximum).contains(&start) {
            return Err(format!("invalid need range {id}"));
        }
        let mut thresholds = BTreeMap::new();
        let mut ids = BTreeSet::new();
        for entry in items(need.get("thresholds"))? {
            let band = identifier(entry.get("id"))?;
            let minimum = fixed(entry.get("minimum"), None)?;
            let rate = entry
                .get("rate")
                .map(|node| fixed(Some(node), None))
                .transpose()?;
            let threshold = NeedThreshold {
                minimum,
                id: Arc::from(band),
                rate,
            };
            if !(0..=maximum).contains(&minimum)
                || !ids.insert(band)
                || thresholds.insert(minimum, threshold).is_some()
            {
                return Err(format!("invalid or repeated threshold {band} of need {id}"));
            }
        }
        let thresholds = thresholds.into_values().rev().collect();
        needs.insert(
            id.to_owned(),
            Arc::new(NeedProfile {
                start,
                maximum,
                rate,
                thresholds,
            }),
        );
    }
    Ok(MetabolismProfile {
        capacity,
        stages,
        needs,
    })
}

fn diagnostic(prototype: &Prototype, error: String) -> String {
    format!("{}: {}: {error}", prototype.file, prototype.id)
}

fn text(node: Option<&Node>) -> Option<&str> {
    node.filter(|node| !node.is_null()).and_then(Node::as_str)
}
fn identifier(node: Option<&Node>) -> Result<&str, String> {
    text(node)
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| "an identifier is expected".to_owned())
}
fn quantity(node: Option<&Node>) -> Result<Quantity, String> {
    text(node)
        .and_then(|text| text.parse::<u32>().ok())
        .map(Quantity::from_raw)
        .ok_or_else(|| "a non-negative integer in the u32 range is expected".to_owned())
}
fn temperature(node: Option<&Node>, default: f32) -> Result<f32, String> {
    let field = text(node)
        .map_or(Ok(default), str::parse::<f32>)
        .map_err(|_| "invalid temperature")?;
    valid_temperature(field)
        .then_some(field)
        .ok_or_else(|| "invalid temperature".to_owned())
}
fn fixed(node: Option<&Node>, fallback: Option<i64>) -> Result<i64, String> {
    let raw = match text(node) {
        None => {
            return fallback.ok_or_else(|| "a numeric need value is expected".to_owned());
        }
        Some(value) => value
            .parse::<f64>()
            .ok()
            .map(|value| (value * NEED_SCALE as f64).round())
            .filter(|value| (f64::from(i32::MIN)..=f64::from(i32::MAX)).contains(value)),
    };
    raw.map(|value| value as i64)
        .ok_or_else(|| "the need value is out of range".to_owned())
}
fn items(node: Option<&Node>) -> Result<&[Node], String> {
    node.filter(|node| !node.is_null()).map_or(Ok(&[]), |node| {
        node.as_seq().ok_or_else(|| "a list is expected".to_owned())
    })
}
fn pairs(node: Option<&Node>) -> Result<&[(Node, Node)], String> {
    node.filter(|node| !node.is_null()).map_or(Ok(&[]), |node| {
        node.as_map()
            .ok_or_else(|| "a mapping is expected".to_owned())
    })
}
fn mixture(node: Option<&Node>) -> Result<Mixture, String> {
    let parts = pairs(node)?
        .iter()
        .map(|(id, amount)| Ok((identifier(Some(id))?, quantity(Some(amount))?)))
        .collect::<Result<Vec<_>, String>>()?;
    Mixture::try_from_parts(parts).map_err(|error| error.to_string())
}
