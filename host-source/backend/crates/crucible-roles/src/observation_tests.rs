use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use crucible_ecs::{ComponentRegistration, System, SystemInit, Tick};
use crucible_ext::{ComponentFactories, Prototypes, SpawnExt, entity_kind};
use crucible_loop::CurrentRoundPhase;
use crucible_map::{Vec2, create_grid, create_map, spawn_at};
use crucible_players::{
    ConnectionId, DisconnectReason, NetUserId, PlayerAttached, PlayerControlled,
    PlayerDisconnected, PlayerManager, PlayersSystem,
};
use crucible_proto::{DataRoot, PrototypeLoader, Registry};

use super::*;
use crate::prototypes::{Catalog, ObserverDefinition, RoleDefinition, SlotSet};
use crate::{
    AdmissionRequest, AdmissionResult, AdmissionSelection, PrivateRole, RoleHub, RoleSpawnPoint,
    RolesState, SpawnKind, admit, character_info, grant_private_role, occupancy, replace_body,
    resume,
};

#[derive(Default)]
struct AttachInterruption(Option<(AdmissionContext, EntityUid)>);

struct InterruptAttach;

impl System for InterruptAttach {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.insert_resource(AttachInterruption::default());
        init.subscribe::<PlayerControlled, PlayerAttached, _>(|world, _, _| {
            let Some((context, original)) =
                world.resource_mut::<AttachInterruption>().unwrap().0.take()
            else {
                return;
            };
            assert_eq!(
                begin_temporary_observation(world, &context, original),
                Err(RoleError::InProgress)
            );
            assert!(PlayerManager::disconnect(
                world,
                &context.user,
                context.connection,
                DisconnectReason::ConnectionLost,
                Duration::from_secs(1),
            ));
        });
    }
}

fn connect(world: &mut World, user: &NetUserId, connection: u64) -> AdmissionContext {
    let connection = ConnectionId(connection);
    PlayerManager::begin_connect(world, user, "Test", connection, Duration::ZERO);
    PlayerManager::finish_connect(world, user).unwrap();
    AdmissionContext::capture(world, user, connection).unwrap()
}

fn fixture() -> (World, AdmissionRequest, AdmissionResult) {
    let mut builder = World::builder();
    crucible_map::register(&mut builder).unwrap();
    builder
        .register_component(ComponentRegistration::new::<Mind>("RoleMind", "test"))
        .unwrap();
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
        .register_component(ComponentRegistration::new::<ObserverActions>(
            "ObserverActions",
            "test",
        ))
        .unwrap();
    builder
        .add_system(PlayersSystem)
        .add_system(InterruptAttach);
    let (mut world, _) = builder.build().unwrap();
    let mut registry = Registry::new();
    registry.register_kind(entity_kind()).unwrap();
    let mut loader = PrototypeLoader::new(&registry);
    let root = loader.add_root(DataRoot::new("fixture"));
    loader.add_source(
        root,
        "bodies.yml",
        "- type: entity\n  id: CrewBody\n- type: entity\n  id: ObserverBody\n",
    );
    let result = loader.finish(None);
    assert!(result.report.errors().next().is_none(), "{}", result.report);
    world.insert_resource(Prototypes {
        set: Arc::new(result.set),
        factories: Arc::new(ComponentFactories::new()),
        registry: Arc::new(registry),
    });
    world.insert_resource(Catalog {
        roles: BTreeMap::from([(
            "Crew".into(),
            RoleDefinition {
                department: None,
                body: "CrewBody".into(),
                requirements: BTreeMap::new(),
                equipment: BTreeMap::new(),
                equipment_contents: BTreeMap::new(),
                equipment_storage: BTreeMap::new(),
            },
        )]),
        observers: BTreeMap::from([(
            "Observer".into(),
            ObserverDefinition {
                body: "ObserverBody".into(),
                actions: vec!["Inspect".into()],
            },
        )]),
        slot_sets: BTreeMap::from([(
            "Slots".into(),
            SlotSet {
                slots: BTreeMap::from([("Crew".into(), Some(1))]),
                limit: Some(1),
                observer: Some("Observer".into()),
            },
        )]),
    });
    world.insert_resource(RolesState::default());
    world.insert_resource(CurrentRoundPhase {
        phase: RoundPhase::InRound,
        round: 1,
    });
    let (map, map_id) = create_map(&mut world);
    world
        .add_component(map, RoleHub::new("hub", "Slots"))
        .unwrap();
    let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
    for (position, kind, role) in [
        (
            Vec2::new(1.0, 1.0),
            SpawnKind::LateJoin,
            Some("Crew".into()),
        ),
        (Vec2::new(3.0, 1.0), SpawnKind::Observe, None),
    ] {
        let point = spawn_at(&mut world, grid, position).unwrap();
        world
            .add_component(point, RoleSpawnPoint::new("hub", kind, role))
            .unwrap();
    }
    let request = AdmissionRequest {
        context: connect(&mut world, &NetUserId::new("crew"), 1),
        hub: map,
        tick: Tick(1),
        selection: AdmissionSelection::LateJoin {
            role: "Crew".into(),
        },
    };
    let admission = admit(&mut world, &request).unwrap();
    (world, request, admission)
}

