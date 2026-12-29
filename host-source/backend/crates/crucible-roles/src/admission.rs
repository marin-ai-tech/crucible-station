use std::cmp::Reverse;
use std::collections::BTreeMap;

use crucible_ecs::{EntityUid, World};
use crucible_ext::SpawnExt;
use crucible_items::{TransferDestination, move_to_slot, transfer};
use crucible_loop::RoundPhase;
use crucible_map::{Transform, Vec2, place, set_parent_with};
use crucible_players::{NetUserId, Players, RolePriority, SessionStatus};

use crate::prototypes::{Catalog, SlotSet};
use crate::{
    AdmissionContext, AdmissionRequest, AdmissionResult, AdmissionSelection, Mind, ObserverActions,
    RoleError, RoleHub, RoleSpawnPoint, RolesState, SpawnKind, VacancyKey, assigned_mind,
    bind_body, catalog, current_round, key, live_session, player_preferences,
    require_playing_phase, resume, slot_set, state, state_mut, vacancies, with_assignment_guard,
};

/// Builds the authoritative start requests before an extension applies its admission policy.
pub fn round_start_requests(
    world: &World,
    hub: EntityUid,
    ready: &[(NetUserId, String)],
    fallback_role: &str,
) -> Vec<AdmissionRequest> {
    let tick = world.current_tick();
    ready
        .iter()
        .filter_map(|(user, suggested)| {
            let session = world.resource::<Players>()?.session(user)?;
            let context = AdmissionContext::capture(world, user, session.connection()).ok()?;
            let preferences = match player_preferences(world, user).filter(|set| !set.is_empty()) {
                Some(preferences) => preferences.clone(),
                None => {
                    let available = vacancies(world, hub).ok()?;
                    let role = available
                        .iter()
                        .find(|vacancy| vacancy.role == *suggested)
                        .or_else(|| {
                            available
                                .iter()
                                .find(|vacancy| vacancy.role == fallback_role)
                        })
                        .or_else(|| available.first())?;
                    BTreeMap::from([(role.role.clone(), RolePriority::High)])
                }
            };
            Some(AdmissionRequest {
                context,
                hub,
                tick,
                selection: AdmissionSelection::RoundStart { preferences },
            })
        })
        .collect()
}

/// Executes the shared batch in server tick order, then by authenticated identity.
/// Results are returned in the original order of the requests.
pub fn admit_batch(
    world: &mut World,
    requests: Vec<AdmissionRequest>,
) -> Vec<Result<AdmissionResult, RoleError>> {
    let mut ordered: Vec<_> = requests.into_iter().enumerate().collect();
    ordered.sort_by(|(a_index, a), (b_index, b)| {
        (a.tick, &a.context.user, a_index).cmp(&(b.tick, &b.context.user, b_index))
    });
    let mut results = vec![None; ordered.len()];
    for (index, request) in ordered {
        results[index] = Some(admit(world, &request));
    }
    results
        .into_iter()
        .map(|result| result.expect("every request is processed"))
        .collect()
}

pub fn admit(world: &mut World, request: &AdmissionRequest) -> Result<AdmissionResult, RoleError> {
    let context = &request.context;
    let session = live_session(world, context)?;
    require_playing_phase(world)?;

    let participant = key(context);
    let mut session = session;
    if state(world)?.minds.contains_key(&participant) {
        let (uid, mind) = assigned_mind(world, context)?;
        if mind.hub == request.hub && request.selection.matches(mind.public_role.as_deref()) {
            return resume(world, context);
        }
        // An observer admitted without a body may join the round later: the observer body goes
        // only once the late join can be planned, so a refused join keeps the observer.
        if !(matches!(request.selection, AdmissionSelection::LateJoin { .. })
            && crate::observation::is_plain_observer(world, mind))
        {
            return Err(RoleError::AlreadyAssigned);
        }
        check_admission_phase(world, request.selection.kind())?;
        build_plan(world, request)?;
        if state(world)?.in_progress.contains(&participant) {
            return Err(RoleError::InProgress);
        }
        crate::observation::release_observer(world, context, uid)?;
        session = live_session(world, context)?;
    }
    check_admission_phase(world, request.selection.kind())?;
    if session.status != SessionStatus::Connected {
        return Err(RoleError::WrongPhase);
    }
    with_assignment_guard(world, context, |world| prepare_admission(world, request))
}

