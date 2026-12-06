//! One two-dose cocktail service in an opt-in StationGrand bar.

use crucible_access::check_worn_access;
use crucible_ecs::{Component, EntityUid, System, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractionKind, InteractionRequest, active_hand_item,
    check_actor_action, check_hand_interaction,
};
use crucible_items::{Item, item_location};
use crucible_loop::RoundRestartCleanup;
use crucible_map::{TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile};
use crucible_players::PlayerDetached;
use crucible_replication::{ButtonState, InputCommandReceived};
use crucible_roles::{AdmissionContext, ParticipantAdmitted, character_info};
use crucible_status::apply_status;
use crucible_substances::{
    Metabolism, MetabolismStageApplied, Quantity, Solution, SolutionWithdrawal,
    ingest_exact_checked, transfer,
};

use super::grand_chemistry::{current_round, mount};
use super::station_device_input::Origin;
use crucible_roles::bound_input_owner as bound_owner;

pub(crate) const OUTLETS: [(&str, &str, Vector2i); 2] = [
    (
        "CrucibleGrandBarLumenDispenser",
        "CrucibleLumenCordial",
        Vector2i::new(78, 54),
    ),
    (
        "CrucibleGrandBarDuskDispenser",
        "CrucibleDuskNectar",
        Vector2i::new(80, 54),
    ),
];
pub(crate) const GLASS: &str = "CrucibleGrandBarServingGlass";
const GLASS_START: Vector2i = Vector2i::new(78, 55);
pub(crate) const DOCK: Vector2i = Vector2i::new(79, 54);
pub(crate) const PRODUCT: &str = "CrucibleDuskLumen";
const PROFILE: &str = "CrucibleGrandBarMetabolism";
const DIGESTION: &str = "digestion";
pub(crate) const STATUS: &str = "CrucibleGrandBarIntoxication";
pub(crate) const BARTENDER: &str = "Bartender";
pub(crate) const PASSENGER: &str = "Passenger";
pub(crate) const DOSE: Quantity = Quantity::from_raw(100);
pub(crate) const SIP: Quantity = Quantity::from_raw(200);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct GlassStamp {
    pub(crate) identity: u64,
    pub(crate) location_revision: u64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Service {
    Empty,
    Primed(GlassStamp),
    Mixed,
    Served,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Bar {
    pub(crate) grid: EntityUid,
    pub(crate) round: u32,
    pub(crate) outlets: [EntityUid; 2],
    pub(crate) glass: EntityUid,
    pub(crate) identity: u64,
    service: Service,
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand bar fixture needs FloorSteel")?;
    for cell in [OUTLETS[0].2, OUTLETS[1].2, GLASS_START, DOCK] {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
            || !entities_on_tile(world, grid, cell).is_empty()
        {
            return Err(format!(
                "Grand bar fixture needs a free deck tile at {cell:?}"
            ));
        }
    }
    let mut created = Vec::new();
    let result = (|| {
        let outlets = [
            mount(
                world,
                &mut created,
                grid,
                OUTLETS[0].0,
                center(OUTLETS[0].2),
                true,
            )?,
            mount(
                world,
                &mut created,
                grid,
                OUTLETS[1].0,
                center(OUTLETS[1].2),
                true,
            )?,
        ];
        let glass = mount(world, &mut created, grid, GLASS, center(GLASS_START), false)?;
        let identity = world
            .get::<Item>(glass)
            .ok_or("Grand bar glass is not an Item")?
            .identity();
        Ok(Bar {
            grid,
            round,
            outlets,
            glass,
            identity,
            service: Service::Empty,
        })
    })();
    match result {
        Ok(bar) => {
            world.insert_resource(bar);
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

pub(crate) fn current_bar(world: &World) -> Option<Bar> {
    let bar = *world.resource::<Bar>()?;
    (current_round(world) == Some(bar.round) && !world.terminating_or_deleted(bar.grid))
        .then_some(bar)
}

fn has_role(world: &World, actor: EntityUid, origin: Origin, role: &str) -> bool {
    let Some(user) = bound_owner(world, actor, origin) else {
        return false;
    };
    let (connection, control) = origin;
    let context = AdmissionContext {
        user: user.clone(),
        connection,
        round: control.round,
    };
    character_info(world, &context, actor).is_ok_and(|info| info.job.as_deref() == Some(role))
}

fn glass_stamp(world: &World, bar: Bar) -> Option<GlassStamp> {
    let item = world.get::<Item>(bar.glass)?;
    (!world.terminating_or_deleted(bar.glass) && item.identity() == bar.identity).then_some(
        GlassStamp {
            identity: item.identity(),
            location_revision: item.location_revision(),
        },
    )
}

pub(crate) fn dock_stamp(world: &World, bar: Bar) -> Option<GlassStamp> {
    let pose = world.get::<Transform>(bar.glass)?;
    let delta = pose.local_position() - center(DOCK);
    if item_location(world, bar.glass).is_some()
        || pose.parent() != Some(bar.grid)
        || pose.anchored()
        || delta.x.abs() >= 0.5
        || delta.y.abs() >= 0.5
    {
        return None;
    }
    glass_stamp(world, bar)
}

pub(crate) fn has_exact_solution(
    world: &World,
    vessel: EntityUid,
    substance: &str,
    amount: Quantity,
) -> bool {
    world.get::<Solution>(vessel).is_some_and(|solution| {
        solution.volume() == amount && solution.contents().amount(substance) == amount
    })
}

fn can_dispense(
    world: &World,
    bar: Bar,
    actor: EntityUid,
    origin: Origin,
    port: usize,
) -> Option<GlassStamp> {
    let source = bar.outlets[port];
    let (_, reagent, tile) = OUTLETS[port];
    if current_bar(world) != Some(bar)
        || world.get::<Transform>(actor)?.grid_uid() != Some(bar.grid)
        || !has_role(world, actor, origin, BARTENDER)
        || !check_worn_access(world, actor, source)
        || world.terminating_or_deleted(source)
        || !world.get::<Transform>(source).is_some_and(|pose| {
            pose.anchored()
                && pose.parent() == Some(bar.grid)
                && pose.local_position() == center(tile)
        })
        || !has_exact_solution(world, source, reagent, DOSE)
    {
        return None;
    }
    let stamp = dock_stamp(world, bar)?;
    let glass = world.get::<Solution>(bar.glass)?;
    if glass.capacity().raw() - glass.volume().raw() < DOSE.raw() {
        return None;
    }
    match (port, bar.service) {
        (0, Service::Empty) if glass.volume() == Quantity::ZERO => Some(stamp),
        (1, Service::Primed(primed))
            if stamp == primed && has_exact_solution(world, bar.glass, OUTLETS[0].1, DOSE) =>
        {
            Some(stamp)
        }
        _ => None,
    }
}

fn dispense(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    let bar = current_bar(world)?;
    let target = world.entity_by_net(input.target?)?;
    let port = bar.outlets.iter().position(|outlet| *outlet == target)?;
    let origin = input.origin?;
    let stamp = can_dispense(world, bar, actor, origin, port)?;
    check_hand_interaction(
        world,
        InteractionRequest {
            actor,
            target,
            kind: InteractionKind::Hand,
            range: 1.5,
        },
    )
    .ok()?;
    if can_dispense(world, bar, actor, origin, port) != Some(stamp) {
        return None;
    }
    let outcome = transfer(world, target, bar.glass, DOSE).ok()?;
    if outcome.moved.volume() != DOSE {
        return None;
    }
    let service = if port == 0 {
        Service::Primed(stamp)
    } else if outcome
        .reactions
        .applications
        .iter()
        .any(|reaction| reaction.id == PRODUCT)
        && has_exact_solution(world, bar.glass, PRODUCT, SIP)
    {
        Service::Mixed
    } else {
        return None;
    };
    if let Some(site) = world.resource_mut::<Bar>().filter(|site| **site == bar) {
        site.service = service;
    }
    Some(())
}

struct BarServing {
    origin: Origin,
    remaining: u32,
}
impl Component for BarServing {}

fn held_serving(world: &World, bar: Bar, actor: EntityUid, origin: Origin) -> Option<GlassStamp> {
    if current_bar(world) != Some(bar)
        || bar.service != Service::Mixed
        || !has_role(world, actor, origin, PASSENGER)
        || world.get::<Transform>(actor)?.grid_uid() != Some(bar.grid)
        || active_hand_item(world, actor) != Ok(Some(bar.glass))
        || world.get::<Transform>(bar.glass)?.parent() != Some(actor)
        || !has_exact_solution(world, bar.glass, PRODUCT, SIP)
    {
        return None;
    }
    glass_stamp(world, bar)
}

fn compatible_intake(world: &World, actor: EntityUid) -> bool {
    world
        .get::<Metabolism>(actor)
        .is_some_and(|state| state.has_stage(DIGESTION) && !state.has_pending_substance(PRODUCT))
}

fn sip(world: &mut World, actor: EntityUid, origin: Origin) -> Option<()> {
    let bar = current_bar(world)?;
    let stamp = held_serving(world, bar, actor, origin)?;
    check_actor_action(world, actor, ACTION_INTERACT, ActionStage::Start).ok()?;
    if held_serving(world, bar, actor, origin) != Some(stamp) || !compatible_intake(world, actor) {
        return None;
    }
    world
        .add_component(
            actor,
            BarServing {
                origin,
                remaining: SIP.raw(),
            },
        )
        .ok()?;
    let withdrawal = SolutionWithdrawal {
        vessel: bar.glass,
        substance: PRODUCT,
        quantity: SIP,
    };
    let taken = ingest_exact_checked(world, actor, withdrawal, |world| {
        held_serving(world, bar, actor, origin) == Some(stamp)
            && compatible_intake(world, actor)
            && world
                .get::<BarServing>(actor)
                .is_some_and(|serving| serving.origin == origin)
    });
    if taken.is_err() {
        world.remove_component::<BarServing>(actor);
        return None;
    }
    world.resource_mut::<Bar>()?.service = Service::Served;
    Some(())
}

struct GrandBarSystem;

impl System for GrandBarSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<ParticipantAdmitted, _>(|world, event| {
            let body = event.admission.body;
            if event.admission.public_role.as_deref() != Some(PASSENGER)
                || world.has::<Metabolism>(body)
                || !world.resource::<Bar>().is_some_and(|bar| {
                    bar.round == event.context.round
                        && world.get::<Transform>(body).and_then(Transform::grid_uid)
                            == Some(bar.grid)
                })
            {
                return;
            }
            if let Ok(metabolism) = Metabolism::from_profile(world, PROFILE) {
                let _ = world.add_component(body, metabolism);
            }
        });
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.state != ButtonState::Down {
                return;
            }
            match input.function.as_ref() {
                "Use" => {
                    let _ = dispense(world, actor, input);
                }
                "ActivateItemInHand" => {
                    if let Some(origin) = input.origin {
                        let _ = sip(world, actor, origin);
                    }
                }
                _ => (),
            }
        });
        init.subscribe::<BarServing, PlayerDetached, _>(|world, actor, _| {
            world.remove_component::<BarServing>(actor);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            world.remove_resource::<Bar>();
        });
        init.subscribe::<BarServing, MetabolismStageApplied, _>(|world, actor, event| {
            let processed = event.processed.amount(PRODUCT).raw();
            if event.stage != DIGESTION || processed == 0 {
                return;
            }
            let Some(serving) = world.get::<BarServing>(actor) else { return };
            let remaining = serving.remaining.checked_sub(processed);
            if !has_role(world, actor, serving.origin, PASSENGER) {
                world.remove_component::<BarServing>(actor);
                return;
            }
            if let Some(remaining) = remaining.filter(|amount| *amount > 0) {
                world.get_mut::<BarServing>(actor).unwrap().remaining = remaining;
                return;
            }
            world.remove_component::<BarServing>(actor);
            if remaining == Some(0) && let Err(error) = apply_status(world, actor, STATUS) {
                tracing::warn!(target: "ext_station", ?actor, ?error, "Grand bar status could not be applied");
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<BarServing>::new("CrucibleGrandBarServing"))
        .system(GrandBarSystem);
}
