use std::num::NonZeroU32;

use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext, SpawnExt};
use crucible_interaction::{
    ActionStage, DoAfterFinished, DoAfterId, DoAfterOutcome, DoAfterProgress, Hands, InteractUsing,
    InteractionKind, InteractionRequest, active_hand_item, cancel_do_after, check_actor_action,
    interact_from_hand, start_do_after,
};
use crucible_map::{Transform, Vec2, Vector2i, get_tile, place, set_parent_with};
use crucible_physics::ecs::{Fixtures, Physics, StartSensorCollide};
use crucible_physics::{InputMover, MoveButtons};
use crucible_players::{ConnectionId, Players};
use crucible_proto::FieldType;
use crucible_replication::{ButtonState, InputCommandReceived};
use crucible_roles::{AdmissionContext, is_authoritative};
use crucible_status::{ActiveStatus, ActiveStatuses, apply_status};
use crucible_substances::{Mixture, Quantity, Solution, transfer};

/// A spill puddle: the cleaning item, the cleaning duration in ticks, and the movement tolerance in meters.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct SpillPuddle {
    cleaner: String,
    clean_ticks: u32,
    movement: f32,
    /// The round the puddle belongs to.
    round: Option<u32>,
}

impl Component for SpillPuddle {}

/// Explicit opt-in: this spill owns a live solution and must not be deleted
/// until the held mop has accepted its contents.
#[derive(Default)]
struct MoppableLiquid;
impl Component for MoppableLiquid {}

pub(crate) const LIQUID_PUDDLE: &str = "CrucibleJanitorLiquidPuddle";
const SLIP_STATUS: &str = "CrucibleJanitorSlip";

fn spill_allowed(world: &World, puddle: EntityUid) -> bool {
    EXPANDED_IN_ROUND.is_some_and(|in_round| in_round(world))
        || (world.has::<MoppableLiquid>(puddle)
            && grand_active(world)
            && world
                .resource::<crucible_loop::CurrentRoundPhase>()
                .is_some_and(|phase| phase.phase == crucible_loop::RoundPhase::InRound))
}

fn slip_on_entry(world: &mut World, puddle: EntityUid, event: &StartSensorCollide) {
    let actor = event.other_entity;
    if event.our_entity != puddle
        || actor == puddle
        || world.terminating_or_deleted(actor)
        || world.terminating_or_deleted(puddle)
        || !spill_allowed(world, puddle)
        || !world
            .get::<Fixtures>(puddle)
            .and_then(|fixtures| fixtures.fixtures.get(event.our_fixture as usize))
            .is_some_and(|(_, fixture)| !fixture.hard)
        || world
            .get::<Solution>(puddle)
            .is_none_or(|solution| solution.volume() == Quantity::ZERO)
    {
        return;
    }
    let Some((context, _)) = session_context(world, actor) else {
        return;
    };
    if !is_authoritative(world, &context, actor)
        || world
            .get::<SpillPuddle>(puddle)
            .and_then(|state| state.round)
            != Some(context.round)
        || check_actor_action(world, actor, "move", ActionStage::Start).is_err()
        || world.get::<InputMover>(actor).is_none_or(|mover| {
            !mover.can_move || mover.held_move_buttons().0 & MoveButtons::ANY_DIRECTION.0 == 0
        })
    {
        return;
    }
    let Some((body, spill)) = world
        .get::<Transform>(actor)
        .zip(world.get::<Transform>(puddle))
    else {
        return;
    };
    let Some(grid) = body.grid_uid() else { return };
    let position = body.local_position();
    let cell = Vector2i::new(position.x.floor() as i32, position.y.floor() as i32);
    let spill_position = spill.local_position();
    if body.parent() != Some(grid)
        || spill.parent() != Some(grid)
        || spill.grid_uid() != Some(grid)
        || cell
            != Vector2i::new(
                spill_position.x.floor() as i32,
                spill_position.y.floor() as i32,
            )
        || get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
        || world.get::<Physics>(actor).is_none_or(|physics| {
            !physics.can_collide
                || !physics.linear_velocity.x.is_finite()
                || !physics.linear_velocity.y.is_finite()
                || physics.linear_velocity.x * physics.linear_velocity.x
                    + physics.linear_velocity.y * physics.linear_velocity.y
                    < 0.04
        })
    {
        return;
    }
    let already_slipping = world.get::<ActiveStatuses>(actor).is_some_and(|statuses| {
        statuses.iter().any(|uid| {
            world.get::<ActiveStatus>(uid).is_some_and(|status| {
                status.definition_id() == SLIP_STATUS && status.ends_at() > world.current_tick()
            })
        })
    });
    if !already_slipping {
        let _ = apply_status(world, actor, SLIP_STATUS);
    }
}