#[test]
fn observer_keeps_original_assignment_without_role_authority() {
    let (mut world, request, admission) = fixture();
    let context = &request.context;
    let body = admission.body;
    let briefing = PrivateRole {
        id: "Private".into(),
        briefing: "Original instructions".into(),
        objectives: Vec::new(),
    };
    grant_private_role(&mut world, context, briefing.clone()).unwrap();
    let observer = begin_temporary_observation(&mut world, context, body).unwrap();
    assert_ne!(observer, body);
    assert_eq!(
        world.entity_meta(observer).unwrap().prototype(),
        Some("ObserverBody")
    );
    assert_eq!(
        world.get::<ObserverActions>(observer).unwrap().actions(),
        ["Inspect"]
    );
    assert_eq!(world.get::<Mind>(admission.mind).unwrap().body(), body);
    assert_eq!(
        world.get::<Mind>(admission.mind).unwrap().public_role(),
        Some("Crew")
    );
    assert_eq!(occupancy(&world, request.hub), Ok((1, Some(1))));
    assert!(temporary_observation_is_reserved(&world, body));
    assert_eq!(
        temporary_observer_for_body(&world, body).as_ref(),
        Some(context)
    );
    assert!(!is_authoritative(&world, context, body));
    assert!(!is_authoritative(&world, context, observer));
    assert_eq!(
        character_info(&world, context, body),
        Err(RoleError::NotOwner)
    );
    assert_eq!(
        grant_private_role(&mut world, context, briefing.clone()),
        Err(RoleError::NotOwner)
    );
    assert_eq!(
        begin_temporary_observation(&mut world, context, body),
        Err(RoleError::AlreadyAssigned)
    );
    assert_eq!(
        replace_body(&mut world, context, body),
        Err(RoleError::AlreadyAssigned)
    );
    let rebound = resume(&mut world, context).unwrap();
    assert_eq!(rebound.body, observer);
    assert_eq!(rebound.mind, admission.mind);
    assert!(rebound.reused);
    assert_eq!(rebound.public_role, None);
    assert_eq!(admit(&mut world, &request).unwrap(), rebound);
    assert!(PlayerManager::detach(&mut world, &context.user));
    assert!(temporary_observation_is_reserved(&world, body));
    assert!(!observed_body_is_current(&world, context, body));
    assert_eq!(
        return_from_observation(&mut world, context, body),
        Err(RoleError::NotOwner)
    );
    assert_eq!(resume(&mut world, context).unwrap().body, observer);
    let mut stale_round = context.clone();
    stale_round.round += 1;
    assert_eq!(
        return_from_observation(&mut world, &stale_round, body),
        Err(RoleError::StaleRound)
    );
    assert!(!observed_body_is_current(&world, context, observer));
    assert!(observed_body_is_current(&world, context, body));
    return_from_observation(&mut world, context, body).unwrap();
    assert!(world.terminating_or_deleted(observer));
    assert!(!temporary_observation_is_reserved(&world, body));
    assert_eq!(temporary_observer_for_body(&world, body), None);
    assert_eq!(
        return_from_observation(&mut world, context, body),
        Err(RoleError::MissingAssignment)
    );
    assert!(is_authoritative(&world, context, body));
    let info = character_info(&world, context, body).unwrap();
    assert_eq!(info.job.as_deref(), Some("Crew"));
    assert_eq!(info.private_roles, [briefing]);
    assert_eq!(resume(&mut world, context).unwrap().mind, admission.mind);
    assert_eq!(occupancy(&world, request.hub), Ok((1, Some(1))));
}

