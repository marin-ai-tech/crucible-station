//! A contained power source driven by gas, field and power transactions.

mod layout;
pub use layout::{Mount, center, install};

use crucible_access::check_worn_access;
use crucible_damage::{DamageAmount, DamageOutcome, DamageSpecifier, apply_damage};
use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_environment::{
    GasMixerTransfer, last_balance, queue_gas_mixer_transfer, remove_cell,
    updates_after_environment,
};
use crucible_ext::{RegisterContext, SpawnExt};
use crucible_interaction::{
    Hands, INTERACTION_FEEDBACK, InteractionKind, InteractionRequest, active_hand_item,
    check_hand_interaction, check_reach,
};
use crucible_loop::{CurrentRoundPhase, RoundEnded, RoundPhase, RoundRestartCleanup, TickPhase};
use crucible_map::{Transform, Vec2, anchor, set_local_position, set_parent_with};
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, send_network_event,
};
use crucible_rounds::active_preset;
use crucible_vitals::{VitalState, Vitals};

use crucible_roles::bound_input_owner;
use std::sync::Arc;

use crate::{
    MeteredPowerSource, PowerCellMount, PowerLoad, is_load_powered, metered_source_connected,
};

const MAX_INPUT_AGE: u32 = 90;
const BATCH: u64 = crucible_environment::QUANTA_PER_UNIT;
const RADIATION_RANGE: f32 = 2.5;
const EMITTER_RANGE: f32 = 2.1;
const ACCELERATOR_RANGE: f32 = 4.0;
const PULSE_STEP: f32 = 0.25;
const PULSE_LIFETIME: u32 = 24;
const CONTROL_RANGE: f32 = 1.5;
const OUTPUT_CREDITS: u64 = 4;

/// The emission level the engine starts with: 0 off, 1 normal, 2 growth, 3 dangerous.
pub const DEFAULT_LEVEL: u8 = 1;
pub const MAX_LEVEL: u8 = 3;
/// The singularity grows through six stages.
pub const MAX_STAGE: u8 = 6;
/// Mass a core needs for each stage, from stage 1.
const STAGE_MASS: [u64; 6] = [0, 600, 1500, 2700, 4200, 6000];
/// The containment field in thousandths of a percent.
pub const FIELD_FULL: u32 = 100_000;
/// A new field starts half charged.
const FIELD_START: u32 = 50_000;
/// What one firing emitter adds to the field in a tick, per emission level.
const FIELD_GAIN: u32 = 40;
/// What the field loses in a tick, and what each stage of a running core adds to that.
const FIELD_DECAY: u32 = 30;
const FIELD_DECAY_PER_STAGE: u32 = 10;
/// The field holds a core this far from its centre, in hundredths of a tile; a stage-s core
/// reaches half a tile per stage out of it.
const FIELD_RADIUS_CENTI: u32 = 400;
const CORE_RADIUS_PER_STAGE_CENTI: u32 = 50;
/// Radiation next to a running core, in thousandths of a sievert an hour, per squared stage.
const RADIATION_MSV_PER_STAGE2: u32 = 450;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Stage {
    Idle,
    Armed,
    Flight(EntityUid),
    Running(EntityUid),
}

pub struct Site {
    preset: String,
    fuel_gas: Arc<str>,
    coolant_gas: Arc<str>,
    field_prototype: Arc<str>,
    pulse_prototype: Arc<str>,
    core_prototype: Arc<str>,
    map: EntityUid,
    pub grid: EntityUid,
    round: u32,
    pub accelerator: Mount,
    pub emitters: [Mount; 2],
    chamber: Mount,
    pub collectors: [Mount; 2],
    pub bank: Mount,
    pub lamp: Mount,
    pub feeds: [GasMixerTransfer; 3],
    pub switches: [bool; 2],
    pub stage: Stage,
    pub field: Option<EntityUid>,
    processed_balance: Option<Tick>,
    pub charged_batches: [u64; 2],
    pub doses: u64,
    pub launched_at: Option<Tick>,
    pub formed_at: Option<Tick>,
    /// Emission level 0..=3 for both emitters.
    pub level: u8,
    /// What the running core has taken in; it sets the stage.
    pub mass: u64,
    /// Containment field strength in thousandths of a percent.
    pub field_milli: u32,
    /// The power each emitter asked for before the level changed it.
    emitter_base: [Option<u64>; 2],
    /// The storage limits the bank was authored with: the most the console may set.
    bank_caps: Option<(u64, u64)>,
}

