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

use crate::{MeteredPowerSource, PowerLoad, is_load_powered, metered_source_connected};

const MAX_INPUT_AGE: u32 = 90;
const BATCH: u64 = crucible_environment::QUANTA_PER_UNIT;
const RADIATION_RANGE: f32 = 2.5;
const EMITTER_RANGE: f32 = 2.1;
const ACCELERATOR_RANGE: f32 = 4.0;
const PULSE_STEP: f32 = 0.25;
const PULSE_LIFETIME: u32 = 24;
const CONTROL_RANGE: f32 = 1.5;
const OUTPUT_CREDITS: u64 = 4;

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
}

impl Site {
    /// Returns the installed chamber mount for observation.
    pub fn chamber(&self) -> Mount {
        self.chamber
    }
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
            .is_some_and(|source| source.capacity() - source.reserve() >= OUTPUT_CREDITS)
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
        world.resource_mut::<Site>().unwrap().field = field;
    }
    let Some(site) = current(world) else {
        return;
    };
    if !field_ready(world, site) {
        open_field(world);
        return;
    }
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
            && source.try_credit(OUTPUT_CREDITS)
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
        dose.set("Radiation", DamageAmount::from_raw(10));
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
    let site = current(world)?;
    let message = match key {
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
    };
    send_network_event(
        world,
        EventTarget::Player(user),
        INTERACTION_FEEDBACK,
        NeutralValue::str(message),
    );
    Some(())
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