fn check_admission_phase(world: &World, kind: SpawnKind) -> Result<(), RoleError> {
    match (kind, current_round(world)?.phase) {
        (SpawnKind::RoundStart, RoundPhase::PreRound)
        | (SpawnKind::LateJoin | SpawnKind::Observe, RoundPhase::InRound) => Ok(()),
        _ => Err(RoleError::WrongPhase),
    }
}

struct Plan {
    public_role: Option<String>,
    prototype: String,
    equipment: BTreeMap<String, String>,
    equipment_contents: BTreeMap<String, BTreeMap<String, String>>,
    equipment_storage: BTreeMap<String, Vec<String>>,
    actions: Option<Vec<String>>,
    vacancy: Option<VacancyKey>,
    spawn: Location,
}

#[derive(Clone, Copy)]
struct Location {
    parent: EntityUid,
    position: Vec2,
    rotation: f64,
}

fn prepare_admission(
    world: &mut World,
    request: &AdmissionRequest,
) -> Result<AdmissionResult, RoleError> {
    let plan = build_plan(world, request)?;
    if let Some(vacancy) = &plan.vacancy {
        let used = state_mut(world)?.used.entry(vacancy.clone()).or_default();
        *used = used
            .checked_add(1)
            .ok_or_else(|| RoleError::Full(vacancy.2.clone()))?;
    }

    let mut spawned = Vec::new();
    let result = spawn_and_commit(world, request, &plan, &mut spawned);
    if result.is_err() {
        for uid in spawned.into_iter().rev() {
            world.delete(uid);
        }
        if let Some(vacancy) = &plan.vacancy
            && let Some(state) = world.resource_mut::<RolesState>()
            && let Some(used) = state.used.get_mut(vacancy)
        {
            *used -= 1;
            if *used == 0 {
                state.used.remove(vacancy);
            }
        }
    }
    result
}

fn spawn_and_commit(
    world: &mut World,
    request: &AdmissionRequest,
    plan: &Plan,
    spawned: &mut Vec<EntityUid>,
) -> Result<AdmissionResult, RoleError> {
    let body = spawn_planned_body(world, plan, spawned)?;
    let context = &request.context;
    if live_session(world, context)?.status != SessionStatus::Connected {
        return Err(RoleError::WrongPhase);
    }
    check_admission_phase(world, request.selection.kind())?;
    if world.terminating_or_deleted(request.hub) {
        return Err(RoleError::MissingHub(request.hub));
    }
    let holder = world
        .resource::<Players>()
        .and_then(|players| players.session(&context.user))
        .map(|session| session.name().to_owned());
    for &item in spawned.iter() {
        if let Some(document) = world.get_mut::<crate::RoleDocument>(item) {
            document.holder.clone_from(&holder);
        }
    }
    let mind = Mind {
        user: context.user.clone(),
        round: context.round,
        hub: request.hub,
        body,
        temporary_observer: None,
        public_role: plan.public_role.clone(),
        private_roles: BTreeMap::new(),
    };
    let uid = world.spawn();
    spawned.push(uid);
    let result = mind.result(uid, false);
    world
        .add_component(uid, mind)
        .map_err(|error| RoleError::Player(error.to_string()))?;
    bind_body(world, context, body)?;
    state_mut(world)?.minds.insert(key(context), uid);
    world.raise_broadcast(&mut crate::ParticipantAdmitted {
        context: context.clone(),
        admission: result.clone(),
    });
    Ok(result)
}