impl Site {
    /// Returns the installed chamber mount for observation.
    pub fn chamber(&self) -> Mount {
        self.chamber
    }

    /// The stage 1..=6 of a running core, 0 without one.
    pub fn size(&self) -> u8 {
        match self.stage {
            Stage::Running(_) => stage_of(self.mass),
            _ => 0,
        }
    }
}

/// The stage a core of this mass has reached.
pub fn stage_of(mass: u64) -> u8 {
    STAGE_MASS.iter().filter(|&&need| mass >= need).count() as u8
}

/// One tick of the field: firing emitters feed it by the level, it decays faster around a
/// bigger core. Returns the new strength.
pub fn field_step(field: u32, level: u8, firing: u32, size: u8) -> u32 {
    let gain = FIELD_GAIN * u32::from(level) * firing;
    let decay = FIELD_DECAY + FIELD_DECAY_PER_STAGE * u32::from(size);
    field
        .saturating_add(gain)
        .saturating_sub(decay)
        .min(FIELD_FULL)
}

/// One tick of a running core: it takes in what the firing emitters give by the level and loses
/// its stage in mass. Returns the new mass.
pub fn mass_step(mass: u64, level: u8, firing: u32) -> u64 {
    let fed = u64::from(level) * u64::from(firing);
    mass.saturating_add(fed)
        .saturating_sub(u64::from(stage_of(mass)))
}

/// Hundredths of a tile between a core of this stage and the containment field.
pub fn field_distance_centi(size: u8) -> u32 {
    if size == 0 {
        return 0;
    }
    FIELD_RADIUS_CENTI.saturating_sub(CORE_RADIUS_PER_STAGE_CENTI * u32::from(size))
}

/// Thousandths of a sievert an hour next to a core of this stage.
pub fn radiation_msv(size: u8) -> u32 {
    RADIATION_MSV_PER_STAGE2 * u32::from(size) * u32::from(size)
}

pub fn current(world: &World) -> Option<&Site> {
    let site = world.resource::<Site>()?;
    let phase = world.resource::<CurrentRoundPhase>()?;
    (phase.phase == RoundPhase::InRound
        && phase.round == site.round
        && active_preset(world) == Some(site.preset.as_str())
        && !world.terminating_or_deleted(site.grid)
        && !world.terminating_or_deleted(site.map))
    .then_some(site)
}

pub fn mounted(world: &World, site: &Site, mount: Mount) -> bool {
    !world.terminating_or_deleted(mount.entity)
        && world.get::<Transform>(mount.entity).is_some_and(|pose| {
            pose.anchored()
                && pose.parent() == Some(site.grid)
                && pose.map_uid() == Some(site.map)
                && pose.local_position() == center(mount.cell)
        })
}

fn within_clear_path(world: &World, from: EntityUid, to: EntityUid, range: f32) -> bool {
    check_reach(
        world,
        InteractionRequest {
            actor: from,
            target: to,
            kind: InteractionKind::Hand,
            range,
        },
    )
    .is_ok()
}

fn links_ready(world: &World, site: &Site) -> bool {
    mounted(world, site, site.chamber)
        && site
            .emitters
            .iter()
            .zip(site.switches)
            .all(|(&emitter, switched)| {
                switched
                    && mounted(world, site, emitter)
                    && is_load_powered(world, emitter.entity)
                    && within_clear_path(world, emitter.entity, site.chamber.entity, EMITTER_RANGE)
            })
}

fn field_ready(world: &World, site: &Site) -> bool {
    site.field.is_some_and(|entity| {
        mounted(
            world,
            site,
            Mount {
                entity,
                cell: site.chamber.cell,
            },
        )
    }) && links_ready(world, site)
}

