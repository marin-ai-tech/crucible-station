//! An opt-in Grand kitchen hook and one original game ingredient.

use std::num::NonZeroU32;

use crucible_access::check_worn_access;
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext, SpawnExt};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, DoAfterFinished, DoAfterId, DoAfterInterruption, DoAfterOutcome,
    DoAfterProgress, Hands, InteractionKind, InteractionRequest, active_hand_item, cancel_do_after,
    check_actor_action, check_hand_interaction, check_reach, start_do_after,
};
use crucible_items::{
    EquipmentLocation, Item, ItemLocation, Stack, StackWithdrawal, consume_stacks,
    equipment_location, equipped_item, item_location, move_to_slot,
};
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundRestartCleanup};
use crucible_map::{
    TileDefinitions, Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, set_parent_with,
};
use crucible_players::PlayerDetached;
use crucible_replication::{ButtonState, InputCommandReceived};
use crucible_roles::{AdmissionContext, bound_input_owner, character_info};

use super::station_device_input::Origin;

pub(crate) const CHEF: &str = "Chef";
pub(crate) const HOOK: &str = "CrucibleGrandButcheryHook";
pub(crate) const SUBJECT: &str = "CrucibleLumenGrazerCarcass";
pub(crate) const STACK_KIND: &str = "GrandLumenGrazerCarcass";
pub(crate) const OUTPUT: &str = "CrucibleLumenGrazerPortion";
pub(crate) const SLOT: &str = "socket";
const CELLS: Cells = Cells {
    hook: Vector2i::new(68, 55),
    input: Vector2i::new(67, 55),
    output: Vector2i::new(68, 56),
};
const MOUNT: Vec2 = Vec2::new(0.25, 0.0);
const RANGE: f32 = 1.5;
pub(crate) const DURATION: NonZeroU32 = NonZeroU32::new(24).unwrap();
const MOVEMENT_LIMIT: f32 = 0.2;

/// Kitchen floor cells of one hook.
#[derive(Clone, Copy)]
pub(crate) struct Cells {
    pub(crate) hook: Vector2i,
    pub(crate) input: Vector2i,
    pub(crate) output: Vector2i,
}

#[derive(Default)]
pub(crate) struct Butcherable;
impl Component for Butcherable {}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ButcheryReceipt {
    pub actor: EntityUid,
    pub hook: EntityUid,
    pub input: EntityUid,
    pub input_identity: u64,
    pub round: u32,
    pub tick: Tick,
}

#[derive(Default)]
struct Portion(Option<ButcheryReceipt>);
impl Component for Portion {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Subject {
    pub(crate) entity: EntityUid,
    pub(crate) slot: EquipmentLocation,
    pub(crate) identity: u64,
    pub(crate) revision: u64,
    prototype_revision: u32,
}

#[derive(Clone, PartialEq)]
pub(crate) struct Work {
    origin: Origin,
    request: InteractionRequest,
    subject: Subject,
    // An empty ID reserves the hook during start or completion callbacks.
    pub(crate) id: Option<DoAfterId>,
}

pub(crate) struct Hook {
    pub(crate) grid: EntityUid,
    pub(crate) cells: Cells,
    round: u32,
    teleport_count: u32,
    prototype_revision: u32,
    pub(crate) work: Option<Work>,
}

impl Component for Hook {}

pub fn grand_butchery_receipt(world: &World, portion: EntityUid) -> Option<ButcheryReceipt> {
    world.get::<Portion>(portion)?.0
}

pub(crate) fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    install_at(world, grid, round, CELLS)
}

pub(crate) fn install_at(
    world: &mut World,
    grid: EntityUid,
    round: u32,
    cells: Cells,
) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand hook needs FloorSteel")?;
    for cell in [cells.hook, cells.input, cells.output] {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!(
                "Grand hook fixture needs a free floor cell at {cell:?}"
            ));
        }
    }
    let mut placed = Vec::with_capacity(2);
    let result = (|| {
        for (prototype, cell) in [(HOOK, cells.hook), (SUBJECT, cells.input)] {
            let entity = world
                .spawn_prototype(prototype)
                .map_err(|error| error.to_string())?;
            placed.push(entity);
            set_parent_with(world, entity, grid, center(cell), 0.0)
                .map_err(|error| error.to_string())?;
        }
        let hook = placed[0];
        anchor(world, hook).map_err(|error| error.to_string())?;
        let pose = world
            .get::<Transform>(hook)
            .ok_or("Grand hook has no transform")?;
        let meta = world
            .entity_meta(hook)
            .ok_or("Grand hook has no identity")?;
        let hook_data = Hook {
            grid,
            cells,
            round,
            teleport_count: pose.teleport_count(),
            prototype_revision: meta.prototype_revision(),
            work: None,
        };
        world
            .add_component(hook, hook_data)
            .map_err(|error| error.to_string())?;
        Ok(())
    })();
    if result.is_err() {
        for entity in placed {
            world.delete(entity);
        }
    }
    result
}

