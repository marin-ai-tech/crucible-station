#[path = "bin/plugin_tick_lab/apc.rs"]
pub(crate) mod apc;
#[path = "bin/plugin_tick_lab/command_console.rs"]
pub(crate) mod command_console;
#[path = "bin/plugin_tick_lab/door.rs"]
pub(crate) mod door;
#[path = "../tests/station_cases/grand_handling_fixture.rs"]
pub(crate) mod grand_handling_fixture;
#[path = "../tests/station_cases/grand_kitchen_fixture.rs"]
pub(crate) mod grand_kitchen_fixture;
#[path = "../tests/station_cases/grand_pressure_alarm_probe.rs"]
pub(crate) mod grand_pressure_alarm_probe;
#[path = "../tests/station_cases/grand_pressure_fixture.rs"]
pub(crate) mod grand_pressure_fixture;
#[path = "../tests/station_cases/grand_silicon_fixture.rs"]
pub(crate) mod grand_silicon_fixture;
#[path = "../tests/station_cases/grand_wiring_fixture.rs"]
pub(crate) mod grand_wiring_fixture;
#[path = "bin/plugin_tick_lab/id_console.rs"]
pub(crate) mod id_console;
#[path = "bin/plugin_tick_lab/machine.rs"]
pub(crate) mod machine;
#[path = "bin/plugin_tick_lab/medical.rs"]
pub(crate) mod medical;
#[path = "bin/plugin_tick_lab/security.rs"]
pub(crate) mod security;
#[path = "station_breach.rs"]
mod station_breach;
#[path = "station_client_looks.rs"]
mod station_client_looks;
#[path = "station_crew_monitor.rs"]
mod station_crew_monitor;
#[path = "station_cryogenics/mod.rs"]
#[allow(dead_code)] // Grand chamber placement is supplied by its selected scenario.
pub(crate) mod station_cryogenics;
#[path = "station_exhaust.rs"]
pub(crate) mod station_exhaust;
#[path = "station_fire.rs"]
pub(crate) mod station_fire;
#[path = "station_grand_chemistry.rs"]
pub(crate) mod station_grand_chemistry;
use station_grand_chemistry as grand_chemistry;
#[path = "station_arena_deathmatch/mod.rs"]
pub(crate) mod station_arena_deathmatch;
#[path = "station_body_appearance.rs"]
mod station_body_appearance;
#[path = "station_classic_dynamic/mod.rs"]
pub(crate) mod station_classic_dynamic;
#[path = "station_device_input.rs"]
mod station_device_input;
#[path = "station_grand_anomaly.rs"]
pub(crate) mod station_grand_anomaly;
#[path = "station_grand_antagonists.rs"]
pub(crate) mod station_grand_antagonists;
#[path = "station_grand_armory/mod.rs"]
pub(crate) mod station_grand_armory;
#[path = "station_grand_bar.rs"]
pub(crate) mod station_grand_bar;
#[path = "station_grand_bounty/mod.rs"]
pub(crate) mod station_grand_bounty;
#[path = "station_grand_brig/mod.rs"]
pub(crate) mod station_grand_brig;
#[path = "station_grand_butchery.rs"]
pub(crate) mod station_grand_butchery;
#[path = "station_grand_changeling/mod.rs"]
pub(crate) mod station_grand_changeling;
#[path = "station_grand_cloning.rs"]
pub(crate) mod station_grand_cloning;
#[path = "station_grand_construction_yard/mod.rs"]
pub(crate) mod station_grand_construction_yard;
#[path = "station_grand_disposal/mod.rs"]
pub(crate) mod station_grand_disposal;
#[path = "station_grand_dragon/mod.rs"]
pub(crate) mod station_grand_dragon;
#[path = "station_grand_evacuation/mod.rs"]
pub(crate) mod station_grand_evacuation;
#[path = "station_grand_exposure.rs"]
pub(crate) mod station_grand_exposure;
#[path = "station_grand_forensics/mod.rs"]
pub(crate) mod station_grand_forensics;
#[path = "station_grand_freight/mod.rs"]
pub(crate) mod station_grand_freight;
#[path = "station_grand_guest_role/mod.rs"]
pub(crate) mod station_grand_guest_role;
#[path = "station_grand_hydroponics.rs"]
pub(crate) mod station_grand_hydroponics;
#[path = "station_grand_janitor/mod.rs"]
pub(crate) mod station_grand_janitor;
#[path = "station_grand_mail.rs"]
pub(crate) mod station_grand_mail;
#[path = "station_grand_microwave.rs"]
pub(crate) mod station_grand_microwave;
#[path = "station_grand_mindshield/mod.rs"]
pub(crate) mod station_grand_mindshield;
#[path = "station_grand_pda/mod.rs"]
pub(crate) mod station_grand_pda;
#[path = "station_grand_research.rs"]
#[allow(dead_code)] // The built-in integration also exposes research theft and charging operations.
pub(crate) mod station_grand_research;
#[path = "station_grand_revenant/mod.rs"]
pub(crate) mod station_grand_revenant;
#[path = "station_grand_revolution/mod.rs"]
pub(crate) mod station_grand_revolution;
#[path = "station_grand_salvage/mod.rs"]
pub(crate) mod station_grand_salvage;
#[path = "station_grand_security_records/mod.rs"]
pub(crate) mod station_grand_security_records;
#[path = "station_grand_shift.rs"]
pub(crate) mod station_grand_shift;
#[path = "station_grand_thief/mod.rs"]
pub(crate) mod station_grand_thief;
#[path = "station_grand_wizard/mod.rs"]
pub(crate) mod station_grand_wizard;
#[path = "station_grand_xenoarch.rs"]
pub(crate) mod station_grand_xenoarch;
#[path = "station_grand_xenoborgs/mod.rs"]
pub(crate) mod station_grand_xenoborgs;
#[path = "station_grand_zombie/mod.rs"]
pub(crate) mod station_grand_zombie;
#[path = "station_gun_state.rs"]
mod station_gun_state;
#[path = "station_healing.rs"]
#[allow(dead_code)] // Built-in Station also calls the cancellation and medical observer APIs.
pub(crate) mod station_healing;
#[path = "station_medical_analyzer.rs"]
mod station_medical_analyzer;
#[path = "station_medication.rs"]
pub(crate) mod station_medication;
#[path = "station_pipeline.rs"]
pub(crate) mod station_pipeline;
#[path = "station_plasma.rs"]
pub(crate) mod station_plasma;
#[path = "station_resuscitation.rs"]
mod station_resuscitation;
#[path = "bin/plugin_tick_lab/timed_use.rs"]
pub(crate) mod timed_use;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, mpsc};

