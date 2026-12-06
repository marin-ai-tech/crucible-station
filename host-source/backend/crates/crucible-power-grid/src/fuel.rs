//! Bound solid-stack refueling for explicitly configured metered generators.
use std::{collections::BTreeMap, num::NonZeroU32};

use crucible_ecs::{
    Component, ComponentAdd, ComponentLifeStage, ComponentRemove, EntityUid, System, SystemInit,
    World,
};
use crucible_ext::{ComponentData, ComponentSpec, CoreModule, FieldError, RegisterContext};
use crucible_interaction::{
    ACTION_INTERACT, ActionStage, Hands, InteractUsing, InteractionKind, InteractionRequest,
    active_hand_item, check_actor_action, check_reach, interact_from_hand,
};
use crucible_items::{Item, ItemLocation, Stack, StackWithdrawal, consume_stacks, item_location};
use crucible_proto::{FieldType, PrototypeSet};

use crucible_players::{ConnectionId, PlayerControlled, Players};
use crucible_replication::{ButtonState, InputCommandReceived, InputControl};
use crucible_roles::{AdmissionContext, is_authoritative};

use crate::MeteredPowerSource;

const COMPONENT: &str = "PacmanFuelPort";
const FUEL_KIND: &str = "fuelKind";
const CREDITS_PER_ITEM: &str = "creditsPerItem";
const DEFAULT_FUEL_KIND: &str = "CrucibleSolidFuel";
const DEFAULT_CREDITS: u64 = 4;

/// An explicitly authored original PACMAN-like solid fuel input.
#[derive(Clone, PartialEq, Eq)]
pub struct PacmanFuelPort {
    kind: String,
    credits: u64,
    accepted: u64,
}
impl Component for PacmanFuelPort {}

impl Default for PacmanFuelPort {
    fn default() -> Self {
        Self {
            kind: DEFAULT_FUEL_KIND.to_owned(),
            credits: DEFAULT_CREDITS,
            accepted: 0,
        }
    }
}

fn read_port(data: &ComponentData<'_>) -> Result<PacmanFuelPort, FieldError> {
    let invalid = |field: &str, message: &str| FieldError {
        component: data.component().to_owned(),
        field: field.to_owned(),
        pos: data.get(field).map(|value| value.pos),
        message: message.to_owned(),
    };
    let mut port = PacmanFuelPort::default();
    if let Some(kind) = data.string(FUEL_KIND)? {
        if kind.is_empty() || kind.trim() != kind {
            return Err(invalid(FUEL_KIND, "expected an exact nonempty Stack.kind"));
        }
        port.kind = kind;
    }
    if let Some(credits) = data.int(CREDITS_PER_ITEM)? {
        port.credits = u64::try_from(credits)
            .ok()
            .filter(|&value| value > 0)
            .ok_or_else(|| invalid(CREDITS_PER_ITEM, "expected positive fuel credits"))?;
    }
    Ok(port)
}

