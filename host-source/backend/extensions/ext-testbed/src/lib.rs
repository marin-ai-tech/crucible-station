//! Test extension (testbed): data and a backend for core tests without a setting.
//!
//! - manifest: `extension.toml`; data: `data/` (prototypes
//!   `TestHuman`, `TestCrate`, `TestLamp`, `TestWall` with bodies and fixtures; the tiles and the test
//!   map are data of the map module);
//! - components `TestLabel`, `TestSolid`, `TestHealth`, `TestStorage`, `TestLight`, `TestMover`;
//! - the "sandbox" round rule ([`SandboxRule`]): no roles, no objectives, and no end condition of its own;
//! - round map selection ([`TestbedMapSelector`]): the test map `data/maps/testbed.yml`;
//! - spawn policy ([`TestbedSpawn`]): the character is `TestHuman` at a spawn point
//!   ([`SPAWN_POSITIONS`]) of the test map grid.

use std::path::PathBuf;

use crucible_access::AccessModule;
use crucible_ai::AiModule;
use crucible_combat::CombatModule;
use crucible_crafting::CraftingModule;
use crucible_damage::DamageModule;
use crucible_ecs::{Component, EntityUid, NetworkPolicy, World};
use crucible_effects::EffectsModule;
use crucible_environment::EnvironmentModule;
use crucible_ext::{
    ComponentSpec, Extension, ExtensionPoints, LaunchConfig, Launcher, ManifestSource,
    RegisterContext, SpawnFromPrototype,
};
use crucible_interaction::InteractionModule;
use crucible_items::ItemsModule;
use crucible_light::LightModule;
use crucible_loop::{GameRule, MapSelector, RoundPreparation, SpawnPolicy};
use crucible_map::{MapModule, Vec2, grids_on_map, load_map, maps, place};
use crucible_physics::ecs::{PhysicsModule, tile_fields};
use crucible_players::NetUserId;
use crucible_proto::FieldType;
use crucible_replication::ReplicationModule;
use crucible_roles::RolesModule;
use crucible_status::StatusModule;
use crucible_substances::SubstancesModule;
use crucible_vitals::VitalsModule;

pub mod ai;
mod campaign;
pub mod combat;
pub mod crafting;
pub mod effects;
pub mod environment;
pub mod substances;

pub use campaign::campaign_launcher;

/// Extension identifier.
pub const ID: &str = "testbed";

/// Identifier of the "sandbox" rule.
pub const SANDBOX_RULE: &str = "sandbox";

/// Prototype of the player character.
pub const PLAYER_PROTOTYPE: &str = "TestHuman";

/// Entity label.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TestLabel {
    /// Text.
    pub text: String,
}
impl Component for TestLabel {}

/// Obstacle (walls, crates).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TestSolid;
impl Component for TestSolid {}

/// Durability.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TestHealth {
    /// Reserve.
    pub max: i64,
}
impl Component for TestHealth {}

/// Container.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TestStorage {
    /// Capacity.
    pub capacity: i64,
}
impl Component for TestStorage {}

/// Light source.
#[derive(Clone, Debug, PartialEq)]
pub struct TestLight {
    /// Radius.
    pub radius: f64,
    /// Color.
    pub color: String,
    /// Whether it is on.
    pub enabled: bool,
}
impl Component for TestLight {}

/// Character mobility.
#[derive(Clone, Debug, PartialEq)]
pub struct TestMover {
    /// Speed, m/s.
    pub speed: f64,
}
impl Component for TestMover {}

/// The "sandbox" rule: always suitable, default roles, and the end comes from the normal-end
/// extension point (by default the timer from the configuration).
pub struct SandboxRule;
impl GameRule for SandboxRule {
    fn id(&self) -> &str {
        SANDBOX_RULE
    }
}

/// Spawn points of characters on the test map grid (local coordinates, centers of floor
/// tiles). Round participants take them in order; if there are more participants, the points wrap around.
pub const SPAWN_POSITIONS: [Vec2; 4] = [
    Vec2::new(5.5, 5.5),
    Vec2::new(5.5, 2.5),
    Vec2::new(7.5, 6.5),
    Vec2::new(3.5, 4.5),
];

/// Round map selection: the extension's test map ([`map_path`]).
pub struct TestbedMapSelector;

impl MapSelector for TestbedMapSelector {
    fn load_maps(
        &mut self,
        world: &mut World,
        _preparation: &RoundPreparation,
    ) -> Result<Vec<EntityUid>, String> {
        let loaded = load_map(world, &map_path()).map_err(|e| e.to_string())?;
        Ok(vec![loaded.map_uid])
    }
}

/// Spawn policy: a `TestHuman` character ([`SpawnFromPrototype`]: session binding and joining
/// the game) at the next spawn point ([`SPAWN_POSITIONS`]) of the first grid of the first map. Without
/// a map the character stays outside any map.
#[derive(Default)]
pub struct TestbedSpawn {
    grid: Option<EntityUid>,
    next: usize,
}

