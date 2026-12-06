//! An original opt-in Grand anomaly with separate physical and powered containment.

use crucible_access::{AccessReader, check_worn_access};
use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    Hands, INTERACTION_FEEDBACK, InteractionKind, InteractionRequest, check_hand_interaction,
};
use crucible_loop::{RoundRestartCleanup, TickPhase};
use crucible_map::{TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile};
use crucible_players::{NetUserId, Players, SessionStatus};
use crucible_power_grid::is_load_powered_with_fixed_feeder;
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, send_network_event,
};

use crucible_roles::bound_input_owner as bound_owner;

use super::station_grand_chemistry::{current_round, mount};

pub(crate) const VESSEL: &str = "CrucibleGrandAnomalyVessel";
const APE: &str = "CrucibleGrandAnomalyEmitter";
const GENERATOR: &str = "CrucibleGrandAnomalyGenerator";
const FEEDER: &str = "CrucibleGrandAnomalyFeeder";
pub(crate) const NODE: &str = "CrucibleGrandPhaseKnot";
const VESSEL_CELL: Vector2i = Vector2i::new(78, 45);
const LAYOUT: [(&str, Vector2i); 4] = [
    (VESSEL, VESSEL_CELL),
    (APE, Vector2i::new(80, 45)),
    (GENERATOR, Vector2i::new(79, 45)),
    (FEEDER, Vector2i::new(81, 45)),
];
const RANGE: f32 = 2.0;
pub(crate) const SAMPLE_INTERVAL: u32 = 10;
pub(crate) const STARTING_LOAD: u8 = 3;
pub(crate) const CRITICAL_LOAD: u8 = 15;
pub(crate) const STABLE: &str = "Phase knot stable. Vessel and active emitter are holding.";
pub(crate) const CRITICAL: &str = "Supercritical alert. The phase knot escaped containment.";

