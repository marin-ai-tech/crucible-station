//! Original handheld wiring through the standard server interaction path.
use crucible_access::check_access;
use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{ComponentSpec, CoreModule, RegisterContext};
use crucible_interaction::{
    AfterInteract, Hands, InteractionKind, InteractionRequest, LocalizedMessage, active_hand_item,
    check_reach, interact_from_hand, send_feedback,
};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_players::{ConnectionId, Players, SessionStatus};
use crucible_proto::{FieldType, PrototypeSet};
use crucible_replication::{ButtonState, InputCommandReceived};

use crate::ecs_bridge::{network_revision, port_direction};
use crate::{Direction, connect_ports, disconnect_ports};

const RANGE: f32 = 2.0;
const SELECTION_TICKS: u32 = 300;

#[derive(Clone, Copy, Eq, PartialEq)]
struct Assignment {
    actor: EntityUid,
    connection: ConnectionId,
    generation: u64,
    round: u32,
}

impl Assignment {
    fn current(world: &World, actor: EntityUid) -> Option<Self> {
        let phase = world.resource::<CurrentRoundPhase>()?;
        let players = world.resource::<Players>()?;
        let session = players.session(players.user_of(actor)?)?;
        (phase.phase == RoundPhase::InRound
            && session.status() == SessionStatus::InGame
            && session.entity() == Some(actor))
        .then(|| Self {
            actor,
            connection: session.connection(),
            generation: session.control_generation(),
            round: phase.round,
        })
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
struct Selection {
    assignment: Assignment,
    source: EntityUid,
    tick: Tick,
    revision: u64,
}

struct WiringTool {
    remove: bool,
    selected: Option<Selection>,
}
impl Component for WiringTool {}

struct WiringPorts {
    output: Option<String>,
    input: Option<String>,
}
impl Component for WiringPorts {}

#[derive(Default)]
struct BoundWiringAttempt(Option<(InteractionRequest, Assignment)>);

/// Optional module for original data-defined link and unlink tools.
pub struct DeviceWiringModule;
impl CoreModule for DeviceWiringModule {
    fn id(&self) -> &'static str {
        "device-wiring"
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["device-network", "interaction", "access", "replication"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.component(
            ComponentSpec::<WiringTool>::new("DeviceWiringTool")
                .field("remove", FieldType::Bool)
                .from_prototype(|data| {
                    Ok(WiringTool {
                        remove: data.bool("remove")?.unwrap_or(false),
                        selected: None,
                    })
                }),
        )
        .component(
            ComponentSpec::<WiringPorts>::new("DeviceWiringPorts")
                .field("output", FieldType::String)
                .field("input", FieldType::String)
                .from_prototype(|data| {
                    Ok(WiringPorts {
                        output: data.string("output")?,
                        input: data.string("input")?,
                    })
                }),
        )
        .resource(BoundWiringAttempt::default())
        .system(WiringInteraction);
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        set.iter_kind("entity")
            .filter(|proto| {
                !proto.is_abstract
                    && proto.component("DeviceWiringTool").is_some()
                    && (proto.component("CredentialReader").is_none()
                        || proto.component("Item").is_none())
            })
            .map(|proto| {
                format!(
                    "{}: {}: DeviceWiringTool requires Item and CredentialReader",
                    proto.file, proto.id
                )
            })
            .collect()
    }
}

struct WiringInteraction;
impl System for WiringInteraction {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
                return;
            }
            let (Some((connection, control)), Some(assignment)) =
                (input.origin, Assignment::current(world, actor))
            else {
                return;
            };
            if control.entity != actor
                || control.generation != assignment.generation
                || control.round != assignment.round
                || connection != assignment.connection
            {
                return;
            }
            let (Ok(Some(used)), Some(target)) = (
                active_hand_item(world, actor),
                input.target.and_then(|net| world.entity_by_net(net)),
            ) else {
                return;
            };
            if world.has::<WiringTool>(used) && world.has::<WiringPorts>(target) {
                let request = wiring_request(actor, used, target);
                let attempt = world.resource_mut::<BoundWiringAttempt>().unwrap();
                let previous = attempt.0.replace((request, assignment));
                let _ = interact_from_hand(world, request);
                world.resource_mut::<BoundWiringAttempt>().unwrap().0 = previous;
            }
        });
        init.subscribe::<WiringTool, AfterInteract, _>(|world, tool, event| {
            if event.handled
                || event.request.kind != (InteractionKind::Using { used: tool })
                || !world.has::<WiringPorts>(event.request.target)
            {
                return;
            }
            let attempt = world.resource_mut::<BoundWiringAttempt>().unwrap();
            let Some((request, assignment)) = attempt.0 else {
                return;
            };
            if request != event.request {
                return;
            }
            attempt.0 = None;
            event.handled = true;
            let actor = event.request.actor;
            let status = wire(world, tool, assignment, event.request.target);
            send_feedback(world, actor, LocalizedMessage::new(status));
        });
    }
}

