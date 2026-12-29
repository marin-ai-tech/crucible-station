use std::collections::BTreeMap;

use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::{ENTITY_KIND, Prototypes, RegisterContext, SpawnExt};
use crucible_loop::{
    CurrentRoundPhase, ObjectiveOutcome, RoundPhase, RoundRestartCleanup, RoundStarted, TickPhase,
};
use crucible_map::{LoadedMap, Transform, Vec2, place, to_local, world_position};
use crucible_players::{ConnectionId, NetUserId, Players, SessionStatus};
use crucible_proto::Node;
use crucible_roles::{
    AdmissionContext, LobbyRoleConsentAvailable, LobbyRoleConsentChanged, Mind, PrivateRole,
    grant_private_role, is_authoritative,
};
use crucible_rounds::{
    RoundObjectiveProvider, active_preset, evacuation_snapshot, record_objective,
    register_objective_provider, selected_preset,
};
use crucible_vitals::{VitalState, Vitals};

/// Identifier of the separate closed preset.
pub const PRESET: &str = "StationClassicCovert";
const DYNAMIC_EVENT: &str = "station-classic-dynamic-covert";
/// Identifier of the hidden role and the key of its goal in the round results.
const ROLE_ID: &str = "station-classic-saboteur";
/// Display name of the hidden role, revealed only in the round results.
const ROLE_NAME: &str = "saboteur";
/// Prototype of the goal container, a brown briefcase shared with StationExpandedCovert
/// (`objective-container.yml`). The ID matches the prototype of the
/// pinned client: the client draws the briefcase and shows its own name "brown briefcase".
pub const CONTAINER: &str = "BriefcaseBrown";
/// The hidden point in the briefing and in the goal description for the round results.
const TARGET_LABEL: &str = "the west end of the common corridor";
const CONTAINER_START: Vec2 = Vec2::new(11.5, 7.5);
const TARGET_MIN_X: f32 = 3.0;
const TARGET_MAX_X: f32 = 4.0;
const TARGET_MIN_Y: f32 = 7.0;
const TARGET_MAX_Y: f32 = 8.0;

#[derive(Default)]
struct Consent {
    choices: BTreeMap<NetUserId, (ConnectionId, u32)>,
    assigned: Option<(u32, NetUserId)>,
}

struct ObjectiveContainer {
    round: u32,
    entity: EntityUid,
    grid: EntityUid,
}

pub(crate) fn install(world: &mut World, loaded: &LoadedMap, round: u32) -> Result<(), String> {
    let [grid] = loaded.grids.as_slice() else {
        return Err("the goal needs a single station grid".into());
    };
    let container = world
        .spawn_prototype(CONTAINER)
        .map_err(|error| error.to_string())?;
    if let Err(error) = place(world, container, Some(*grid), CONTAINER_START, 0.0) {
        world.delete(container);
        return Err(error.to_string());
    }
    if let Err(error) = register_objective_provider(world, round, ROLE_ID, ObjectiveProvider) {
        world.delete(container);
        return Err(error.into());
    }
    world.insert_resource(ObjectiveContainer {
        round,
        entity: container,
        grid: *grid,
    });
    Ok(())
}

/// Handles a trusted adapter request from a specific lobby connection.
///
/// The decision applies only to the next round and replaces the earlier choice.
pub fn set_lobby_consent(
    world: &mut World,
    user: &NetUserId,
    connection: ConnectionId,
    enabled: bool,
) -> Result<(), &'static str> {
    let preset = selected_preset(world)
        .filter(|preset| supports_preset(preset))
        .ok_or("the hidden mode is not selected")?;
    let lobby_round = validate_lobby_session(world, preset, user, connection)?;
    let state = world.resource_mut::<Consent>().ok_or("the mode is unavailable")?;
    if enabled {
        state
            .choices
            .insert(user.clone(), (connection, lobby_round));
    } else {
        state.choices.remove(user);
    }
    Ok(())
}

/// Returns the current connection's consent for the upcoming round.
pub fn lobby_consent(
    world: &World,
    user: &NetUserId,
    connection: ConnectionId,
) -> Result<bool, &'static str> {
    let preset = selected_preset(world)
        .filter(|preset| supports_preset(preset))
        .ok_or("the hidden mode is not selected")?;
    let lobby_round = validate_lobby_session(world, preset, user, connection)?;
    let state = world.resource::<Consent>().ok_or("the mode is unavailable")?;
    Ok(state.choices.get(user) == Some(&(connection, lobby_round)))
}

