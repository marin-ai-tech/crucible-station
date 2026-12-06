use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU32;

use crucible_damage::Damageable;
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext, SpawnExt};
use crucible_interaction::{
    DoAfterFinished, DoAfterId, DoAfterOutcome, Hands, InteractionKind, InteractionRequest,
    active_hand_item, check_hand_interaction, check_reach, start_do_after,
};
use crucible_items::{EquipmentLocation, equipment_location, equipped_item, move_to_slot};
use crucible_loop::{
    CurrentRoundPhase, ObjectiveOutcome, RoundPhase, RoundRestartCleanup, SimTime, TickPhase,
};
use crucible_map::{
    Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, set_parent_with, spawn_at,
};
use crucible_power_grid::{
    FixedPowerSource, PowerCable, Side, VoltageLayer, is_load_powered_with_fixed_feeder,
};
use crucible_replication::{ButtonState, InputCommandReceived};
use crucible_roles::{AdmissionContext, Mind, RoleSpawnPoint, SpawnKind, is_authoritative};
use crucible_rounds::{
    RoundObjectiveProvider, active_preset, register_completion, register_objective_provider,
};
use crucible_vitals::{VitalState, Vitals};

pub(crate) const PRESET: &str = "StationGrandXenoborgs";
pub(crate) const ROLE_SLOTS: &str = "StationGrandXenoborgRoles";
const COLLECTOR: &str = "XenoborgCollector";
const CHASSIS: &str = "CrucibleXenoborgCollectorBody";
const CORE: &str = "CrucibleXenoborgMothershipCore";
const FEEDER: &str = "CrucibleXenoborgAuxiliaryFeeder";
const CHASSIS_BERTH: Vector2i = Vector2i::new(14, 28);
const CORE_CELL: Vector2i = Vector2i::new(3, 2);
const BRAIN: &str = "CrucibleXenoborgBrain";
const SLOTS: [&str; 3] = ["brain-a", "brain-b", "brain-c"];
const RANGE: f32 = 1.5;
const CORE_BREAK_DAMAGE: i32 = 10_000;
const XENOBORGS_WIN: &str = "Grand Xenoborgs: the mothership received three crew brains.";
const CREW_WINS: &str = "Grand Xenoborgs: the crew destroyed the mothership core.";

struct MothershipIntake;
impl Component for MothershipIntake {}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Donor {
    round: u32,
    mind: EntityUid,
    body: EntityUid,
}