use crucible_access::apply_door_power;
use crucible_ai::SightGeometry;
use crucible_comms::{
    CommsModule, GridRadio, PoweredRadioRelay, is_configured, register_radio_components,
    set_channel_provider,
};
use crucible_crafting::{MachineWindows, set_machine_external_power};
use crucible_device_network::{
    DeviceControlsModule, DeviceDoorCloseModule, DeviceFireAlarmModule, DeviceGasAlarmModule,
    DeviceNetworkModule, DevicePressureAlarmModule, DeviceWiringModule,
};
use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_environment::{exposure_alert, personal_protection};
use crucible_ext::{
    ENTITY_KIND, Extension, ExtensionPoints, LaunchConfig, Launcher, ManifestSource, Prototypes,
    RegisterContext, ServerRuntime,
};
use crucible_interaction::{Hands, register_ground_pickup, subscribe_ground_pickup};
use crucible_light::{ExternalLightPower, set_external_light_power};
use crucible_loop::{MapSelector, PreparedRoundMaps, RoundPreparation};
use crucible_map::{MapModule, ParsedMap, Vec2, load_parsed_map_with_source, place};
use crucible_physics::ecs::{MOVE_LEFT, PhysicsModule, tile_fields};
use crucible_players::{NetUserId, Players};
use crucible_power_grid::{PowerGridModule, is_load_powered, subscribe_load_power};
use crucible_replication::{
    ButtonState, InputCommand, InputCommandReceived, InputControl, InputPayload, InputReceipt,
    PlayerInput, PrototypeOverride, ReplicationModule, ReplicationState,
};
use crucible_roles::{
    ROLE_SLOT_SET_KIND, RoleHub, RoleSpawnPoint, SpawnKind, bind_map_role_spawns, bound_pickup,
};
use crucible_rounds::{MapRoleSpawn, RoundsModule, map_role_layout};
use crucible_substances::{
    register_solution_heater, subscribe_solution_heater, update_solution_heaters,
};

pub(crate) const GRAND_GREENSHIFT: &str = "StationGrandGreenshift";

#[derive(Clone, Copy, Default)]
pub(crate) enum SignedStationProfile {
    #[default]
    Greenshift,
    Shift,
    Mindshield,
    Disposal,
    Brig,
    GuestRole,
    Evacuation,
    Zombie,
    Outbreak,
    Revolution,
    Dynamic,
    Thief,
    Changeling,
    Revenant,
    Wizard,
    Dragon,
    Arena,
    Xenoborgs,
}

impl std::str::FromStr for SignedStationProfile {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "greenshift" => Ok(Self::Greenshift),
            "shift" => Ok(Self::Shift),
            "mindshield" => Ok(Self::Mindshield),
            "disposal" => Ok(Self::Disposal),
            "brig" => Ok(Self::Brig),
            "guest-role" => Ok(Self::GuestRole),
            "evacuation" => Ok(Self::Evacuation),
            "zombie" => Ok(Self::Zombie),
            "outbreak" => Ok(Self::Outbreak),
            "revolution" => Ok(Self::Revolution),
            "dynamic" => Ok(Self::Dynamic),
            "thief" => Ok(Self::Thief),
            "changeling" => Ok(Self::Changeling),
            "revenant" => Ok(Self::Revenant),
            "wizard" => Ok(Self::Wizard),
            "dragon" => Ok(Self::Dragon),
            "arena" => Ok(Self::Arena),
            "xenoborgs" => Ok(Self::Xenoborgs),
            _ => Err("unknown signed Station profile"),
        }
    }
}

impl SignedStationProfile {
    pub(crate) fn preset(self) -> &'static str {
        match self {
            Self::Greenshift => GRAND_GREENSHIFT,
            Self::Shift => station_grand_shift::PRESET,
            Self::Mindshield => station_grand_mindshield::PRESET,
            Self::Disposal => station_grand_disposal::PRESET,
            Self::Brig => station_grand_brig::PRESET,
            Self::GuestRole => station_grand_guest_role::PRESET,
            Self::Evacuation => station_grand_evacuation::PRESET,
            Self::Zombie => station_grand_zombie::MODE,
            Self::Outbreak => station_grand_zombie::EVENT_PRESET,
            Self::Revolution => station_grand_revolution::PRESET,
            Self::Dynamic => station_classic_dynamic::PRESET,
            Self::Thief => station_grand_thief::PRESET,
            Self::Changeling => station_grand_changeling::PRESET,
            Self::Revenant => station_grand_revenant::PRESET,
            Self::Wizard => station_grand_wizard::PRESET,
            Self::Dragon => station_grand_dragon::PRESET,
            Self::Arena => station_arena_deathmatch::PRESET,
            Self::Xenoborgs => station_grand_xenoborgs::PRESET,
        }
    }

    pub(crate) fn registration(self) -> Option<fn(&mut RegisterContext<'_>)> {
        match self {
            Self::Greenshift
            | Self::Evacuation
            | Self::Zombie
            | Self::Outbreak
            | Self::Revolution
            | Self::Dynamic
            | Self::Thief
            | Self::Changeling
            | Self::Revenant
            | Self::Wizard
            | Self::Dragon
            | Self::Arena
            | Self::Xenoborgs => None,
            Self::Shift => Some(station_grand_shift::select),
            Self::Mindshield => Some(station_grand_mindshield::select),
            Self::Disposal => Some(station_grand_disposal::select),
            Self::Brig => Some(station_grand_brig::select),
            Self::GuestRole => Some(station_grand_guest_role::select),
        }
    }

    pub(crate) fn validate(self, runtime: &ServerRuntime) -> Result<(), String> {
        let prototypes = runtime.prototypes();
        let missing = match self {
            Self::Greenshift => None,
            Self::Shift => station_grand_shift::missing_prototype(&prototypes),
            Self::Mindshield => station_grand_mindshield::missing_prototype(&prototypes),
            Self::Disposal => station_grand_disposal::missing_prototype(&prototypes),
            Self::Brig => station_grand_brig::missing_prototype(&prototypes),
            Self::GuestRole => station_grand_guest_role::missing_prototype(&prototypes),
            Self::Evacuation => station_grand_evacuation::missing_prototype(&prototypes),
            Self::Zombie | Self::Outbreak => station_grand_zombie::missing_prototype(&prototypes),
            Self::Revolution => station_grand_revolution::missing_prototype(&prototypes),
            Self::Dynamic => None,
            Self::Thief => station_grand_thief::missing_prototype(&prototypes),
            Self::Changeling => None,
            Self::Revenant => station_grand_revenant::missing_prototype(&prototypes),
            Self::Wizard => station_grand_wizard::missing_prototype(&prototypes),
            Self::Dragon => station_grand_dragon::missing_prototype(&prototypes),
            Self::Arena => station_arena_deathmatch::missing_prototype(&prototypes),
            Self::Xenoborgs => station_grand_xenoborgs::missing_prototype(&prototypes),
        };
        if let Some(id) = missing {
            return Err(format!(
                "selected Station profile requires signed prototype {id}"
            ));
        }
        if (matches!(self, Self::Shift) || station_grand_evacuation::supports_preset(self.preset()))
            && evacuation_shuttle(runtime.world()).is_none()
        {
            return Err(
                "selected Station profile requires the signed evacuation shuttle map".into(),
            );
        }
        Ok(())
    }
}
const GRAND_AME: &str = "StationGrandAme";
const GRAND_PACMAN: &str = "StationGrandPacman";
const GRAND_EXTENDED_BREAKER: crucible_power_grid::scheduled_breaker::BreakerPolicy =
    crucible_power_grid::scheduled_breaker::BreakerPolicy {
        preset: "StationGrandExtended",
        event: "station-grand-basic-breaker-flip",
        rule: "StationGrandBreakerFlipRule",
        relay: "APCBasic",
        position: crucible_map::Vec2::new(12.5, 27.5),
        minimum_participants: 15,
    };