/// Checks the selected closed preset `preset`, the lobby phase and the current connection; returns
/// the lobby round number.
pub(crate) fn validate_lobby_session(
    world: &World,
    preset: &str,
    user: &NetUserId,
    connection: ConnectionId,
) -> Result<u32, &'static str> {
    if selected_preset(world) != Some(preset) {
        return Err("the hidden mode is not selected");
    }
    let phase = world
        .resource::<CurrentRoundPhase>()
        .copied()
        .unwrap_or(CurrentRoundPhase {
            phase: RoundPhase::Lobby,
            round: 0,
        });
    if phase.phase != RoundPhase::Lobby {
        return Err("consent is accepted only in the lobby");
    }
    let lobby_round = phase.round;
    let session = world
        .resource::<Players>()
        .and_then(|players| players.session(user))
        .ok_or("no session")?;
    if session.connection() != connection || session.status() != SessionStatus::Connected {
        return Err("the lobby connection is no longer valid");
    }
    Ok(lobby_round)
}

struct AssignmentSystem;

pub(crate) fn consented_connection(
    world: &World,
    user: &NetUserId,
    round: u32,
) -> Option<ConnectionId> {
    let &(connection, lobby_round) = world.resource::<Consent>()?.choices.get(user)?;
    (lobby_round.checked_add(1) == Some(round)).then_some(connection)
}