#[test]
fn disconnecting_during_either_attachment_preserves_the_new_binding() {
    let (mut world, request, admission) = fixture();
    let original_context = &request.context;
    let body = admission.body;
    world.resource_mut::<AttachInterruption>().unwrap().0 = Some((original_context.clone(), body));
    let observer = begin_temporary_observation(&mut world, original_context, body).unwrap();
    assert!(temporary_observation_is_reserved(&world, body));
    assert_eq!(temporary_observer_for_body(&world, body), None);
    assert_eq!(
        return_from_observation(&mut world, original_context, body),
        Err(RoleError::StaleConnection)
    );

    let current = connect(&mut world, &original_context.user, 2);
    assert_eq!(
        temporary_observer_for_body(&world, body),
        Some(current.clone())
    );
    assert_eq!(resume(&mut world, &current).unwrap().body, observer);
    assert!(!observed_body_is_current(&world, original_context, body));
    world.resource_mut::<AttachInterruption>().unwrap().0 = Some((current.clone(), body));
    return_from_observation(&mut world, &current, body).unwrap();
    assert!(world.terminating_or_deleted(observer));
    assert!(!temporary_observation_is_reserved(&world, body));
    assert!(!is_authoritative(&world, &current, body));

    let returned = connect(&mut world, &original_context.user, 3);
    assert!(is_authoritative(&world, &returned, body));
    let result = resume(&mut world, &returned).unwrap();
    assert_eq!(result.mind, admission.mind);
    assert_eq!(result.body, body);
    assert_eq!(result.public_role.as_deref(), Some("Crew"));
}

#[test]
fn guest_claim_after_attach_disconnect_preserves_the_same_mind_and_body() {
    let (mut world, request, admission) = fixture();
    let original = request.context.clone();
    let source = admission.body;
    let observer = begin_temporary_observation(&mut world, &original, source).unwrap();
    let destination = world.spawn_prototype("CrewBody").unwrap();
    let role = PrivateRole {
        id: "RoboticsFixture".into(),
        briefing: "A synthetic consent-bound guest body.".into(),
        objectives: Vec::new(),
    };
    // InterruptAttach also asserts that a nested observation is rejected while
    // the current owner's assignment guard is held.
    world.resource_mut::<AttachInterruption>().unwrap().0 = Some((original.clone(), source));
    let result =
        claim_guest_body(&mut world, &original, source, destination, role.clone()).unwrap();
    assert_eq!(result.mind, admission.mind);
    assert_eq!(result.body, destination);
    assert!(world.terminating_or_deleted(observer));
    assert_eq!(
        world.get::<Mind>(admission.mind).unwrap().body(),
        destination
    );
    assert_eq!(
        world
            .get::<Mind>(admission.mind)
            .unwrap()
            .private_role("RoboticsFixture"),
        Some(&role)
    );
    assert!(!temporary_observation_is_reserved(&world, source));
    assert_eq!(
        resume(&mut world, &original),
        Err(RoleError::StaleConnection)
    );

    let reconnected = connect(&mut world, &original.user, 2);
    let resumed = resume(&mut world, &reconnected).unwrap();
    assert_eq!(resumed.mind, admission.mind);
    assert_eq!(resumed.body, destination);
    assert!(claim_guest_body(&mut world, &reconnected, source, destination, role).is_err());
    assert_eq!(
        world.get::<Mind>(admission.mind).unwrap().body(),
        destination
    );
}

