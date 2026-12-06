use std::collections::BTreeMap;
use std::sync::Arc;

use crucible_damage::{DAMAGE_TYPE_KIND, DamageAmount, DamageSpecifier};
use crucible_ecs::{NetworkPolicy, World};
use crucible_ext::{ComponentSpec, CoreModule, FieldError, Prototypes, RegisterContext};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype, PrototypeSet};
use crucible_substances::SUBSTANCE_KIND;

use crate::exposure::{ENVIRONMENT_EXPOSURE_COMPONENT, EnvironmentExposure, EnvironmentSystem};
use crate::reaction::{self, Reaction};
use crate::{Environment, EnvironmentError, GasMixture, quanta};

pub const MODULE_ID: &str = "environment";
pub const ENVIRONMENT_SUBSTANCE_KIND: &str = "environmentSubstance";
pub const ENVIRONMENT_PROFILE_KIND: &str = "environmentProfile";

pub struct EnvironmentModule;

impl CoreModule for EnvironmentModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["map", "substances", "damage", "vitals"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        use FieldType::{Float, Int, Prototype as Ref};
        let gas_ref = || Ref(SUBSTANCE_KIND.to_owned());
        let damage = || FieldType::Map(Box::new(Float));
        ctx.prototype_kind(KindDef::plain(
            ENVIRONMENT_SUBSTANCE_KIND,
            vec![
                FieldDef::new("substance", gas_ref()),
                FieldDef::new("heatCapacity", Float),
            ],
        ))
        .prototype_kind(KindDef::plain(
            ENVIRONMENT_PROFILE_KIND,
            vec![
                FieldDef::new("breathSubstance", gas_ref()),
                FieldDef::new("minBreathFraction", Float),
                FieldDef::new("minBreathPressure", Float),
                FieldDef::new("minPressure", Float),
                FieldDef::new("maxPressure", Float),
                FieldDef::new("minTemperature", Float),
                FieldDef::new("maxTemperature", Float),
                FieldDef::new("breathMoles", Float),
                FieldDef::new("exhaleSubstance", gas_ref()),
                FieldDef::new("effectInterval", Int),
                FieldDef::new("breathDamage", damage()),
                FieldDef::new("breathRecovery", damage()),
                FieldDef::new("lowPressureDamage", damage()),
                FieldDef::new("highPressureDamage", damage()),
                FieldDef::new("coldDamage", damage()),
                FieldDef::new("hotDamage", damage()),
            ],
        ))
        .prototype_kind(reaction::kind())
        .component(
            ComponentSpec::<EnvironmentExposure>::new(ENVIRONMENT_EXPOSURE_COMPONENT)
                .field("profile", Ref(ENVIRONMENT_PROFILE_KIND.to_owned()))
                .network(NetworkPolicy::OwnerOnly)
                .from_prototype(|data| {
                    data.string("profile")?
                        .map(EnvironmentExposure::new)
                        .ok_or_else(|| FieldError {
                            component: data.component().to_owned(),
                            field: "profile".to_owned(),
                            pos: data.get("profile").map(|node| node.pos),
                            message: "an environment exposure profile is required".to_owned(),
                        })
                }),
        )
        .component(ComponentSpec::<crate::GasCellObserver>::new(
            "GasCellObserver",
        ))
        .component(ComponentSpec::<crate::FireSuppressant>::new(
            "FireSuppressant",
        ))
        .component(ComponentSpec::<crate::GasVessel>::new("GasVessel"))
        .system(EnvironmentSystem)
        .resource(Environment::default());
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        Catalog::read(set).err().into_iter().collect()
    }

    fn ready(&self, world: &mut World) -> Result<(), String> {
        let prototypes = world
            .resource::<Prototypes>()
            .ok_or("the world has no prototype set")?;
        let catalog = Catalog::read(&prototypes.set)?;
        world.insert_resource(catalog);
        Ok(())
    }

    fn reloaded(&self, world: &mut World) -> Result<(), String> {
        let prototypes = world
            .resource::<Prototypes>()
            .ok_or("the world has no prototype set")?;
        let catalog = Catalog::read(&prototypes.set)?;
        let environment = world
            .resource::<Environment>()
            .ok_or("the environment module is unavailable")?;
        for cell in environment.cells.values().chain(environment.ambient.iter()) {
            cell.validate(&catalog).map_err(|err| err.to_string())?;
        }
        for source in environment.sources.values().flat_map(BTreeMap::values) {
            match source {
                crate::Source::Supply {
                    contents,
                    temperature_kelvin,
                } => {
                    catalog
                        .energy(contents, *temperature_kelvin)
                        .map_err(|err| err.to_string())?;
                }
                crate::Source::Sink(contents) => {
                    catalog
                        .validate_mixture(contents)
                        .map_err(|err| err.to_string())?;
                }
            }
        }
        for actor in world.query::<EnvironmentExposure>().into_snapshot() {
            let Some(exposure) = world.get::<EnvironmentExposure>(actor) else {
                continue;
            };
            if !catalog.profiles.contains_key(exposure.profile_id()) {
                return Err(format!(
                    "profile {} is used by entity {actor}",
                    exposure.profile_id()
                ));
            }
        }
        let same_rule = world
            .resource::<Catalog>()
            .is_some_and(|old| old.combustion == catalog.combustion);
        let environment = world
            .resource_mut::<Environment>()
            .expect("the environment is available until the reload is confirmed");
        if !same_rule {
            environment.fire.clear();
        }
        environment.wake_all_cells();
        world.insert_resource(catalog);
        Ok(())
    }
}

