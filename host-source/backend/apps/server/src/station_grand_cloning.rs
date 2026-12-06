//! Opt-in simulation of a Grand medbay cloning workstation.

use crucible_access::check_worn_access;
use crucible_damage::Damageable;
use crucible_device_network::{
    DeviceSignal, Direction, connect_ports, enqueue_signal, register_port, route_signal,
    unregister_port,
};
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{
    Hands, InteractionKind, InteractionRequest, active_hand_item, check_hand_interaction,
    check_reach,
};
use crucible_items::{Item, equipment_location, equipped_item, move_to_slot};
use crucible_loop::{LateAdmissions, Participant, RoundRestartCleanup};
use crucible_map::{
    TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile, set_parent_with,
};
use crucible_physics::ecs::Fixtures;
use crucible_players::NetUserId;
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, send_network_event,
};
use crucible_roles::{AdmissionContext, replace_observed_body, temporary_observer_for_body};
use crucible_vitals::{VitalState, Vitals};

use super::grand_chemistry::{current_round, mount};
use super::station_device_input::{Origin, device_use_tick_is_current};
use crucible_roles::bound_input_owner as bound_owner;

pub(crate) const SCANNER: &str = "CrucibleGrandCloningScanner";
const CONSOLE: &str = "CrucibleGrandCloningConsole";
const POD: &str = "CrucibleGrandCloningPod";
const BIOMASS: &str = "CrucibleGrandBiomassPack";
pub(crate) const SLOT: &str = "biomass";
pub(crate) const SCAN_OUT: &str = "identity-scan";
pub(crate) const SCAN_IN: &str = "identity-record";
const SCANNER_CELL: Vector2i = Vector2i::new(15, 44);
const CONSOLE_CELL: Vector2i = Vector2i::new(15, 45);
const POD_CELL: Vector2i = Vector2i::new(14, 45);
const BIOMASS_CELL: Vector2i = Vector2i::new(15, 43);
pub(crate) const EXIT_CELL: Vector2i = Vector2i::new(13, 45);
const SCAN_TTL: u32 = 300;
pub(crate) const INCUBATION: u32 = 12;
const STATUS: &str = "station.cloning.status";

struct ScanReceiver;
impl Component for ScanReceiver {}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Site {
    pub(crate) round: u32,
    grid: EntityUid,
    pub(crate) scanner: EntityUid,
    pub(crate) console: EntityUid,
    pub(crate) pod: EntityUid,
    pub(crate) biomass: EntityUid,
}

#[derive(Clone)]
pub(crate) struct Sample {
    serial: u64,
    pub(crate) donor: EntityUid,
    observer: AdmissionContext,
    expires: Tick,
    pub(crate) delivered: bool,
}

#[derive(Clone, Copy)]
pub(crate) struct Incubation {
    operator: EntityUid,
    origin: Origin,
    serial: u64,
    pub(crate) finishes: Tick,
}

pub(crate) struct Cloning {
    pub(crate) site: Site,
    serial: u64,
    pub(crate) sample: Option<Sample>,
    pub(crate) incubation: Option<Incubation>,
}

pub(crate) fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