fn spawn_planned_body(
    world: &mut World,
    plan: &Plan,
    spawned: &mut Vec<EntityUid>,
) -> Result<EntityUid, RoleError> {
    let body = spawn(world, &plan.prototype, spawned)?;
    place_body(world, body, plan.spawn)?;
    for (slot, prototype) in &plan.equipment {
        let item = equip(world, body, slot, prototype, spawned)?;
        if let Some(contents) = plan.equipment_contents.get(slot) {
            for (nested_slot, prototype) in contents {
                equip(world, item, nested_slot, prototype, spawned)?;
            }
        }
        if let Some(contents) = plan.equipment_storage.get(slot) {
            for prototype in contents {
                store_equipment(world, item, slot, prototype, spawned)?;
            }
        }
    }
    if let Some(actions) = &plan.actions {
        world
            .add_component(body, ObserverActions(actions.clone()))
            .map_err(|error| RoleError::Player(error.to_string()))?;
    }
    Ok(body)
}

pub(super) fn spawn_observer(
    world: &mut World,
    hub_uid: EntityUid,
) -> Result<EntityUid, RoleError> {
    let plan = {
        let (hub, slots) = slot_set(world, hub_uid)?;
        observer_plan(world, hub_uid, hub, slots, catalog(world)?)?
    };
    let mut spawned = Vec::new();
    let result = spawn_planned_body(world, &plan, &mut spawned);
    if result.is_err() {
        for uid in spawned.into_iter().rev() {
            world.delete(uid);
        }
    }
    result
}

fn equip(
    world: &mut World,
    owner: EntityUid,
    slot: &str,
    prototype: &str,
    spawned: &mut Vec<EntityUid>,
) -> Result<EntityUid, RoleError> {
    let item = spawn(world, prototype, spawned)?;
    move_to_slot(world, item, None, owner, slot).map_err(|error| RoleError::Equipment {
        slot: slot.to_owned(),
        reason: error.to_string(),
    })?;
    place_body(
        world,
        item,
        Location {
            parent: owner,
            position: Vec2::ZERO,
            rotation: 0.0,
        },
    )
    .map_err(|error| RoleError::Equipment {
        slot: slot.to_owned(),
        reason: error.to_string(),
    })?;
    Ok(item)
}

fn store_equipment(
    world: &mut World,
    owner: EntityUid,
    slot: &str,
    prototype: &str,
    spawned: &mut Vec<EntityUid>,
) -> Result<(), RoleError> {
    let item = spawn(world, prototype, spawned)?;
    transfer(
        world,
        item,
        None,
        TransferDestination::Storage {
            owner,
            position: None,
        },
    )
    .map_err(|error| RoleError::Equipment {
        slot: slot.to_owned(),
        reason: error.to_string(),
    })?;
    place_body(
        world,
        item,
        Location {
            parent: owner,
            position: Vec2::ZERO,
            rotation: 0.0,
        },
    )
    .map_err(|error| RoleError::Equipment {
        slot: slot.to_owned(),
        reason: error.to_string(),
    })
}

fn spawn(
    world: &mut World,
    prototype: &str,
    spawned: &mut Vec<EntityUid>,
) -> Result<EntityUid, RoleError> {
    let uid = world
        .spawn_prototype(prototype)
        .map_err(|error| RoleError::Spawn {
            prototype: prototype.to_owned(),
            reason: error.to_string(),
        })?;
    spawned.push(uid);
    Ok(uid)
}

fn place_body(world: &mut World, body: EntityUid, location: Location) -> Result<(), RoleError> {
    let mut move_to_location = || {
        if world.has::<Transform>(body) {
            set_parent_with(
                world,
                body,
                location.parent,
                location.position,
                location.rotation,
            )
        } else {
            place(
                world,
                body,
                Some(location.parent),
                location.position,
                location.rotation,
            )
        }
    };
    move_to_location().map_err(|error| RoleError::Placement(error.to_string()))
}