const GRAND_SOLAR: &str = "StationGrandSolar";
const GRAND_CARGO: &str = "StationGrandCargo";

fn queue_bound_use(
    runtime: &ServerRuntime,
    user: &NetUserId,
    target: EntityUid,
    sequence: u32,
) -> Option<()> {
    let net = runtime.world().net_entity(target)?;
    queue_bound_payload(
        runtime,
        user,
        sequence,
        InputPayload::Command(InputCommand {
            function: "Use".into(),
            state: ButtonState::Down,
            coordinates: None,
            target: Some(net),
        }),
    )
}

fn queue_bound_payload(
    runtime: &ServerRuntime,
    user: &NetUserId,
    sequence: u32,
    payload: InputPayload,
) -> Option<()> {
    let world = runtime.world();
    let session = world.resource::<Players>()?.session(user)?;
    let control = InputControl {
        entity: session.entity()?,
        generation: session.control_generation(),
        round: runtime.rounds().round(),
        track_held: matches!(&payload, InputPayload::Command(command) if command.function.as_ref() == MOVE_LEFT),
    };
    let input = PlayerInput {
        client_tick: Tick(world.current_tick().0 + 1),
        sub_tick: 0,
        sequence,
        payload,
    };
    let mut replication = world.resource::<ReplicationState>()?.lock();
    replication.set_input_connection(user, session.connection());
    (replication.receive_bound_input(user, input, control) == InputReceipt::Queued).then_some(())
}

pub(crate) enum MapAdmission {
    Loaded { root: EntityUid, entities: usize },
    Rejected { diagnostics: u64, missing: u64 },
}

// Wire order of the optional signed map documents. Keep in sync with the verifier.
pub(crate) const SUPPORTING_GRID_NAMES: [&str; 5] = [
    "grand-freight-carrier.yml",
    "grand-freight-trading-station.yml",
    "grand-salvage-derelict.yml",
    station_grand_evacuation::SHUTTLE_MAP,
    station_grand_xenoborgs::MOTHERSHIP_MAP,
];

#[derive(Clone, Default)]
pub(crate) struct SupportingGrids(pub(crate) [Option<Arc<str>>; SUPPORTING_GRID_NAMES.len()]);

pub(crate) fn evacuation_shuttle(world: &World) -> Option<&Arc<str>> {
    world.resource::<SupportingGrids>()?.0[3].as_ref()
}

fn signed_freight_grids(world: &World) -> Result<[ParsedMap; 2], String> {
    let grids = world
        .resource::<SupportingGrids>()
        .ok_or("signed freight requires its supporting grids")?;
    let [Some(carrier), Some(trading), ..] = &grids.0 else {
        return Err("signed freight requires the carrier and trading station maps".to_owned());
    };
    Ok([
        ParsedMap::parse_with_source(SUPPORTING_GRID_NAMES[0], carrier)
            .map_err(|error| error.to_string())?,
        ParsedMap::parse_with_source(SUPPORTING_GRID_NAMES[1], trading)
            .map_err(|error| error.to_string())?,
    ])
}

#[derive(Clone)]
pub(crate) struct SignedRoundMap {
    pub(crate) yaml: Arc<str>,
    pub(crate) supporting: SupportingGrids,
    pub(crate) reported: mpsc::Sender<([u8; 32], MapAdmission)>,
}

pub(crate) struct LoadedSignedRoundMap {
    pub(crate) root: EntityUid,
    pub(crate) sha256: [u8; 32],
}

impl SignedRoundMap {
    fn report_loaded(&self, world: &mut World, root: EntityUid, sha256: [u8; 32], entities: usize) {
        world.insert_resource(LoadedSignedRoundMap { root, sha256 });
        let _ = self
            .reported
            .send((sha256, MapAdmission::Loaded { root, entities }));
    }

    fn load(&self, world: &mut World, round: u32) -> Result<EntityUid, String> {
        let dynamic =
            crucible_rounds::active_preset(world) == Some(station_classic_dynamic::PRESET);
        let source = if dynamic {
            station_classic_dynamic::MAP
        } else {
            "grand.yml"
        };
        let parsed =
            ParsedMap::parse_with_source(source, &self.yaml).map_err(|error| error.to_string())?;
        let digest = parsed.source_sha256().ok_or("missing signed map digest")?;
        match load_parsed_map_with_source(world, &parsed) {
            Ok(map) if map.belongs_to(world) && !map.grids().is_empty() => {
                let root = map.map_uid();
                let initialized = if dynamic {
                    station_classic_dynamic::initialize(world, map.loaded(), round)
                } else {
                    initialize_signed_map(world, map.loaded(), round)
                };
                if let Err(error) = initialized {
                    eprintln!("{source} initialization failed: {error}");
                    world.delete(root);
                    return Err(error);
                }
                self.report_loaded(world, root, digest, map.loaded().entities.len());
                Ok(root)
            }
            Ok(_) => Err("signed map has no usable grid".to_owned()),
            Err(error) => {
                let prototypes = world.resource::<Prototypes>().ok_or("no prototypes")?;
                let missing = parsed
                    .prototype_groups()
                    .map_err(|error| error.to_string())?
                    .into_iter()
                    .map(|(_, id)| id)
                    .filter(|id| prototypes.set.get(ENTITY_KIND, id).is_none())
                    .collect::<BTreeSet<_>>()
                    .len() as u64;
                let diagnostics = error.diagnostics.len() as u64;
                let mut groups = BTreeMap::new();
                for diagnostic in &error.diagnostics {
                    let (count, _) = groups.entry(&diagnostic.message).or_insert((0, diagnostic));
                    *count += 1;
                }
                for (count, diagnostic) in groups.values().take(32) {
                    eprintln!("Grand map ({count}): {diagnostic:?}");
                }
                let _ = self.reported.send((
                    digest,
                    MapAdmission::Rejected {
                        diagnostics,
                        missing,
                    },
                ));
                Err(error.to_string())
            }
        }
    }
}

struct GrandButcheryProfile;