fn clear_deck(world: &World, grid: EntityUid, cell: Vector2i) -> bool {
    let Some(steel) = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
    else {
        return false;
    };
    get_tile(world, grid, cell).is_some_and(|tile| tile.type_id == steel)
        && !entities_on_tile(world, grid, cell)
            .into_iter()
            .any(|entity| {
                world.has::<Fixtures>(entity)
                    || world.has::<Item>(entity)
                    || world.has::<Vitals>(entity)
            })
}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    if world.resource::<Cloning>().is_some()
        || [
            SCANNER_CELL,
            CONSOLE_CELL,
            POD_CELL,
            BIOMASS_CELL,
            EXIT_CELL,
        ]
        .into_iter()
        .any(|cell| !clear_deck(world, grid, cell))
    {
        return Err("Grand cloning needs its clear Medbay deck cells".into());
    }
    let mut created = Vec::new();
    let result = (|| {
        let scanner = mount(
            world,
            &mut created,
            grid,
            SCANNER,
            center(SCANNER_CELL),
            true,
        )?;
        let console = mount(
            world,
            &mut created,
            grid,
            CONSOLE,
            center(CONSOLE_CELL),
            true,
        )?;
        let pod = mount(world, &mut created, grid, POD, center(POD_CELL), true)?;
        let biomass = mount(
            world,
            &mut created,
            grid,
            BIOMASS,
            center(BIOMASS_CELL),
            false,
        )?;
        register_port(world, scanner, SCAN_OUT, Direction::Output)
            .map_err(|error| format!("Grand cloning scanner port: {error}"))?;
        register_port(world, console, SCAN_IN, Direction::Input)
            .map_err(|error| format!("Grand cloning console port: {error}"))?;
        connect_ports(world, scanner, SCAN_OUT, console, SCAN_IN)
            .map_err(|error| error.to_string())?;
        world
            .add_component(console, ScanReceiver)
            .map_err(|error| format!("Grand cloning receiver: {error:?}"))?;
        Ok(Site {
            round,
            grid,
            scanner,
            console,
            pod,
            biomass,
        })
    })();
    match result {
        Ok(site) => {
            world.insert_resource(Cloning {
                site,
                serial: 0,
                sample: None,
                incubation: None,
            });
            Ok(())
        }
        Err(error) => {
            for item in created {
                world.delete(item);
            }
            Err(error)
        }
    }
}

fn current(world: &World) -> Option<Site> {
    let site = world.resource::<Cloning>()?.site;
    (current_round(world)? == site.round
        && [
            (site.scanner, SCANNER_CELL),
            (site.console, CONSOLE_CELL),
            (site.pod, POD_CELL),
        ]
        .into_iter()
        .all(|(device, cell)| {
            !world.terminating_or_deleted(device)
                && world.get::<Transform>(device).is_some_and(|transform| {
                    transform.anchored()
                        && transform.parent() == Some(site.grid)
                        && transform.local_position() == center(cell)
                })
        }))
    .then_some(site)
}

pub(crate) fn linked(world: &World, site: Site) -> bool {
    route_signal(world, site.scanner, SCAN_OUT, &[1]).is_ok_and(|deliveries| {
        matches!(deliveries.as_slice(), [delivery] if delivery.target == site.console && delivery.port == SCAN_IN)
    })
}

fn operator(
    world: &World,
    site: Site,
    actor: EntityUid,
    target: EntityUid,
    origin: Origin,
) -> Option<&NetUserId> {
    let user = bound_owner(world, actor, origin)?;
    (current(world) == Some(site)
        && world.get::<Vitals>(actor)?.state() == VitalState::Alive
        && world.get::<Transform>(actor)?.grid_uid() == Some(site.grid)
        && check_worn_access(world, actor, target))
    .then_some(user)
}

pub(crate) fn donor(world: &World, site: Site, body: EntityUid) -> Option<AdmissionContext> {
    let vitals = world.get::<Vitals>(body)?;
    let total = world.get::<Damageable>(body)?.total();
    let transform = world.get::<Transform>(body)?;
    if vitals.state() != VitalState::Dead
        || vitals.profile().state_for_damage(total) != VitalState::Dead
        || world.entity_meta(body)?.prototype() != Some("MobHuman")
        || transform.parent() != Some(site.grid)
        || (transform.local_position() - center(SCANNER_CELL)).length() > 1.25
    {
        return None;
    }
    temporary_observer_for_body(world, body)
}

fn capture(world: &mut World, site: Site) -> Option<()> {
    let controls = world.resource::<Cloning>()?;
    if controls.incubation.is_some() || !linked(world, site) {
        return None;
    }
    let serial = controls.serial.checked_add(1)?;
    let mut nearby = world
        .query::<Vitals>()
        .into_snapshot()
        .into_iter()
        .filter_map(|body| donor(world, site, body).map(|observer| (body, observer)));
    let (body, observer) = nearby.next()?;
    if nearby.next().is_some() {
        return None;
    }
    let expires = Tick(world.current_tick().0.checked_add(SCAN_TTL)?);
    if enqueue_signal(world, site.scanner, SCAN_OUT, &serial.to_le_bytes()).ok()? != 1 {
        return None;
    }
    let state = world.resource_mut::<Cloning>()?;
    state.serial = serial;
    state.sample = Some(Sample {
        serial,
        donor: body,
        observer,
        expires,
        delivered: false,
    });
    Some(())
}