#[derive(Default)]
struct FuelGenerations {
    next: u64,
    ports: BTreeMap<EntityUid, u64>,
    sources: BTreeMap<EntityUid, u64>,
    pending: Option<FuelScope>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct FuelAuthority {
    actor: EntityUid,
    target: EntityUid,
    connection: ConnectionId,
    control: InputControl,
    sequence: u32,
}

#[derive(Clone, Copy)]
struct FuelScope {
    input: FuelAuthority,
    claimed: bool,
}

fn session_is_current(world: &World, input: FuelAuthority) -> bool {
    let Some(players) = world.resource::<Players>() else {
        return false;
    };
    let Some(user) = players.user_of(input.actor) else {
        return false;
    };
    let Some(session) = players.session(user) else {
        return false;
    };
    if !world.has::<PlayerControlled>(input.actor)
        || input.control.entity != input.actor
        || session.connection() != input.connection
        || session.control_generation() != input.control.generation
    {
        return false;
    }
    let Ok(context) = AdmissionContext::capture(world, user, input.connection) else {
        return false;
    };
    context.round == input.control.round && is_authoritative(world, &context, input.actor)
}

fn authorized(world: &World, input: FuelAuthority) -> bool {
    let Some(g) = world.resource::<FuelGenerations>() else {
        return false;
    };
    g.pending
        .is_some_and(|scope| scope.input == input && scope.claimed)
        && session_is_current(world, input)
}

fn added(world: &mut World, uid: EntityUid, port: bool) {
    let Some(generations) = world.resource_mut::<FuelGenerations>() else {
        return;
    };
    let next = generations.next.checked_add(1);
    if let Some(next) = next {
        generations.next = next;
    }
    let map = if port {
        &mut generations.ports
    } else {
        &mut generations.sources
    };
    if let Some(next) = next {
        map.insert(uid, next);
    } else {
        map.remove(&uid);
    }
}

struct FuelOffer {
    actor: EntityUid,
    target: EntityUid,
    item: EntityUid,
    location: ItemLocation,
    location_revision: u64,
    item_count: u32,
    source: MeteredPowerSource,
    port: PacmanFuelPort,
    port_generation: u64,
    source_generation: u64,
}

fn capture(world: &World, request: InteractionRequest) -> Option<FuelOffer> {
    let InteractionKind::Using { used: item } = request.kind else {
        return None;
    };
    if check_reach(world, request).is_err()
        || active_hand_item(world, request.actor) != Ok(Some(item))
        || world.terminating_or_deleted(request.target)
        || world.component_stage::<PacmanFuelPort>(request.target)? >= ComponentLifeStage::Stopping
        || world.component_stage::<MeteredPowerSource>(request.target)?
            >= ComponentLifeStage::Stopping
        || world.component_stage::<Stack>(item)? >= ComponentLifeStage::Stopping
    {
        return None;
    }
    let generations = world.resource::<FuelGenerations>()?;
    let port_generation = *generations.ports.get(&request.target)?;
    let source_generation = *generations.sources.get(&request.target)?;
    let port = world.get::<PacmanFuelPort>(request.target)?;
    let source = *world.get::<MeteredPowerSource>(request.target)?;
    let stack = world.get::<Stack>(item)?;
    if stack.kind() != port.kind.as_str()
        || stack.count() == 0
        || source.reserve().checked_add(port.credits)? > source.capacity()
        || port.accepted.checked_add(1).is_none()
    {
        return None;
    }
    Some(FuelOffer {
        actor: request.actor,
        target: request.target,
        item,
        location: item_location(world, item)?.clone(),
        location_revision: world.get::<Item>(item)?.location_revision(),
        item_count: stack.count(),
        source,
        port: port.clone(),
        port_generation,
        source_generation,
    })
}

fn commit(world: &mut World, request: InteractionRequest, offer: FuelOffer) -> bool {
    if request.actor != offer.actor
        || request.target != offer.target
        || request.kind != (InteractionKind::Using { used: offer.item })
        || check_reach(world, request).is_err()
        || active_hand_item(world, offer.actor) != Ok(Some(offer.item))
        || world.terminating_or_deleted(offer.target)
        || world
            .component_stage::<PacmanFuelPort>(offer.target)
            .is_none_or(|s| s >= ComponentLifeStage::Stopping)
        || world
            .component_stage::<MeteredPowerSource>(offer.target)
            .is_none_or(|s| s >= ComponentLifeStage::Stopping)
        || world.resource::<FuelGenerations>().is_none_or(|g| {
            g.ports.get(&offer.target) != Some(&offer.port_generation)
                || g.sources.get(&offer.target) != Some(&offer.source_generation)
        })
        || world.get::<PacmanFuelPort>(offer.target) != Some(&offer.port)
        || world.get::<MeteredPowerSource>(offer.target) != Some(&offer.source)
        || world
            .get::<Stack>(offer.item)
            .is_none_or(|s| s.kind() != offer.port.kind.as_str() || s.count() != offer.item_count)
        || item_location(world, offer.item) != Some(&offer.location)
        || world
            .get::<Item>(offer.item)
            .is_none_or(|i| i.location_revision() != offer.location_revision)
    {
        return false;
    }
    // consume_stacks validates the exact held item and performs no callbacks. The
    // source and port cannot change between its successful return and these writes.
    if consume_stacks(
        world,
        &[StackWithdrawal {
            source: offer.item,
            location: &offer.location,
            location_revision: offer.location_revision,
            kind: &offer.port.kind,
            amount: NonZeroU32::new(1).expect("one is nonzero"),
        }],
    )
    .is_err()
    {
        return false;
    }
    world
        .get_mut::<MeteredPowerSource>(offer.target)
        .expect("prevalidated source")
        .credit_prevalidated(offer.port.credits);
    world
        .get_mut::<PacmanFuelPort>(offer.target)
        .expect("prevalidated port")
        .accepted += 1;
    world.dirty::<MeteredPowerSource>(offer.target);
    world.dirty::<PacmanFuelPort>(offer.target);
    true
}

struct PacmanFuelSystem;
impl System for PacmanFuelSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.insert_resource(FuelGenerations::default());
        init.subscribe::<PacmanFuelPort, ComponentAdd, _>(|world, uid, _| added(world, uid, true));
        init.subscribe::<MeteredPowerSource, ComponentAdd, _>(|world, uid, _| {
            added(world, uid, false)
        });
        init.subscribe::<PacmanFuelPort, ComponentRemove, _>(|world, uid, _| {
            if let Some(g) = world.resource_mut::<FuelGenerations>() {
                g.ports.remove(&uid);
            }
        });
        init.subscribe::<MeteredPowerSource, ComponentRemove, _>(|world, uid, _| {
            if let Some(g) = world.resource_mut::<FuelGenerations>() {
                g.sources.remove(&uid);
            }
        });
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
                return;
            }
            let Some((connection, control)) = input.origin else {
                return;
            };
            let Some(target) = input.target.and_then(|net| world.entity_by_net(net)) else {
                return;
            };
            if !world.has::<PacmanFuelPort>(target) {
                return;
            }
            let authority = FuelAuthority {
                actor,
                target,
                connection,
                control,
                sequence: input.sequence,
            };
            if !session_is_current(world, authority) {
                return;
            }
            let Ok(Some(item)) = active_hand_item(world, actor) else {
                return;
            };
            let Some(g) = world.resource_mut::<FuelGenerations>() else {
                return;
            };
            let previous = g.pending.replace(FuelScope {
                input: authority,
                claimed: false,
            });
            let _ = interact_from_hand(
                world,
                InteractionRequest {
                    actor,
                    target,
                    kind: InteractionKind::Using { used: item },
                    range: 1.5,
                },
            );
            if let Some(g) = world.resource_mut::<FuelGenerations>() {
                g.pending = previous;
            }
        });
        init.subscribe::<PacmanFuelPort, InteractUsing, _>(|world, uid, event| {
            if event.handled || event.request.target != uid {
                return;
            }
            event.handled = true;
            let Some(scope) = world
                .resource_mut::<FuelGenerations>()
                .and_then(|g| g.pending.as_mut())
            else {
                return;
            };
            if scope.claimed {
                return;
            }
            scope.claimed = true;
            let authority = scope.input;
            if authority.actor != event.request.actor
                || authority.target != uid
                || !authorized(world, authority)
            {
                return;
            }
            let Some(offer) = capture(world, event.request) else {
                return;
            };
            if check_actor_action(world, offer.actor, ACTION_INTERACT, ActionStage::Start).is_err()
            {
                return;
            }
            if authorized(world, authority) {
                let _ = commit(world, event.request, offer);
            }
        });
    }
}

