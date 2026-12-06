//! Private medical monitoring for the live crew of an authored station.

use crucible_access::AccessCredential;
use crucible_damage::Damageable;
use crucible_ecs::{Component, ComponentStartup, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, RegisterContext, SpawnExt};
use crucible_interaction::{
    Hands, INTERACTION_FEEDBACK, InteractionKind, InteractionRequest, check_reach,
};
use crucible_items::{Item, equipped_item};
use crucible_map::{Transform, Vec2, anchor, set_parent_with};
use crucible_players::{ConnectionId, NetUserId, Players};
use crucible_power_grid::{PowerGridReady, PowerGridState, is_load_powered};
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, InputControl, NeutralValue, PrototypeOverride,
    send_network_event,
};
use crucible_roles::{AdmissionContext, is_authoritative};
use crucible_vitals::{VitalState, Vitals};

pub(crate) const DEVICE: &str = "CrucibleCrewMonitor";
const UNIFORM_SLOT: &str = "jumpsuit";
const MEDICAL_SLOT: &str = "id";
const MONITOR_RANGE: f32 = 1.5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum SensorMode {
    Off,
    Status,
    Vitals,
    Location,
}

impl SensorMode {
    fn next(self) -> Self {
        match self {
            Self::Off => Self::Status,
            Self::Status => Self::Vitals,
            Self::Vitals => Self::Location,
            Self::Location => Self::Off,
        }
    }

    fn confirmation(self) -> &'static str {
        match self {
            Self::Off => "Suit sensors off.",
            Self::Status => "Suit sensors share life status.",
            Self::Vitals => "Suit sensors share vital readings.",
            Self::Location => "Suit sensors share vital readings and location.",
        }
    }
}

#[derive(Clone, Copy)]
struct BoundControl {
    connection: ConnectionId,
    input: InputControl,
}

impl BoundControl {
    fn owner(self, world: &World) -> Option<NetUserId> {
        let actor = self.input.entity;
        let user = crucible_roles::bound_input_owner(world, actor, (self.connection, self.input))?;
        let context = AdmissionContext {
            user: user.clone(),
            connection: self.connection,
            round: self.input.round,
        };
        is_authoritative(world, &context, actor).then_some(context.user)
    }
}

struct SuitSignal {
    wear: BoundControl,
    revision: u64,
    mode: SensorMode,
}

impl Component for SuitSignal {}

struct CrewSensorUniform;

impl Component for CrewSensorUniform {}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CrewMonitor {
    grid: EntityUid,
    round: u32,
}

impl Component for CrewMonitor {}

#[derive(Clone, Copy, PartialEq, Eq)]
struct MedicalCard {
    item: EntityUid,
    item_revision: u64,
    credential: u64,
    credential_revision: u64,
}

#[derive(Clone, Copy)]
struct RequestedReading {
    control: BoundControl,
    target: EntityUid,
    card: MedicalCard,
    tick: Tick,
}

impl Component for RequestedReading {}

pub(crate) fn install(world: &mut World, grid: EntityUid, round: u32) -> Result<(), String> {
    // The authored LV cable runs through the Grand medbay entrance.
    let device = world
        .spawn_prototype(DEVICE)
        .map_err(|error| error.to_string())?;
    let result = (|| {
        set_parent_with(world, device, grid, Vec2::new(13.5, 41.5), 0.0)
            .map_err(|error| error.to_string())?;
        anchor(world, device).map_err(|error| error.to_string())?;
        world
            .add_component(device, CrewMonitor { grid, round })
            .map_err(|error| format!("{error:?}"))?;
        world
            .add_component(
                device,
                PrototypeOverride(Some("ComputerCrewMonitoring".into())),
            )
            .map_err(|error| format!("{error:?}"))?;
        Ok(())
    })();
    if result.is_err() {
        world.delete(device);
    }
    result
}

fn feedback(world: &mut World, user: NetUserId, detail: impl Into<String>) {
    let detail: String = detail.into();
    send_network_event(
        world,
        EventTarget::Player(user),
        INTERACTION_FEEDBACK,
        NeutralValue::str(detail),
    );
}

fn current_signal(world: &World, item: EntityUid, signal: &SuitSignal) -> Option<VitalState> {
    let body = signal.wear.input.entity;
    if !world.has::<CrewSensorUniform>(item)
        || signal.wear.owner(world).is_none()
        || equipped_item(world, body, UNIFORM_SLOT) != Some(item)
        || world.get::<Item>(item)?.location_revision() != signal.revision
    {
        return None;
    }
    Some(world.get::<Vitals>(body)?.state())
}

fn cycle(world: &mut World, control: BoundControl, user: NetUserId, uniform: EntityUid) {
    let actor = control.input.entity;
    if !world
        .get::<Vitals>(actor)
        .is_some_and(|vitals| vitals.state() != VitalState::Dead)
    {
        return;
    }
    let Some(revision) = world.get::<Item>(uniform).map(Item::location_revision) else {
        return;
    };
    let next = world
        .get::<SuitSignal>(uniform)
        .filter(|old| current_signal(world, uniform, old).is_some())
        .map_or(SensorMode::Off, |old| old.mode)
        .next();
    let signal = SuitSignal {
        wear: control,
        revision,
        mode: next,
    };
    if let Some(old) = world.get_mut::<SuitSignal>(uniform) {
        *old = signal;
    } else if world.add_component(uniform, signal).is_err() {
        return;
    }
    feedback(world, user, next.confirmation());
}

