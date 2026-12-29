//! A participant's mind, role capacity and appearance in the current round.
//!
//! Private assignments are stored in a server entity. Requests to it are bound
//! to the authenticated identity, the connection, the round and the current body.

mod admission;
pub mod bound_pickup;
mod document;
pub mod drop_receipt;
pub mod hand_selection;
pub mod held_portion;
mod input;
mod map_spawn;
mod observation;
mod prototypes;
pub mod world_storage;
pub mod worn_slots;
pub mod worn_storage;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use crucible_ecs::{Component, EntityUid, System, SystemInit, Tick, World};
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundRestartCleanup};
use crucible_players::{
    ConnectionId, NetUserId, PlayerManager, Players, RolePriority, SessionStatus,
};

use prototypes::{Catalog, SlotSet};

pub use admission::{admit, admit_batch, round_start_requests};
pub use document::{ROLE_DOCUMENT_COMPONENT, RoleDocument};
pub use input::{
    AdmissionReply, CharacterInfoReply, bound_input_owner, character_info_request,
    drain_admission_replies, drain_character_info, enqueue_admission,
};
pub use map_spawn::{
    SpawnPoint, SpawnPointKind, bind_map_role_spawns, bind_unrestricted_map_role_spawns,
    register_map_spawn_points,
};
pub use observation::{
    ReviveOffer, ReviveOfferError, ReviveOffers, admit_observer, admitted_observer,
    begin_temporary_observation, claim_guest_body, claim_observer_guest_body,
    observed_body_is_current, observer_available, replace_observed_body, return_from_observation,
    temporary_observation_is_reserved, temporary_observed_body, temporary_observer_for_body,
};
pub use prototypes::{
    MODULE_ID, ROLE_DEPARTMENT_KIND, ROLE_KIND, ROLE_OBSERVER_KIND, ROLE_SLOT_SET_KIND, RolesModule,
};

/// The mode supports voluntary consent to a hidden role in the lobby.
pub struct LobbyRoleConsentAvailable;

/// An explicit player choice passed by a trusted adapter from the active session.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LobbyRoleConsentChanged {
    pub user: NetUserId,
    pub connection: ConnectionId,
    pub enabled: bool,
    /// The handler sets it after the authoritative check and after the choice is saved.
    pub accepted: bool,
}

/// Identifiers captured by the adapter before the server request is queued.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmissionContext {
    pub user: NetUserId,
    pub connection: ConnectionId,
    pub round: u32,
}