/// Server input is accepted only from the current bound player and round.
pub struct PacmanFuelModule;
impl CoreModule for PacmanFuelModule {
    fn id(&self) -> &'static str {
        "pacman-fuel"
    }
    fn dependencies(&self) -> &'static [&'static str] {
        &["power-grid", "interaction", "replication", "roles"]
    }
    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.component(
            ComponentSpec::<PacmanFuelPort>::new(COMPONENT)
                .field(FUEL_KIND, FieldType::String)
                .field(CREDITS_PER_ITEM, FieldType::Int)
                .from_prototype(read_port),
        );
        ctx.system(PacmanFuelSystem);
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        let entities = || {
            set.iter_kind("entity")
                .filter(|prototype| !prototype.is_abstract)
        };
        let mut diagnostics = Vec::new();
        for entity in entities() {
            let Some(component) = entity.component(COMPONENT) else {
                continue;
            };
            let data = ComponentData::new(COMPONENT, &component.data);
            if data.get(FUEL_KIND).is_none() && data.get(CREDITS_PER_ITEM).is_none() {
                continue;
            }
            let port = match read_port(&data) {
                Ok(port) => port,
                Err(error) => {
                    diagnostics.push(format!("{}: {}: {error}", entity.file, entity.id));
                    continue;
                }
            };
            if !entities().any(|candidate| {
                candidate
                    .component("Stack")
                    .and_then(|stack| stack.data.get("kind"))
                    .and_then(|kind| kind.as_str())
                    == Some(port.kind.as_str())
            }) {
                diagnostics.push(format!(
                    "{}: {}: no item defines Stack.kind {}",
                    entity.file, entity.id, port.kind,
                ));
            }
            let capacity = entity
                .component("MeteredPowerSource")
                .and_then(|source| {
                    ComponentData::new("MeteredPowerSource", &source.data)
                        .int("capacity")
                        .ok()
                        .flatten()
                })
                .and_then(|capacity| u64::try_from(capacity).ok());
            if capacity.is_none_or(|capacity| capacity < port.credits) {
                diagnostics.push(format!(
                    "{}: {}: fuel credits exceed the metered source capacity",
                    entity.file, entity.id,
                ));
            }
        }
        diagnostics
    }
}