/// Cleaning a puddle on the performer.
#[derive(Clone, Copy, Debug)]
struct MopJob {
    id: DoAfterId,
    puddle: EntityUid,
    item: EntityUid,
    source: Option<MopInput>,
}

impl Component for MopJob {}

/// Accepted input identity; never exposed to an agent observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MopInput {
    pub connection: ConnectionId,
    pub generation: u64,
    pub round: u32,
    pub sequence: u32,
}

struct CurrentMopInput {
    actor: EntityUid,
    puddle: EntityUid,
    item: EntityUid,
    input: MopInput,
}
struct CommittedMop {
    id: DoAfterId,
    puddle: EntityUid,
    item: EntityUid,
    input: MopInput,
}
impl Component for CommittedMop {}

#[derive(Clone)]
pub struct MopReceipt {
    actor: AdmissionContext,
    input: MopInput,
    id: DoAfterId,
    puddle: EntityUid,
    item: EntityUid,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MopReceiptState {
    Pending,
    Committed,
    Interrupted,
}

fn session_context(world: &World, body: EntityUid) -> Option<(AdmissionContext, u64)> {
    let players = world.resource::<Players>()?;
    let user = players.user_of(body)?;
    let session = players.session(user)?;
    Some((
        AdmissionContext::capture(world, user, session.connection()).ok()?,
        session.control_generation(),
    ))
}

impl MopReceipt {
    pub fn capture(
        world: &World,
        actor: EntityUid,
        puddle: EntityUid,
        item: EntityUid,
        input: MopInput,
    ) -> Option<Self> {
        let job = world.get::<MopJob>(actor)?;
        let progress = world.get::<DoAfterProgress>(actor)?;
        if job.puddle != puddle
            || job.item != item
            || job.source != Some(input)
            || progress.id != job.id
            || progress.outcome.is_some()
            || progress.request.actor != actor
            || progress.request.target != puddle
            || progress.request.kind != (InteractionKind::Using { used: item })
        {
            return None;
        }
        let (context, generation) = session_context(world, actor)?;
        if context.connection != input.connection
            || context.round != input.round
            || generation != input.generation
        {
            return None;
        }
        Some(Self {
            actor: context,
            input,
            id: job.id,
            puddle,
            item,
        })
    }
    pub fn state(&self, world: &World, actor: EntityUid) -> MopReceiptState {
        if !is_authoritative(world, &self.actor, actor)
            || session_context(world, actor)
                .is_none_or(|(_, generation)| generation != self.input.generation)
        {
            return MopReceiptState::Interrupted;
        }
        if world.get::<CommittedMop>(actor).is_some_and(|c| {
            c.id == self.id
                && c.puddle == self.puddle
                && c.item == self.item
                && c.input == self.input
        }) {
            return if !world.exists(self.puddle) {
                MopReceiptState::Committed
            } else if world.is_queued_for_deletion(self.puddle) {
                MopReceiptState::Pending
            } else {
                MopReceiptState::Interrupted
            };
        }
        if world.get::<MopJob>(actor).is_some_and(|job| {
            job.id == self.id
                && job.source == Some(self.input)
                && job.puddle == self.puddle
                && job.item == self.item
        }) && world
            .get::<DoAfterProgress>(actor)
            .is_some_and(|progress| progress.id == self.id && progress.outcome.is_none())
        {
            return MopReceiptState::Pending;
        }
        MopReceiptState::Interrupted
    }
}

pub fn cancel_mop_input(
    world: &mut World,
    actor: EntityUid,
    puddle: EntityUid,
    item: EntityUid,
    input: MopInput,
) -> bool {
    let Some(job) = world.get::<MopJob>(actor) else {
        return false;
    };
    if job.puddle != puddle
        || job.item != item
        || job.source != Some(input)
        || session_context(world, actor).is_none_or(|(context, generation)| {
            context.connection != input.connection
                || context.round != input.round
                || generation != input.generation
        })
    {
        return false;
    }
    cancel_do_after(world, actor, job.id)
}

fn prototype_of(world: &World, entity: EntityUid) -> Option<&str> {
    world.entity_meta(entity).and_then(|meta| meta.prototype())
}

/// Explicitly place a liquid-bearing spill on a live grid in the current round.
/// This does not enable any default Grand placement or create a mop.
pub fn spawn_opt_in_liquid_spill(
    world: &mut World,
    grid: EntityUid,
    cell: Vector2i,
) -> Result<EntityUid, String> {
    let round = world
        .resource::<crucible_loop::CurrentRoundPhase>()
        .filter(|phase| phase.phase == crucible_loop::RoundPhase::InRound)
        .map(|phase| phase.round)
        .ok_or("liquid spill requires an active round")?;
    if world.terminating_or_deleted(grid)
        || get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
    {
        return Err("liquid spill requires a live grid with floor".into());
    }
    let puddle = world
        .spawn_prototype(LIQUID_PUDDLE)
        .map_err(|error| error.to_string())?;
    let result = (|| {
        let state = world
            .get_mut::<SpillPuddle>(puddle)
            .ok_or("missing spill component")?;
        state.round = Some(round);
        let point = Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5);
        if world.has::<Transform>(puddle) {
            set_parent_with(world, puddle, grid, point, 0.0)
        } else {
            place(world, puddle, Some(grid), point, 0.0)
        }
        .map_err(|error| error.to_string())?;
        Ok(())
    })();
    if let Err(error) = result {
        world.delete(puddle);
        return Err(error);
    }
    Ok(puddle)
}

