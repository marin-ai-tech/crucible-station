//! One round-scoped resonance artifact and its powered analysis station.

use crucible_access::{AccessReader, check_worn_access};
use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    Hands, INTERACTION_FEEDBACK, InteractionKind, InteractionRequest, active_hand_item,
    check_hand_interaction,
};
use crucible_loop::RoundRestartCleanup;
use crucible_map::{TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile};
use crucible_power_grid::is_load_powered_with_fixed_feeder;
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, send_network_event,
};

use crucible_roles::bound_input_owner as bound_owner;

use super::station_grand_chemistry::{current_round, mount};

pub(crate) const ARTIFACT: &str = "CrucibleGrandResonancePlate";
const PROBE: &str = "CrucibleGrandPulseProbe";
const ANALYZER: &str = "CrucibleGrandResonanceAnalyzer";
const FEEDER: &str = "CrucibleGrandResonanceFeeder";
const LAYOUT: [(&str, Vector2i, bool); 4] = [
    (ARTIFACT, Vector2i::new(78, 39), true),
    (PROBE, Vector2i::new(79, 39), false),
    (ANALYZER, Vector2i::new(80, 39), true),
    (FEEDER, Vector2i::new(81, 39), true),
];
const RANGE: f32 = 2.0;
pub(crate) const SETTLE_TICKS: u32 = 12;
pub(crate) const REPORT: &str = "Resonance plate: the outer seam returns two echoes.";
pub(crate) const ACTIVATED: &str = "The outer seam responds. Wait for the echoes to settle.";

pub(crate) struct Enabled;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Phase {
    Dormant,
    Resonating { started: Tick, ready: Tick },
    Analyzed { started: Tick, read: Tick },
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct Site {
    pub(crate) round: u32,
    pub(crate) grid: EntityUid,
    pub(crate) artifact: EntityUid,
    pub(crate) probe: EntityUid,
    pub(crate) analyzer: EntityUid,
    pub(crate) feeder: EntityUid,
    pub(crate) phase: Phase,
}

pub(crate) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
        || std::env::var("CRUCIBLE_STATION_GRAND_XENOARCH_FIXTURE").as_deref() == Ok("1")
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand resonance site needs FloorSteel")?;
    for (_, cell, _) in LAYOUT {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!(
                "Grand resonance site needs a free deck tile at {cell:?}"
            ));
        }
    }
    let mut created = Vec::new();
    let result = (|| {
        for (prototype, cell, anchored) in LAYOUT {
            let center = Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5);
            mount(world, &mut created, grid, prototype, center, anchored)?;
        }
        let [artifact, probe, analyzer, feeder] = created.as_slice() else {
            return Err("Grand resonance site has the wrong assembly".to_owned());
        };
        Ok(Site {
            round,
            grid,
            artifact: *artifact,
            probe: *probe,
            analyzer: *analyzer,
            feeder: *feeder,
            phase: Phase::Dormant,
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

pub(crate) fn current(world: &World) -> Option<Site> {
    let site = *world.resource::<Site>()?;
    (current_round(world) == Some(site.round)
        && [site.artifact, site.analyzer, site.feeder]
            .into_iter()
            .all(|entity| {
                !world.terminating_or_deleted(entity)
                    && world
                        .get::<Transform>(entity)
                        .is_some_and(|pose| pose.anchored() && pose.grid_uid() == Some(site.grid))
            }))
    .then_some(site)
}

fn use_site(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let target = world.entity_by_net(input.target?)?;
    let site = current(world)?;
    let hand = active_hand_item(world, actor).ok()?;
    let kind = if target == site.artifact && hand == Some(site.probe) {
        InteractionKind::Using { used: site.probe }
    } else if target == site.analyzer && hand.is_none() {
        InteractionKind::Hand
    } else {
        return None;
    };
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
    if bound_owner(world, actor, origin) != Some(&user)
        || current(world) != Some(site)
        || !world.has::<AccessReader>(site.analyzer)
        || !check_worn_access(world, actor, site.analyzer)
        || world.get::<Transform>(actor)?.grid_uid() != Some(site.grid)
    {
        return None;
    }
    let now = world.current_tick();
    let (phase, message) = match site.phase {
        Phase::Dormant if target == site.artifact => {
            let ready = Tick(now.0.checked_add(SETTLE_TICKS)?);
            (
                Phase::Resonating {
                    started: now,
                    ready,
                },
                ACTIVATED,
            )
        }
        Phase::Resonating { started, ready }
            if target == site.analyzer
                && now >= ready
                && is_load_powered_with_fixed_feeder(world, site.analyzer, site.feeder) =>
        {
            (Phase::Analyzed { started, read: now }, REPORT)
        }
        _ => return None,
    };
    world.resource_mut::<Site>()?.phase = phase;
    send_network_event(
        world,
        EventTarget::Player(user),
        INTERACTION_FEEDBACK,
        NeutralValue::str(message),
    );
    Some(())
}

struct GrandResonance;

impl System for GrandResonance {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = use_site(world, actor, input);
        });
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
    ctx.system(GrandResonance);
}