#[derive(Clone, Copy)]
struct Extraction {
    action: DoAfterId,
    origin: Origin,
    donor: Donor,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CoreBinding {
    round: u32,
    core: EntityUid,
    grid: EntityUid,
    feeder: EntityUid,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Winner {
    Xenoborgs,
    Crew,
}

#[derive(Default)]
struct Custody {
    pending: BTreeMap<EntityUid, Extraction>,
    originals: BTreeMap<EntityUid, (Donor, EntityUid)>,
    delivered: BTreeSet<EntityUid>,
    core: Option<CoreBinding>,
    winner: Option<Winner>,
}

pub(crate) fn is_collector_body(world: &World, body: EntityUid) -> bool {
    world.entity_meta(body).and_then(|meta| meta.prototype()) == Some(CHASSIS)
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

fn install_with_ship(
    world: &mut World,
    station: EntityUid,
    round: u32,
    mothership: &str,
) -> Result<(), String> {
    if world
        .resource::<Custody>()
        .ok_or("xenoborg custody system unavailable")?
        .core
        .is_some()
    {
        return Err("another mothership intake is already bound".into());
    }
    if get_tile(world, station, CHASSIS_BERTH).is_none_or(|tile| tile.is_empty()) {
        return Err("collector chassis requires a supported starting deck".into());
    }
    let mut created = Vec::new();
    let (ship, loaded) = ship::install(world, &mut created, station, round, mothership)?;
    let grid = ship.transport.grid();
    let result = (|| {
        let cell = CORE_CELL;
        if get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err("mothership core requires an empty deck terminal".into());
        }
        let core =
            mount(world, &mut created, grid, CORE, center(cell), true)?;
        let feeder =
            mount(world, &mut created, grid, FEEDER, center(cell), true)?;
        let cable = spawn_at(world, grid, center(cell)).map_err(|error| error.to_string())?;
        created.push(cable);
        anchor(world, cable).map_err(|error| error.to_string())?;
        world
            .add_component(
                cable,
                PowerCable {
                    layer: VoltageLayer::Low,
                    // The feeder and load share this terminal. The open end reaches no other cable.
                    connections: [Side::East].into_iter().collect(),
                    intact: true,
                },
            )
            .map_err(|error| error.to_string())?;
        world
            .add_component(
                feeder,
                FixedPowerSource {
                    layer: VoltageLayer::Low,
                    available: 1,
                },
            )
            .map_err(|error| error.to_string())?;
        for kind in [SpawnKind::RoundStart, SpawnKind::LateJoin] {
            let berth = spawn_at(world, station, center(CHASSIS_BERTH))
                .map_err(|error| error.to_string())?;
            created.push(berth);
            world
                .add_component(
                    berth,
                    RoleSpawnPoint::new(
                        HUB_KEY,
                        kind,
                        Some(COLLECTOR.into()),
                    ),
                )
                .map_err(|error| error.to_string())?;
        }
        let workshop = workshop::install(world, &mut created, grid, round)?;
        register_completion(world, round, completion)?;
        register_objective_provider(world, round, "station.xenoborgs", Results)?;
        Ok::<_, String>((
            CoreBinding {
                round,
                core,
                grid,
                feeder,
            },
            workshop,
        ))
    })();
    match result {
        Ok((binding, workshop)) => {
            world.insert_resource(ship);
            world.insert_resource(workshop);
            world
                .resource_mut::<Custody>()
                .expect("checked custody system")
                .core = Some(binding);
            Ok(())
        }
        Err(error) => {
            for entity in created.into_iter().rev() {
                world.delete(entity);
            }
            ship::discard(world, ship, loaded);
            Err(error)
        }
    }
}

fn current(world: &World, phase: RoundPhase) -> Option<&Custody> {
    let round = world.resource::<CurrentRoundPhase>()?;
    let custody = world.resource::<Custody>()?;
    (round.phase == phase
        && active_preset(world) == Some(PRESET)
        && custody.core?.round == round.round)
        .then_some(custody)
}

fn core_destroyed(world: &World, core: EntityUid) -> bool {
    world.terminating_or_deleted(core)
        || world
            .get::<Damageable>(core)
            .is_some_and(|damage| damage.total().raw() >= CORE_BREAK_DAMAGE)
}

fn powered_core(world: &World, round: u32) -> bool {
    current(world, RoundPhase::InRound).is_some_and(|custody| {
        custody.winner.is_none()
            && custody.core.is_some_and(|binding| {
                binding.round == round
                    && !core_destroyed(world, binding.core)
                    && is_load_powered_with_fixed_feeder(world, binding.core, binding.feeder)
            })
    })
}

fn evaluate_core(world: &mut World, _: f32) {
    let Some(custody) = current(world, RoundPhase::InRound) else {
        return;
    };
    if custody.winner.is_none()
        && custody
            .core
            .is_some_and(|binding| core_destroyed(world, binding.core))
    {
        world.resource_mut::<Custody>().unwrap().winner = Some(Winner::Crew);
    }
}

fn completion(world: &World) -> Option<&'static str> {
    match current(world, RoundPhase::InRound)?.winner? {
        Winner::Xenoborgs => Some(XENOBORGS_WIN),
        Winner::Crew => Some(CREW_WINS),
    }
}

struct Results;

impl RoundObjectiveProvider for Results {
    fn objectives(&self, world: &World) -> Vec<ObjectiveOutcome> {
        let Some(custody) = current(world, RoundPhase::PostRound) else {
            return Vec::new();
        };
        [
            (
                Winner::Xenoborgs,
                "station.xenoborgs.quota",
                "Deliver three original crew brains to the mothership core.",
            ),
            (
                Winner::Crew,
                "station.xenoborgs.destroy_core",
                "Destroy the mothership core.",
            ),
        ]
        .into_iter()
        .map(|(side, objective, description)| ObjectiveOutcome {
            player: None,
            objective: objective.into(),
            completed: custody.winner == Some(side),
            private_role_name: None,
            description: Some(description.into()),
        })
        .collect()
    }
}

fn collector(world: &World, actor: EntityUid, origin: Origin) -> Option<u32> {
    if current(world, RoundPhase::InRound)?.winner.is_some() {
        return None;
    }
    let phase = world.resource::<CurrentRoundPhase>()?;
    if phase.phase != RoundPhase::InRound || active_preset(world) != Some(PRESET) {
        return None;
    }
    let user = bound_owner(world, actor, origin)?;
    let context = AdmissionContext::capture(world, user, origin.0).ok()?;
    if context.round != phase.round
        || !is_collector_body(world, actor)
        || !is_authoritative(world, &context, actor)
        || world.get::<Vitals>(actor)?.state() != VitalState::Alive
    {
        return None;
    }
    world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .any(|uid| {
            !world.terminating_or_deleted(uid)
                && world.get::<Mind>(uid).is_some_and(|mind| {
                    mind.user() == user
                        && mind.body() == actor
                        && mind.round() == phase.round
                        && mind.public_role() == Some(COLLECTOR)
                })
        })
        .then_some(phase.round)
}

fn donor(world: &World, actor: EntityUid, body: EntityUid, round: u32) -> Option<Donor> {
    let pose = world.get::<Transform>(actor)?;
    let grid = pose.grid_uid()?;
    let hub = pose.map_uid()?;
    if actor == body
        || world.terminating_or_deleted(body)
        || world.get::<Transform>(body)?.grid_uid() != Some(grid)
        || world.get::<Vitals>(body)?.state() != VitalState::Dead
    {
        return None;
    }
    world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .find_map(|uid| {
            let mind = world.get::<Mind>(uid)?;
            (!world.terminating_or_deleted(uid)
                && mind.round() == round
                && mind.body() == body
                && mind.hub() == hub
                && mind.public_role().is_some_and(|role| role != COLLECTOR))
            .then_some(Donor {
                round,
                mind: uid,
                body,
            })
        })
}

fn request(actor: EntityUid, target: EntityUid) -> InteractionRequest {
    InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Hand,
        range: RANGE,
    }
}