pub(crate) fn live_hook(world: &World, entity: EntityUid) -> Option<&Hook> {
    let hook = world.get::<Hook>(entity)?;
    let phase = world.resource::<CurrentRoundPhase>()?;
    let pose = world.get::<Transform>(entity)?;
    let meta = world.entity_meta(entity)?;
    (phase.phase == RoundPhase::InRound
        && phase.round == hook.round
        && !world.terminating_or_deleted(entity)
        && !world.terminating_or_deleted(hook.grid)
        && meta.prototype() == Some(HOOK)
        && meta.prototype_revision() == hook.prototype_revision
        && pose.anchored()
        && pose.parent() == Some(hook.grid)
        && pose.local_position() == center(hook.cells.hook)
        && pose.teleport_count() == hook.teleport_count)
        .then_some(hook)
}

fn chef_can_use(world: &World, actor: EntityUid, hook: EntityUid, origin: Origin) -> bool {
    let Some(site) = live_hook(world, hook) else {
        return false;
    };
    let Some(user) = bound_input_owner(world, actor, origin) else {
        return false;
    };
    (world.get::<Transform>(actor).and_then(Transform::grid_uid) == Some(site.grid))
        && check_worn_access(world, actor, hook)
        && AdmissionContext::capture(world, user, origin.0).is_ok_and(|context| {
            character_info(world, &context, actor)
                .is_ok_and(|info| info.job.as_deref() == Some(CHEF))
        })
}

fn subject(
    world: &World,
    entity: EntityUid,
    owner: EntityUid,
    slot: &str,
    at: Vec2,
) -> Option<Subject> {
    let data = world.get::<Item>(entity)?;
    let position = world.get::<Transform>(entity)?;
    let meta = world.entity_meta(entity)?;
    let equipment = equipment_location(world, entity)?;
    (!world.terminating_or_deleted(entity)
        && meta.prototype() == Some(SUBJECT)
        && world.has::<Butcherable>(entity)
        && world
            .get::<Stack>(entity)
            .is_some_and(|stack| stack.kind() == STACK_KIND && stack.count() == 1)
        && equipment.owner == owner
        && equipment.slot == slot
        && equipped_item(world, owner, slot) == Some(entity)
        && position.parent() == Some(owner)
        && !position.anchored()
        && position.local_position() == at)
        .then(|| Subject {
            entity,
            slot: equipment.clone(),
            identity: data.identity(),
            revision: data.location_revision(),
            prototype_revision: meta.prototype_revision(),
        })
}

pub(crate) fn mounted(world: &World, hook: EntityUid) -> Option<Subject> {
    subject(world, equipped_item(world, hook, SLOT)?, hook, SLOT, MOUNT)
}

fn move_subject(
    world: &mut World,
    source: &Subject,
    owner: EntityUid,
    slot: &str,
    at: Vec2,
) -> Option<()> {
    move_to_slot(world, source.entity, Some(&source.slot), owner, slot).ok()?;
    if set_parent_with(world, source.entity, owner, at, 0.0).is_err() {
        let destination = EquipmentLocation {
            owner,
            slot: slot.into(),
        };
        let _ = move_to_slot(
            world,
            source.entity,
            Some(&destination),
            source.slot.owner,
            &source.slot.slot,
        );
        return None;
    }
    world.dirty::<Hands>(if slot == SLOT {
        source.slot.owner
    } else {
        owner
    });
    Some(())
}