impl SpawnPolicy for TestbedSpawn {
    fn spawn(&mut self, world: &mut World, player: &NetUserId, role: &str) -> Option<EntityUid> {
        let uid = SpawnFromPrototype {
            prototype: PLAYER_PROTOTYPE.to_owned(),
        }
        .spawn(world, player, role)?;
        let grid = maps(world)
            .first()
            .and_then(|&(map_id, _)| grids_on_map(world, map_id).first().copied());
        let Some(grid) = grid else {
            return Some(uid);
        };
        // A new grid means a new round: the spawn points are free again.
        if self.grid != Some(grid) {
            self.grid = Some(grid);
            self.next = 0;
        }
        let position = SPAWN_POSITIONS[self.next % SPAWN_POSITIONS.len()];
        self.next += 1;
        // No error is possible: the grid exists and the character was just created.
        let _ = place(world, uid, Some(grid), position, 0.0);
        Some(uid)
    }
}

/// The test extension.
pub struct Testbed;

impl Extension for Testbed {
    fn manifest(&self) -> ManifestSource {
        ManifestSource::new(
            include_str!("../extension.toml"),
            env!("CARGO_MANIFEST_DIR"),
        )
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.component(
            ComponentSpec::<TestLabel>::new("TestLabel")
                .field("text", FieldType::String)
                .network(NetworkPolicy::AllViewers)
                .from_prototype(|d| {
                    Ok(TestLabel {
                        text: d.string("text")?.unwrap_or_default(),
                    })
                }),
        )
        .component(ComponentSpec::<TestSolid>::new("TestSolid").from_default())
        .component(
            ComponentSpec::<TestHealth>::new("TestHealth")
                .field("max", FieldType::Int)
                .network(NetworkPolicy::OwnerOnly)
                .from_prototype(|d| {
                    Ok(TestHealth {
                        max: d.int("max")?.unwrap_or(100),
                    })
                }),
        )
        .component(
            ComponentSpec::<TestStorage>::new("TestStorage")
                .field("capacity", FieldType::Int)
                .from_prototype(|d| {
                    Ok(TestStorage {
                        capacity: d.int("capacity")?.unwrap_or(0),
                    })
                }),
        )
        .component(
            ComponentSpec::<TestLight>::new("TestLight")
                .field("radius", FieldType::Float)
                .field("color", FieldType::String)
                .field("enabled", FieldType::Bool)
                .network(NetworkPolicy::AllViewers)
                .from_prototype(|d| {
                    Ok(TestLight {
                        radius: d.float("radius")?.unwrap_or(1.0),
                        color: d.string("color")?.unwrap_or_else(|| "white".to_owned()),
                        enabled: d.bool("enabled")?.unwrap_or(true),
                    })
                }),
        )
        .component(
            ComponentSpec::<TestMover>::new("TestMover")
                .field("speed", FieldType::Float)
                .network(NetworkPolicy::AllViewers)
                .from_prototype(|d| {
                    Ok(TestMover {
                        speed: d.float("speed")?.unwrap_or(1.0),
                    })
                }),
        )
        .game_rule(SandboxRule);
        effects::register(ctx);
        substances::register(ctx);
        ai::register(ctx);
        environment::register(ctx);
        combat::register(ctx);
        crafting::register(ctx);
    }

    fn configure(&self, points: &mut ExtensionPoints) {
        points
            .set_map_selector(TestbedMapSelector)
            .set_spawn_policy(TestbedSpawn::default());
    }
}

/// A server build with only the test extension and the core modules from its manifest.
pub fn launcher() -> Launcher {
    with_testbed(base_launcher())
}

fn base_launcher() -> Launcher {
    Launcher::new()
        .module(MapModule::new().with_tile_fields(tile_fields()))
        .module(PhysicsModule)
        .module(ReplicationModule)
}

/// Adds the test extension to a build that already has the shared map, physics and replication modules.
pub fn with_testbed(launcher: Launcher) -> Launcher {
    with_testbed_modules(launcher).extension(Testbed)
}

/// Adds the test mechanics modules to a build with the shared map and simulation modules.
pub fn with_testbed_modules(launcher: Launcher) -> Launcher {
    launcher
        .module(AccessModule)
        .module(DamageModule)
        .module(EffectsModule)
        .module(InteractionModule)
        .module(ItemsModule)
        .module(LightModule)
        .module(VitalsModule)
        .module(StatusModule)
        .module(SubstancesModule)
        .module(AiModule)
        .module(EnvironmentModule)
        .module(CombatModule)
        .module(CraftingModule)
        .module(RolesModule)
}

/// The extension's test map (`data/maps/testbed.yml`).
pub fn map_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("data/maps/testbed.yml")
}

/// Launch configuration of the test extension.
pub fn config() -> LaunchConfig {
    LaunchConfig::for_extension(ID)
}