// The hook and the pantry order console use the same authored tile.
pub(crate) fn select_grand_butchery(ctx: &mut RegisterContext<'_>) {
    ctx.resource(GrandButcheryProfile);
}

pub(crate) fn select_grand_parcel(ctx: &mut RegisterContext<'_>) {
    ctx.resource(station_grand_mail::Fixture::Parcel);
}

pub(crate) fn select_grand_research(ctx: &mut RegisterContext<'_>) {
    ctx.resource(station_grand_research::Enabled);
}

pub(crate) fn select_grand_xenoarch(ctx: &mut RegisterContext<'_>) {
    ctx.resource(station_grand_xenoarch::Enabled);
}

pub(crate) fn select_grand_anomaly(ctx: &mut RegisterContext<'_>) {
    ctx.resource(station_grand_anomaly::Enabled);
}

fn initialize_signed_map(
    world: &mut World,
    map: &crucible_map::LoadedMap,
    round: u32,
) -> Result<(), String> {
    let silicon = grand_silicon_fixture::enabled(world);
    let shift = station_grand_shift::enabled(world);
    if let Some(layout) = map_role_layout(world).cloned() {
        let slots = if silicon {
            grand_silicon_fixture::SLOTS.to_owned()
        } else {
            layout.slot_set
        };
        let observer_enabled = world
            .resource::<Prototypes>()
            .and_then(|prototypes| prototypes.set.get(ROLE_SLOT_SET_KIND, &slots))
            .is_some_and(|prototype| prototype.field("observer").is_some());
        bind_map_role_spawns(
            world,
            map,
            RoleHub::new(&layout.hub, slots),
            &layout.fallback,
        )?;
        if observer_enabled {
            let observer = world.spawn();
            if let Err(error) = place(
                world,
                observer,
                Some(map.grids[0]),
                Vec2::new(105.5, 15.5),
                0.0,
            ) {
                world.delete(observer);
                return Err(error.to_string());
            }
            world
                .add_component(
                    observer,
                    RoleSpawnPoint::new(&layout.hub, SpawnKind::Observe, None),
                )
                .map_err(|error| error.to_string())?;
        }
        if silicon {
            grand_silicon_fixture::install(world, map, map.grids[0], round, &layout.hub)?;
        }
    } else if silicon {
        return Err("Grand silicon needs an authored role hub".into());
    }
    match crucible_rounds::active_preset(world) {
        Some(station_grand_revolution::PRESET) => {
            station_grand_revolution::install(world, map.grids[0], round)?;
        }
        Some(station_grand_revenant::PRESET) => {
            station_grand_revenant::install(world, map.grids[0], round)?;
        }
        Some(station_grand_wizard::PRESET) => {
            station_grand_wizard::install(world, map.map_uid, map.grids[0], round)?;
        }
        Some(station_grand_dragon::PRESET) => {
            station_grand_dragon::install(world, map.grids[0], round)?;
        }
        Some(station_grand_xenoborgs::PRESET) => {
            let mothership = world
                .resource::<SupportingGrids>()
                .and_then(|maps| maps.0[4].clone())
                .ok_or("Xenoborgs require their signed mothership map")?;
            station_grand_xenoborgs::install(world, map.grids[0], round, &mothership)?;
        }
        _ => command_console::bind_grand_console(world, map)?,
    }
    if station_grand_evacuation::serves_round(world) {
        let shuttle = evacuation_shuttle(world)
            .cloned()
            .ok_or("evacuation requires the signed shuttle map")?;
        if station_grand_antagonists::active_mode(world)
            .is_some_and(station_grand_zombie::supports_preset)
        {
            station_grand_zombie::install(world, map.map_uid, map.grids[0], round, &shuttle)?;
        } else {
            station_grand_evacuation::install(world, map.map_uid, map.grids[0], round, &shuttle)?;
        }
    }
    station_grand_guest_role::install_selected(world, map.grids[0], round)?;
    if crucible_rounds::active_preset(world) == Some(station_grand_thief::PRESET) {
        station_grand_thief::install(world, map.map_uid, map.grids[0], round)?;
    }
    if crucible_rounds::active_preset(world) == Some(station_grand_changeling::PRESET) {
        station_grand_changeling::install(world, map.map_uid, map.grids[0], round)?;
    }
    if world.resource::<Prototypes>().is_some_and(|prototypes| {
        prototypes
            .set
            .get(ENTITY_KIND, station_grand_janitor::spill::LIQUID_PUDDLE)
            .is_some()
    }) {
        let entities: Vec<_> = map.entities.iter().map(|(_, entity)| entity).collect();
        station_grand_janitor::install(world, map.grids[0], &entities, round)?;
    }
    if crucible_rounds::active_preset(world) == Some("StationGrand")
        && world.resource::<Prototypes>().is_some_and(|prototypes| {
            [
                station_resuscitation::EPINEPHRINE,
                station_resuscitation::DEFIBRILLATOR,
            ]
            .iter()
            .any(|id| prototypes.set.get(ENTITY_KIND, id).is_some())
        })
    {
        station_resuscitation::install_grand_resuscitation(world, map.grids[0])?;
    }
    if crucible_rounds::active_preset(world) == Some("StationGrand")
        && world.resource::<Prototypes>().is_some_and(|prototypes| {
            prototypes
                .set
                .get(ENTITY_KIND, station_crew_monitor::DEVICE)
                .is_some()
        })
    {
        station_crew_monitor::install(world, map.grids[0], round)?;
    }
    if crucible_rounds::active_preset(world) == Some("StationGrand")
        && world.resource::<Prototypes>().is_some_and(|prototypes| {
            prototypes
                .set
                .get(ENTITY_KIND, station_grand_cloning::SCANNER)
                .is_some()
        })
    {
        station_grand_cloning::install(world, map.grids[0], round)?;
    }
    if crucible_rounds::active_preset(world) == Some("StationGrand")
        && world.resource::<Prototypes>().is_some_and(|prototypes| {
            prototypes
                .set
                .get(ENTITY_KIND, station_grand_bar::GLASS)
                .is_some()
        })
    {
        station_grand_bar::install(world, map.grids[0], round)?;
    }
    if crucible_rounds::active_preset(world) == Some("StationGrand")
        && let Some(crop_variants) = world.resource::<Prototypes>().and_then(|prototypes| {
            prototypes
                .set
                .get(ENTITY_KIND, station_grand_hydroponics::TRAY)
                .map(|_| {
                    prototypes
                        .set
                        .get(ENTITY_KIND, station_grand_hydroponics::PRISM_CHARGE)
                        .is_some()
                })
        })
    {
        station_grand_hydroponics::install(world, map.grids[0], round, crop_variants)?;
    }
    if crucible_rounds::active_preset(world) == Some("StationGrandSingularity") {
        crucible_power_grid::contained_engine::install(
            world,
            map.map_uid,
            map.grids[0],
            round,
            "StationGrandSingularity",
        )?;
    }
    if crucible_rounds::active_preset(world) == Some(GRAND_SOLAR) {
        crucible_power_grid::power_site::install_solar(
            world,
            map.map_uid,
            map.grids[0],
            GRAND_SOLAR,
        )?;
    }
    if crucible_rounds::active_preset(world) == Some(GRAND_PACMAN) {
        crucible_power_grid::power_site::install_backup(
            world,
            map.map_uid,
            map.grids[0],
            GRAND_PACMAN,
        )?;
    }
    if crucible_rounds::active_preset(world) == Some(GRAND_EXTENDED_BREAKER.preset) {
        crucible_power_grid::scheduled_breaker::install(
            world,
            map,
            map.grids[0],
            round,
            GRAND_EXTENDED_BREAKER,
        )?;
    }
    if crucible_rounds::active_preset(world) == Some(station_breach::PRESET) {
        station_breach::install(world, map.map_uid, map.grids[0], round)?;
    }
    let supply_preset = match crucible_rounds::active_preset(world) {
        Some(GRAND_AME) => Some(GRAND_AME),
        Some(GRAND_CARGO) => Some(GRAND_CARGO),
        _ => None,
    };
    if let Some(preset) = supply_preset {
        let grid = map.grids[0];
        let route = crucible_transport::supply::read_route(world, preset)?;
        crucible_transport::supply::install(world, map.map_uid, grid, round, route)?;
        if preset == GRAND_AME
            && let Err(error) = crucible_power_grid::metered_site::install(world, grid, GRAND_AME)
        {
            crucible_transport::supply::remove(world, map.map_uid);
            return Err(error);
        }
    }
    if crucible_rounds::active_preset(world) == Some(station_grand_freight::PRESET) {
        let [carrier, trading] = signed_freight_grids(world)?;
        station_grand_freight::install_supply(
            world,
            map,
            map.grids[0],
            round,
            [&carrier, &trading],
        )?;
    }
    if crucible_rounds::active_preset(world) == Some(station_grand_bounty::PRESET)
        && station_grand_bounty::enabled(world)
    {
        let grids = station_grand_bounty::dispatch_enabled(world)
            .then(|| signed_freight_grids(world))
            .transpose()?;
        let sources = grids.as_ref().map(|[carrier, trading]| [carrier, trading]);
        station_grand_bounty::install_with_maps(world, map, map.grids[0], round, sources)?;
    }
    if crucible_rounds::active_preset(world) == Some(station_grand_salvage::PRESET)
        && station_grand_salvage::enabled(world)
    {
        let derelict = world
            .resource::<SupportingGrids>()
            .and_then(|grids| grids.0[2].as_deref())
            .ok_or("signed salvage requires the derelict map")?;
        let source = ParsedMap::parse_with_source(station_grand_salvage::DERELICT_MAP, derelict)
            .map_err(|error| error.to_string())?;
        station_grand_salvage::install_signed(world, map, map.grids[0], round, &source)?;
    }
    if crucible_rounds::active_preset(world) == Some(station_grand_armory::PRESET)
        && world.resource::<Prototypes>().is_some_and(|prototypes| {
            prototypes
                .set
                .get(ENTITY_KIND, station_grand_armory::RACK_PROTOTYPE)
                .is_some()
        })
    {
        station_grand_armory::install(world, map, map.grids[0], round)?;
    }
    // The pressure window and opt-in PDA fixture share the construction yard cells.
    if crucible_rounds::active_preset(world) == Some(station_grand_construction_yard::PRESET)
        && !grand_pressure_fixture::explicitly_enabled(world)
        && (shift || !station_grand_pda::enabled(world))
        && world.resource::<Prototypes>().is_some_and(|prototypes| {
            prototypes
                .set
                .get(ENTITY_KIND, station_grand_construction_yard::WALL_FRAME)
                .is_some()
        })
    {
        station_grand_construction_yard::install(world, map.grids[0], round)?;
    }
    if crucible_rounds::active_preset(world) == Some(station_grand_security_records::PRESET)
        && world.resource::<Prototypes>().is_some_and(|prototypes| {
            prototypes
                .set
                .get(ENTITY_KIND, station_grand_security_records::TERMINAL)
                .is_some()
        })
    {
        station_grand_security_records::install(world, map.grids[0], round)?;
    }
    if crucible_rounds::active_preset(world) == Some(station_grand_forensics::PRESET)
        && world.resource::<Prototypes>().is_some_and(|prototypes| {
            prototypes
                .set
                .get(ENTITY_KIND, station_grand_forensics::CASE_PROTOTYPE)
                .is_some()
        })
    {
        station_grand_forensics::install(world, map.grids[0], round)?;
    }
    if crucible_rounds::active_preset(world) == Some(station_grand_brig::PRESET)
        && station_grand_brig::enabled(world)
    {
        let door = map
            .entities
            .get(3428)
            .ok_or("west brig airlock is missing")?;
        let baton = map
            .entities
            .get(1543)
            .ok_or("west brig supply baton is missing")?;
        station_grand_brig::install(world, map.map_uid, map.grids[0], round, door, baton)?;
    }
    if crucible_rounds::active_preset(world) == Some(station_grand_mindshield::PRESET)
        && station_grand_mindshield::enabled(world)
    {
        station_grand_mindshield::install(world, map.grids[0], round)?;
    }
    if crucible_rounds::active_preset(world) == Some(station_grand_disposal::PRESET)
        && station_grand_disposal::enabled(world)
    {
        station_grand_disposal::install(world, map.grids[0], round)?;
    }
    if crucible_rounds::active_preset(world) == Some(station_grand_pda::PRESET)
        && !shift
        && station_grand_pda::enabled(world)
    {
        station_grand_pda::install(world, map.grids[0], round)?;
    }
    if grand_handling_fixture::enabled(world) {
        grand_handling_fixture::install(world, map.grids[0])?;
    }
    if grand_kitchen_fixture::enabled(world) {
        grand_kitchen_fixture::install(world, map.grids[0], round)?;
    } else if world.resource::<GrandButcheryProfile>().is_some() {
        station_grand_butchery::install(world, map.grids[0], round)?;
    } else if crucible_rounds::active_preset(world) == Some("StationGrand")
        && (shift || !station_grand_bounty::dispatch_enabled(world))
        && world.resource::<Prototypes>().is_some_and(|prototypes| {
            prototypes
                .set
                .get(ENTITY_KIND, station_grand_microwave::MICROWAVE)
                .is_some()
        })
    {
        use crucible_transport::supply;
        let route = supply::read_route(world, "StationGrand")?;
        supply::install(world, map.map_uid, map.grids[0], round, route)?;
        if let Err(error) = station_grand_microwave::install(world, map.grids[0], round, true) {
            supply::remove(world, map.map_uid);
            return Err(error);
        }
    }
    if crucible_rounds::active_preset(world) == Some(station_grand_mail::PRESET)
        && station_grand_mail::enabled(world)
    {
        station_grand_mail::install(world, map.map_uid, map.grids[0], round)?;
    }
    if crucible_rounds::active_preset(world) == Some("StationGrand")
        && station_grand_research::enabled(world)
    {
        station_grand_research::install(world, map.grids[0], round, "StationGrand")?;
    }
    if crucible_rounds::active_preset(world) == Some("StationGrand")
        && station_grand_xenoarch::enabled(world)
    {
        station_grand_xenoarch::install(world, map.grids[0], round)?;
    }
    if crucible_rounds::active_preset(world) == Some("StationGrand")
        && station_grand_anomaly::enabled(world)
    {
        station_grand_anomaly::install(world, map.grids[0], round)?;
    }
    if shift {
        station_grand_shift::install(world, map.map_uid, map.grids[0], round)?;
        station_grand_antagonists::install(world, map.map_uid, map.grids[0], round);
    }
    grand_wiring_fixture::install_grand_fixture(
        world,
        map.grids[0],
        map.entities.iter().map(|(_, uid)| uid),
    )?;
    if grand_pressure_fixture::explicitly_enabled(world) {
        grand_pressure_fixture::install(world, map.grids[0])?;
    }
    if is_configured(world) {
        install_radio(world, map.grids[0], map.entities.iter().map(|(_, uid)| uid))?;
    }
    if crucible_rounds::active_preset(world) == Some(station_plasma::PRESET) {
        station_plasma::install(world, map.map_uid, map.grids[0], round)?;
    }
    Ok(())
}

