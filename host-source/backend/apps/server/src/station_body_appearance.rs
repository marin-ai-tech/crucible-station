//! Authored organ prototypes and client appearance for built-in and installed Station.

use crucible_ecs::{Component, ComponentRegistry, EntityUid, NetworkPolicy, World};
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext, SpawnExt};
use crucible_map::{Transform, Vec2, place};
use crucible_physics::ecs::{Fixtures, Physics};
use crucible_proto::{FieldDef, FieldType, Node};
use crucible_replication::{
    FieldSelection, NeutralValue, ReplicatedComponents, ReplicationError, StateContext,
};

/// The organs a body receives on spawn (like `InitialBodyComponent`): organ category
/// to prototype, in data order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InitialBody {
    /// Pairs of "category, organ prototype".
    pub organs: Vec<(String, String)>,
}
impl Component for InitialBody {}

/// A body organ (like `OrganComponent`): only a link to the body and a category, with no body logic.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Organ {
    /// The body the organ belongs to.
    pub body: Option<EntityUid>,
    /// Organ category (`Torso`, `Head`...).
    pub category: Option<String>,
}
impl Component for Organ {}

/// Sprite layer of an organ (part of `PrototypeLayerData` that organ prototypes set).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OrganLayer {
    /// RSI path (`sprite`).
    pub sprite: Option<String>,
    /// RSI state (`state`).
    pub state: Option<String>,
}

/// Appearance profile of an organ (like `OrganProfileData`): sex and `#RRGGBBAA` colors.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OrganProfile {
    /// Sex (`Male`, `Female`, `Unsexed`).
    pub sex: String,
    /// Skin color.
    pub skin_color: String,
    /// Eye color.
    pub eye_color: String,
}

impl Default for OrganProfile {
    /// The default profile is [`DEFAULT_PROFILE`].
    fn default() -> Self {
        OrganProfile {
            sex: DEFAULT_PROFILE.0.to_owned(),
            skin_color: DEFAULT_PROFILE.1.to_owned(),
            eye_color: DEFAULT_PROFILE.2.to_owned(),
        }
    }
}

/// Appearance profile while player characters have no profiles: sex, skin color, eye color. This is a
/// Crucible choice, not SS14 data.
pub const DEFAULT_PROFILE: (&str, &str, &str) = ("Male", "#C0967FFF", "#000000FF");

/// Appearance of an organ (like `VisualOrganComponent`): the body sprite layer and a profile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VisualOrgan {
    /// Body sprite layer (`layer`, `enum.HumanoidVisualLayers.*`).
    pub layer: Option<String>,
    /// RSI layer.
    pub data: OrganLayer,
    /// RSI state by sex (`sexStateOverrides`).
    pub sex_state_overrides: Vec<(String, String)>,
    /// Appearance profile.
    pub profile: OrganProfile,
}
impl Component for VisualOrgan {}

impl VisualOrgan {
    /// Applies the profile: the layer state is chosen by sex if there is a replacement for it.
    pub fn apply_profile(&mut self, profile: OrganProfile) {
        if let Some((_, state)) = self
            .sex_state_overrides
            .iter()
            .find(|(sex, _)| *sex == profile.sex)
        {
            self.data.state = Some(state.clone());
        }
        self.profile = profile;
    }
}

/// Registers the components used to attach and render a body's organs.
pub fn register(ctx: &mut RegisterContext<'_>) {
    let string_map = || FieldType::Map(Box::new(FieldType::String));
    ctx.component(
        ComponentSpec::<InitialBody>::new("InitialBody")
            .field("organs", string_map())
            .field(
                "relationships",
                FieldType::Map(Box::new(FieldType::List(Box::new(FieldType::String)))),
            )
            .from_prototype(read_initial_body),
    )
    .component(
        ComponentSpec::<Organ>::new("Organ")
            .field("category", FieldType::String)
            .network(NetworkPolicy::AllViewers)
            .from_prototype(|d| {
                Ok(Organ {
                    body: None,
                    category: d.string("category")?,
                })
            }),
    )
    .component(
        ComponentSpec::<VisualOrgan>::new("VisualOrgan")
            .field("layer", FieldType::String)
            .field(
                "data",
                FieldType::Struct(vec![
                    FieldDef::new("sprite", FieldType::String),
                    FieldDef::new("state", FieldType::String),
                ]),
            )
            .field("sexStateOverrides", string_map())
            .network(NetworkPolicy::AllViewers)
            .from_prototype(read_visual_organ),
    );
}

/// Pairs of "key, display string" in data order.
fn string_pairs(node: Option<&Node>) -> Vec<(String, String)> {
    node.and_then(Node::as_map)
        .unwrap_or_default()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str()?.to_owned(), v.as_str()?.to_owned())))
        .collect()
}