fn accelerator_ready(world: &World, site: &Site) -> bool {
    field_ready(world, site)
        && mounted(world, site, site.accelerator)
        && is_load_powered(world, site.accelerator.entity)
        && within_clear_path(
            world,
            site.accelerator.entity,
            site.chamber.entity,
            ACCELERATOR_RANGE,
        )
}

fn active_core(world: &World, site: &Site) -> Option<EntityUid> {
    let Stage::Running(entity) = site.stage else {
        return None;
    };
    (field_ready(world, site)
        && mounted(
            world,
            site,
            Mount {
                entity,
                cell: site.chamber.cell,
            },
        ))
    .then_some(entity)
}

fn collector_ready(world: &World, site: &Site, index: usize) -> bool {
    let collector = site.collectors[index];
    active_core(world, site)
        .is_some_and(|core| within_clear_path(world, core, collector.entity, RADIATION_RANGE))
        && mounted(world, site, collector)
        && mounted(world, site, site.bank)
        && metered_source_connected(world, collector.entity)
}

fn collector_can_book_batch(world: &World, site: &Site, index: usize) -> bool {
    collector_ready(world, site, index)
        && world
            .get::<MeteredPowerSource>(site.collectors[index].entity)
            .is_some_and(|source| source.capacity() - source.reserve() >= output_credits(site))
}

/// Credits a charged batch earns: a bigger core gives more.
fn output_credits(site: &Site) -> u64 {
    OUTPUT_CREDITS * u64::from(site.size().max(1))
}

fn allowed_batch(world: &World, transfer: &GasMixerTransfer) -> bool {
    let Some(site) = current(world) else {
        return false;
    };
    let Some(index) = site
        .feeds
        .iter()
        .position(|installed| installed == transfer)
    else {
        return false;
    };
    if index == 0 {
        site.stage == Stage::Armed && accelerator_ready(world, site)
    } else {
        collector_can_book_batch(world, site, index - 1)
    }
}

fn engine_entity(
    world: &mut World,
    kind: &str,
    grid: EntityUid,
    at: Vec2,
    anchored: bool,
) -> Option<EntityUid> {
    let entity = world.spawn_prototype(kind).ok()?;
    if set_parent_with(world, entity, grid, at, 0.0).is_err()
        || (anchored && anchor(world, entity).is_err())
    {
        world.delete(entity);
        return None;
    }
    Some(entity)
}

fn enable_source(world: &mut World, collector: Mount, enabled: bool) {
    if let Some(source) = world.get_mut::<MeteredPowerSource>(collector.entity)
        && source.enabled() != enabled
    {
        source.set_enabled(enabled);
        world.dirty::<MeteredPowerSource>(collector.entity);
    }
}

fn stop(world: &mut World) {
    let Some(site) = world.resource_mut::<Site>() else {
        return;
    };
    let stage = std::mem::replace(&mut site.stage, Stage::Idle);
    site.mass = 0;
    let collectors = site.collectors;
    if let Stage::Flight(entity) | Stage::Running(entity) = stage {
        world.delete(entity);
    }
    for collector in collectors {
        enable_source(world, collector, false);
    }
}

fn open_field(world: &mut World) {
    if let Some(entity) = world
        .resource_mut::<Site>()
        .and_then(|site| site.field.take())
    {
        world.delete(entity);
    }
    if let Some(site) = world.resource_mut::<Site>() {
        site.field_milli = 0;
    }
    stop(world);
}