fn install_radio(
    world: &mut World,
    grid: EntityUid,
    mapped: impl Iterator<Item = EntityUid>,
) -> Result<(), String> {
    let phase = world
        .resource::<crucible_loop::CurrentRoundPhase>()
        .ok_or("radio map has no round")?;
    let round = phase.round;
    for entity in mapped {
        if world.entity_meta(entity).and_then(|meta| meta.prototype())
            == Some("CrucibleEngineeringRepeater")
        {
            world
                .add_component(
                    entity,
                    PrototypeOverride(Some("TelecomServerFilledCommon".into())),
                )
                .map_err(|error| error.to_string())?;
        }
    }
    set_channel_provider(
        world,
        GridRadio {
            round,
            grid,
            headset_slot: "ears",
            transmit_policies: &[
                "StationCommonTx",
                "StationEngineeringTx",
                "StationDepartmentTx",
            ],
            receive_policies: &[
                "StationCommonRx",
                "StationEngineeringRx",
                "StationDepartmentRx",
            ],
            relay: Some(PoweredRadioRelay {
                channel: "Engineering",
                is_powered: is_load_powered,
            }),
        },
    );
    Ok(())
}

impl MapSelector for SignedRoundMap {
    fn load_maps(
        &mut self,
        world: &mut World,
        preparation: &RoundPreparation,
    ) -> Result<Vec<EntityUid>, String> {
        if crucible_rounds::active_preset(world) == Some(station_arena_deathmatch::PRESET) {
            let (root, digest, entities) =
                station_arena_deathmatch::prepare_signed(world, preparation, self.yaml.as_bytes())?;
            self.report_loaded(world, root, digest, entities);
            return Ok(vec![root]);
        }
        station_grand_antagonists::choose(world, preparation);
        self.load(world, preparation.round).map(|root| vec![root])
    }