fn wiring_request(actor: EntityUid, tool: EntityUid, target: EntityUid) -> InteractionRequest {
    InteractionRequest {
        actor,
        target,
        kind: InteractionKind::Using { used: tool },
        range: RANGE,
    }
}

fn wire(
    world: &mut World,
    tool: EntityUid,
    assignment: Assignment,
    target: EntityUid,
) -> &'static str {
    const REJECTED: &str = "device-wiring-rejected";
    let actor = assignment.actor;
    let Some(previous) = world.get::<WiringTool>(tool).map(|tool| tool.selected) else {
        return REJECTED;
    };
    if Assignment::current(world, actor) != Some(assignment)
        || active_hand_item(world, actor) != Ok(Some(tool))
        || !check_access(world, actor, tool)
        || active_hand_item(world, actor) != Ok(Some(tool))
        || Assignment::current(world, actor) != Some(assignment)
        || check_reach(world, wiring_request(actor, tool, target)).is_err()
    {
        return REJECTED;
    }
    let Some((state, revision)) = world.get::<WiringTool>(tool).zip(network_revision(world)) else {
        return REJECTED;
    };
    if state.selected != previous {
        return REJECTED;
    }
    let tick = world.current_tick();
    let selected = previous.filter(|selection| {
        selection.assignment == assignment
            && selection.revision == revision
            && tick.0.saturating_sub(selection.tick.0) < SELECTION_TICKS
    });
    if let Some(selection) = selected {
        if selection.source == target {
            world.get_mut::<WiringTool>(tool).unwrap().selected = None;
            return "device-wiring-cleared";
        }
        if let Some(input) = world
            .get::<WiringPorts>(target)
            .and_then(|ports| ports.input.as_deref())
        {
            if check_reach(world, wiring_request(actor, tool, selection.source)).is_err() {
                return REJECTED;
            }
            let Some(output) = world
                .get::<WiringPorts>(selection.source)
                .and_then(|ports| ports.output.clone())
            else {
                return REJECTED;
            };
            let input = input.to_owned();
            let edit = if state.remove {
                disconnect_ports
            } else {
                connect_ports
            };
            return match edit(world, selection.source, &output, target, &input) {
                Ok(changed) => {
                    world.get_mut::<WiringTool>(tool).unwrap().selected = None;
                    if changed {
                        "device-wiring-updated"
                    } else {
                        "device-wiring-unchanged"
                    }
                }
                Err(_) => REJECTED,
            };
        }
    }
    let Some(output) = world
        .get::<WiringPorts>(target)
        .and_then(|ports| ports.output.as_deref())
    else {
        return REJECTED;
    };
    if port_direction(world, target, output) != Some(Direction::Output) {
        return REJECTED;
    }
    world.get_mut::<WiringTool>(tool).unwrap().selected = Some(Selection {
        assignment,
        source: target,
        tick,
        revision,
    });
    "device-wiring-source-selected"
}

/// The output and input port a wiring tool joins on `uid`, when it carries wiring ports.
pub fn wiring_ports(world: &World, uid: EntityUid) -> Option<(Option<&str>, Option<&str>)> {
    world
        .get::<WiringPorts>(uid)
        .map(|ports| (ports.output.as_deref(), ports.input.as_deref()))
}

/// Whether `uid` is a wiring tool.
pub fn is_wiring_tool(world: &World, uid: EntityUid) -> bool {
    world.has::<WiringTool>(uid)
}

/// Joins `source`'s wiring output to `target`'s wiring input, or parts them with `remove`, for an
/// actor holding a wiring tool in the active hand. A window names both ends, so there is no
/// selection step; the tool's credential and the reach to both ends are checked as on the handheld
/// path. The caller vouches that `actor` is controlled in the running round. True when the
/// topology changed; the error is a short code: tool, access, too-far, ports or rejected.
pub fn wire_from_window(
    world: &mut World,
    actor: EntityUid,
    source: EntityUid,
    target: EntityUid,
    remove: bool,
) -> Result<bool, &'static str> {
    let tool = match active_hand_item(world, actor) {
        Ok(Some(tool)) if world.has::<WiringTool>(tool) => tool,
        _ => return Err("tool"),
    };
    if !check_access(world, actor, tool) {
        return Err("access");
    }
    if source == target {
        return Err("ports");
    }
    for end in [source, target] {
        if check_reach(world, wiring_request(actor, tool, end)).is_err() {
            return Err("too-far");
        }
    }
    let output = world
        .get::<WiringPorts>(source)
        .and_then(|ports| ports.output.clone())
        .ok_or("ports")?;
    let input = world
        .get::<WiringPorts>(target)
        .and_then(|ports| ports.input.clone())
        .ok_or("ports")?;
    if port_direction(world, source, &output) != Some(Direction::Output)
        || port_direction(world, target, &input) != Some(Direction::Input)
    {
        return Err("ports");
    }
    let edit = if remove {
        disconnect_ports
    } else {
        connect_ports
    };
    edit(world, source, &output, target, &input).map_err(|_| "rejected")
}