fn cleaner_of(world: &World, puddle: EntityUid) -> Option<&str> {
    world
        .get::<SpillPuddle>(puddle)
        .map(|state| state.cleaner.as_str())
}

fn compose_liquid_mop(world: &mut World, mop: EntityUid) -> Result<bool, String> {
    if world.terminating_or_deleted(mop)
        || prototype_of(world, mop) != Some("MopItem")
        || !world.has::<crucible_items::Item>(mop)
    {
        return Err("expected a live ordinary mop in an active Grand round".into());
    }
    if world.has::<Solution>(mop) {
        return Ok(false);
    }
    let solution = Solution::new(Quantity::from_raw(200), 293.15, Mixture::default())
        .map_err(|error| error.to_string())?;
    let expected = solution.clone();
    let identity = world
        .get::<crucible_items::Item>(mop)
        .ok_or("missing mop item")?
        .identity();
    world
        .add_component(mop, solution)
        .map_err(|error| error.to_string())?;
    if world.terminating_or_deleted(mop)
        || prototype_of(world, mop) != Some("MopItem")
        || world
            .get::<crucible_items::Item>(mop)
            .is_none_or(|item| item.identity() != identity)
        || world.get::<Solution>(mop) != Some(&expected)
    {
        return Err("mop changed during composition".into());
    }
    Ok(true)
}

/// Called only while preparing the Grand map, before the crew resource exists.
pub(crate) fn compose_grand_map_mops(
    world: &mut World,
    grid: EntityUid,
    entities: &[EntityUid],
) -> Result<(), String> {
    let mut mops = Vec::new();
    for &uid in entities {
        if prototype_of(world, uid) == Some("MopItem") {
            let item = world
                .get::<crucible_items::Item>(uid)
                .ok_or("Grand map mop has no Item")?;
            let pose = world
                .get::<Transform>(uid)
                .ok_or("Grand map mop has no Transform")?;
            if world.terminating_or_deleted(uid)
                || pose.parent() != Some(grid)
                || pose.grid_uid() != Some(grid)
            {
                return Err("Grand map mop left its owning grid".into());
            }
            mops.push((uid, item.identity(), pose.local_position()));
        }
    }
    for (uid, identity, position) in mops {
        let same = |world: &World| {
            !world.terminating_or_deleted(uid)
                && prototype_of(world, uid) == Some("MopItem")
                && world
                    .get::<crucible_items::Item>(uid)
                    .is_some_and(|item| item.identity() == identity)
                && world.get::<Transform>(uid).is_some_and(|pose| {
                    pose.parent() == Some(grid)
                        && pose.grid_uid() == Some(grid)
                        && pose.local_position() == position
                })
        };
        if !same(world) {
            return Err("Grand map mop changed before composition".into());
        }
        compose_liquid_mop(world, uid)?;
        if !same(world) {
            return Err("Grand map mop changed during composition".into());
        }
    }
    Ok(())
}