    fn prepare_maps(
        &mut self,
        world: &mut World,
        preparation: &RoundPreparation,
    ) -> Result<PreparedRoundMaps, String> {
        // Failure cancels preparation before role assignment or entity admission.
        self.load_maps(world, preparation)
            .map(PreparedRoundMaps::ready)
    }
}

struct StationPresetFixture {
    map: Option<SignedRoundMap>,
    round_duration: Option<std::time::Duration>,
    case_observer: Option<fn(&mut RegisterContext<'_>)>,
    classic_dynamic: bool,
    grand_thief: bool,
    grand_changeling: bool,
    grand_revenant: bool,
    grand_wizard: bool,
    grand_dragon: bool,
    arena_deathmatch: bool,
    grand_xenoborgs: bool,
}

struct GridEquipment;

impl System for GridEquipment {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        subscribe_load_power(init, |world, entity, available| {
            apply_door_power(world, entity, available);
            if world.terminating_or_deleted(entity) {
                return;
            }
            if world.has::<MachineWindows>(entity) {
                let _ = set_machine_external_power(world, entity, available);
            }
            if world.has::<ExternalLightPower>(entity) {
                set_external_light_power(world, entity, available);
            }
        });
    }
}

struct GroundPickupFixture;

impl System for GroundPickupFixture {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        subscribe_ground_pickup(init);
        crucible_roles::hand_selection::subscribe(init);
        crucible_access::subscribe_credential_slot(init);
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() == "Drop"
                && input.state == ButtonState::Down
                && let Some(origin) = input.origin
                && crucible_roles::bound_input_owner(world, actor, origin).is_some()
            {
                let _ = bound_pickup::drop_ground_item(
                    world,
                    actor,
                    input,
                    |world, actor, item, parent, position| {
                        crucible_roles::drop_receipt::release_from_input(
                            world, actor, item, parent, position, input,
                        )
                    },
                );
            }
        });
        bound_pickup::subscribe_use(init, 2.0, SightGeometry::entities_visible);
    }
}

struct SolutionHeaterFixture;

impl System for SolutionHeaterFixture {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        subscribe_solution_heater(init, |world, vessel| {
            world.entity_meta(vessel).and_then(|meta| meta.prototype()) == Some("Beaker")
        });
    }

    fn update(&mut self, world: &mut World, delta: f32) {
        update_solution_heaters(world, delta, 8.0, |_, _, _, _| {});
    }
}