impl AdmissionContext {
    pub fn capture(
        world: &World,
        user: &NetUserId,
        connection: ConnectionId,
    ) -> Result<Self, RoleError> {
        let context = Self {
            user: user.clone(),
            connection,
            round: current_round(world)?.round,
        };
        live_session(world, &context)?;
        Ok(context)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpawnKind {
    RoundStart,
    LateJoin,
    Observe,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdmissionSelection {
    RoundStart {
        preferences: BTreeMap<String, RolePriority>,
    },
    LateJoin {
        role: String,
    },
    Observe,
}

impl AdmissionSelection {
    fn kind(&self) -> SpawnKind {
        match self {
            Self::RoundStart { .. } => SpawnKind::RoundStart,
            Self::LateJoin { .. } => SpawnKind::LateJoin,
            Self::Observe => SpawnKind::Observe,
        }
    }

    fn matches(&self, role: Option<&str>) -> bool {
        match (self, role) {
            (Self::RoundStart { preferences }, Some(role)) => preferences
                .get(role)
                .is_some_and(|priority| *priority != RolePriority::Never),
            (Self::LateJoin { role: requested }, Some(role)) => requested == role,
            (Self::Observe, None) => true,
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmissionRequest {
    pub context: AdmissionContext,
    pub hub: EntityUid,
    /// The arrival tick recorded by the server. Ties are resolved by NetUserId.
    pub tick: Tick,
    pub selection: AdmissionSelection,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdmissionResult {
    pub mind: EntityUid,
    pub body: EntityUid,
    pub public_role: Option<String>,
    pub reused: bool,
}

/// A message to server extension points after the first successful grant.
#[derive(Clone, Debug)]
pub struct ParticipantAdmitted {
    pub context: AdmissionContext,
    pub admission: AdmissionResult,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Vacancy {
    pub role: String,
    /// A missing limit gives None.
    pub remaining: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleHub {
    key: String,
    slot_set: String,
}

impl RoleHub {
    pub fn new(key: impl Into<String>, slot_set: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            slot_set: slot_set.into(),
        }
    }

    /// Key used by round presets and this hub's spawn points.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// Slot set (`roleSlotSet` prototype) whose places this hub offers.
    pub fn slot_set(&self) -> &str {
        &self.slot_set
    }
}

impl Component for RoleHub {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoleSpawnPoint {
    hub: String,
    kind: SpawnKind,
    role: Option<String>,
}

impl RoleSpawnPoint {
    pub fn new(hub: impl Into<String>, kind: SpawnKind, role: Option<String>) -> Self {
        Self {
            hub: hub.into(),
            kind,
            role,
        }
    }

    pub fn kind(&self) -> SpawnKind {
        self.kind
    }
}

impl Component for RoleSpawnPoint {}

/// Observer actions declared by the extension.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObserverActions(Vec<String>);

impl ObserverActions {
    pub fn actions(&self) -> &[String] {
        &self.0
    }
}

impl Component for ObserverActions {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PrivateRole {
    pub id: String,
    pub briefing: String,
    pub objectives: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CharacterInfo {
    pub body: EntityUid,
    pub job: Option<String>,
    pub private_roles: Vec<PrivateRole>,
}

/// The entity belongs to the current round. Network access is granted per recipient.
pub struct Mind {
    user: NetUserId,
    round: u32,
    hub: EntityUid,
    body: EntityUid,
    temporary_observer: Option<EntityUid>,
    public_role: Option<String>,
    private_roles: BTreeMap<String, PrivateRole>,
}

impl Mind {
    pub fn user(&self) -> &NetUserId {
        &self.user
    }

    pub fn round(&self) -> u32 {
        self.round
    }

    pub fn hub(&self) -> EntityUid {
        self.hub
    }

    pub fn body(&self) -> EntityUid {
        self.body
    }

    pub fn public_role(&self) -> Option<&str> {
        self.public_role.as_deref()
    }

    /// Looks up one private assignment on the server-owned mind.
    pub fn private_role(&self, id: &str) -> Option<&PrivateRole> {
        self.private_roles.get(id)
    }

    fn result(&self, uid: EntityUid, reused: bool) -> AdmissionResult {
        AdmissionResult {
            mind: uid,
            body: self.temporary_observer.unwrap_or(self.body),
            public_role: if self.temporary_observer.is_some() {
                None
            } else {
                self.public_role.clone()
            },
            reused,
        }
    }
}

/// Returns the public role of the body in the current round.
pub fn round_role(world: &World, body: EntityUid) -> Option<String> {
    let round = world.resource::<crucible_loop::CurrentRoundPhase>()?.round;
    world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .filter_map(|uid| world.get::<Mind>(uid))
        .find(|mind| mind.round() == round && mind.body() == body)
        .and_then(|mind| mind.public_role().map(str::to_owned))
}

impl Component for Mind {}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RoleError {
    Unavailable,
    StaleRound,
    StaleConnection,
    WrongPhase,
    AlreadyAssigned,
    InProgress,
    MissingAssignment,
    MissingBody,
    NotOwner,
    MissingHub(EntityUid),
    AmbiguousHub(String),
    UnknownRole(String),
    UnknownSlotSet(String),
    RoleOutsideHub(String),
    Requirements(String),
    NoPreference,
    Full(String),
    /// The shared limit of game vacancies of the hub is taken (the `limit` of the vacancy set).
    LimitReached,
    ObserverUnavailable,
    MissingSpawn(SpawnKind),
    Spawn {
        prototype: String,
        reason: String,
    },
    Placement(String),
    Equipment {
        slot: String,
        reason: String,
    },
    Player(String),
}

impl fmt::Display for RoleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unavailable => f.write_str("the roles module is unavailable"),
            Self::StaleRound => f.write_str("the request is from another round"),
            Self::StaleConnection => f.write_str("the request's connection is no longer valid"),
            Self::WrongPhase => f.write_str("joining is unavailable in the current phase"),
            Self::AlreadyAssigned => f.write_str("the participant already has an assignment"),
            Self::InProgress => f.write_str("the participant's request is in progress"),
            Self::MissingAssignment => {
                f.write_str("the participant has no assignment in this round")
            }
            Self::MissingBody => f.write_str("the controlled body is missing"),
            Self::NotOwner => f.write_str("the session does not control the requested body"),
            Self::MissingHub(hub) => write!(f, "hub {hub} is unavailable"),
            Self::AmbiguousHub(key) => write!(f, "the map has several hubs with key {key}"),
            Self::UnknownRole(role) => write!(f, "unknown role {role}"),
            Self::UnknownSlotSet(set) => write!(f, "unknown vacancy set {set}"),
            Self::RoleOutsideHub(role) => write!(f, "the hub has no role {role}"),
            Self::Requirements(role) => write!(f, "the requirements of role {role} are not met"),
            Self::NoPreference => f.write_str("there is no valid preference"),
            Self::Full(role) => write!(f, "no vacancy for {role}"),
            Self::LimitReached => f.write_str("all game places in the hub are taken"),
            Self::ObserverUnavailable => f.write_str("observer entry is unavailable in the hub"),
            Self::MissingSpawn(kind) => write!(f, "no valid {kind:?} point"),
            Self::Spawn { prototype, reason } => {
                write!(f, "failed to create {prototype}: {reason}")
            }
            Self::Placement(reason) => write!(f, "failed to place the body: {reason}"),
            Self::Equipment { slot, reason } => {
                write!(f, "failed to grant an item to slot {slot}: {reason}")
            }
            Self::Player(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for RoleError {}

type ParticipantKey = (u32, NetUserId);
type VacancyKey = (u32, EntityUid, String);

#[derive(Default)]
struct RolesState {
    minds: BTreeMap<ParticipantKey, EntityUid>,
    in_progress: BTreeSet<ParticipantKey>,
    used: BTreeMap<VacancyKey, u32>,
    qualifications: BTreeMap<NetUserId, BTreeMap<String, u32>>,
    preferences: BTreeMap<NetUserId, BTreeMap<String, RolePriority>>,
}

struct RolesSystem;

impl System for RolesSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<crucible_players::PlayerControlled, crucible_replication::ClientEventReceived, _>(input::on_client_event);
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            let Some(state) = world.resource_mut::<RolesState>() else {
                return;
            };
            state.minds.retain(|(round, _), _| *round != event.round);
            state.in_progress.retain(|(round, _)| *round != event.round);
            state.used.retain(|(round, _, _), _| *round != event.round);
        });
    }
}

/// Updates the server-side qualifications of an authenticated participant.
pub fn set_qualifications(
    world: &mut World,
    user: &NetUserId,
    qualifications: BTreeMap<String, u32>,
) -> Result<(), RoleError> {
    let state = state_mut(world)?;
    if qualifications.is_empty() {
        state.qualifications.remove(user);
    } else {
        state.qualifications.insert(user.clone(), qualifications);
    }
    Ok(())
}

/// A snapshot of durable preferences from a verified server profile.
pub fn set_preferences(
    world: &mut World,
    user: &NetUserId,
    preferences: BTreeMap<String, RolePriority>,
) {
    if let Some(state) = world.resource_mut::<RolesState>() {
        state.preferences.insert(user.clone(), preferences);
    }
}

pub fn player_preferences<'a>(
    world: &'a World,
    user: &NetUserId,
) -> Option<&'a BTreeMap<String, RolePriority>> {
    world.resource::<RolesState>()?.preferences.get(user)
}

/// Free vacancies of the hub. The shared limit of the set (`limit`) caps the remainder of each role.
pub fn vacancies(world: &World, hub: EntityUid) -> Result<Vec<Vacancy>, RoleError> {
    let round = current_round(world)?.round;
    let (_, slots) = slot_set(world, hub)?;
    let state = state(world)?;
    let left = slots
        .limit
        .map(|limit| limit.saturating_sub(occupied(state, round, hub)));
    Ok(slots
        .slots
        .iter()
        .map(|(role, capacity)| {
            let used = state
                .used
                .get(&(round, hub, role.clone()))
                .copied()
                .unwrap_or(0);
            let remaining = capacity.map(|limit| limit.saturating_sub(used));
            Vacancy {
                role: role.clone(),
                remaining: match (remaining, left) {
                    (Some(role), Some(hub)) => Some(role.min(hub)),
                    (role, hub) => role.or(hub),
                },
            }
        })
        .collect())
}

/// Places of a slot set before any is taken: every role with its capacity limited by the set's
/// overall limit (`None` means no limit), in role ID order. `None` when the catalogue has no such
/// set. Shows the jobs of a round whose hub does not exist yet, for example in the lobby.
pub fn slot_set_capacities(world: &World, slot_set: &str) -> Option<Vec<Vacancy>> {
    let slots = world.resource::<Catalog>()?.slot_sets.get(slot_set)?;
    Some(
        slots
            .slots
            .iter()
            .map(|(role, capacity)| Vacancy {
                role: role.clone(),
                remaining: match (*capacity, slots.limit) {
                    (Some(role), Some(limit)) => Some(role.min(limit)),
                    (role, limit) => role.or(limit),
                },
            })
            .collect(),
    )
}

/// Occupied game vacancies of the hub in the round and the shared limit of its set.
pub fn occupancy(world: &World, hub: EntityUid) -> Result<(u32, Option<u32>), RoleError> {
    let round = current_round(world)?.round;
    let (_, slots) = slot_set(world, hub)?;
    Ok((occupied(state(world)?, round, hub), slots.limit))
}

fn occupied(state: &RolesState, round: u32, hub: EntityUid) -> u32 {
    state
        .used
        .iter()
        .filter(|((used_round, used_hub, _), _)| *used_round == round && *used_hub == hub)
        .map(|(_, &used)| used)
        .sum()
}

pub fn role_department<'a>(world: &'a World, role: &str) -> Option<&'a str> {
    world
        .resource::<Catalog>()?
        .roles
        .get(role)?
        .department
        .as_deref()
}

/// Returns the saved body and assignment. PlayerManager already restores
/// the binding on a normal reconnect.
pub fn resume(world: &mut World, context: &AdmissionContext) -> Result<AdmissionResult, RoleError> {
    live_session(world, context)?;
    require_playing_phase(world)?;
    if state(world)?.in_progress.contains(&key(context)) {
        return Err(RoleError::InProgress);
    }
    let (uid, mind) = assigned_mind(world, context)?;
    if let Some(observer) = mind.temporary_observer {
        if current_round(world)?.phase != RoundPhase::InRound {
            return Err(RoleError::WrongPhase);
        }
        if !world.has::<ObserverActions>(observer) {
            return Err(RoleError::MissingBody);
        }
    }
    let result = mind.result(uid, true);
    bind_body(world, context, result.body)?;
    Ok(result)
}

/// Changes the body of an existing mind after the active session is verified.
pub fn replace_body(
    world: &mut World,
    context: &AdmissionContext,
    body: EntityUid,
) -> Result<AdmissionResult, RoleError> {
    live_session(world, context)?;
    require_playing_phase(world)?;
    if state(world)?.in_progress.contains(&key(context)) {
        return Err(RoleError::InProgress);
    }
    let (uid, mind) = assigned_mind(world, context)?;
    if mind.temporary_observer.is_some() {
        return Err(RoleError::AlreadyAssigned);
    }
    if mind.body == body {
        return resume(world, context);
    }
    let occupied = world
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .any(|other| {
            other != uid
                && world.get::<Mind>(other).is_some_and(|mind| {
                    mind.round == context.round
                        && (mind.body == body || mind.temporary_observer == Some(body))
                })
        });
    if occupied {
        return Err(RoleError::NotOwner);
    }
    bind_body(world, context, body)?;
    let mind = world
        .get_mut::<Mind>(uid)
        .ok_or(RoleError::MissingAssignment)?;
    mind.body = body;
    Ok(mind.result(uid, false))
}

/// Stores a briefing issued by a trusted server rule.
pub fn grant_private_role(
    world: &mut World,
    context: &AdmissionContext,
    assignment: PrivateRole,
) -> Result<(), RoleError> {
    let (uid, mind) = assigned_mind(world, context)?;
    if mind.public_role.is_none() || !is_authoritative(world, context, mind.body) {
        return Err(RoleError::NotOwner);
    }
    world
        .get_mut::<Mind>(uid)
        .ok_or(RoleError::MissingAssignment)?
        .private_roles
        .insert(assignment.id.clone(), assignment);
    Ok(())
}

/// Removes a trusted assignment from the exact mind in the current round.
/// A disconnected participant can still have its assignment revoked.
pub fn revoke_private_role(
    world: &mut World,
    round: u32,
    mind: EntityUid,
    role: &str,
) -> Result<bool, RoleError> {
    require_playing_phase(world)?;
    if current_round(world)?.round != round {
        return Err(RoleError::StaleRound);
    }
    let mind = world
        .get_mut::<Mind>(mind)
        .ok_or(RoleError::MissingAssignment)?;
    if mind.round != round {
        return Err(RoleError::StaleRound);
    }
    Ok(mind.private_roles.remove(role).is_some())
}

/// A predicate for checking right before an addressed reply is sent.
pub fn is_authoritative(world: &World, context: &AdmissionContext, body: EntityUid) -> bool {
    matches!(live_session(world, context), Ok(SessionView { status: SessionStatus::InGame, body: Some(current) }) if current == body)
        && require_playing_phase(world).is_ok()
        && !world.terminating_or_deleted(body)
        && world
            .resource::<Players>()
            .and_then(|players| players.user_of(body))
            == Some(&context.user)
        && assigned_mind(world, context)
            .is_ok_and(|(_, mind)| mind.body == body && mind.temporary_observer.is_none())
}

pub fn character_info(
    world: &World,
    context: &AdmissionContext,
    body: EntityUid,
) -> Result<CharacterInfo, RoleError> {
    if !is_authoritative(world, context, body) {
        return Err(RoleError::NotOwner);
    }
    let (_, mind) = assigned_mind(world, context)?;
    Ok(CharacterInfo {
        body,
        job: mind.public_role.clone(),
        private_roles: mind.private_roles.values().cloned().collect(),
    })
}

fn key(context: &AdmissionContext) -> ParticipantKey {
    (context.round, context.user.clone())
}

fn state(world: &World) -> Result<&RolesState, RoleError> {
    world.resource::<RolesState>().ok_or(RoleError::Unavailable)
}

fn state_mut(world: &mut World) -> Result<&mut RolesState, RoleError> {
    world
        .resource_mut::<RolesState>()
        .ok_or(RoleError::Unavailable)
}

fn with_assignment_guard<T>(
    world: &mut World,
    context: &AdmissionContext,
    operation: impl FnOnce(&mut World) -> Result<T, RoleError>,
) -> Result<T, RoleError> {
    let participant = key(context);
    if !state_mut(world)?.in_progress.insert(participant.clone()) {
        return Err(RoleError::InProgress);
    }
    let result = operation(world);
    state_mut(world)?.in_progress.remove(&participant);
    result
}

fn catalog(world: &World) -> Result<&Catalog, RoleError> {
    world.resource::<Catalog>().ok_or(RoleError::Unavailable)
}

fn current_round(world: &World) -> Result<CurrentRoundPhase, RoleError> {
    world
        .resource::<CurrentRoundPhase>()
        .copied()
        .ok_or(RoleError::WrongPhase)
}

fn require_playing_phase(world: &World) -> Result<(), RoleError> {
    match current_round(world)?.phase {
        RoundPhase::PreRound | RoundPhase::InRound => Ok(()),
        _ => Err(RoleError::WrongPhase),
    }
}

#[derive(Clone, Copy)]
struct SessionView {
    status: SessionStatus,
    body: Option<EntityUid>,
}

fn live_session(world: &World, context: &AdmissionContext) -> Result<SessionView, RoleError> {
    if current_round(world)?.round != context.round {
        return Err(RoleError::StaleRound);
    }
    active_connection(world, context).ok_or(RoleError::StaleConnection)
}

fn active_connection(world: &World, context: &AdmissionContext) -> Option<SessionView> {
    world
        .resource::<Players>()?
        .session(&context.user)
        .filter(|s| s.connection() == context.connection)
        .filter(|s| matches!(s.status(), SessionStatus::Connected | SessionStatus::InGame))
        .map(|s| SessionView {
            status: s.status(),
            body: s.entity(),
        })
}

fn slot_set(world: &World, hub: EntityUid) -> Result<(&RoleHub, &SlotSet), RoleError> {
    if world.terminating_or_deleted(hub) {
        return Err(RoleError::MissingHub(hub));
    }
    let hub = world
        .get::<RoleHub>(hub)
        .ok_or(RoleError::MissingHub(hub))?;
    let slots = catalog(world)?
        .slot_sets
        .get(&hub.slot_set)
        .ok_or_else(|| RoleError::UnknownSlotSet(hub.slot_set.clone()))?;
    Ok((hub, slots))
}

fn assigned_mind<'a>(
    world: &'a World,
    context: &AdmissionContext,
) -> Result<(EntityUid, &'a Mind), RoleError> {
    let uid = *state(world)?
        .minds
        .get(&key(context))
        .ok_or(RoleError::MissingAssignment)?;
    if world.terminating_or_deleted(uid) {
        return Err(RoleError::MissingAssignment);
    }
    let mind = world.get::<Mind>(uid).ok_or(RoleError::MissingAssignment)?;
    Ok((uid, mind))
}

fn require_bound(
    world: &World,
    context: &AdmissionContext,
    body: EntityUid,
) -> Result<SessionView, RoleError> {
    let session = live_session(world, context)?;
    require_playing_phase(world)?;
    if session.body != Some(body) || world.terminating_or_deleted(body) {
        return Err(RoleError::MissingBody);
    }
    Ok(session)
}

fn bind_body(
    world: &mut World,
    context: &AdmissionContext,
    body: EntityUid,
) -> Result<(), RoleError> {
    let previous = live_session(world, context)?;
    require_playing_phase(world)?;
    if world.terminating_or_deleted(body) {
        return Err(RoleError::MissingBody);
    }
    PlayerManager::attach(world, &context.user, body)
        .map_err(|error| RoleError::Player(error.to_string()))?;
    let bound = (|| {
        if require_bound(world, context, body)?.status == SessionStatus::Connected {
            PlayerManager::enter_game(world, &context.user)
                .map_err(|error| RoleError::Player(error.to_string()))?;
        }
        require_bound(world, context, body)?;
        Ok(())
    })();
    if bound.is_err() {
        rollback_binding(world, context, previous, body);
    }
    bound
}

fn rollback_binding(
    world: &mut World,
    context: &AdmissionContext,
    previous: SessionView,
    body: EntityUid,
) {
    let Some(current) = active_connection(world, context).filter(|s| s.body == Some(body)) else {
        return;
    };
    if previous.status == SessionStatus::Connected && current.status == SessionStatus::InGame {
        let _ = PlayerManager::leave_game(world, &context.user);
    } else {
        PlayerManager::detach(world, &context.user);
    }
    if let Some(old) = previous
        .body
        .filter(|&old| !world.terminating_or_deleted(old))
        && live_session(world, context).is_ok_and(|session| session.body.is_none())
        && require_playing_phase(world).is_ok()
    {
        let _ = PlayerManager::attach(world, &context.user, old);
    }
}

fn validate_reload(world: &World, new: &Catalog) -> Result<(), String> {
    let Some(state) = world.resource::<RolesState>() else {
        return Ok(());
    };
    for (round, hub, _) in state.used.keys() {
        let Some(slots) = world
            .get::<RoleHub>(*hub)
            .and_then(|hub| new.slot_sets.get(&hub.slot_set))
        else {
            continue;
        };
        if slots
            .limit
            .is_some_and(|limit| limit < occupied(state, *round, *hub))
        {
            return Err(
                "the shared vacancy limit cannot be reduced below the occupied ones".into(),
            );
        }
    }
    for ((_, hub, role), &used) in &state.used {
        let Some(hub) = world.get::<RoleHub>(*hub) else {
            continue;
        };
        let capacity = new
            .slot_sets
            .get(&hub.slot_set)
            .and_then(|set| set.slots.get(role));
        if capacity.is_none_or(|limit| limit.is_some_and(|limit| limit < used)) {
            return Err(format!(
                "the occupied vacancies of role {role} cannot be removed or reduced"
            ));
        }
    }
    Ok(())
}