fn read_initial_body(d: &ComponentData<'_>) -> Result<InitialBody, FieldError> {
    Ok(InitialBody {
        organs: string_pairs(d.get("organs")),
    })
}

fn read_visual_organ(d: &ComponentData<'_>) -> Result<VisualOrgan, FieldError> {
    let data = d.get("data");
    let text = |field: &str| {
        data.and_then(|n| n.get(field))
            .and_then(Node::as_str)
            .map(str::to_owned)
    };
    Ok(VisualOrgan {
        layer: d.string("layer")?,
        data: OrganLayer {
            sprite: text("sprite"),
            state: text("state"),
        },
        sex_state_overrides: string_pairs(d.get("sexStateOverrides")),
        profile: OrganProfile::default(),
    })
}

pub fn register_replicated(
    replicated: &mut ReplicatedComponents,
    registry: &ComponentRegistry,
) -> Result<(), ReplicationError> {
    replicated.register::<Organ>(registry, organ_state)?;
    replicated.register::<VisualOrgan>(registry, visual_organ_state)
}

fn organ_state(ctx: &StateContext<'_>, o: &Organ, _: FieldSelection) -> NeutralValue {
    NeutralValue::Struct(vec![("body".into(), ctx.entity(o.body))])
}

fn optional_str(text: &Option<String>) -> NeutralValue {
    text.as_deref()
        .map_or(NeutralValue::Null, NeutralValue::str)
}

fn visual_organ_state(_: &StateContext<'_>, v: &VisualOrgan, _: FieldSelection) -> NeutralValue {
    // The pinned human capture puts the applied skin tone on these anatomical sprite layers.
    let color = match v.layer.as_deref() {
        Some(
            "enum.HumanoidVisualLayers.Chest"
            | "enum.HumanoidVisualLayers.Head"
            | "enum.HumanoidVisualLayers.LArm"
            | "enum.HumanoidVisualLayers.RArm"
            | "enum.HumanoidVisualLayers.LHand"
            | "enum.HumanoidVisualLayers.RHand"
            | "enum.HumanoidVisualLayers.LLeg"
            | "enum.HumanoidVisualLayers.RLeg"
            | "enum.HumanoidVisualLayers.LFoot"
            | "enum.HumanoidVisualLayers.RFoot",
        ) => NeutralValue::str(v.profile.skin_color.as_str()),
        _ => NeutralValue::Null,
    };
    NeutralValue::Struct(vec![
        (
            "data".into(),
            NeutralValue::Struct(vec![
                ("color".into(), color),
                ("rsi_path".into(), optional_str(&v.data.sprite)),
                ("state".into(), optional_str(&v.data.state)),
            ]),
        ),
        (
            "profile".into(),
            NeutralValue::Struct(vec![
                ("sex".into(), NeutralValue::str(v.profile.sex.as_str())),
                (
                    "skin_color".into(),
                    NeutralValue::str(v.profile.skin_color.as_str()),
                ),
                (
                    "eye_color".into(),
                    NeutralValue::str(v.profile.eye_color.as_str()),
                ),
            ]),
        ),
    ])
}

/// Creates the organs of body `body` from its [`InitialBody`] in data order and returns them:
/// for an organ, [`Organ::body`] points to the body, and an organ with [`VisualOrgan`] has the
/// appearance profile `profile` applied. The organ sits at the body's origin (its parent is the body, if the
/// body has a transform).
///
/// There is no body logic: organs are appearance data. Organ physics (`Physics`, `Fixtures` from
/// `BaseItem`) is removed: in SS14 an organ lies in the body container and takes no part in physics, and
/// the core has no containers yet. Organs whose prototypes are not in the data (internal organs are not
/// part of the Station subset) are skipped.
pub fn spawn_organs(world: &mut World, body: EntityUid, profile: &OrganProfile) -> Vec<EntityUid> {
    let Some(initial) = world.get::<InitialBody>(body).cloned() else {
        return Vec::new();
    };
    let placed = world.has::<Transform>(body);
    let mut organs = Vec::new();
    for (category, prototype) in &initial.organs {
        let organ = match world.spawn_prototype(prototype) {
            Ok(uid) => uid,
            Err(error) => {
                tracing::debug!(target: "ext_station", %category, %prototype, %error, "organ skipped");
                continue;
            }
        };
        world.remove_component::<Physics>(organ);
        world.remove_component::<Fixtures>(organ);
        if let Some(o) = world.get_mut::<Organ>(organ) {
            o.body = Some(body);
            o.category.get_or_insert_with(|| category.clone());
        }
        if let Some(v) = world.get_mut::<VisualOrgan>(organ) {
            v.apply_profile(profile.clone());
        }
        if placed && let Err(error) = place(world, organ, Some(body), Vec2::ZERO, 0.0) {
            tracing::error!(target: "ext_station", %prototype, %error, "organ not placed on the body");
        }
        organs.push(organ);
    }
    organs
}