impl System for AssignmentSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<LobbyRoleConsentChanged, _>(|world, event| {
            // StationExpandedCovert consent is accepted by `expanded_antagonists`.
            if selected_preset(world).is_some_and(external_consent_handler) {
                return;
            }
            match set_lobby_consent(world, &event.user, event.connection, event.enabled) {
                Ok(()) => event.accepted = true,
                Err(error) => tracing::warn!(%error, "could not update lobby role consent"),
            }
        });
        init.subscribe_broadcast::<RoundStarted, _>(|world, event| {
            if active_preset(world) == Some(PRESET) {
                assign(world, event.round);
            }
        });
        init.subscribe_broadcast::<crucible_rounds::RoundRuleInvoked, _>(|world, event| {
            if event.event == DYNAMIC_EVENT
                && active_preset(world) == Some(super::dynamic_station::PRESET)
                && crucible_rounds::dynamic_invocation_pending(world, event)
                && dynamic_eligible(world, event.round)
                && assign(world, event.round)
            {
                crucible_rounds::confirm_dynamic_launch(world, event);
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            if let Some(state) = world.resource_mut::<Consent>() {
                state.choices.clear();
                state.assigned = None;
            }
            world.remove_resource::<ObjectiveContainer>();
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        if selected_preset(world).is_some_and(consent_available) && volunteers_wanted(world) {
            if world.resource::<LobbyRoleConsentAvailable>().is_none() {
                world.insert_resource(LobbyRoleConsentAvailable);
            }
        } else if world.resource::<LobbyRoleConsentAvailable>().is_some() {
            world.remove_resource::<LobbyRoleConsentAvailable>();
        }
    }
}

pub(crate) fn dynamic_eligible(world: &World, round: u32) -> bool {
    candidate(world, round).is_some()
}

fn candidate(world: &World, round: u32) -> Option<AdmissionContext> {
    if !matches!(
        active_preset(world),
        Some(PRESET | super::dynamic_station::PRESET)
    ) || !world
        .resource::<CurrentRoundPhase>()
        .is_some_and(|phase| phase.phase == RoundPhase::InRound && phase.round == round)
        || world.resource::<Consent>().is_none_or(|state| {
            state
                .assigned
                .as_ref()
                .is_some_and(|(assigned, _)| *assigned == round)
        })
    {
        return None;
    }
    let required_grid = if active_preset(world) == Some(super::dynamic_station::PRESET) {
        let container = world.resource::<ObjectiveContainer>().filter(|container| {
            container.round == round
                && !world.terminating_or_deleted(container.entity)
                && !world.terminating_or_deleted(container.grid)
        })?;
        Some(container.grid)
    } else {
        None
    };
    let participants: Vec<_> = world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .filter_map(|uid| {
            let mind = world.get::<Mind>(uid)?;
            (mind.round() == round
                && mind.public_role().is_some()
                && !world.terminating_or_deleted(mind.body())
                && world
                    .resource::<Players>()
                    .and_then(|players| players.session(mind.user()))
                    .is_some_and(|session| {
                        session.status() == SessionStatus::InGame
                            && session.entity() == Some(mind.body())
                    }))
            .then(|| (mind.user().clone(), mind.body()))
        })
        .collect();
    if participants.len() < 6 {
        return None;
    }
    world.resource::<Consent>().and_then(|state| {
        state
            .choices
            .iter()
            .find_map(|(user, &(connection, lobby_round))| {
                if lobby_round.checked_add(1) != Some(round)
                    || !hidden_role_permitted(world, user)
                {
                    return None;
                }
                let (_, body) = participants.iter().find(|(player, _)| player == user)?;
                if required_grid.is_some_and(|grid| {
                    world.get::<Transform>(*body).and_then(Transform::grid_uid) != Some(grid)
                        || world
                            .get::<Vitals>(*body)
                            .is_none_or(|vitals| vitals.state() != VitalState::Alive)
                }) {
                    return None;
                }
                let context = AdmissionContext::capture(world, user, connection).ok()?;
                is_authoritative(world, &context, *body).then_some(context)
            })
    })
}

fn assign(world: &mut World, round: u32) -> bool {
    let Some(context) = candidate(world, round) else {
        return false;
    };
    let container = container_name(world);
    let role = PrivateRole {
        id: ROLE_ID.into(),
        briefing: format!(
            "Take the {container} in the common corridor at 11, 7 and deliver it to \
             {TARGET_LABEL} at 3, 7 before evacuation."
        ),
        objectives: vec![format!(
            "Deliver the {container} to {TARGET_LABEL} at 3, 7."
        )],
    };
    if grant_private_role(world, &context, role).is_ok()
        && let Some(state) = world.resource_mut::<Consent>()
    {
        state.assigned = Some((round, context.user));
        return true;
    }
    false
}

/// Name of the goal container from its prototype ("brown briefcase"), as the client calls it.
fn container_name(world: &World) -> String {
    world
        .resource::<Prototypes>()
        .and_then(|prototypes| prototypes.set.get(ENTITY_KIND, CONTAINER))
        .and_then(|prototype| prototype.field("name"))
        .and_then(Node::as_str)
        .unwrap_or(CONTAINER)
        .to_owned()
}

/// Goal description for the round results, without the briefing coordinates: "deliver the brown briefcase to
/// the west end of the common corridor".
fn description(world: &World) -> String {
    format!("deliver the {} to {TARGET_LABEL}", container_name(world))
}

fn objective(world: &World, round: u32) -> Option<ObjectiveOutcome> {
    let (_, user) = world
        .resource::<Consent>()
        .and_then(|state| state.assigned.as_ref())
        .filter(|(assigned, _)| *assigned == round)
        .cloned()?;
    let completed = world
        .resource::<ObjectiveContainer>()
        .filter(|container| {
            container.round == round && !world.terminating_or_deleted(container.entity)
        })
        .and_then(|container| {
            world_position(world, container.entity)
                .and_then(|position| to_local(world, container.grid, position))
        })
        .is_some_and(|position| {
            (TARGET_MIN_X..TARGET_MAX_X).contains(&position.x)
                && (TARGET_MIN_Y..TARGET_MAX_Y).contains(&position.y)
        });
    Some(ObjectiveOutcome {
        player: Some(user),
        objective: ROLE_ID.into(),
        completed,
        private_role_name: Some(ROLE_NAME.into()),
        description: Some(description(world)),
    })
}

struct ObjectiveProvider;

impl RoundObjectiveProvider for ObjectiveProvider {
    fn objectives(&self, world: &World) -> Vec<ObjectiveOutcome> {
        world
            .resource::<CurrentRoundPhase>()
            .and_then(|phase| objective(world, phase.round))
            .into_iter()
            .collect()
    }
}

fn snapshot_objective(world: &mut World, _: f32) {
    let Some(snapshot) = evacuation_snapshot(world) else {
        return;
    };
    if snapshot.tick != world.current_tick() {
        return;
    }
    let round = snapshot.round;
    let Some(outcome) = objective(world, round) else {
        return;
    };
    if let Err(error) = record_objective(world, round, ROLE_ID, outcome) {
        tracing::warn!(round, %error, "could not record station objective");
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.resource(Consent::default())
        .system(AssignmentSystem)
        .tick_phase(
            TickPhase::PostPhysics,
            "station.classic_objective",
            snapshot_objective,
        );
}