fn advance_pulse(world: &mut World, entity: EntityUid) -> Option<()> {
    let site = current(world)?;
    let elapsed = world.current_tick().0.checked_sub(site.launched_at?.0)?;
    if !accelerator_ready(world, site)
        || world.terminating_or_deleted(entity)
        || !within_clear_path(world, entity, site.chamber.entity, ACCELERATOR_RANGE)
        || elapsed > PULSE_LIFETIME
    {
        return None;
    }
    let travel = world.get::<Transform>(entity)?;
    if travel.parent() != Some(site.grid) || travel.anchored() {
        return None;
    }
    let here = travel.local_position();
    let destination = center(site.chamber.cell);
    let core_prototype = Arc::clone(&site.core_prototype);
    let step = destination - here;
    let distance = step.length_squared().sqrt();
    if distance > PULSE_STEP {
        set_local_position(world, entity, here + step * (PULSE_STEP / distance)).ok()?;
        return Some(());
    }
    set_local_position(world, entity, destination).ok()?;
    let grid = current(world)?.grid;
    let core = engine_entity(world, &core_prototype, grid, destination, true)?;
    world.delete(entity);
    let tick = world.current_tick();
    let site = world.resource_mut::<Site>()?;
    site.stage = Stage::Running(core);
    site.formed_at = Some(tick);
    tracing::info!(
        round = site.round,
        tick = tick.0,
        ?entity,
        ?core,
        "contained engine core formed"
    );
    Some(())
}

/// Feeds and drains the field and grows or shrinks a running core for one tick. A running core
/// whose field runs out breaks containment: the field opens and the core is lost. Returns false
/// when that happened.
fn hold_field(world: &mut World) -> bool {
    let Some(site) = current(world) else {
        return false;
    };
    let firing = site
        .emitters
        .iter()
        .zip(site.switches)
        .filter(|&(&emitter, on)| on && is_load_powered(world, emitter.entity))
        .count() as u32;
    let running = matches!(site.stage, Stage::Running(_));
    let size = site.size();
    let level = site.level;
    let field = field_step(site.field_milli, level, firing, size);
    let mass = if running {
        mass_step(site.mass, level, firing)
    } else {
        site.mass
    };
    let Some(site) = world.resource_mut::<Site>() else {
        return false;
    };
    site.field_milli = field;
    site.mass = mass;
    if running && field == 0 {
        tracing::warn!(round = site.round, size, "containment field failed");
        open_field(world);
        return false;
    }
    true
}

fn prepare_tick(world: &mut World, _: f32) {
    let Some(site) = current(world) else {
        return;
    };
    if !links_ready(world, site) {
        open_field(world);
        return;
    }
    let grid = site.grid;
    if site.field.is_none() {
        let prototype = Arc::clone(&site.field_prototype);
        let location = center(site.chamber.cell);
        let field = engine_entity(world, &prototype, grid, location, true);
        let site = world.resource_mut::<Site>().unwrap();
        site.field = field;
        site.field_milli = FIELD_START;
    }
    let Some(site) = current(world) else {
        return;
    };
    if !field_ready(world, site) {
        open_field(world);
        return;
    }
    if !hold_field(world) {
        return;
    }
    let Some(site) = current(world) else {
        return;
    };
    match site.stage {
        Stage::Idle => {}
        Stage::Armed if accelerator_ready(world, site) => {
            queue_gas_mixer_transfer(world, site.feeds[0], allowed_batch);
        }
        Stage::Flight(pulse) => {
            if advance_pulse(world, pulse).is_none() {
                stop(world);
            }
        }
        Stage::Running(_) if active_core(world, site).is_some() => {
            for index in 0..2 {
                let site = current(world).unwrap();
                let collector = site.collectors[index];
                let enabled = collector_ready(world, site, index);
                let feed = site.feeds[index + 1];
                enable_source(world, collector, enabled);
                if enabled {
                    queue_gas_mixer_transfer(world, feed, allowed_batch);
                }
            }
        }
        _ => stop(world),
    }
}

fn committed_batch(world: &World, binding: &GasMixerTransfer) -> bool {
    let Some(site) = current(world) else {
        return false;
    };
    last_balance(world)
        .filter(|balance| balance.tick == world.current_tick())
        .and_then(|balance| balance.gas_mixes.get(&binding.mixer))
        .is_some_and(|entry| {
            entry.outlet == binding.outlet
                && entry.inlets == binding.feeds.map(|feed| feed.cell)
                && entry.feeds[0].substance_quanta(&site.fuel_gas) == u128::from(BATCH)
                && entry.feeds[1].substance_quanta(&site.coolant_gas) == u128::from(BATCH)
        })
}