fn hang(
    world: &mut World,
    actor: EntityUid,
    hook: EntityUid,
    item: EntityUid,
    origin: Origin,
) -> Option<()> {
    let slot = world.get::<Hands>(actor)?.active_slot().to_owned();
    let source = subject(world, item, actor, &slot, Vec2::ZERO)?;
    let request = InteractionRequest {
        actor,
        target: hook,
        kind: InteractionKind::Using { used: item },
        range: RANGE,
    };
    check_hand_interaction(world, request).ok()?;
    if !chef_can_use(world, actor, hook, origin)
        || live_hook(world, hook)?.work.is_some()
        || active_hand_item(world, actor) != Ok(Some(item))
        || subject(world, item, actor, &slot, Vec2::ZERO).as_ref() != Some(&source)
    {
        return None;
    }
    move_subject(world, &source, hook, SLOT, MOUNT)
}

fn detach(
    world: &mut World,
    actor: EntityUid,
    hook: EntityUid,
    item: EntityUid,
    origin: Origin,
) -> Option<()> {
    let source = mounted(world, hook).filter(|source| source.entity == item)?;
    let hand = world.get::<Hands>(actor)?.active_slot().to_owned();
    let request = InteractionRequest {
        actor,
        target: item,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    check_hand_interaction(world, request).ok()?;
    if !chef_can_use(world, actor, hook, origin)
        || mounted(world, hook).as_ref() != Some(&source)
        || world.get::<Hands>(actor)?.active_slot() != hand
        || live_hook(world, hook)?
            .work
            .as_ref()
            .is_some_and(|work| work.id.is_none())
    {
        return None;
    }
    move_subject(world, &source, actor, &hand, Vec2::ZERO)?;
    clear_work(world, hook);
    Some(())
}

fn clear_work(world: &mut World, entity: EntityUid) {
    if let Some(work) = world
        .get_mut::<Hook>(entity)
        .and_then(|hook| hook.work.take())
        && let Some(id) = work.id
    {
        cancel_do_after(world, work.request.actor, id);
    }
}

fn output_available(world: &World, hook: &Hook, prepared: Option<EntityUid>) -> bool {
    let (grid, cell) = (hook.grid, hook.cells.output);
    get_tile(world, grid, cell).is_some_and(|tile| !tile.is_empty())
        && !entities_on_tile(world, grid, cell)
            .into_iter()
            .any(|entity| Some(entity) != prepared && world.has::<Item>(entity))
}

impl Work {
    fn reserved(&self, world: &World) -> bool {
        world
            .get::<Hook>(self.request.target)
            .and_then(|hook| hook.work.as_ref())
            == Some(self)
    }

    fn ready(&self, world: &World, prepared: Option<EntityUid>) -> bool {
        let InteractionRequest { actor, target, .. } = self.request;
        chef_can_use(world, actor, target, self.origin)
            && active_hand_item(world, actor) == Ok(None)
            && check_reach(world, self.request).is_ok()
            && mounted(world, target).as_ref() == Some(&self.subject)
            && live_hook(world, target).is_some_and(|hook| output_available(world, hook, prepared))
    }

    fn commit(&self, world: &mut World) -> Option<()> {
        let InteractionRequest { actor, target, .. } = self.request;
        check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Finish).ok()?;
        if !self.ready(world, None) || !self.reserved(world) {
            return None;
        }
        let hook = live_hook(world, target)?;
        let (grid, round, output) = (hook.grid, hook.round, center(hook.cells.output));
        let portion = world.spawn_prototype(OUTPUT).ok()?;
        let result = (|| {
            set_parent_with(world, portion, grid, output, 0.0).ok()?;
            if !self.ready(world, Some(portion))
                || !self.reserved(world)
                || world.terminating_or_deleted(portion)
                || item_location(world, portion).is_some()
                || !world.get::<Transform>(portion).is_some_and(|pose| {
                    pose.parent() == Some(grid) && pose.local_position() == output
                })
                || world
                    .get::<Portion>(portion)
                    .is_none_or(|receipt| receipt.0.is_some())
            {
                return None;
            }
            let input = &self.subject;
            consume_stacks(
                world,
                &[StackWithdrawal {
                    source: input.entity,
                    location: &ItemLocation::Equipment(input.slot.clone()),
                    location_revision: input.revision,
                    kind: STACK_KIND,
                    amount: NonZeroU32::MIN,
                }],
            )
            .ok()?;
            let tick = world.current_tick();
            world
                .get_mut::<Portion>(portion)
                .expect("prepared portion was checked")
                .0 = Some(ButcheryReceipt {
                actor,
                hook: target,
                input: input.entity,
                input_identity: input.identity,
                round,
                tick,
            });
            world.queue_delete(input.entity);
            Some(())
        })();
        if result.is_none() {
            world.delete(portion);
        }
        result
    }
}

