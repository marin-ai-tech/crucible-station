use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use crucible_damage::{DAMAGE_TYPE_KIND, DamageAmount, DamageSpecifier};
use crucible_ecs::{NetworkPolicy, World};
use crucible_ext::{
    ComponentData, ComponentSpec, CoreModule, FieldError, Prototypes, RegisterContext,
};
use crucible_loop::TickPhase;
use crucible_proto::{FieldDef, FieldType, KindDef, Node, PrototypeSet, Value};

use crate::guard::GuardPending;
use crate::intents::{CombatState, CombatSystem, combat_step};
use crate::{
    AmmoSupply, AttackKind, CombatGuard, MODULE_ID, MeleeWeapon, Projectile, RangedWeapon,
};

pub const MELEE_KIND: &str = "combatMelee";
pub const SHOT_KIND: &str = "combatShot";
pub const PROJECTILE_KIND: &str = "combatProjectile";
pub const AMMO_KIND: &str = "combatAmmo";
pub const GUARD_KIND: &str = "combatGuard";
const PROJECTILE_COMPONENT: &str = "CombatProjectile";

#[derive(Clone, Debug)]
pub struct MeleeProfile {
    pub range: f32,
    /// Full arc width in radians, centred on the body direction.
    pub arc: f64,
    pub interval_ticks: u32,
    pub windup_ticks: u32,
    pub blocking_mask: u32,
    pub damage: DamageSpecifier,
}

#[derive(Clone, Debug)]
pub struct ShotProfile {
    pub projectile: String,
    pub ammunition: String,
    pub supplier_slot: Option<String>,
    pub interval_ticks: u32,
    pub aim_range: f32,
}

#[derive(Clone, Debug)]
pub struct ProjectileProfile {
    pub entity_prototype: Option<String>,
    pub speed: f32,
    pub life_ticks: u32,
    pub collision_mask: u32,
    pub obstacle_mask: u32,
    pub damage: DamageSpecifier,
}

#[derive(Clone, Debug)]
pub struct GuardProfile {
    /// Full sector width in radians. A passive profile also applies outside the sector.
    pub arc: f64,
    pub kinds: BTreeSet<AttackKind>,
    pub passive_reduction: DamageSpecifier,
    pub raised_reduction: DamageSpecifier,
    pub passive_item_permille: u32,
    pub raised_item_permille: u32,
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) melee: BTreeMap<String, Arc<MeleeProfile>>,
    pub(crate) shots: BTreeMap<String, Arc<ShotProfile>>,
    pub(crate) projectiles: BTreeMap<String, Arc<ProjectileProfile>>,
    pub(crate) guards: BTreeMap<String, Arc<GuardProfile>>,
    pub(crate) ammo: BTreeSet<String>,
}

pub struct CombatModule;