fn finish_batches(world: &mut World) -> Option<()> {
    let tick = world.current_tick();
    let site = current(world)?;
    if site.processed_balance == Some(tick) || last_balance(world)?.tick != tick {
        return None;
    }
    let feeds = site.feeds;
    let grid = site.grid;
    let muzzle = center(site.accelerator.cell);
    let pulse_prototype = Arc::clone(&site.pulse_prototype);
    let collectors = site.collectors;
    let credits = output_credits(site);
    world.resource_mut::<Site>()?.processed_balance = Some(tick);
    if allowed_batch(world, &feeds[0]) && committed_batch(world, &feeds[0]) {
        let pulse = engine_entity(world, &pulse_prototype, grid, muzzle, false)?;
        let site = world.resource_mut::<Site>()?;
        site.stage = Stage::Flight(pulse);
        site.launched_at = Some(tick);
        tracing::info!(
            round = site.round,
            tick = tick.0,
            ?pulse,
            "accelerator pulse launched"
        );
    }
    for (index, collector) in collectors.into_iter().enumerate() {
        if allowed_batch(world, &feeds[index + 1])
            && committed_batch(world, &feeds[index + 1])
            && let Some(source) = world.get_mut::<MeteredPowerSource>(collector.entity)
            && source.try_credit(credits)
        {
            world.dirty::<MeteredPowerSource>(collector.entity);
            world.resource_mut::<Site>()?.charged_batches[index] += 1;
        }
    }
    Some(())
}

fn radiate(world: &mut World) -> Option<()> {
    let tick = world.current_tick();
    let site = current(world)?;
    let core = active_core(world, site)?;
    if !tick.0.checked_sub(site.formed_at?.0)?.is_multiple_of(5) {
        return None;
    }
    let grid = site.grid;
    let size = i32::from(site.size().max(1));
    let recipients = world.query::<(Transform, Vitals)>().into_snapshot();
    for entity in recipients {
        let scope = current(world)?;
        if active_core(world, scope) != Some(core) {
            return None;
        }
        if world.terminating_or_deleted(entity)
            || world.get::<Transform>(entity).and_then(Transform::grid_uid) != Some(grid)
            || !world
                .get::<Vitals>(entity)
                .is_some_and(|vitals| vitals.state() == VitalState::Alive)
            || !within_clear_path(world, core, entity, RADIATION_RANGE)
        {
            continue;
        }
        let mut dose = DamageSpecifier::default();
        dose.set("Radiation", DamageAmount::from_raw(10 * size));
        if matches!(
            apply_damage(world, entity, dose),
            Ok(DamageOutcome::Changed(_))
        ) && let Some(site) = world.resource_mut::<Site>()
        {
            site.doses += 1;
        }
    }
    Some(())
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Control {
    Accelerator,
    Emitter(usize),
    Lamp,
}

fn control(world: &World, actor: EntityUid, target: EntityUid) -> Option<Control> {
    let site = current(world)?;
    if world.get::<Transform>(actor)?.grid_uid() != Some(site.grid)
        || !matches!(active_hand_item(world, actor), Ok(None))
    {
        return None;
    }
    let (mount, key) = if target == site.accelerator.entity {
        (site.accelerator, Control::Accelerator)
    } else if target == site.lamp.entity {
        (site.lamp, Control::Lamp)
    } else {
        let index = site
            .emitters
            .iter()
            .position(|mount| mount.entity == target)?;
        (site.emitters[index], Control::Emitter(index))
    };
    (mounted(world, site, mount) && check_worn_access(world, actor, target)).then_some(key)
}

fn operate(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || !world
            .current_tick()
            .0
            .checked_sub(input.client_tick.0)
            .is_some_and(|age| age <= MAX_INPUT_AGE)
    {
        return None;
    }
    let origin = input.origin?;
    let user = bound_input_owner(world, actor, origin)?.clone();
    let target = world.entity_by_net(input.target?)?;
    let key = control(world, actor, target)?;
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: CONTROL_RANGE,
    };
    check_hand_interaction(world, request).ok()?;
    if bound_input_owner(world, actor, origin) != Some(&user)
        || control(world, actor, target) != Some(key)
    {
        return None;
    }
    check_reach(world, request).ok()?;
    let message = apply(world, target, key)?;
    send_network_event(
        world,
        EventTarget::Player(user),
        INTERACTION_FEEDBACK,
        NeutralValue::str(message),
    );
    Some(())
}