impl Extension for StationPresetFixture {
    fn manifest(&self) -> ManifestSource {
        ManifestSource::new(
            r#"
[extension]
id = "station"
version = "0.1.0"
core = "^0.3"

[modules]
# Power allocation must precede device delivery and player input in the same tick.
require = ["power-grid", "power-cell-slot", "pacman-fuel", "transport", "device-network", "device-timer", "rounds", "light", "crafting", "substances", "status", "comms", "access", "combat", "environment", "station-door-wiring", "device-controls", "device-wiring", "device-pressure-alarm", "device-gas-alarm", "device-fire-alarm", "ai"]

[ignore]
client_only = [
    "AnimationPlayer", "Appearance", "Clickable", "ElectrocutionHUDVisuals", "GenericVisualizer",
    "GuideHelp", "Icon", "IconSmooth", "InteractionOutline", "Sprite", "SunShadowCast",
    "TrayScanReveal", "WiresVisuals",
]
not_implemented = [
    "AccessReader", "Airlock", "Airtight", "Anchorable", "ApcPowerReceiver", "BlockWeather",
    "Construction", "ContainerContainer", "ContainerFill", "Destructible", "DeviceLinkSink",
    "DeviceLinkSource", "DeviceNetwork", "Door", "DoorBolt", "DoorSignalControl", "Electrified",
    "EntityEffectOnDeviceOverload", "ExtensionCableReceiver", "Injurable", "IsRoof",
    "LayerChangeOnWeld", "LightningTarget", "Marker", "MeleeSound", "NavMapDoor", "Occluder",
    "Paintable", "PlacementReplacement", "PryUnpowered", "Pullable", "RadiationBlocker",
    "RangedDamageSound", "RCDDeconstructable", "Rotatable", "StaticPrice", "StationAiWhitelist",
    "StructureAligner", "StructureAlignerPylon", "Tag", "UserInterface", "Wall",
    "WallReplacementMarker", "Weldable", "WirelessNetwork", "Wires", "WiresPanel", "WiresPanelSecurity",
]
"#,
            env!("CARGO_MANIFEST_DIR"),
        )
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        if self.classic_dynamic {
            station_classic_dynamic::register(ctx);
        } else if self.grand_thief || self.grand_changeling || self.grand_wizard {
            station_classic_dynamic::register_consent(ctx);
        }
        if self.grand_thief {
            station_grand_thief::register(ctx);
        }
        if self.grand_changeling {
            station_grand_changeling::register(ctx);
        }
        if self.grand_revenant {
            station_grand_revenant::register(ctx);
        }
        if self.grand_wizard {
            station_grand_wizard::register(ctx);
        }
        if self.grand_dragon {
            station_grand_dragon::register(ctx);
        }
        if self.arena_deathmatch {
            station_arena_deathmatch::register(ctx);
        }
        station_grand_xenoborgs::register_component(ctx);
        if self.grand_xenoborgs {
            station_grand_xenoborgs::register_systems(ctx);
        }
        station_body_appearance::register(ctx);
        if let Some(map) = &self.map
            && map.supporting.0.iter().any(Option::is_some)
        {
            ctx.resource(map.supporting.clone());
        }
        crucible_map::register_map_gravity(ctx);
        crucible_power_grid::contained_engine::register(ctx);
        crucible_power_grid::metered_site::register(ctx);
        crucible_power_grid::power_site::register(ctx);
        crucible_power_grid::monitor_readout::register(
            ctx,
            crucible_power_grid::monitor_readout::MonitorPolicy {
                action: "station-read-power-monitor",
                roles: &["StationEngineer", "ChiefEngineer"],
                range: 2.0,
            },
        );
        crucible_power_grid::scheduled_breaker::register(ctx, GRAND_EXTENDED_BREAKER);
        crucible_power_grid::solar_control::register(
            ctx,
            crucible_power_grid::solar_control::Names {
                tracker: "StationSolarTracker",
                console: "StationSolarConsole",
                panel_link: "StationSolarPanelLink",
                tick_phase: "station-solar-tracker",
            },
            timed_use::feedback,
        );
        crucible_power_grid::register_source_control(ctx, "CrucibleAmeSource", 1.5, 90);
        crucible_power_grid::portable_source::register(
            ctx,
            crucible_power_grid::portable_source::PortableSourceControl {
                source_prototypes: &[
                    "CruciblePortablePlasmaPacman",
                    "CruciblePortableUraniumPacman",
                ],
                socket_prototype: "CruciblePacmanHvSocket",
                tool_prototype: "Wrench",
                range: 1.5,
            },
        );
        crucible_transport::supply::register(ctx, "GrandCargoOffice");
        station_grand_freight::register(ctx);
        station_grand_bounty::register(ctx);
        station_grand_salvage::register(ctx);
        station_grand_armory::register(ctx);
        station_grand_brig::register_signed(ctx);
        station_grand_security_records::register(ctx);
        station_grand_forensics::register(ctx);
        station_grand_mindshield::register_signed(ctx);
        station_grand_pda::register(ctx);
        station_grand_janitor::register(ctx);
        station_grand_disposal::register(ctx);
        station_grand_construction_yard::register(ctx);
        station_gun_state::register(ctx);
        crucible_roles::world_storage::register(
            ctx,
            crucible_roles::world_storage::Names {
                component: "StationWorldStorage",
                tick_phase: "station.world_storage",
                view: "station-world-storage-view",
                put: "station-world-storage-put",
                take: "station-world-storage-take",
                close: "station-world-storage-close",
            },
        );
        crucible_map::register_map_room(ctx, "StationRoom");
        crucible_roles::register_map_spawn_points(ctx);
        crucible_roles::worn_slots::register(ctx, |world, item| {
            if world.entity_meta(item)?.prototype() == Some("ClothingHeadsetMedical") {
                Some("ears")
            } else {
                personal_protection::movement_gear_slot(world, item)
            }
        });
        crucible_roles::worn_storage::register(ctx, station_grand_mail::protected_storage);
        crucible_vitals::body_handling::register(ctx, station_cryogenics::stasis::clear);
        crucible_vitals::patient_storage::register(ctx);
        station_crew_monitor::register(ctx);
        station_cryogenics::freezer::register(ctx);
        station_cryogenics::stasis::register(ctx);
        station_cryogenics::treatment::register(ctx);
        personal_protection::register(ctx);
        exposure_alert::register(ctx, "StationSurvivalProbeProfile");
        crucible_vitals::movement::register(ctx, "MobHuman");
        crucible_vitals::body_needs::register(ctx);
        grand_kitchen_fixture::register(ctx);
        grand_pressure_alarm_probe::register(ctx);
        grand_pressure_fixture::register(ctx);
        grand_silicon_fixture::register(ctx);
        crucible_environment::pressure_window::register(ctx, "StationPressureWindow");
        crucible_environment::pressure_repair::register(
            ctx,
            crucible_environment::pressure_repair::RepairPolicy {
                pane: "CrucibleStationPressureWindow",
                pane_component: "StationPressureWindow",
                glass: "CrucibleStationPressureGlass",
                glass_kind: "StationPressureGlass",
                repair_component: "StationPressureWindowRepair",
                authorize: |world, actor, origin| {
                    crucible_roles::bound_input_owner(world, actor, origin).is_some()
                },
            },
        );
        crucible_power_grid::vent_control::register(ctx, "StationReturnVent", "StationPanicAlarm");
        crucible_power_grid::scrubber_control::register(ctx, "StationGasScrubber");
        crucible_power_grid::gas_mixer_control::register(
            ctx,
            "StationGasMixer",
            "station-gas-mixer",
        );
        crucible_power_grid::gas_pump_control::register(ctx, "StationGasPump", "station-gas-pump");
        crucible_roles::drop_receipt::register(ctx, "StationCommittedCargoDrop");
        crucible_power_grid::scheduled_release::register(ctx);
        crucible_environment::grid_impact::register_fragment_marker(
            ctx,
            "StationMeteorTrialFragment",
        );
        station_breach::register(ctx);
        station_plasma::register(ctx);
        station_fire::register(ctx);
        station_exhaust::register(ctx);
        station_pipeline::register(ctx);
        crucible_environment::held_extinguisher::register(
            ctx,
            crucible_environment::held_extinguisher::ExtinguisherPolicy {
                tool: "StationFireExtinguisher",
                target: "StationFireExtinguisherTarget",
                owner: crucible_roles::bound_input_owner,
                visible: SightGeometry::entities_visible,
            },
        );
        if let Some(observer) = self.case_observer {
            observer(ctx);
        }
        register_ground_pickup(ctx);
        register_solution_heater(ctx, "StationSolutionHeater");
        register_radio_components(
            ctx,
            "StationCommsHeadset",
            "StationCommsEncryptionKey",
            "StationCommsRelay",
        );
        machine::register(ctx);
        door::register(ctx);
        apc::register(ctx);
        crucible_power_grid::register_grid_construction(
            ctx,
            "StationGridConstruction",
            "StationGridConstruction",
        );
        security::register(ctx);
        medical::register(ctx);
        station_healing::register(
            ctx,
            station_healing::HealingPolicy {
                enabled: |world| crucible_rounds::active_preset(world).is_some(),
                require_bound_input: true,
            },
        );
        station_medical_analyzer::register(ctx, station_grand_zombie::clinical_status);
        station_medication::register(ctx);
        station_grand_chemistry::register(
            ctx,
            station_grand_chemistry::AdditionalMedication(station_grand_exposure::medication),
        );
        station_grand_exposure::register(ctx);
        station_grand_bar::register(ctx);
        station_grand_evacuation::register(ctx);
        station_grand_zombie::register(ctx);
        station_grand_revolution::register_signed(ctx);
        station_grand_guest_role::register(ctx);
        station_grand_hydroponics::register(ctx);
        station_grand_microwave::register(ctx);
        station_grand_butchery::register(ctx);
        station_grand_mail::register(ctx);
        station_grand_xenoarch::register(ctx);
        station_grand_anomaly::register(ctx);
        station_grand_cloning::register(ctx, |world, donor, _| {
            station_healing::release_medical_observation(world, donor);
        });
        crucible_access::access_admin::register(ctx);
        command_console::register(ctx);
        timed_use::register(ctx);
        ctx.system(GridEquipment)
            .system(GroundPickupFixture)
            .system(SolutionHeaterFixture);
        station_client_looks::register(ctx);
    }