#[derive(Default)]
pub(crate) struct Catalog {
    heat_capacities: BTreeMap<String, f64>,
    pub(crate) profiles: BTreeMap<String, Arc<Profile>>,
    pub(crate) reactions: Vec<Reaction>,
    pub(crate) combustion: Option<Reaction>,
}

pub(crate) struct Profile {
    pub(crate) breath: String,
    pub(crate) min_fraction: f64,
    pub(crate) min_breath_pressure: f64,
    pub(crate) min_pressure: Option<f64>,
    pub(crate) max_pressure: Option<f64>,
    pub(crate) min_temperature: Option<f64>,
    pub(crate) max_temperature: Option<f64>,
    pub(crate) breath_moles: u64,
    pub(crate) exhale: Option<String>,
    pub(crate) interval: u32,
    pub(crate) breath_damage: DamageSpecifier,
    pub(crate) breath_recovery: DamageSpecifier,
    pub(crate) low_pressure_damage: DamageSpecifier,
    pub(crate) high_pressure_damage: DamageSpecifier,
    pub(crate) cold_damage: DamageSpecifier,
    pub(crate) hot_damage: DamageSpecifier,
}

impl Catalog {
    fn read(set: &PrototypeSet) -> Result<Self, String> {
        let mut catalog = Self::default();
        for prototype in set.iter_kind(ENVIRONMENT_SUBSTANCE_KIND) {
            let result = (|| {
                let id = required_text(prototype, "substance")?;
                let capacity = numeric(prototype, "heatCapacity")?
                    .filter(|value| *value > 0.0)
                    .ok_or("a positive heatCapacity is required")?;
                if catalog
                    .heat_capacities
                    .insert(id.to_owned(), capacity)
                    .is_some()
                {
                    return Err(format!("physical properties {id} are declared twice"));
                }
                Ok(())
            })();
            result.map_err(|error| diagnostic(prototype, error))?;
        }
        for prototype in set.iter_kind(ENVIRONMENT_PROFILE_KIND) {
            let profile = catalog
                .read_profile(set, prototype)
                .map_err(|error| diagnostic(prototype, error))?;
            catalog
                .profiles
                .insert(prototype.id.to_string(), Arc::new(profile));
        }
        for rule in Reaction::read_all(set, &catalog)? {
            if rule.combustion {
                if catalog.combustion.replace(rule).is_some() {
                    return Err("the catalogue supports a single combustion rule".to_owned());
                }
            } else {
                catalog.reactions.push(rule);
            }
        }
        Ok(catalog)
    }