/// Operates an engine part the way `Use` with an empty hand does, for a controller that bound the
/// user itself, such as the engine console window: arms or stops the accelerator, switches an
/// emitter or the proving load. Returns the feedback line, or why nothing happened.
pub fn operate_device(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
) -> Result<&'static str, &'static str> {
    let key = control(world, actor, target).ok_or("refused")?;
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: CONTROL_RANGE,
    };
    check_hand_interaction(world, request).map_err(|_| "too-far")?;
    if control(world, actor, target) != Some(key) {
        return Err("refused");
    }
    check_reach(world, request).map_err(|_| "too-far")?;
    apply(world, target, key).ok_or("refused")
}

/// Whether `target` is a part of this round's engine that `Use` operates.
pub fn is_engine_control(world: &World, target: EntityUid) -> bool {
    current(world).is_some_and(|site| {
        target == site.accelerator.entity
            || target == site.lamp.entity
            || site.emitters.iter().any(|mount| mount.entity == target)
    })
}

/// What a part of the engine is, for a readout.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PartKind {
    Accelerator,
    Chamber,
    WestEmitter,
    EastEmitter,
    LeftCollector,
    RightCollector,
    Storage,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PartReadout {
    pub entity: EntityUid,
    pub kind: PartKind,
    pub mounted: bool,
    pub powered: bool,
    pub on: bool,
}

/// The engine of this round as an observer sees it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct EngineReadout {
    pub grid: EntityUid,
    pub stage: Stage,
    pub field: bool,
    pub parts: Vec<PartReadout>,
    pub batches: u64,
    pub doses: u64,
    /// Emission level 0..=3.
    pub level: u8,
    /// The stage 1..=6 of a running core, 0 without one.
    pub size: u8,
    /// Containment field strength in thousandths of a percent.
    pub field_milli: u32,
    /// Hundredths of a tile from the core to the field, 0 without a core.
    pub distance_centi: u32,
    /// Thousandths of a sievert an hour next to the core.
    pub radiation_msv: u32,
    /// The storage limits now and the most the console may set, in credits a tick:
    /// (charge, discharge, charge cap, discharge cap).
    pub storage_limits: Option<(u64, u64, u64, u64)>,
}

/// Reads the engine of this round, if one is installed.
pub fn readout(world: &World) -> Option<EngineReadout> {
    let site = current(world)?;
    let part = |mount: Mount, kind, powered, on| PartReadout {
        entity: mount.entity,
        kind,
        mounted: mounted(world, site, mount),
        powered,
        on,
    };
    let field = field_ready(world, site);
    let mut parts = vec![
        part(
            site.accelerator,
            PartKind::Accelerator,
            is_load_powered(world, site.accelerator.entity),
            site.stage != Stage::Idle,
        ),
        part(site.chamber, PartKind::Chamber, true, field),
    ];
    for (index, kind) in [PartKind::WestEmitter, PartKind::EastEmitter]
        .into_iter()
        .enumerate()
    {
        let emitter = site.emitters[index];
        parts.push(part(
            emitter,
            kind,
            is_load_powered(world, emitter.entity),
            site.switches[index],
        ));
    }
    for (index, kind) in [PartKind::LeftCollector, PartKind::RightCollector]
        .into_iter()
        .enumerate()
    {
        let collector = site.collectors[index];
        parts.push(part(
            collector,
            kind,
            metered_source_connected(world, collector.entity),
            collector_ready(world, site, index),
        ));
    }
    parts.push(part(site.bank, PartKind::Storage, true, true));
    Some(EngineReadout {
        grid: site.grid,
        stage: site.stage,
        field,
        parts,
        batches: site.charged_batches.iter().sum(),
        doses: site.doses,
        level: site.level,
        size: site.size(),
        field_milli: if field { site.field_milli } else { 0 },
        distance_centi: field_distance_centi(site.size()),
        radiation_msv: radiation_msv(site.size()),
        storage_limits: world.get::<PowerCellMount>(site.bank.entity).map(|mount| {
            let (charge_cap, discharge_cap) = site
                .bank_caps
                .unwrap_or((mount.charge_limit, mount.discharge_limit));
            (
                mount.charge_limit,
                mount.discharge_limit,
                charge_cap,
                discharge_cap,
            )
        }),
    })
}

