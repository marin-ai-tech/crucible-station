//! Progress of a long-running action in the standard client.

use crucible_ecs::Tick;
use crucible_interaction::{DoAfterOutcome, DoAfterProgress, Hands, InteractionKind};
use crucible_loop::SimTime;
use crucible_map::Transform;
use crucible_replication::{FieldSelection, NeutralValue as N, StateContext};

use crate::client_value::{BuildError, ClientValue as V};
use crate::lobby::game_time;

pub(crate) const DO_AFTER_STATE: &str = "Content.Shared.DoAfter.DoAfterComponentState";
const DO_AFTER: &str = "Content.Shared.DoAfter.DoAfter";
const DO_AFTER_ARGS: &str = "Content.Shared.DoAfter.DoAfterArgs";
const AWAITED_EVENT: &str = "Content.Shared.DoAfter.AwaitedDoAfterEvent";

pub(crate) fn snapshot(ctx: &StateContext<'_>, progress: &DoAfterProgress, _: FieldSelection) -> N {
    let world = ctx.world();
    let actor = ctx.uid();
    let transform = world.get::<Transform>(actor);
    let parent = transform.and_then(Transform::parent);
    let position = transform.map_or([0.0, 0.0], |transform| {
        let pos = transform.local_position();
        [pos.x, pos.y]
    });
    let used = match progress.request.kind {
        InteractionKind::Hand => None,
        InteractionKind::Using { used } => Some(used),
    };
    let tick_rate = world.resource::<SimTime>().map_or(30, SimTime::tick_rate);
    let index = (progress.id.raw() - 1) % u64::from(u16::MAX) + 1;
    let cancelled = match progress.outcome {
        Some((tick, DoAfterOutcome::Interrupted(_))) => N::UInt(tick.0.into()),
        _ => N::Null,
    };
    N::Struct(vec![
        ("index".into(), N::UInt(index)),
        ("started_at".into(), N::UInt(progress.started_at.0.into())),
        ("deadline".into(), N::UInt(progress.deadline.0.into())),
        ("tick_rate".into(), N::UInt(tick_rate.into())),
        ("actor".into(), ctx.entity(Some(actor))),
        ("target".into(), ctx.entity(Some(progress.request.target))),
        ("used".into(), ctx.entity(used)),
        ("parent".into(), ctx.entity(parent)),
        ("position".into(), N::Vec2(position)),
        ("movement_limit".into(), N::F32(progress.movement_limit)),
        ("cancelled_at".into(), cancelled),
        (
            "completed".into(),
            N::Bool(matches!(
                progress.outcome,
                Some((_, DoAfterOutcome::Completed))
            )),
        ),
        (
            "hand".into(),
            world
                .get::<Hands>(actor)
                .map_or(N::Null, |hands| N::str(hands.active_slot())),
        ),
    ])
}

pub(crate) fn client_state(state: &N) -> Result<V, BuildError> {
    let integer = |name| match state.field(name) {
        Some(N::UInt(value)) => u32::try_from(*value)
            .map_err(|_| BuildError(format!("DoAfterProgress: {name} is outside u32"))),
        _ => Err(BuildError(format!("DoAfterProgress: no {name}"))),
    };
    let entity = |name| match state.field(name) {
        Some(N::Entity(entity)) => V::Int(entity.raw().into()),
        _ => V::Null,
    };
    let index = integer("index")?;
    let next = if index == u32::from(u16::MAX) {
        1
    } else {
        index + 1
    };
    let rate = integer("tick_rate")?;
    let start = game_time(Tick(integer("started_at")?), rate);
    let delay = game_time(Tick(integer("deadline")?), rate) - start;
    let cancelled = if matches!(state.field("cancelled_at"), Some(N::UInt(_))) {
        V::Int(game_time(Tick(integer("cancelled_at")?), rate))
    } else {
        V::Null
    };
    let Some(N::Vec2(position)) = state.field("position") else {
        return Err(BuildError("DoAfterProgress: no position".to_owned()));
    };
    let Some(N::F32(movement_limit)) = state.field("movement_limit") else {
        return Err(BuildError(
            "DoAfterProgress: no movement tolerance".to_owned(),
        ));
    };
    let hand = match state.field("hand") {
        Some(N::Str(hand)) => V::Str(hand.to_string()),
        _ => V::Null,
    };
    let args = V::typed(
        DO_AFTER_ARGS,
        V::Struct(vec![
            ("BreakOnMove", V::Bool(true)),
            ("Delay", V::Int(delay)),
            ("Event", V::typed(AWAITED_EVENT, V::Struct(Vec::new()))),
            ("MovementThreshold", V::F32(*movement_limit)),
            ("NetEventTarget", entity("actor")),
            ("NetTarget", entity("target")),
            ("NetUsed", entity("used")),
            ("NetUser", entity("actor")),
        ]),
    );
    let action = V::typed(
        DO_AFTER,
        V::Struct(vec![
            ("Args", args),
            ("CancelledTime", cancelled),
            (
                "Completed",
                V::Bool(matches!(state.field("completed"), Some(N::Bool(true)))),
            ),
            ("Index", V::UInt(index.into())),
            ("InitialHand", hand),
            ("NetInitialItem", entity("used")),
            ("NetMovementEntity", entity("actor")),
            (
                "NetUserPosition",
                V::Struct(vec![
                    ("NetEntity", entity("parent")),
                    ("Position", V::Vec2(*position)),
                ]),
            ),
            ("StartTime", V::Int(start)),
        ]),
    );
    Ok(V::typed(
        DO_AFTER_STATE,
        V::Struct(vec![
            ("DoAfters", V::Map(vec![(V::UInt(index.into()), action)])),
            ("NextId", V::UInt(next.into())),
        ]),
    ))
}