    fn read_profile(&self, set: &PrototypeSet, proto: &Prototype) -> Result<Profile, String> {
        let breath = required_text(proto, "breathSubstance")?.to_owned();
        let exhale = proto
            .field("exhaleSubstance")
            .and_then(Node::as_str)
            .map(str::to_owned);
        for id in std::iter::once(&breath).chain(exhale.iter()) {
            if !self.heat_capacities.contains_key(id) {
                return Err(EnvironmentError::UnknownSubstance(id.to_owned()).to_string());
            }
        }
        let min_fraction = numeric(proto, "minBreathFraction")?.unwrap_or(0.0);
        if min_fraction > 1.0 {
            return Err("minBreathFraction must be in the range 0..=1".to_owned());
        }
        let min_pressure = numeric(proto, "minPressure")?;
        let max_pressure = numeric(proto, "maxPressure")?;
        let min_temperature = numeric(proto, "minTemperature")?;
        let max_temperature = numeric(proto, "maxTemperature")?;
        for (name, lower, upper) in [
            ("pressure", min_pressure, max_pressure),
            ("temperature", min_temperature, max_temperature),
        ] {
            if lower.zip(upper).is_some_and(|(lower, upper)| lower > upper) {
                return Err(format!("invalid profile bounds: {name}"));
            }
        }
        let interval = proto
            .field("effectInterval")
            .and_then(Node::as_str)
            .unwrap_or("1")
            .parse::<u32>()
            .ok()
            .filter(|value| *value > 0)
            .ok_or("invalid effectInterval")?;
        Ok(Profile {
            breath,
            min_fraction,
            min_breath_pressure: numeric(proto, "minBreathPressure")?.unwrap_or(0.0),
            min_pressure,
            max_pressure,
            min_temperature,
            max_temperature,
            breath_moles: quanta(numeric(proto, "breathMoles")?.unwrap_or(0.0))
                .map_err(|err| err.to_string())?,
            exhale,
            interval,
            breath_damage: damage(set, proto, "breathDamage", false)?,
            breath_recovery: damage(set, proto, "breathRecovery", true)?,
            low_pressure_damage: damage(set, proto, "lowPressureDamage", false)?,
            high_pressure_damage: damage(set, proto, "highPressureDamage", false)?,
            cold_damage: damage(set, proto, "coldDamage", false)?,
            hot_damage: damage(set, proto, "hotDamage", false)?,
        })
    }

    pub(super) fn has_substance(&self, id: &str) -> bool {
        self.heat_capacities.contains_key(id)
    }

    pub(crate) fn validate_mixture(&self, contents: &GasMixture) -> Result<(), EnvironmentError> {
        for id in contents.0.keys() {
            if !self.heat_capacities.contains_key(id) {
                return Err(EnvironmentError::UnknownSubstance(id.to_owned()));
            }
        }
        Ok(())
    }

    pub(crate) fn specific_heat(&self, substance: &str) -> f64 {
        self.heat_capacities[substance]
    }

    pub(crate) fn heat_capacity(&self, contents: &GasMixture) -> f64 {
        contents
            .iter()
            .map(|(id, moles)| self.specific_heat(id) * moles)
            .sum()
    }

    pub(crate) fn energy(
        &self,
        contents: &GasMixture,
        temperature: f64,
    ) -> Result<u64, EnvironmentError> {
        if !temperature.is_finite() || temperature <= 0.0 {
            return Err(EnvironmentError::InvalidTemperature);
        }
        self.validate_mixture(contents)?;
        let energy = quanta(self.heat_capacity(contents) * temperature)?;
        if energy == 0 && contents.total_raw() != 0 {
            return Err(EnvironmentError::InvalidTemperature);
        }
        Ok(energy)
    }
}

fn required_text<'a>(prototype: &'a Prototype, field: &str) -> Result<&'a str, String> {
    prototype
        .field(field)
        .and_then(Node::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| format!("the {field} field is required"))
}

pub(crate) fn numeric(prototype: &Prototype, field: &str) -> Result<Option<f64>, String> {
    prototype
        .field(field)
        .filter(|node| !node.is_null())
        .map(|node| {
            node.as_str()
                .and_then(|value| value.parse::<f64>().ok())
                .filter(|value| value.is_finite() && *value >= 0.0)
                .ok_or_else(|| format!("a finite non-negative number is required in {field}"))
        })
        .transpose()
}

fn damage(
    set: &PrototypeSet,
    proto: &Prototype,
    field: &str,
    recovery: bool,
) -> Result<DamageSpecifier, String> {
    let mut result = DamageSpecifier::default();
    if let Some(node) = proto.field(field).filter(|node| !node.is_null()) {
        for (name, amount) in node
            .as_map()
            .ok_or_else(|| format!("a mapping {field} is required"))?
        {
            let kind = name
                .as_str()
                .ok_or_else(|| format!("invalid damage type in {field}"))?;
            if set.get(DAMAGE_TYPE_KIND, kind).is_none() {
                return Err(format!("unknown damage type {kind} in {field}"));
            }
            let amount = amount
                .as_str()
                .and_then(DamageAmount::from_decimal)
                .filter(|value| (value.raw() < 0 && recovery) || (value.raw() > 0 && !recovery))
                .ok_or_else(|| format!("invalid damage amount for {kind} in {field}"))?;
            result.set(kind, amount);
        }
    }
    Ok(result)
}

pub(crate) fn diagnostic(prototype: &Prototype, error: String) -> String {
    format!("{}: {}: {error}", prototype.file, prototype.id)
}