/// Sets the emission level of both emitters from an accelerator or emitter within reach, with
/// the same access `Use` needs. A higher level feeds the field and the core faster and asks the
/// grid for more power.
pub fn set_level(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
    level: u8,
) -> Result<&'static str, &'static str> {
    if level > MAX_LEVEL {
        return Err("refused");
    }
    let key = control(world, actor, target).ok_or("refused")?;
    if key == Control::Lamp {
        return Err("refused");
    }
    let request = InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: CONTROL_RANGE,
    };
    check_reach(world, request).map_err(|_| "too-far")?;
    let site = current(world).ok_or("refused")?;
    let emitters = site.emitters;
    let round = site.round;
    for (index, emitter) in emitters.into_iter().enumerate() {
        let Some(load) = world.get::<PowerLoad>(emitter.entity).copied() else {
            continue;
        };
        let site = world.resource_mut::<Site>().ok_or("refused")?;
        let base = *site.emitter_base[index].get_or_insert(load.requested);
        let requested = if level == 0 {
            load.minimum
        } else {
            base.saturating_mul(u64::from(level)).max(load.minimum)
        };
        if requested != load.requested {
            world
                .get_mut::<PowerLoad>(emitter.entity)
                .ok_or("refused")?
                .requested = requested;
            world.dirty::<PowerLoad>(emitter.entity);
        }
    }
    world.resource_mut::<Site>().ok_or("refused")?.level = level;
    if level == MAX_LEVEL {
        tracing::warn!(round, ?actor, "engine emission set to the dangerous level");
    } else {
        tracing::info!(round, ?actor, level, "engine emission level set");
    }
    Ok("Emission level set.")
}

/// Sets the charge and discharge limits of the engine storage, in credits a tick, from within
/// reach of the storage and with its access. Each stays within what the storage was built with.
pub fn set_storage_limits(
    world: &mut World,
    actor: EntityUid,
    charge: Option<u64>,
    discharge: Option<u64>,
) -> Result<&'static str, &'static str> {
    let site = current(world).ok_or("refused")?;
    let bank = site.bank;
    if !mounted(world, site, bank) {
        return Err("refused");
    }
    let request = InteractionRequest {
        actor,
        target: bank.entity,
        kind: InteractionKind::Hand,
        range: CONTROL_RANGE,
    };
    check_reach(world, request).map_err(|_| "too-far")?;
    // The storage takes the engine's own lock: the access the accelerator asks for.
    let lock = site.accelerator.entity;
    if !matches!(active_hand_item(world, actor), Ok(None)) || !check_worn_access(world, actor, lock)
    {
        return Err("no-access");
    }
    let mount = *world.get::<PowerCellMount>(bank.entity).ok_or("refused")?;
    let site = world.resource_mut::<Site>().ok_or("refused")?;
    let (charge_cap, discharge_cap) = *site
        .bank_caps
        .get_or_insert((mount.charge_limit, mount.discharge_limit));
    let mount = world
        .get_mut::<PowerCellMount>(bank.entity)
        .ok_or("refused")?;
    if let Some(charge) = charge {
        mount.charge_limit = charge.min(charge_cap);
    }
    if let Some(discharge) = discharge {
        mount.discharge_limit = discharge.min(discharge_cap);
    }
    world.dirty::<PowerCellMount>(bank.entity);
    Ok("Storage limits set.")
}