impl CoreModule for CombatModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &[
            "map",
            "physics",
            "interaction",
            "items",
            "damage",
            "vitals",
            "status",
        ]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        use FieldType::{Float, Int, String as Text};
        let damage = || FieldType::Map(Box::new(Float));
        ctx.prototype_kind(KindDef::plain(AMMO_KIND, Vec::new()))
            .prototype_kind(KindDef::plain(
                MELEE_KIND,
                vec![
                    field("range", Float),
                    field("arcDegrees", Float),
                    field("intervalTicks", Int),
                    field("windupTicks", Int),
                    field("blockingMask", Int),
                    field("damage", damage()),
                ],
            ))
            .prototype_kind(KindDef::plain(
                PROJECTILE_KIND,
                vec![
                    field("entityPrototype", reference("entity")),
                    field("speed", Float),
                    field("lifeTicks", Int),
                    field("collisionMask", Int),
                    field("obstacleMask", Int),
                    field("damage", damage()),
                ],
            ))
            .prototype_kind(KindDef::plain(
                SHOT_KIND,
                vec![
                    field("projectile", reference(PROJECTILE_KIND)),
                    field("ammunition", reference(AMMO_KIND)),
                    field("supplierSlot", Text),
                    field("intervalTicks", Int),
                    field("aimRange", Float),
                ],
            ))
            .prototype_kind(KindDef::plain(
                GUARD_KIND,
                vec![
                    field("arcDegrees", Float),
                    field("kinds", FieldType::List(Box::new(Text))),
                    field("passiveReduction", damage()),
                    field("raisedReduction", damage()),
                    field("passiveItemPermille", Int),
                    field("raisedItemPermille", Int),
                ],
            ))
            .component(
                ComponentSpec::<MeleeWeapon>::new("CombatMeleeWeapon")
                    .field("light", reference(MELEE_KIND))
                    .field("heavy", reference(MELEE_KIND))
                    .network(NetworkPolicy::AllViewers)
                    .from_prototype(|d| {
                        let (light, heavy) = (d.string("light")?, d.string("heavy")?);
                        if light.is_none() && heavy.is_none() {
                            return Err(invalid(
                                d,
                                "light",
                                "at least one melee profile is required",
                            ));
                        }
                        Ok(MeleeWeapon::new(light, heavy))
                    }),
            )
            .component(
                ComponentSpec::<RangedWeapon>::new("CombatRangedWeapon")
                    .field("profile", reference(SHOT_KIND))
                    .network(NetworkPolicy::AllViewers)
                    .from_prototype(|d| Ok(RangedWeapon::new(text(d, "profile")?))),
            )
            .component(
                ComponentSpec::<AmmoSupply>::new("CombatAmmoSupply")
                    .field("ammunition", reference(AMMO_KIND))
                    .field("rounds", Int)
                    .network(NetworkPolicy::AllViewers)
                    .from_prototype(|d| {
                        Ok(AmmoSupply::new(
                            text(d, "ammunition")?,
                            unsigned(d, "rounds", Some(0))?,
                        ))
                    }),
            )
            .component(
                ComponentSpec::<CombatGuard>::new("CombatGuard")
                    .field("profile", reference(GUARD_KIND))
                    .network(NetworkPolicy::AllViewers)
                    .from_prototype(|d| Ok(CombatGuard::new(text(d, "profile")?))),
            )
            .component(
                ComponentSpec::<Projectile>::new(PROJECTILE_COMPONENT)
                    .network(NetworkPolicy::AllViewers),
            )
            .resource(CombatState::default())
            .resource(GuardPending::default())
            .system(CombatSystem)
            .tick_phase(TickPhase::Physics, "combat", combat_step);
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        Catalog::read(set).err().into_iter().collect()
    }

    fn ready(&self, world: &mut World) -> Result<(), String> {
        let prototypes = &world
            .resource::<Prototypes>()
            .ok_or("no combat prototypes")?
            .set;
        let catalog = Catalog::read(prototypes)?;
        world.insert_resource(catalog);
        Ok(())
    }
}

impl Catalog {
    fn read(set: &PrototypeSet) -> Result<Self, String> {
        Ok(Self {
            ammo: set.iter_kind(AMMO_KIND).map(|p| p.id.to_string()).collect(),
            melee: read_kind(set, MELEE_KIND, |d| {
                Ok(MeleeProfile {
                    range: positive(d, "range")?,
                    arc: arc(d)?,
                    interval_ticks: nonzero(d, "intervalTicks")?,
                    windup_ticks: unsigned(d, "windupTicks", Some(0))?,
                    blocking_mask: unsigned(d, "blockingMask", Some(0))?,
                    damage: read_damage(set, d, "damage", true)?,
                })
            })?,
            shots: read_kind(set, SHOT_KIND, |d| {
                Ok(ShotProfile {
                    projectile: text(d, "projectile")?,
                    ammunition: text(d, "ammunition")?,
                    supplier_slot: d.string("supplierSlot")?,
                    interval_ticks: nonzero(d, "intervalTicks")?,
                    aim_range: positive(d, "aimRange")?,
                })
            })?,
            projectiles: read_kind(set, PROJECTILE_KIND, |d| {
                let entity_prototype = d.string("entityPrototype")?;
                if let Some(id) = &entity_prototype
                    && set.get("entity", id).is_none_or(|p| {
                        p.is_abstract || p.component(PROJECTILE_COMPONENT).is_some()
                    })
                {
                    return Err(invalid(
                        d,
                        "entityPrototype",
                        "a spawnable prototype without projectile state is required",
                    ));
                }
                let collision_mask = nonzero(d, "collisionMask")?;
                let obstacle_mask = unsigned(d, "obstacleMask", Some(0))?;
                if obstacle_mask & !collision_mask != 0 {
                    return Err(invalid(
                        d,
                        "obstacleMask",
                        "obstacle layers must be included in collisionMask",
                    ));
                }
                Ok(ProjectileProfile {
                    entity_prototype,
                    speed: positive(d, "speed")?,
                    life_ticks: nonzero(d, "lifeTicks")?,
                    collision_mask,
                    obstacle_mask,
                    damage: read_damage(set, d, "damage", true)?,
                })
            })?,
            guards: read_kind(set, GUARD_KIND, |d| {
                let mut kinds = BTreeSet::new();
                for kind in d
                    .string_list("kinds")?
                    .unwrap_or_else(|| vec!["light".into(), "heavy".into(), "shot".into()])
                {
                    let kind = match kind.as_str() {
                        "light" => AttackKind::Light,
                        "heavy" => AttackKind::Heavy,
                        "shot" => AttackKind::Shot,
                        _ => return Err(invalid(d, "kinds", "expected light, heavy or shot")),
                    };
                    kinds.insert(kind);
                }
                Ok(GuardProfile {
                    arc: arc(d)?,
                    kinds,
                    passive_reduction: read_damage(set, d, "passiveReduction", false)?,
                    raised_reduction: read_damage(set, d, "raisedReduction", false)?,
                    passive_item_permille: permille(d, "passiveItemPermille")?,
                    raised_item_permille: permille(d, "raisedItemPermille")?,
                })
            })?,
        })
    }
}

