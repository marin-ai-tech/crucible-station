use crucible_access::{AccessReader, check_worn_access};
use crucible_ecs::{Cancellable, Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    Hands, INTERACTION_FEEDBACK, InteractionAttempt, InteractionKind, InteractionRequest,
    active_hand_item, check_hand_interaction, check_reach,
};
use crucible_loop::{RoundRestartCleanup, TickPhase};
use crucible_map::{
    TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile, set_parent_with,
};
use crucible_physics::Vec2 as PhysicsVec2;
use crucible_physics::ecs::Physics;
use crucible_players::NetUserId;
use crucible_power_grid::is_load_powered_with_fixed_feeder;
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, send_network_event,
};
use crucible_vitals::Vitals;

use crucible_interaction::release_held_at;
use crucible_roles::bound_input_owner as bound_owner;
use crucible_vitals::body_handling::{handoff_towed_body, towed_body};

use self::station_grand_chemistry::{current_round, mount};

const INTAKE: &str = "CrucibleGrandDisposalIntake";
const FEEDER: &str = "CrucibleGrandDisposalFeeder";
const PIPE: &str = "CrucibleGrandDisposalPipe";
const ROUTER: &str = "CrucibleGrandDisposalSwitch";
const RECLAIM: &str = "CrucibleGrandDisposalReclaim";
const RECOVERY: &str = "CrucibleGrandDisposalRecovery";
const TRASH: &str = "CrucibleGrandDisposalScrap";
const TRAINING_BODY: &str = "CrucibleGrandDisposalTrainingBody";
const INTAKE_CELL: Vector2i = Vector2i::new(104, 55);
const PIPE_CELL: Vector2i = Vector2i::new(103, 55);
const ROUTER_CELL: Vector2i = Vector2i::new(102, 55);
const RECLAIM_CELL: Vector2i = Vector2i::new(102, 54);
const RECOVERY_CELL: Vector2i = Vector2i::new(102, 56);
const LAYOUT: [(&str, Vector2i, bool); 8] = [
    (INTAKE, INTAKE_CELL, true),
    (FEEDER, Vector2i::new(104, 54), true),
    (PIPE, PIPE_CELL, true),
    (ROUTER, ROUTER_CELL, true),
    (RECLAIM, RECLAIM_CELL, true),
    (RECOVERY, RECOVERY_CELL, true),
    (TRASH, Vector2i::new(105, 54), false),
    (TRAINING_BODY, Vector2i::new(105, 56), false),
];
const RANGE: f32 = 2.0;
const SEGMENT_TICKS: u32 = 8;