fn build_plan(world: &World, request: &AdmissionRequest) -> Result<Plan, RoleError> {
    let (hub, slots) = slot_set(world, request.hub)?;
    let catalog = catalog(world)?;
    let kind = request.selection.kind();
    if kind == SpawnKind::Observe {
        return observer_plan(world, request.hub, hub, slots, catalog);
    }

    let state = state(world)?;
    let crew_plan = |role: &str| {
        check_role(state, catalog, slots, request, role)?;
        let definition = &catalog.roles[role];
        Ok(Plan {
            public_role: Some(role.to_owned()),
            prototype: definition.body.clone(),
            equipment: definition.equipment.clone(),
            equipment_contents: definition.equipment_contents.clone(),
            equipment_storage: definition.equipment_storage.clone(),
            actions: None,
            vacancy: Some((request.context.round, request.hub, role.to_owned())),
            spawn: find_spawn(world, request.hub, hub, kind, Some(role))?,
        })
    };
    match &request.selection {
        AdmissionSelection::LateJoin { role } => crew_plan(role),
        AdmissionSelection::RoundStart { preferences } => {
            let mut ordered: Vec<_> = preferences
                .iter()
                .filter(|(_, priority)| **priority != RolePriority::Never)
                .collect();
            ordered.sort_by_key(|(role, priority)| (Reverse(**priority), *role));
            let mut refusal = RoleError::NoPreference;
            for (role, _) in ordered {
                match crew_plan(role) {
                    Ok(plan) => return Ok(plan),
                    Err(reason) => refusal = reason,
                }
            }
            Err(refusal)
        }
        AdmissionSelection::Observe => Err(RoleError::ObserverUnavailable),
    }
}

fn observer_plan(
    world: &World,
    hub_uid: EntityUid,
    hub: &RoleHub,
    slots: &SlotSet,
    catalog: &Catalog,
) -> Result<Plan, RoleError> {
    let observer = slots
        .observer
        .as_ref()
        .and_then(|id| catalog.observers.get(id))
        .ok_or(RoleError::ObserverUnavailable)?;
    Ok(Plan {
        public_role: None,
        prototype: observer.body.clone(),
        equipment: BTreeMap::new(),
        equipment_contents: BTreeMap::new(),
        equipment_storage: BTreeMap::new(),
        actions: Some(observer.actions.clone()),
        vacancy: None,
        spawn: find_spawn(world, hub_uid, hub, SpawnKind::Observe, None)?,
    })
}
fn check_role(
    state: &RolesState,
    catalog: &Catalog,
    slots: &SlotSet,
    request: &AdmissionRequest,
    role: &str,
) -> Result<(), RoleError> {
    let definition = catalog
        .roles
        .get(role)
        .ok_or_else(|| RoleError::UnknownRole(role.to_owned()))?;
    let capacity = slots
        .slots
        .get(role)
        .ok_or_else(|| RoleError::RoleOutsideHub(role.to_owned()))?;
    let qualifications = state.qualifications.get(&request.context.user);
    if definition.requirements.iter().any(|(key, required)| {
        qualifications
            .and_then(|facts| facts.get(key))
            .copied()
            .unwrap_or(0)
            < *required
    }) {
        return Err(RoleError::Requirements(role.to_owned()));
    }
    let used = state
        .used
        .get(&(request.context.round, request.hub, role.to_owned()))
        .copied()
        .unwrap_or(0);
    if capacity.is_some_and(|capacity| used >= capacity) {
        return Err(RoleError::Full(role.to_owned()));
    }
    if slots
        .limit
        .is_some_and(|limit| crate::occupied(state, request.context.round, request.hub) >= limit)
    {
        return Err(RoleError::LimitReached);
    }
    Ok(())
}