fn read_kind<T>(
    set: &PrototypeSet,
    kind: &str,
    read: impl Fn(&ComponentData<'_>) -> Result<T, FieldError>,
) -> Result<BTreeMap<String, Arc<T>>, String> {
    set.iter_kind(kind)
        .filter(|p| !p.is_abstract)
        .map(|proto| {
            let fields = Node::new(
                proto.pos,
                Value::Map(
                    proto
                        .fields
                        .iter()
                        .map(|(key, value)| (Node::scalar(value.pos, key), value.clone()))
                        .collect(),
                ),
            );
            read(&ComponentData::new(kind, &fields))
                .map(|value| (proto.id.to_string(), Arc::new(value)))
                .map_err(|err| format!("{}: {}: {err}", proto.file, proto.id))
        })
        .collect()
}

fn field(name: &str, ty: FieldType) -> FieldDef {
    FieldDef::new(name, ty)
}

fn reference(kind: &str) -> FieldType {
    FieldType::Prototype(kind.into())
}

fn invalid(d: &ComponentData<'_>, name: &str, reason: &str) -> FieldError {
    FieldError {
        component: d.component().to_owned(),
        field: name.to_owned(),
        pos: d.get(name).map(|n| n.pos),
        message: reason.to_owned(),
    }
}

fn text(d: &ComponentData<'_>, name: &str) -> Result<String, FieldError> {
    d.string(name)?
        .filter(|v| !v.trim().is_empty())
        .ok_or_else(|| invalid(d, name, "an identifier is required"))
}

fn unsigned(d: &ComponentData<'_>, name: &str, default: Option<u32>) -> Result<u32, FieldError> {
    match d.int(name)? {
        Some(value) => {
            u32::try_from(value).map_err(|_| invalid(d, name, "number is out of the u32 range"))
        }
        None => default.ok_or_else(|| invalid(d, name, "a required integer")),
    }
}

fn nonzero(d: &ComponentData<'_>, name: &str) -> Result<u32, FieldError> {
    let n = unsigned(d, name, None)?;
    if n == 0 {
        return Err(invalid(d, name, "the number must be positive"));
    }
    Ok(n)
}

fn positive(d: &ComponentData<'_>, name: &str) -> Result<f32, FieldError> {
    d.float(name)?
        .map(|v| v as f32)
        .filter(|v| v.is_finite() && *v > 0.0)
        .ok_or_else(|| invalid(d, name, "a finite positive number is required"))
}

fn arc(d: &ComponentData<'_>) -> Result<f64, FieldError> {
    d.float("arcDegrees")?
        .filter(|v| *v > 0.0 && *v <= 360.0)
        .map(f64::to_radians)
        .ok_or_else(|| invalid(d, "arcDegrees", "full arc width in the range (0, 360]"))
}

fn permille(d: &ComponentData<'_>, name: &str) -> Result<u32, FieldError> {
    let n = unsigned(d, name, Some(0))?;
    if n > 1000 {
        return Err(invalid(d, name, "a number up to 1000 is required"));
    }
    Ok(n)
}

fn read_damage(
    set: &PrototypeSet,
    d: &ComponentData<'_>,
    name: &str,
    required: bool,
) -> Result<DamageSpecifier, FieldError> {
    let mut value = DamageSpecifier::default();
    if let Some(node) = d.get(name) {
        for (key, amount) in node
            .as_map()
            .ok_or_else(|| invalid(d, name, "a mapping of damage types is required"))?
        {
            let id = key
                .as_str()
                .filter(|k| set.get(DAMAGE_TYPE_KIND, k).is_some_and(|p| !p.is_abstract))
                .ok_or_else(|| invalid(d, name, "unknown damage type"))?;
            let amount = amount
                .as_str()
                .and_then(DamageAmount::from_decimal)
                .filter(|v| v.raw() > 0)
                .ok_or_else(|| invalid(d, name, "positive damage is required"))?;
            value.set(id, amount);
        }
    }
    if required && value.is_empty() {
        return Err(invalid(
            d,
            name,
            "at least one non-zero damage type is required",
        ));
    }
    Ok(value)
}
