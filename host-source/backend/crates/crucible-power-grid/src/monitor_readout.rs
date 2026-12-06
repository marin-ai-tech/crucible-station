//! Engineer-facing readout for an installed power monitor.

use crate::{PowerMonitorPoint, VoltageLayer, read_power_monitor};
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    ContextAction, ContextActionsRequested, ContextRequest, ExamineRequested, Hands,
    INTERACTION_FEEDBACK, LocalizedMessage, perform_context_action,
};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_players::{Players, SessionStatus};
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, send_network_event,
};

/// Sets which current round roles may read a monitor.
pub struct MonitorPolicy {
    pub action: &'static str,
    pub roles: &'static [&'static str],
    pub range: f32,
}

pub fn register(ctx: &mut RegisterContext<'_>, policy: MonitorPolicy) {
    ctx.resource(policy).system(PowerMonitorSystem);
}

struct PowerMonitorSystem;

impl System for PowerMonitorSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
                return;
            }
            let Some(target) = input.target.and_then(|net| world.entity_by_net(net)) else {
                return;
            };
            if !world.has::<PowerMonitorPoint>(target) || !current_input(world, actor, input) {
                return;
            }
            let Some(policy) = world.resource::<MonitorPolicy>() else {
                return;
            };
            let request = ContextRequest {
                actor,
                target,
                range: policy.range,
            };
            let action = policy.action;
            let _ = perform_context_action(world, request, action);
        });
        init.subscribe::<PowerMonitorPoint, ExamineRequested, _>(|world, monitor, request| {
            if can_read(world, request.request()) {
                request.add_line(readout(world, monitor));
            }
        });
        init.subscribe::<PowerMonitorPoint, ContextActionsRequested, _>(|world, _, query| {
            let Some(policy) = world.resource::<MonitorPolicy>() else {
                return;
            };
            query.offer(
                ContextAction {
                    id: policy.action.to_owned(),
                    label: LocalizedMessage::new("Read power monitor"),
                },
                can_read,
                read_action,
            );
        });
    }
}

fn current_input(world: &World, actor: EntityUid, input: &InputCommandReceived) -> bool {
    let Some((connection, control)) = input.origin else {
        return false;
    };
    control.entity == actor
        && world
            .resource::<CurrentRoundPhase>()
            .is_some_and(|phase| phase.round == control.round)
        && world.resource::<Players>().is_some_and(|players| {
            players
                .user_of(actor)
                .and_then(|user| players.session(user))
                .is_some_and(|session| {
                    session.connection() == connection
                        && session.control_generation() == control.generation
                })
        })
}

fn can_read(world: &World, request: ContextRequest) -> bool {
    world
        .resource::<CurrentRoundPhase>()
        .is_some_and(|phase| phase.phase == RoundPhase::InRound)
        && world.resource::<Players>().is_some_and(|players| {
            players
                .user_of(request.actor)
                .and_then(|user| players.session(user))
                .is_some_and(|session| {
                    session.status() == SessionStatus::InGame
                        && session.entity() == Some(request.actor)
                })
        })
        && world.resource::<MonitorPolicy>().is_some_and(|policy| {
            crucible_roles::round_role(world, request.actor)
                .is_some_and(|role| policy.roles.contains(&role.as_str()))
        })
}

fn read_action(world: &mut World, request: ContextRequest) {
    let Some(user) = world
        .resource::<Players>()
        .and_then(|players| players.user_of(request.actor))
        .cloned()
    else {
        return;
    };
    let report = readout(world, request.target);
    send_network_event(
        world,
        EventTarget::Player(user),
        INTERACTION_FEEDBACK,
        NeutralValue::str(report.key),
    );
}

fn readout(world: &World, monitor: EntityUid) -> LocalizedMessage {
    let Some(reading) = read_power_monitor(world, monitor) else {
        return LocalizedMessage::new("Power monitor: no committed reading");
    };
    let voltage = match reading.connection.layer {
        VoltageLayer::High => "HV",
        VoltageLayer::Medium => "MV",
        VoltageLayer::Low => "LV",
    };
    let cell = reading.connection.cell;
    let prefix = format!(
        "Power monitor {voltage} ({}, {}) at tick {}",
        cell.x, cell.y, reading.tick
    );
    LocalizedMessage::new(match reading.network {
        Some(network) => format!(
            "{prefix}: supplied {}, requested {}, delivered {}, reserve {}, unpowered loads {}",
            network.supplied,
            network.requested,
            network.delivered,
            network.reserve,
            network.unpowered_loads
        ),
        None => format!("{prefix}: disconnected"),
    })
}