fn apply(world: &mut World, target: EntityUid, key: Control) -> Option<&'static str> {
    let site = current(world)?;
    Some(match key {
        Control::Emitter(index) => {
            let on = !site.switches[index];
            if on && !is_load_powered(world, target) {
                return None;
            }
            world.resource_mut::<Site>()?.switches[index] = on;
            if !on {
                open_field(world);
            }
            if on {
                "Containment emitter enabled."
            } else {
                "Containment emitter disabled."
            }
        }
        Control::Accelerator if site.stage == Stage::Idle => {
            if !accelerator_ready(world, site) {
                return None;
            }
            world.resource_mut::<Site>()?.stage = Stage::Armed;
            "Accelerator armed."
        }
        Control::Accelerator => {
            stop(world);
            "Engine stopped."
        }
        Control::Lamp => {
            let load = world.get_mut::<PowerLoad>(target)?;
            let on = load.requested == 0;
            load.requested = u64::from(on);
            load.minimum = load.requested;
            world.dirty::<PowerLoad>(target);
            if on {
                "Reserve proving load enabled."
            } else {
                "Reserve proving load disabled."
            }
        }
    })
}

struct EngineControls;

impl System for EngineControls {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = operate(world, actor, input);
        });
        init.subscribe_broadcast::<RoundEnded, _>(|world, event| {
            if world
                .resource::<Site>()
                .is_some_and(|site| site.round == event.summary.round)
            {
                open_field(world);
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Site>()
                .is_some_and(|site| site.round == event.round)
                && let Some(site) = world.remove_resource::<Site>()
            {
                let [left, right] = site.feeds[0].feeds.map(|feed| feed.cell);
                for cell in [left, right]
                    .into_iter()
                    .chain(site.feeds.into_iter().map(|feed| feed.outlet))
                {
                    let _ = remove_cell(world, cell);
                }
            }
        });
    }
}

struct EngineCommit;

impl System for EngineCommit {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        updates_after_environment(init);
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let _ = finish_batches(world);
        let _ = radiate(world);
    }
}

/// Registers the optional apparatus and its input and environment handlers.
pub fn register(ctx: &mut RegisterContext<'_>) {
    layout::register(ctx);
    ctx.system(EngineControls).system(EngineCommit).tick_phase(
        TickPhase::Input,
        "power.contained_engine",
        prepare_tick,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_core_settles_at_twice_the_emission_level_and_shrinks_without_it() {
        let settle = |level: u8| {
            let mut mass = 0;
            for _ in 0..50_000 {
                mass = mass_step(mass, level, 2);
            }
            stage_of(mass)
        };
        assert_eq!(settle(1), 2);
        assert_eq!(settle(2), 4);
        assert_eq!(settle(3), MAX_STAGE);
        let mut mass = STAGE_MASS[3];
        for _ in 0..50_000 {
            mass = mass_step(mass, 0, 2);
        }
        assert_eq!(stage_of(mass), 1, "without emission the core shrinks back");
        assert_eq!(stage_of(0), 1);
    }

    #[test]
    fn the_field_needs_emission_to_hold_a_growing_core() {
        assert_eq!(field_step(FIELD_START, 1, 2, 2), FIELD_START + 80 - 50);
        assert_eq!(field_step(FIELD_FULL, 3, 2, 6), FIELD_FULL);
        let mut field = FIELD_FULL;
        let mut ticks = 0;
        while field > 0 {
            field = field_step(field, 0, 2, 2);
            ticks += 1;
        }
        assert_eq!(ticks, FIELD_FULL.div_ceil(50));
        assert_eq!(
            field_step(10, 1, 0, 1),
            0,
            "no firing emitter feeds nothing"
        );
    }

    #[test]
    fn distance_and_radiation_follow_the_stage() {
        assert_eq!(field_distance_centi(2), 300);
        assert_eq!(field_distance_centi(6), 100);
        assert_eq!(field_distance_centi(0), 0);
        assert_eq!(radiation_msv(2), 1800);
        assert_eq!(radiation_msv(0), 0);
    }
}