struct Enabled;
struct DisposalCustody;
impl Component for DisposalCustody {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Kind {
    Item,
    Body,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Load {
    entity: EntityUid,
    kind: Kind,
    previous_collision: Option<bool>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Stage {
    Empty,
    Loaded(Load),
    Moving {
        load: Load,
        segment: usize,
        due: Tick,
    },
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Site {
    round: u32,
    grid: EntityUid,
    intake: EntityUid,
    feeder: EntityUid,
    pipe: EntityUid,
    router: EntityUid,
    reclaim: EntityUid,
    recovery: EntityUid,
    stage: Stage,
}

pub(crate) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
        || std::env::var("CRUCIBLE_STATION_GRAND_DISPOSAL_FIXTURE").as_deref() == Ok("1")
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand disposal needs FloorSteel")?;
    for (_, cell, _) in LAYOUT {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!("Grand disposal needs a free deck tile at {cell:?}"));
        }
    }
    let mut created = Vec::new();
    let result = (|| {
        for (prototype, cell, anchored) in LAYOUT {
            mount(world, &mut created, grid, prototype, center(cell), anchored)?;
        }
        let [
            intake,
            feeder,
            pipe,
            router,
            reclaim,
            recovery,
            _trash,
            _body,
        ] = created.as_slice()
        else {
            return Err("Grand disposal has the wrong assembly".to_owned());
        };
        Ok(Site {
            round,
            grid,
            intake: *intake,
            feeder: *feeder,
            pipe: *pipe,
            router: *router,
            reclaim: *reclaim,
            recovery: *recovery,
            stage: Stage::Empty,
        })
    })();
    match result {
        Ok(site) => {
            world.insert_resource(site);
            Ok(())
        }
        Err(error) => {
            for entity in created {
                world.delete(entity);
            }
            Err(error)
        }
    }
}

fn current(world: &World) -> Option<Site> {
    let site = *world.resource::<Site>()?;
    (current_round(world) == Some(site.round) && !world.terminating_or_deleted(site.grid))
        .then_some(site)
}

fn fixed(world: &World, site: Site, entity: EntityUid, cell: Vector2i) -> bool {
    !world.terminating_or_deleted(entity)
        && world.get::<Transform>(entity).is_some_and(|pose| {
            pose.anchored()
                && pose.parent() == Some(site.grid)
                && pose.local_position() == center(cell)
        })
}

fn powered(world: &World, site: Site) -> bool {
    fixed(world, site, site.intake, INTAKE_CELL)
        && fixed(world, site, site.feeder, LAYOUT[1].1)
        && is_load_powered_with_fixed_feeder(world, site.intake, site.feeder)
}

fn tell(world: &mut World, user: NetUserId, message: &str) {
    send_network_event(
        world,
        EventTarget::Player(user),
        INTERACTION_FEEDBACK,
        NeutralValue::str(message),
    );
}

fn set_collision(world: &mut World, entity: EntityUid, enabled: bool) {
    if let Some(physics) = world.get_mut::<Physics>(entity) {
        physics.can_collide = enabled;
        physics.linear_velocity = PhysicsVec2::ZERO;
        world.dirty::<Physics>(entity);
    }
}

fn release_custody(world: &mut World, load: Load) {
    if !world.terminating_or_deleted(load.entity) {
        world.remove_component::<DisposalCustody>(load.entity);
        if let Some(collision) = load.previous_collision {
            set_collision(world, load.entity, collision);
        }
    }
}

fn load(world: &mut World, actor: EntityUid, site: Site, hand: Option<EntityUid>) -> Option<Load> {
    let (entity, kind) = if let Some(item) = hand {
        (item, Kind::Item)
    } else {
        let body = towed_body(world, actor)?;
        let training_body =
            world.entity_meta(body).and_then(|meta| meta.prototype()) == Some(TRAINING_BODY);
        if !world.has::<Vitals>(body) && !training_body {
            return None;
        }
        check_reach(
            world,
            InteractionRequest {
                actor: body,
                target: site.intake,
                kind: InteractionKind::Hand,
                range: RANGE,
            },
        )
        .ok()?;
        (body, Kind::Body)
    };
    let previous_collision = world
        .get::<Physics>(entity)
        .map(|physics| physics.can_collide);
    world.add_component(entity, DisposalCustody).ok()?;
    let loaded = match kind {
        Kind::Item => release_held_at(world, actor, entity, site.intake, Vec2::ZERO),
        Kind::Body => handoff_towed_body(world, actor, entity, site.intake),
    };
    if !loaded {
        world.remove_component::<DisposalCustody>(entity);
        return None;
    }
    if previous_collision.is_some() {
        set_collision(world, entity, false);
    }
    Some(Load {
        entity,
        kind,
        previous_collision,
    })
}

fn use_intake(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let mut site = current(world)?;
    let target = world.entity_by_net(input.target?)?;
    if target != site.intake
        || !fixed(world, site, target, INTAKE_CELL)
        || matches!(site.stage, Stage::Moving { .. })
    {
        return None;
    }
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let hand = active_hand_item(world, actor).ok()?;
    let kind = hand.map_or(InteractionKind::Hand, |used| InteractionKind::Using {
        used,
    });
    check_hand_interaction(
        world,
        InteractionRequest {
            actor,
            target,
            kind,
            range: RANGE,
        },
    )
    .ok()?;
    if current(world) != Some(site)
        || bound_owner(world, actor, origin) != Some(&user)
        || !world.has::<AccessReader>(target)
        || !check_worn_access(world, actor, target)
    {
        return None;
    }
    let (stage, message) = match site.stage {
        Stage::Empty => (
            Stage::Loaded(load(world, actor, site, hand)?),
            "Disposal intake latched.",
        ),
        Stage::Loaded(load)
            if hand.is_none() && towed_body(world, actor).is_none() && powered(world, site) =>
        {
            (
                Stage::Moving {
                    load,
                    segment: 0,
                    due: Tick(world.current_tick().0.checked_add(SEGMENT_TICKS)?),
                },
                "Disposal transport started.",
            )
        }
        _ => return None,
    };
    site.stage = stage;
    world.insert_resource(site);
    tell(world, user, message);
    Some(())
}

fn advance(world: &mut World) -> Option<()> {
    let mut site = current(world)?;
    let Stage::Moving { load, segment, due } = site.stage else {
        return None;
    };
    let now = world.current_tick();
    if now < due {
        return None;
    }
    let segments = [
        (site.intake, INTAKE_CELL),
        (site.pipe, PIPE_CELL),
        (site.router, ROUTER_CELL),
    ];
    let (current, cell) = segments[segment];
    let contained = world.has::<DisposalCustody>(load.entity)
        && world
            .get::<Transform>(load.entity)
            .is_some_and(|pose| pose.parent() == Some(current));
    if !contained {
        release_custody(world, load);
        site.stage = Stage::Empty;
    } else if powered(world, site) && fixed(world, site, current, cell) {
        if let Some(&(next, cell)) = segments.get(segment + 1) {
            if !fixed(world, site, next, cell) {
                return None;
            }
            let due = Tick(now.0.checked_add(SEGMENT_TICKS)?);
            set_parent_with(world, load.entity, next, Vec2::ZERO, 0.0).ok()?;
            site.stage = Stage::Moving {
                load,
                segment: segment + 1,
                due,
            };
        } else {
            let (outlet, cell) = match load.kind {
                Kind::Item => (site.reclaim, RECLAIM_CELL),
                Kind::Body => (site.recovery, RECOVERY_CELL),
            };
            if !fixed(world, site, outlet, cell)
                || entities_on_tile(world, site.grid, cell)
                    .into_iter()
                    .any(|entity| entity != outlet)
            {
                return None;
            }
            set_parent_with(world, load.entity, site.grid, center(cell), 0.0).ok()?;
            release_custody(world, load);
            site.stage = Stage::Empty;
        }
    } else {
        return None;
    }
    world.insert_resource(site);
    Some(())
}

struct GrandDisposal;

impl System for GrandDisposal {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = use_intake(world, actor, input);
        });
        init.subscribe::<DisposalCustody, InteractionAttempt, _>(|_, _, attempt| attempt.cancel());
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Site>()
                .is_some_and(|site| site.round == event.round)
            {
                world.remove_resource::<Site>();
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<DisposalCustody>::new(
        "GrandDisposalCustody",
    ))
    .system(GrandDisposal)
    .tick_phase(TickPhase::Input, "grand-disposal-transit", |world, _| {
        let _ = advance(world);
    });
}