fn receive_scan(world: &mut World, console: EntityUid, input: &DeviceSignal) -> Option<()> {
    let site = current(world)?;
    let sample = current_sample(world, site)?;
    if console != site.console
        || input.source != site.scanner
        || input.port != SCAN_IN
        || input.payload.as_slice() != sample.serial.to_le_bytes()
    {
        return None;
    }
    world.resource_mut::<Cloning>()?.sample.as_mut()?.delivered = true;
    Some(())
}

fn load_pack(world: &mut World, site: Site, actor: EntityUid, item: EntityUid) -> Option<()> {
    if item != site.biomass || equipped_item(world, site.pod, SLOT).is_some() {
        return None;
    }
    let from = equipment_location(world, item)?.clone();
    if from.owner != actor || world.get::<Transform>(item)?.parent() != Some(actor) {
        return None;
    }
    move_to_slot(world, item, Some(&from), site.pod, SLOT).ok()?;
    if set_parent_with(world, item, site.pod, Vec2::ZERO, 0.0).is_err() {
        let inserted = equipment_location(world, item).cloned();
        let _ = move_to_slot(world, item, inserted.as_ref(), actor, &from.slot);
        return None;
    }
    world.dirty::<Hands>(actor);
    Some(())
}

fn current_sample(world: &World, site: Site) -> Option<&Sample> {
    let sample = world.resource::<Cloning>()?.sample.as_ref()?;
    (world.current_tick() <= sample.expires
        && linked(world, site)
        && donor(world, site, sample.donor).as_ref() == Some(&sample.observer))
    .then_some(sample)
}

fn ready(world: &World, site: Site) -> Option<&Sample> {
    let sample = current_sample(world, site)?;
    (sample.delivered
        && equipped_item(world, site.pod, SLOT) == Some(site.biomass)
        && world.get::<Transform>(site.biomass)?.parent() == Some(site.pod))
    .then_some(sample)
}

fn begin(world: &mut World, site: Site, actor: EntityUid, origin: Origin) -> Option<()> {
    if world.resource::<Cloning>()?.incubation.is_some() || !clear_deck(world, site.grid, EXIT_CELL)
    {
        return None;
    }
    let sample = ready(world, site)?;
    let serial = sample.serial;
    let finishes = Tick(world.current_tick().0.checked_add(INCUBATION)?);
    world.resource_mut::<Cloning>()?.incubation = Some(Incubation {
        operator: actor,
        origin,
        serial,
        finishes,
    });
    Some(())
}

fn feedback(world: &mut World, user: NetUserId, text: &str) {
    send_network_event(
        world,
        EventTarget::Player(user),
        STATUS,
        NeutralValue::str(text),
    );
}

fn use_machine(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || !device_use_tick_is_current(world.current_tick(), input.client_tick)
    {
        return None;
    }
    let site = current(world)?;
    let target = world.entity_by_net(input.target?)?;
    if ![site.scanner, site.console, site.pod].contains(&target) {
        return None;
    }
    let origin = input.origin?;
    let user = operator(world, site, actor, target, origin)?.clone();
    let held = active_hand_item(world, actor).ok()?;
    let kind = match (target == site.pod, held) {
        (true, Some(used)) if used == site.biomass => InteractionKind::Using { used },
        (false, None) => InteractionKind::Hand,
        _ => return None,
    };
    check_hand_interaction(
        world,
        InteractionRequest {
            actor,
            target,
            kind,
            range: 2.0,
        },
    )
    .ok()?;
    if operator(world, site, actor, target, origin) != Some(&user)
        || active_hand_item(world, actor).ok()? != held
    {
        return None;
    }
    let text = if target == site.scanner {
        capture(world, site)?;
        "Identity scan sent to the cloning console."
    } else if target == site.pod {
        load_pack(world, site, actor, held?)?;
        "Biomass pack loaded."
    } else {
        begin(world, site, actor, origin)?;
        "Cloning cycle started."
    };
    feedback(world, user, text);
    Some(())
}