fn cleaner_matches(world: &World, puddle: EntityUid, item: EntityUid) -> bool {
    prototype_of(world, item) == cleaner_of(world, puddle)
        || (world.has::<MoppableLiquid>(puddle)
            && grand_active(world)
            && prototype_of(world, item) == Some("MopItem")
            && world.has::<Solution>(item))
}

/// "Use" on a puddle with the cleaning item in the active hand.
fn route_use(world: &mut World, actor: EntityUid, input: &InputCommandReceived) {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return;
    }
    let Some(puddle) = input
        .target
        .and_then(|net| world.entity_by_net(net))
        .filter(|&target| world.has::<SpillPuddle>(target))
    else {
        return;
    };
    if !spill_allowed(world, puddle) {
        return;
    }
    let Ok(Some(item)) = active_hand_item(world, actor) else {
        return;
    };
    if !cleaner_matches(world, puddle, item) {
        return;
    }
    let source = input
        .origin
        .filter(|(connection, control)| {
            control.entity == actor
                && session_context(world, actor).is_some_and(|(context, generation)| {
                    context.connection == *connection
                        && context.round == control.round
                        && generation == control.generation
                })
        })
        .and_then(|_| session_context(world, actor))
        .map(|(context, generation)| CurrentMopInput {
            actor,
            puddle,
            item,
            input: MopInput {
                connection: context.connection,
                generation,
                round: context.round,
                sequence: input.sequence,
            },
        });
    let previous = world.remove_resource::<CurrentMopInput>();
    if let Some(source) = source {
        world.insert_resource(source);
    }
    let result = interact_from_hand(
        world,
        InteractionRequest {
            actor,
            target: puddle,
            kind: InteractionKind::Using { used: item },
            range: RANGE,
        },
    );
    world.remove_resource::<CurrentMopInput>();
    if let Some(previous) = previous {
        world.insert_resource(previous);
    }
    if let Err(reject) = result {
        tracing::debug!(target: "ext_station", ?reject, "Station mop interaction rejected");
    }
}

fn begin_cleaning(world: &mut World, puddle: EntityUid, event: &mut InteractUsing) {
    let InteractionKind::Using { used } = event.request.kind else {
        return;
    };
    let Some(state) = world.get::<SpillPuddle>(puddle).cloned() else {
        return;
    };
    if !cleaner_matches(world, puddle, used) {
        return;
    }
    let actor = event.request.actor;
    event.handled = true;
    if world.has::<MopJob>(actor) {
        return;
    }
    let Some(duration) = NonZeroU32::new(state.clean_ticks) else {
        return;
    };
    let request = InteractionRequest {
        range: RANGE,
        ..event.request
    };
    match start_do_after(world, request, duration, state.movement) {
        Ok(id) => {
            let source = world
                .resource::<CurrentMopInput>()
                .filter(|source| {
                    source.actor == actor && source.puddle == puddle && source.item == used
                })
                .map(|source| source.input);
            if world
                .add_component(
                    actor,
                    MopJob {
                        id,
                        puddle,
                        item: used,
                        source,
                    },
                )
                .is_err()
            {
                cancel_do_after(world, actor, id);
                return;
            }
            tracing::info!(target: "ext_station", actor = ?world.net_entity(actor),
                puddle = ?world.net_entity(puddle), action = id.raw(),
                tick = world.current_tick().0, "Station spill cleaning started");
        }
        Err(error) => {
            tracing::debug!(target: "ext_station", ?error, "Station spill cleaning not started");
        }
    }
}

fn job_valid(world: &World, actor: EntityUid, job: &MopJob) -> bool {
    spill_allowed(world, job.puddle)
        && !world.terminating_or_deleted(job.puddle)
        && active_hand_item(world, actor) == Ok(Some(job.item))
}