fn begin(
    world: &mut World,
    actor: EntityUid,
    target: EntityUid,
    origin: Origin,
    round: u32,
) -> Option<()> {
    let original = donor(world, actor, target, round)?;
    check_hand_interaction(world, request(actor, target)).ok()?;
    if collector(world, actor, origin) != Some(round)
        || donor(world, actor, target, round) != Some(original)
    {
        return None;
    }
    let state = world.resource::<Custody>()?;
    if active_hand_item(world, actor) != Ok(None)
        || state.pending.contains_key(&actor)
        || state.originals.contains_key(&original.mind)
        || state
            .pending
            .values()
            .any(|pending| pending.donor == original)
    {
        return None;
    }
    let rate = world.resource::<SimTime>().map_or(30, SimTime::tick_rate);
    let duration = NonZeroU32::new(rate.checked_mul(3)?)?;
    let action = start_do_after(world, request(actor, target), duration, 0.2).ok()?;
    world.resource_mut::<Custody>()?.pending.insert(
        actor,
        Extraction {
            action,
            origin,
            donor: original,
        },
    );
    Some(())
}

fn finish(world: &mut World, event: &DoAfterFinished) -> Option<()> {
    let actor = event.request.actor;
    let state = world.resource_mut::<Custody>()?;
    if state.pending.get(&actor)?.action != event.id {
        return None;
    }
    let pending = state.pending.remove(&actor)?;
    let original = pending.donor;
    if event.outcome != DoAfterOutcome::Completed
        || event.request.target != original.body
        || collector(world, actor, pending.origin) != Some(original.round)
        || donor(world, actor, original.body, original.round) != Some(original)
        || active_hand_item(world, actor) != Ok(None)
        || check_reach(world, event.request).is_err()
        || world
            .resource::<Custody>()?
            .originals
            .contains_key(&original.mind)
    {
        return None;
    }
    let slot = world.get::<Hands>(actor)?.active_slot().to_owned();
    let brain = world.spawn_prototype(BRAIN).ok()?;
    if set_parent_with(world, brain, actor, Vec2::ZERO, 0.0).is_err()
        || move_to_slot(world, brain, None, actor, &slot).is_err()
    {
        world.delete(brain);
        return None;
    }
    world
        .resource_mut::<Custody>()?
        .originals
        .insert(original.mind, (original, brain));
    world.dirty::<Hands>(actor);
    Some(())
}

#[derive(PartialEq, Eq)]
struct Deposit {
    item: EntityUid,
    from: EquipmentLocation,
    slot: &'static str,
}