    fn configure(&self, points: &mut ExtensionPoints) {
        if let Some(map) = &self.map {
            points.set_map_selector(map.clone());
            if self.arena_deathmatch {
                points.set_spawn_policy(station_arena_deathmatch::ArenaSpawn);
            } else {
                points.set_spawn_policy(MapRoleSpawn);
                points.set_round_end(station_grand_antagonists::ShiftEnd {
                    duration: self.round_duration,
                });
            }
        }
    }
}

/// Builds the server runtime from data already admitted by the package verifier
/// and native activation. Opening a listener is the caller's responsibility.
pub(crate) fn launch_station(
    preset_id: &str,
    preset: &str,
    prototypes: &str,
    map: Option<SignedRoundMap>,
    config: LaunchConfig,
    case_observer: Option<fn(&mut RegisterContext<'_>)>,
) -> Result<ServerRuntime, String> {
    let mut launcher = Launcher::new()
        .module(MapModule::new().with_tile_fields(tile_fields()))
        .module(PhysicsModule)
        .module(ReplicationModule)
        .module(RoundsModule::new(preset_id))
        .module(PowerGridModule)
        .module(crucible_power_grid::PowerCellSlotModule)
        .module(crucible_power_grid::PacmanFuelModule)
        .module(crucible_transport::TransportModule)
        .module(DeviceNetworkModule)
        .module(crucible_device_network::DeviceTimerModule)
        .module(DeviceControlsModule)
        .module(DeviceWiringModule)
        .module(DeviceDoorCloseModule)
        .module(DevicePressureAlarmModule)
        .module(DeviceGasAlarmModule)
        .module(DeviceFireAlarmModule)
        .module(crucible_power_grid::door_wiring::DoorWiringModule::new(
            "station-door-wiring",
            "stationDoorWireLayout",
            "StationDoorWirePanel",
            "StationAirlock",
        ))
        .module(CommsModule::allow_unconfigured())
        .extension(StationPresetFixture {
            map,
            round_duration: config.rounds.round_duration,
            case_observer,
            classic_dynamic: preset_id == station_classic_dynamic::PRESET,
            grand_thief: preset_id == station_grand_thief::PRESET,
            grand_changeling: preset_id == station_grand_changeling::PRESET,
            grand_revenant: preset_id == station_grand_revenant::PRESET,
            grand_wizard: preset_id == station_grand_wizard::PRESET,
            grand_dragon: preset_id == station_grand_dragon::PRESET,
            arena_deathmatch: preset_id == station_arena_deathmatch::PRESET,
            grand_xenoborgs: preset_id == station_grand_xenoborgs::PRESET,
        })
        .with_extension_prototype_document("signed-station-preset.yml", preset);
    if !prototypes.is_empty() {
        launcher =
            launcher.with_extension_prototype_document("signed-grand-prototypes.yml", prototypes);
    }
    let round_duration = config.rounds.round_duration;
    let mut runtime = ext_testbed::with_testbed_modules(launcher)
        .launch(config)
        .map_err(|error| error.to_string())?;
    if crucible_rounds::selected_preset(runtime.world()) != Some(preset_id) {
        runtime.shutdown();
        return Err(format!("signed package did not register {preset_id}"));
    }
    if station_grand_shift::enabled(runtime.world())
        && let Some(duration) = round_duration
        && let Err(error) = station_grand_shift::plan_shuttle(runtime.world_mut(), duration)
    {
        runtime.shutdown();
        return Err(error);
    }
    let world = runtime.world();
    let registration = world
        .resource::<ReplicationState>()
        .ok_or_else(|| "station world has no replication module".to_owned())
        .and_then(|state| {
            let mut state = state.lock();
            let components = state.components_mut();
            crucible_rounds::console::register_replicated(components, world.registry())
                .and_then(|()| {
                    station_body_appearance::register_replicated(components, world.registry())
                })
                .and_then(|()| {
                    crucible_access::register_powered_door_replication(components, world.registry())
                })
                .and_then(|()| station_gun_state::register_replicated(components, world.registry()))
                .and_then(|()| {
                    station_grand_brig::register_replicated(components, world.registry())
                })
                .and_then(|()| {
                    station_grand_security_records::register_replicated(
                        components,
                        world.registry(),
                    )
                })
                .map_err(|error| error.to_string())
        });
    if let Err(error) = registration {
        runtime.shutdown();
        return Err(error);
    }
    Ok(runtime)
}