fn medical_card(world: &World, actor: EntityUid) -> Option<MedicalCard> {
    let item = equipped_item(world, actor, MEDICAL_SLOT)?;
    let credential = world.get::<AccessCredential>(item)?;
    credential
        .tags()
        .contains("Medical")
        .then_some(MedicalCard {
            item,
            item_revision: world.get::<Item>(item)?.location_revision(),
            credential: credential.identity(),
            credential_revision: credential.revision(),
        })
}

fn near_monitor(
    world: &World,
    actor: EntityUid,
    target: EntityUid,
    round: u32,
) -> Option<CrewMonitor> {
    if world.terminating_or_deleted(target) {
        return None;
    }
    let monitor = *world.get::<CrewMonitor>(target)?;
    let place = world.get::<Transform>(target)?;
    if monitor.round != round
        || !place.anchored()
        || place.grid_uid() != Some(monitor.grid)
        || world.get::<Transform>(actor)?.grid_uid() != Some(monitor.grid)
        || world.get::<Vitals>(actor)?.state() != VitalState::Alive
        || check_reach(
            world,
            InteractionRequest {
                actor,
                target,
                kind: InteractionKind::Hand,
                range: MONITOR_RANGE,
            },
        )
        .is_err()
    {
        return None;
    }
    Some(monitor)
}

fn request(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use"
        || input.state != ButtonState::Down
        || crucible_rounds::active_preset(world) != Some("StationGrand")
    {
        return None;
    }
    let (connection, input_control) = input.origin?;
    if input_control.entity != actor {
        return None;
    }
    let control = BoundControl {
        connection,
        input: input_control,
    };
    let user = control.owner(world)?;
    let target = world.entity_by_net(input.target?)?;
    if world.has::<CrewSensorUniform>(target)
        && equipped_item(world, actor, UNIFORM_SLOT) == Some(target)
    {
        cycle(world, control, user, target);
        return Some(());
    }
    near_monitor(world, actor, target, control.input.round)?;
    let reading = RequestedReading {
        control,
        target,
        card: medical_card(world, actor)?,
        tick: world.current_tick(),
    };
    if world
        .resource::<PowerGridState>()
        .is_some_and(|state| state.tick() == reading.tick)
    {
        publish(world, reading);
    } else {
        let _ = world.add_component(actor, reading);
    }
    Some(())
}

fn line(world: &World, monitor: CrewMonitor, item: EntityUid) -> Option<String> {
    let signal = world.get::<SuitSignal>(item)?;
    if signal.mode == SensorMode::Off || signal.wear.input.round != monitor.round {
        return None;
    }
    let state = current_signal(world, item, signal)?;
    let actor = signal.wear.input.entity;
    let transform = world.get::<Transform>(actor)?;
    if transform.grid_uid() != Some(monitor.grid) {
        return None;
    }
    let players = world.resource::<Players>()?;
    let name = players.session(players.user_of(actor)?)?.name();
    let line = match signal.mode {
        SensorMode::Off => return None,
        SensorMode::Status => format!(
            "{name} | {}",
            if state == VitalState::Dead {
                "no pulse"
            } else {
                "pulse"
            }
        ),
        SensorMode::Vitals | SensorMode::Location => {
            let damage = world.get::<Damageable>(actor)?.total();
            let mut line = format!("{name} | {state:?} | damage {}", damage.raw());
            if signal.mode == SensorMode::Location {
                let point = transform.local_position();
                line.push_str(&format!(" | location {:.2}, {:.2}", point.x, point.y));
            }
            line
        }
    };
    Some(line)
}

fn publish(world: &mut World, request: RequestedReading) -> Option<()> {
    let actor = request.control.input.entity;
    if request.tick != world.current_tick()
        || medical_card(world, actor) != Some(request.card)
        || !is_load_powered(world, request.target)
    {
        return None;
    }
    let user = request.control.owner(world)?;
    let monitor = near_monitor(world, actor, request.target, request.control.input.round)?;
    let mut lines: Vec<_> = world
        .query::<SuitSignal>()
        .into_snapshot()
        .into_iter()
        .filter_map(|uniform| line(world, monitor, uniform))
        .collect();
    lines.sort();
    let message = if lines.is_empty() {
        "Crew monitor: no active suit sensors.".to_owned()
    } else {
        format!("Crew monitor:\n{}", lines.join("\n"))
    };
    feedback(world, user, message);
    Some(())
}

struct CrewMonitorSystem;

impl System for CrewMonitorSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<CrewSensorUniform, ComponentStartup, _>(|world, uniform, _| {
            if !world.has::<PrototypeOverride>(uniform) {
                world
                    .add_component(
                        uniform,
                        PrototypeOverride(Some("ClothingUniformJumpsuitMedicalDoctor".into())),
                    )
                    .expect("crew sensor uniform requires a stock client projection");
            }
        });
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            request(world, actor, input);
        });
        init.subscribe_broadcast::<PowerGridReady, _>(|world, _| {
            for actor in world.query::<RequestedReading>().into_snapshot() {
                if let Some(reading) = world.get::<RequestedReading>(actor).copied() {
                    world.remove_component::<RequestedReading>(actor);
                    publish(world, reading);
                }
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<CrewSensorUniform>::new("StationCrewSensorUniform")
            .from_prototype(|_| Ok(CrewSensorUniform)),
    )
    .system(CrewMonitorSystem);
}