fn finish(world: &mut World, event: &DoAfterFinished) {
    let actor = event.request.actor;
    let Some(job) = world
        .get::<MopJob>(actor)
        .copied()
        .filter(|job| job.id == event.id)
    else {
        return;
    };
    world.remove_component::<MopJob>(actor);
    let cleaned = event.outcome == DoAfterOutcome::Completed && job_valid(world, actor, &job);
    tracing::info!(target: "ext_station", actor = ?world.net_entity(actor),
        puddle = ?world.net_entity(job.puddle), action = event.id.raw(),
        outcome = ?event.outcome, cleaned, tick = event.tick.0, "Station spill cleaning finished");
    if !cleaned {
        return;
    }
    if world.has::<MoppableLiquid>(job.puddle) {
        let Some(input) = job.source else { return };
        let Some((context, generation)) = session_context(world, actor) else {
            return;
        };
        if context.connection != input.connection
            || context.round != input.round
            || generation != input.generation
            || !is_authoritative(world, &context, actor)
            || world
                .get::<SpillPuddle>(job.puddle)
                .and_then(|puddle| puddle.round)
                != Some(input.round)
        {
            return;
        }
        let Some(amount) = world.get::<Solution>(job.puddle).map(Solution::volume) else {
            return;
        };
        if amount == Quantity::ZERO || !world.has::<Solution>(job.item) {
            return;
        }
        let Ok(outcome) = transfer(world, job.puddle, job.item, amount) else {
            return;
        };
        if outcome.moved.is_empty()
            || world.terminating_or_deleted(job.puddle)
            || world
                .get::<Solution>(job.puddle)
                .is_none_or(|solution| !solution.contents().is_empty())
            || session_context(world, actor).is_none_or(|(current, current_generation)| {
                current.connection != input.connection
                    || current.round != input.round
                    || current_generation != input.generation
                    || !is_authoritative(world, &current, actor)
            })
        {
            return;
        }
    }
    let round = world
        .get::<SpillPuddle>(job.puddle)
        .and_then(|state| state.round);
    if !world.queue_delete(job.puddle) {
        return;
    }
    if let Some(input) = job.source
        && event.request.target == job.puddle
        && event.request.kind == (InteractionKind::Using { used: job.item })
        && session_context(world, actor).is_some_and(|(context, generation)| {
            context.connection == input.connection
                && context.round == input.round
                && generation == input.generation
        })
    {
        let marker = CommittedMop {
            id: job.id,
            puddle: job.puddle,
            item: job.item,
            input,
        };
        if let Some(existing) = world.get_mut::<CommittedMop>(actor) {
            *existing = marker;
        } else {
            let _ = world.add_component(actor, marker);
        }
    }
    feedback(world, actor, "You mop up the toxic spill.");
    if let (Some(round), Some(spill_cleaned)) = (round, EXPANDED_SPILL_CLEANED) {
        spill_cleaned(world, round);
    }
}

fn read_puddle(data: &ComponentData<'_>) -> Result<SpillPuddle, FieldError> {
    let error = |field: &str, message: &str| FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|node| node.pos),
        message: message.to_owned(),
    };
    Ok(SpillPuddle {
        cleaner: data
            .string("cleaner")?
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| error("cleaner", "a cleaning item prototype is required"))?,
        clean_ticks: data
            .int("cleanTicks")?
            .and_then(|value| u32::try_from(value).ok())
            .filter(|&value| value > 0)
            .ok_or_else(|| error("cleanTicks", "a positive duration in ticks is required"))?,
        movement: data
            .float("movementLimit")?
            .map(|value| value as f32)
            .filter(|value| value.is_finite() && *value >= 0.0)
            .ok_or_else(|| error("movementLimit", "a movement tolerance in meters is required"))?,
        round: None,
    })
}

struct ExpandedSpillSystem;

impl System for ExpandedSpillSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            route_use(world, actor, input);
        });
        init.subscribe::<SpillPuddle, InteractUsing, _>(|world, puddle, event| {
            if !event.handled && spill_allowed(world, puddle) {
                begin_cleaning(world, puddle, event);
            }
        });
        init.subscribe::<MoppableLiquid, StartSensorCollide, _>(|world, puddle, event| {
            slip_on_entry(world, puddle, event);
        });
        init.subscribe_broadcast::<DoAfterFinished, _>(|world, event| finish(world, event));
    }

    fn update(&mut self, world: &mut World, _: f32) {
        for actor in world.query::<MopJob>().into_snapshot() {
            let Some(job) = world.get::<MopJob>(actor).copied() else {
                continue;
            };
            if !job_valid(world, actor, &job) && !cancel_do_after(world, actor, job.id) {
                world.remove_component::<MopJob>(actor);
            }
        }
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<SpillPuddle>::new("StationSpillPuddle")
            .field("cleaner", FieldType::String)
            .field("cleanTicks", FieldType::Int)
            .field("movementLimit", FieldType::Float)
            .from_prototype(read_puddle),
    )
    .component(ComponentSpec::<MopJob>::new("StationMopJob"))
    .component(ComponentSpec::<CommittedMop>::new("StationCommittedMop"))
    .component(ComponentSpec::<MoppableLiquid>::new("StationMoppableLiquid").from_default())
    .system(ExpandedSpillSystem);
}