pub(crate) struct Enabled;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Anomaly {
    pub(crate) entity: EntityUid,
    pub(crate) operator: EntityUid,
    pub(crate) load: u8,
    pub(crate) samples: u32,
    pub(crate) contained: bool,
    pub(crate) next_sample: Tick,
    pub(crate) critical_at: Option<Tick>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct Site {
    pub(crate) round: u32,
    grid: EntityUid,
    pub(crate) vessel: EntityUid,
    pub(crate) ape: EntityUid,
    pub(crate) generator: EntityUid,
    pub(crate) feeder: EntityUid,
    pub(crate) closed: bool,
    pub(crate) armed: bool,
    pub(crate) anomaly: Option<Anomaly>,
}

pub(crate) fn enabled(world: &World) -> bool {
    world.resource::<Enabled>().is_some()
        || std::env::var("CRUCIBLE_STATION_GRAND_ANOMALY_FIXTURE").as_deref() == Ok("1")
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand anomaly site needs FloorSteel")?;
    for (_, cell) in LAYOUT {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!(
                "Grand anomaly site needs a free deck tile at {cell:?}"
            ));
        }
    }
    let mut created = Vec::new();
    let result = (|| {
        for (prototype, cell) in LAYOUT {
            mount(world, &mut created, grid, prototype, center(cell), true)?;
        }
        let [vessel, ape, generator, feeder] = created.as_slice() else {
            return Err("Grand anomaly site has the wrong assembly".to_owned());
        };
        Ok(Site {
            round,
            grid,
            vessel: *vessel,
            ape: *ape,
            generator: *generator,
            feeder: *feeder,
            closed: false,
            armed: false,
            anomaly: None,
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
    (current_round(world) == Some(site.round) && !world.terminating_or_deleted(site.grid))
        .then_some(site)
}

fn mounted(world: &World, entity: EntityUid, site: Site) -> bool {
    !world.terminating_or_deleted(entity)
        && world
            .get::<Transform>(entity)
            .is_some_and(|pose| pose.anchored() && pose.grid_uid() == Some(site.grid))
}

pub(crate) fn powered(world: &World, device: EntityUid, site: Site) -> bool {
    mounted(world, device, site)
        && mounted(world, site.feeder, site)
        && is_load_powered_with_fixed_feeder(world, device, site.feeder)
}

pub(crate) fn on_vessel_cell(world: &World, entity: EntityUid, site: Site) -> bool {
    mounted(world, entity, site)
        && world
            .get::<Transform>(entity)
            .is_some_and(|pose| pose.local_position() == center(VESSEL_CELL))
}

fn tell(world: &mut World, user: NetUserId, message: &str) {
    send_network_event(
        world,
        EventTarget::Player(user),
        INTERACTION_FEEDBACK,
        NeutralValue::str(message),
    );
}

fn use_site(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let target = world.entity_by_net(input.target?)?;
    let mut site = current(world)?;
    if ![site.vessel, site.ape, site.generator].contains(&target) {
        return None;
    }
    check_hand_interaction(
        world,
        InteractionRequest {
            actor,
            target,
            kind: InteractionKind::Hand,
            range: RANGE,
        },
    )
    .ok()?;
    if current(world) != Some(site)
        || bound_owner(world, actor, origin) != Some(&user)
        || world.get::<Transform>(actor)?.grid_uid() != Some(site.grid)
        || !mounted(world, target, site)
        || !world.has::<AccessReader>(target)
        || !check_worn_access(world, actor, target)
    {
        return None;
    }
    let message = if target == site.vessel {
        site.closed = !site.closed;
        if site.closed {
            "Vessel latched."
        } else {
            "Vessel opened."
        }
    } else if target == site.ape && powered(world, target, site) {
        site.armed = !site.armed;
        if site.armed {
            "Anomaly emitter armed."
        } else {
            "Anomaly emitter stopped."
        }
    } else if target == site.generator
        && site.anomaly.is_none()
        && powered(world, target, site)
        && on_vessel_cell(world, site.vessel, site)
    {
        let next_sample = Tick(world.current_tick().0.checked_add(SAMPLE_INTERVAL)?);
        let mut created = Vec::new();
        let entity = match mount(
            world,
            &mut created,
            site.grid,
            NODE,
            center(VESSEL_CELL),
            true,
        ) {
            Ok(entity) => entity,
            Err(error) => {
                for entity in created {
                    world.delete(entity);
                }
                tracing::warn!(target: "ext_station", %error, "Grand phase knot could not be mounted");
                return None;
            }
        };
        site.anomaly = Some(Anomaly {
            entity,
            operator: actor,
            load: STARTING_LOAD,
            samples: 0,
            contained: false,
            next_sample,
            critical_at: None,
        });
        "Generator formed a phase knot in the vessel."
    } else {
        return None;
    };
    world.insert_resource(site);
    tell(world, user, message);
    Some(())
}

fn sample(world: &mut World) -> Option<()> {
    let mut site = current(world)?;
    let mut anomaly = site.anomaly?;
    let now = world.current_tick();
    if anomaly.critical_at.is_some()
        || now < anomaly.next_sample
        || !mounted(world, anomaly.entity, site)
    {
        return None;
    }
    let closed = site.closed
        && on_vessel_cell(world, site.vessel, site)
        && on_vessel_cell(world, anomaly.entity, site);
    let contained = closed && site.armed && powered(world, site.ape, site);
    let message = if contained {
        anomaly.load = anomaly.load.saturating_sub(3);
        (!anomaly.contained).then_some(STABLE)
    } else {
        anomaly.load = anomaly.load.saturating_add(if closed { 2 } else { 3 });
        if anomaly.load >= CRITICAL_LOAD {
            anomaly.critical_at = Some(now);
            Some(CRITICAL)
        } else {
            None
        }
    };
    anomaly.samples = anomaly.samples.checked_add(1)?;
    anomaly.next_sample = Tick(now.0.checked_add(SAMPLE_INTERVAL)?);
    anomaly.contained = contained;
    site.anomaly = Some(anomaly);
    world.insert_resource(site);
    if let Some(message) = message
        && let Some(user) = world.resource::<Players>().and_then(|players| {
            let user = players.user_of(anomaly.operator)?;
            let session = players.session(user)?;
            (session.status() == SessionStatus::InGame
                && session.entity() == Some(anomaly.operator))
            .then(|| user.clone())
        })
    {
        tell(world, user, message);
    }
    Some(())
}

struct GrandAnomaly;

impl System for GrandAnomaly {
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
    ctx.system(GrandAnomaly)
        .tick_phase(TickPhase::Input, "grand-anomaly-sample", |world, _| {
            let _ = sample(world);
        });
}