fn cycle_operator(world: &World, site: Site, cycle: Incubation) -> Option<&NetUserId> {
    let user = operator(world, site, cycle.operator, site.console, cycle.origin)?;
    check_reach(
        world,
        InteractionRequest {
            actor: cycle.operator,
            target: site.console,
            kind: InteractionKind::Hand,
            range: 2.0,
        },
    )
    .ok()?;
    (ready(world, site)?.serial == cycle.serial).then_some(user)
}

type PrepareBody = fn(&mut World, EntityUid, EntityUid);

fn hatch(
    world: &mut World,
    site: Site,
    cycle: Incubation,
    prepare_body: PrepareBody,
) -> Option<()> {
    let operator_user = cycle_operator(world, site, cycle)?.clone();
    let sample = ready(world, site)?.clone();
    let mut created = Vec::new();
    let Some(body) = mount(
        world,
        &mut created,
        site.grid,
        "MobHuman",
        center(EXIT_CELL),
        false,
    )
    .ok() else {
        for entity in created {
            world.delete(entity);
        }
        return None;
    };
    if world
        .get::<Vitals>(body)
        .is_none_or(|vitals| vitals.state() != VitalState::Alive)
        || cycle_operator(world, site, cycle) != Some(&operator_user)
    {
        world.delete(body);
        return None;
    }
    let Ok(assignment) = replace_observed_body(world, &sample.observer, sample.donor, body) else {
        world.delete(body);
        return None;
    };
    world.delete(site.biomass);
    prepare_body(world, sample.donor, body);
    if let Some(role) = assignment.public_role {
        LateAdmissions::record(
            world,
            site.round,
            Participant {
                player: sample.observer.user.clone(),
                role,
                entity: Some(body),
            },
        );
    }
    world.resource_mut::<Cloning>()?.sample = None;
    feedback(world, operator_user, "Cloning cycle complete.");
    feedback(
        world,
        sample.observer.user,
        "You are awake in the cloning bay.",
    );
    Some(())
}

struct GrandCloning {
    prepare_body: PrepareBody,
}

impl System for GrandCloning {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = use_machine(world, actor, input);
        });
        init.subscribe::<ScanReceiver, DeviceSignal, _>(|world, console, event| {
            let _ = receive_scan(world, console, event);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if let Some(state) = world.resource::<Cloning>()
                && state.site.round == event.round
            {
                let site = state.site;
                world.remove_resource::<Cloning>();
                let _ = unregister_port(world, site.scanner, SCAN_OUT);
                let _ = unregister_port(world, site.console, SCAN_IN);
                for fixture in [site.scanner, site.console, site.pod, site.biomass] {
                    world.delete(fixture);
                }
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let Some(state) = world.resource::<Cloning>() else {
            return;
        };
        if state.sample.is_none() && state.incubation.is_none() {
            return;
        }
        let site = current(world);
        let Some(cycle) = state.incubation else {
            if state.sample.is_some() && site.and_then(|site| current_sample(world, site)).is_none()
            {
                world.resource_mut::<Cloning>().unwrap().sample = None;
            }
            return;
        };
        let valid = site.filter(|site| {
            cycle_operator(world, *site, cycle).is_some() && clear_deck(world, site.grid, EXIT_CELL)
        });
        if valid.is_some() && world.current_tick() < cycle.finishes {
            return;
        }
        world.resource_mut::<Cloning>().unwrap().incubation = None;
        if valid
            .and_then(|site| hatch(world, site, cycle, self.prepare_body))
            .is_none()
        {
            if let Some(state) = world.resource_mut::<Cloning>() {
                state.sample = None;
            }
            if let Some(user) = bound_owner(world, cycle.operator, cycle.origin).cloned() {
                feedback(
                    world,
                    user,
                    "Cloning cycle cancelled. Scan the patient again.",
                );
            }
        }
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>, prepare_body: PrepareBody) {
    ctx.component(
        ComponentSpec::<ScanReceiver>::new("StationCloningScanReceiver").persisted(false),
    );
    ctx.system(GrandCloning { prepare_body });
}