fn find_spawn(
    world: &World,
    hub_uid: EntityUid,
    hub: &RoleHub,
    kind: SpawnKind,
    role: Option<&str>,
) -> Result<Location, RoleError> {
    let map = world
        .get::<Transform>(hub_uid)
        .and_then(Transform::map_uid)
        .ok_or(RoleError::MissingHub(hub_uid))?;
    if world
        .query::<RoleHub>()
        .into_snapshot()
        .into_iter()
        .any(|other| {
            other != hub_uid
                && !world.terminating_or_deleted(other)
                && world
                    .get::<RoleHub>(other)
                    .is_some_and(|other| other.key == hub.key)
                && world.get::<Transform>(other).and_then(Transform::map_uid) == Some(map)
        })
    {
        return Err(RoleError::AmbiguousHub(hub.key.clone()));
    }
    world
        .query::<RoleSpawnPoint>()
        .into_snapshot()
        .into_iter()
        .filter_map(|uid| {
            if world.terminating_or_deleted(uid) {
                return None;
            }
            let point = world.get::<RoleSpawnPoint>(uid)?;
            if point.hub != hub.key
                || point.kind != kind
                || point
                    .role
                    .as_deref()
                    .is_some_and(|specific| role != Some(specific))
            {
                return None;
            }
            let transform = world.get::<Transform>(uid)?;
            if transform.map_uid() != Some(map) {
                return None;
            }
            let parent = transform.parent()?;
            let position = transform.local_position();
            let rotation = transform.local_rotation();
            if world.terminating_or_deleted(parent)
                || !position.x.is_finite()
                || !position.y.is_finite()
                || !rotation.is_finite()
            {
                return None;
            }
            let occupied = kind != SpawnKind::Observe
                && world
                    .query::<Mind>()
                    .into_snapshot()
                    .into_iter()
                    .any(|mind_uid| {
                        if world.terminating_or_deleted(mind_uid) {
                            return false;
                        }
                        let Some(mind) = world.get::<Mind>(mind_uid) else {
                            return false;
                        };
                        if mind.public_role.is_none() || world.terminating_or_deleted(mind.body) {
                            return false;
                        }
                        world.get::<Transform>(mind.body).is_some_and(|body| {
                            let body_position = body.local_position();
                            let dx = body_position.x - position.x;
                            let dy = body_position.y - position.y;
                            body.parent() == Some(parent) && dx * dx + dy * dy < 0.75 * 0.75
                        })
                    });
            Some((
                (occupied, point.role.is_none(), uid),
                Location {
                    parent,
                    position,
                    rotation,
                },
            ))
        })
        .min_by_key(|(order, _)| *order)
        .map(|(_, location)| location)
        .ok_or(RoleError::MissingSpawn(kind))
}

#[cfg(test)]
mod spawn_tests {
    use super::*;
    use crucible_ecs::ComponentRegistration;
    use crucible_map::{create_grid, create_map, spawn_at};
    use crucible_players::NetUserId;