#[test]
fn guest_claim_rejects_stale_context_without_consuming_reservation() {
    let (mut world, request, admission) = fixture();
    let original = request.context.clone();
    let source = admission.body;
    let observer = begin_temporary_observation(&mut world, &original, source).unwrap();
    let destination = world.spawn_prototype("CrewBody").unwrap();
    let role = PrivateRole {
        id: "RoboticsFixture".into(),
        briefing: "A synthetic consent-bound guest body.".into(),
        objectives: Vec::new(),
    };
    let mut stale_round = original.clone();
    stale_round.round += 1;
    assert_eq!(
        claim_guest_body(&mut world, &stale_round, source, destination, role.clone()),
        Err(RoleError::StaleRound)
    );
    assert_eq!(world.get::<Mind>(admission.mind).unwrap().body(), source);
    assert!(temporary_observation_is_reserved(&world, source));
    assert!(!world.terminating_or_deleted(observer));
    assert!(PlayerManager::disconnect(
        &mut world,
        &original.user,
        original.connection,
        DisconnectReason::ConnectionLost,
        Duration::from_secs(1)
    ));
    assert_eq!(
        claim_guest_body(&mut world, &original, source, destination, role.clone()),
        Err(RoleError::StaleConnection)
    );
    let current = connect(&mut world, &original.user, 2);
    assert_eq!(resume(&mut world, &current).unwrap().body, observer);
    assert_eq!(
        claim_guest_body(&mut world, &current, source, destination, role)
            .unwrap()
            .mind,
        admission.mind
    );
    assert_eq!(
        world.get::<Mind>(admission.mind).unwrap().body(),
        destination
    );
}

#[test]
fn ordinary_observer_disconnect_keeps_the_original_assignment_reserved() {
    let (mut world, mut request, admission) = fixture();
    let original = request.context.clone();
    let body = admission.body;
    let observer = begin_temporary_observation(&mut world, &original, body).unwrap();
    assert!(observed_body_is_current(&world, &original, body));
    assert!(!world.has::<PlayerControlled>(body));
    assert!(PlayerManager::disconnect(
        &mut world,
        &original.user,
        original.connection,
        DisconnectReason::ConnectionLost,
        Duration::from_secs(1),
    ));
    assert!(world.has::<PlayerDisconnected>(observer));
    assert!(temporary_observation_is_reserved(&world, body));
    assert_eq!(temporary_observer_for_body(&world, body), None);
    assert!(!observed_body_is_current(&world, &original, body));
    assert_eq!(
        return_from_observation(&mut world, &original, body),
        Err(RoleError::StaleConnection)
    );
    assert_eq!(occupancy(&world, request.hub), Ok((1, Some(1))));

    let current = connect(&mut world, &original.user, 2);
    assert!(!world.has::<PlayerDisconnected>(observer));
    assert_eq!(
        temporary_observer_for_body(&world, body),
        Some(current.clone())
    );
    assert!(!is_authoritative(&world, &current, observer));
    assert!(!is_authoritative(&world, &current, body));
    assert_eq!(
        return_from_observation(&mut world, &original, body),
        Err(RoleError::StaleConnection)
    );
    request.context = current.clone();
    let reused = admit(&mut world, &request).unwrap();
    assert_eq!(reused.mind, admission.mind);
    assert_eq!(reused.body, observer);
    assert_eq!(reused.public_role, None);
    return_from_observation(&mut world, &current, body).unwrap();
    assert!(world.terminating_or_deleted(observer));
    assert!(is_authoritative(&world, &current, body));
    assert_eq!(resume(&mut world, &current).unwrap().mind, admission.mind);
    assert_eq!(occupancy(&world, request.hub), Ok((1, Some(1))));
}

#[test]
fn permanent_observer_is_not_a_temporary_crew_reservation() {
    let (mut world, request, _) = fixture();
    let observer_request = AdmissionRequest {
        context: connect(&mut world, &NetUserId::new("observer"), 2),
        hub: request.hub,
        tick: Tick(1),
        selection: AdmissionSelection::Observe,
    };
    let admitted = admit(&mut world, &observer_request).unwrap();
    assert!(is_authoritative(
        &world,
        &observer_request.context,
        admitted.body
    ));
    assert!(!temporary_observation_is_reserved(&world, admitted.body));
    assert_eq!(
        begin_temporary_observation(&mut world, &observer_request.context, admitted.body),
        Err(RoleError::NotOwner)
    );
    let reused = admit(&mut world, &observer_request).unwrap();
    assert!(reused.reused);
    assert_eq!(reused.body, admitted.body);
    assert_eq!(occupancy(&world, request.hub), Ok((1, Some(1))));
}