fn deposit_plan(
    world: &World,
    actor: EntityUid,
    core: EntityUid,
    origin: Origin,
) -> Option<Deposit> {
    let round = collector(world, actor, origin)?;
    let pose = world.get::<Transform>(core)?;
    let grid = pose.grid_uid()?;
    let state = world.resource::<Custody>()?;
    let bound = state.core?;
    if world.terminating_or_deleted(core)
        || !world.has::<MothershipIntake>(core)
        || bound.round != round
        || bound.core != core
        || bound.grid != grid
        || !pose.anchored()
        || pose.parent() != Some(grid)
        || world.get::<Transform>(actor)?.grid_uid() != Some(grid)
        || !powered_core(world, round)
        || check_reach(world, request(actor, core)).is_err()
    {
        return None;
    }
    let item = active_hand_item(world, actor).ok()??;
    let from = equipment_location(world, item)?.clone();
    if from.owner != actor
        || world.get::<Transform>(item)?.parent() != Some(actor)
        || state.delivered.contains(&item)
        || !state
            .originals
            .values()
            .any(|(donor, uid)| *uid == item && donor.round == round)
    {
        return None;
    }
    let slot = SLOTS
        .into_iter()
        .find(|slot| equipped_item(world, core, slot).is_none())?;
    Some(Deposit { item, from, slot })
}

fn deposit(world: &mut World, actor: EntityUid, core: EntityUid, origin: Origin) -> Option<()> {
    let plan = deposit_plan(world, actor, core, origin)?;
    check_hand_interaction(
        world,
        InteractionRequest {
            actor,
            target: core,
            kind: InteractionKind::Using { used: plan.item },
            range: RANGE,
        },
    )
    .ok()?;
    if deposit_plan(world, actor, core, origin)? != plan {
        return None;
    }
    move_to_slot(world, plan.item, Some(&plan.from), core, plan.slot).ok()?;
    if let Err(error) = set_parent_with(world, plan.item, core, Vec2::ZERO, 0.0) {
        let destination = EquipmentLocation {
            owner: core,
            slot: plan.slot.into(),
        };
        if let Err(rollback) =
            move_to_slot(world, plan.item, Some(&destination), actor, &plan.from.slot)
        {
            tracing::error!(?core, item = ?plan.item, ?rollback, "mothership intake rollback failed");
        }
        tracing::warn!(?core, item = ?plan.item, %error, "mothership intake placement failed");
        return None;
    }
    world.dirty::<Hands>(actor);
    let state = world.resource_mut::<Custody>().expect("authorized intake");
    state.delivered.insert(plan.item);
    if state.delivered.len() == SLOTS.len() {
        state.winner = Some(Winner::Xenoborgs);
    }
    Some(())
}

struct IntakeSystem;
impl System for IntakeSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.insert_resource(Custody::default());
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() != "Use"
                || input.state != ButtonState::Down
                || !device_use_tick_is_current(world.current_tick(), input.client_tick)
            {
                return;
            }
            let Some((origin, target)) = input
                .origin
                .zip(input.target.and_then(|net| world.entity_by_net(net)))
            else {
                return;
            };
            if world.has::<MothershipIntake>(target) {
                deposit(world, actor, target, origin);
            } else if workshop::is_control(world, target) {
                workshop::use_control(world, actor, target, origin);
            } else if world.has::<Vitals>(target) {
                if let Some(round) = collector(world, actor, origin) {
                    begin(world, actor, target, origin, round);
                }
            } else {
                ship::use_control(world, request(actor, target), origin);
            }
        });
        init.subscribe_broadcast::<DoAfterFinished, _>(|world, event| {
            finish(world, event);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if let Some(state) = world.resource_mut::<Custody>()
                && state
                    .core
                    .is_some_and(|binding| binding.round == event.round)
            {
                *state = Custody::default();
                world.remove_resource::<ship::Ship>();
                world.remove_resource::<workshop::Workshop>();
            }
        });
    }
}

pub(crate) fn register_component(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<MothershipIntake>::new("CrucibleXenoborgIntake")
            .from_prototype(|_| Ok(MothershipIntake)),
    );
}

pub(crate) fn register_systems(ctx: &mut RegisterContext<'_>) {
    ctx.system(IntakeSystem)
    .tick_phase(
        TickPhase::Input,
        "station.xenoborg_workshop",
        workshop::sync_power,
    )
    .tick_phase(
        TickPhase::PostPhysics,
        "station.xenoborg_core",
        evaluate_core,
    )
    .tick_phase(
        TickPhase::PostPhysics,
        "station.xenoborg_ship",
        ship::progress,
    );
}