    #[test]
    fn spawn_prefers_free_points_and_falls_back_when_all_are_occupied() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        builder
            .register_component(ComponentRegistration::new::<RoleHub>("RoleHub", "test"))
            .unwrap();
        builder
            .register_component(ComponentRegistration::new::<RoleSpawnPoint>(
                "RoleSpawnPoint",
                "test",
            ))
            .unwrap();
        builder
            .register_component(ComponentRegistration::new::<Mind>("Mind", "test"))
            .unwrap();
        let (mut world, _) = builder.build().unwrap();
        let (map, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let other_grid = create_grid(&mut world, map_id, Vec2::new(10.0, 0.0)).unwrap();
        let hub = RoleHub::new("hub", "slots");
        world.add_component(map, hub.clone()).unwrap();
        let first = spawn_at(&mut world, grid, Vec2::new(1.0, 1.0)).unwrap();
        world
            .add_component(
                first,
                RoleSpawnPoint::new("hub", SpawnKind::RoundStart, Some("job".into())),
            )
            .unwrap();
        let second = spawn_at(&mut world, grid, Vec2::new(2.0, 1.0)).unwrap();
        world
            .add_component(
                second,
                RoleSpawnPoint::new("hub", SpawnKind::RoundStart, None),
            )
            .unwrap();
        let other_body = spawn_at(&mut world, other_grid, Vec2::new(1.0, 1.0)).unwrap();
        let other_mind = world.spawn();
        world
            .add_component(
                other_mind,
                Mind {
                    user: NetUserId::new("other"),
                    round: 1,
                    hub: map,
                    body: other_body,
                    temporary_observer: None,
                    public_role: Some("job".into()),
                    private_roles: BTreeMap::new(),
                },
            )
            .unwrap();
        let choose = |world: &World| {
            find_spawn(world, map, &hub, SpawnKind::RoundStart, Some("job"))
                .unwrap()
                .position
        };
        assert_eq!(choose(&world), Vec2::new(1.0, 1.0));
        let body = spawn_at(&mut world, grid, Vec2::new(1.0, 1.0)).unwrap();
        let mind = world.spawn();
        world
            .add_component(
                mind,
                Mind {
                    user: NetUserId::new("first"),
                    round: 1,
                    hub: map,
                    body,
                    temporary_observer: None,
                    public_role: Some("job".into()),
                    private_roles: BTreeMap::new(),
                },
            )
            .unwrap();
        assert_eq!(choose(&world), Vec2::new(2.0, 1.0));
        let body = spawn_at(&mut world, grid, Vec2::new(2.0, 1.0)).unwrap();
        let mind = world.spawn();
        world
            .add_component(
                mind,
                Mind {
                    user: NetUserId::new("second"),
                    round: 1,
                    hub: map,
                    body,
                    temporary_observer: None,
                    public_role: Some("job".into()),
                    private_roles: BTreeMap::new(),
                },
            )
            .unwrap();
        assert_eq!(choose(&world), Vec2::new(1.0, 1.0));
    }
}

#[cfg(test)]
mod limit_tests {
    use super::*;
    use crate::prototypes::RoleDefinition;
    use crate::{AdmissionContext, RolesState};
    use crucible_players::{ConnectionId, NetUserId};

    fn role() -> RoleDefinition {
        RoleDefinition {
            department: None,
            body: "Body".into(),
            requirements: BTreeMap::new(),
            equipment: BTreeMap::new(),
            equipment_contents: BTreeMap::new(),
            equipment_storage: BTreeMap::new(),
        }
    }

    #[test]
    fn hub_limit_counts_every_role_and_leaves_other_rounds_and_hubs_alone() {
        let (mut world, _) = World::builder().build().unwrap();
        let hub = world.spawn();
        let other_hub = world.spawn();
        let mut catalog = Catalog::default();
        catalog.roles.insert("Crew".into(), role());
        catalog.roles.insert("Guest".into(), role());
        let slots = SlotSet {
            slots: BTreeMap::from([("Crew".into(), Some(2)), ("Guest".into(), None)]),
            observer: None,
            limit: Some(2),
        };
        let request = AdmissionRequest {
            context: AdmissionContext {
                user: NetUserId::new("late"),
                connection: ConnectionId(1),
                round: 3,
            },
            hub,
            tick: crucible_ecs::Tick(0),
            selection: AdmissionSelection::LateJoin {
                role: "Guest".into(),
            },
        };
        let mut state = RolesState::default();
        state.used.insert((3, hub, "Crew".into()), 1);
        state.used.insert((2, hub, "Guest".into()), 5);
        state.used.insert((3, other_hub, "Guest".into()), 5);
        assert_eq!(
            check_role(&state, &catalog, &slots, &request, "Guest"),
            Ok(())
        );

        state.used.insert((3, hub, "Guest".into()), 1);
        assert_eq!(
            check_role(&state, &catalog, &slots, &request, "Guest"),
            Err(RoleError::LimitReached)
        );
        assert_eq!(
            check_role(&state, &catalog, &slots, &request, "Crew"),
            Err(RoleError::LimitReached),
            "a free role vacancy does not bypass the shared limit"
        );
        let unlimited = SlotSet {
            limit: None,
            ..slots
        };
        assert_eq!(
            check_role(&state, &catalog, &unlimited, &request, "Guest"),
            Ok(())
        );
    }
}