fn begin(world: &mut World, actor: EntityUid, hook: EntityUid, origin: Origin) -> Option<()> {
    let request = InteractionRequest {
        actor,
        target: hook,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    let work = Work {
        origin,
        request,
        subject: mounted(world, hook)?,
        id: None,
    };
    if live_hook(world, hook)?.work.is_some() || !work.ready(world, None) {
        return None;
    }
    world.get_mut::<Hook>(hook)?.work = Some(work.clone());
    let started = check_hand_interaction(world, request)
        .ok()
        .filter(|_| work.ready(world, None) && work.reserved(world))
        .and_then(|()| start_do_after(world, request, DURATION, MOVEMENT_LIMIT).ok());
    match started {
        Some(id) if work.ready(world, None) && work.reserved(world) => {
            world.get_mut::<Hook>(hook)?.work.as_mut()?.id = Some(id);
            Some(())
        }
        other => {
            if let Some(id) = other {
                cancel_do_after(world, actor, id);
            }
            if work.reserved(world) {
                clear_work(world, hook);
            }
            None
        }
    }
}

fn finish(world: &mut World, event: &DoAfterFinished) -> Option<()> {
    let InteractionRequest { actor, target, .. } = event.request;
    let progress = world.get::<DoAfterProgress>(actor)?;
    if progress.id != event.id
        || progress.request != event.request
        || progress.outcome != Some((event.tick, event.outcome))
    {
        return None;
    }
    let work = world.get_mut::<Hook>(target)?.work.as_mut()?;
    if work.id != Some(event.id) || work.request != event.request {
        return None;
    }
    work.id = None;
    let work = work.clone();
    if event.outcome == DoAfterOutcome::Completed
        && work.commit(world).is_none()
        && let Some(progress) = world.get_mut::<DoAfterProgress>(actor)
        && progress.id == event.id
    {
        progress.outcome = Some((
            event.tick,
            DoAfterOutcome::Interrupted(DoAfterInterruption::Cancelled),
        ));
        world.dirty::<DoAfterProgress>(actor);
    }
    if work.reserved(world) {
        clear_work(world, target);
    }
    Some(())
}

fn use_hook(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let origin = input.origin?;
    let target = world.entity_by_net(input.target?)?;
    let held = active_hand_item(world, actor).ok()?;
    if world.has::<Hook>(target) {
        if !chef_can_use(world, actor, target, origin) {
            return None;
        }
        return match held {
            Some(item) => hang(world, actor, target, item, origin),
            None => begin(world, actor, target, origin),
        };
    }
    let hook = equipment_location(world, target)?.owner;
    if held.is_some() || !chef_can_use(world, actor, hook, origin) {
        return None;
    }
    detach(world, actor, hook, target, origin)
}

struct ButcheryHookSystem;

impl System for ButcheryHookSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = use_hook(world, actor, input);
        });
        init.subscribe_broadcast::<DoAfterFinished, _>(|world, event| {
            let _ = finish(world, event);
        });
        init.subscribe::<Hands, PlayerDetached, _>(|world, actor, _| {
            for target in world.query::<Hook>().into_snapshot() {
                if world
                    .get::<Hook>(target)
                    .and_then(|hook| hook.work.as_ref())
                    .is_some_and(|work| work.request.actor == actor)
                {
                    clear_work(world, target);
                }
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            for target in world.query::<Hook>().into_snapshot() {
                if world
                    .get::<Hook>(target)
                    .is_some_and(|hook| hook.round == event.round)
                {
                    clear_work(world, target);
                }
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<Butcherable>::new("StationButcherable").from_default())
        .component(
            ComponentSpec::<Portion>::new("StationButcheryPortion")
                .from_default()
                .persisted(false),
        )
        .component(ComponentSpec::<Hook>::new("StationButcheryHook").persisted(false))
        .system(ButcheryHookSystem);
}
