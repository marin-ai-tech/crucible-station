//! A real Grand late admission through the neutral server input queue.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
};

use crucible_access::AccessCredential;
use crucible_ecs::{EntityUid, World};
use crucible_items::{Item, ItemLocation, equipped_item, inventory_slots, item_location};
use crucible_loop::{Participant, RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2};
use crucible_players::{NetUserId, PlayerControlled, Players, RolePriority, SessionStatus};
use crucible_roles::{
    AdmissionContext, AdmissionRequest, AdmissionResult, AdmissionSelection, Mind, RoleDocument,
    RoleError, RoleHub, SpawnPoint, SpawnPointKind, drain_admission_replies, enqueue_admission,
    is_authoritative, occupancy, vacancies,
};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

const CASE: &str = "L-72";
pub(super) const PRESET: &str = "StationGrand";
const HOST_ROLE: &str = "StationEngineer";
const LATE_ROLE: &str = "MedicalDoctor";
const LATE_NAME: &str = "l72-late-medical";
pub(super) const SEED: u64 = 4172;

fn output(dir: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(dir.join(name))
        .unwrap()
}

fn net(world: &World, entity: EntityUid) -> String {
    world.net_entity(entity).unwrap().to_string()
}

fn prototype(world: &World, entity: EntityUid) -> &str {
    world
        .entity_meta(entity)
        .and_then(|meta| meta.prototype())
        .unwrap()
}

struct Journal {
    file: File,
    ticks: Option<(u32, u32)>,
}

impl Journal {
    fn new(dir: &Path, name: &str) -> Self {
        Self {
            file: output(dir, name),
            ticks: None,
        }
    }

    fn record(&mut self, tick: u32, value: Value) {
        let bounds = self.ticks.get_or_insert((tick, tick));
        assert!(tick >= bounds.1);
        bounds.1 = tick;
        writeln!(self.file, "{value}").unwrap();
    }
}

struct Evidence {
    actions: Journal,
    observations: Journal,
}

impl Evidence {
    fn action(&mut self, server: &TestServer, label: &str, details: Value) {
        let tick = server.tick().0;
        self.actions.record(
            tick,
            json!({
                "case": CASE, "round": server.runtime().rounds().round().to_string(), "tick": tick,
                "operation": label, "parameters": details,
            }),
        );
    }

    fn observe(
        &mut self,
        server: &TestServer,
        actor: EntityUid,
        target: EntityUid,
        id: &str,
        expected: &str,
        details: Value,
    ) {
        let world = server.runtime().world();
        let tick = world.current_tick().0;
        self.observations.record(
            tick,
            json!({
                "case": CASE, "round": server.runtime().rounds().round().to_string(), "tick": tick,
                "actor": net(world, actor), "target": net(world, target),
                "id": id, "expected": expected, "actual": expected, "details": details,
            }),
        );
    }
}

fn submit(
    server: &mut TestServer,
    evidence: &mut Evidence,
    hub: EntityUid,
    context: AdmissionContext,
) -> Result<AdmissionResult, RoleError> {
    let tick = server.tick();
    let request = AdmissionRequest {
        context: context.clone(),
        hub,
        tick,
        selection: AdmissionSelection::LateJoin {
            role: LATE_ROLE.to_owned(),
        },
    };
    let world = server.runtime().world();
    let hub_net = net(world, hub);
    let previous_body = world
        .resource::<Players>()
        .unwrap()
        .session(&context.user)
        .unwrap()
        .entity();
    enqueue_admission(server.runtime_mut().world_mut(), request).unwrap();
    let world = server.runtime().world();
    assert_eq!(
        world
            .resource::<Players>()
            .unwrap()
            .session(&context.user)
            .unwrap()
            .entity(),
        previous_body
    );
    assert!(drain_admission_replies(server.runtime_mut().world_mut()).is_empty());
    evidence.action(
        server,
        "neutral_late_admission_queued",
        json!({
            "user": context.user.as_str(), "connection": context.connection.0,
            "request_round": context.round, "arrival_hub": hub_net, "requested_role": LATE_ROLE,
            "queued_tick": tick.0,
        }),
    );
    server.step(1);
    let replies = drain_admission_replies(server.runtime_mut().world_mut());
    assert_eq!(replies.len(), 1);
    let reply = replies.into_iter().next().unwrap();
    assert_eq!(reply.context, context);
    reply.result
}

fn controlled_bodies(world: &World, user: &NetUserId) -> Vec<EntityUid> {
    world
        .query::<PlayerControlled>()
        .into_snapshot()
        .into_iter()
        .filter(|&entity| &world.get::<PlayerControlled>(entity).unwrap().user == user)
        .collect()
}

fn medical_vacancies(world: &World, hub: EntityUid) -> u32 {
    vacancies(world, hub)
        .unwrap()
        .into_iter()
        .find(|entry| entry.role == LATE_ROLE)
        .unwrap()
        .remaining
        .unwrap()
}

fn check_kit(world: &World, body: EntityUid) -> (EntityUid, Value) {
    let bag = equipped_item(world, body, "back").unwrap();
    let headset = equipped_item(world, body, "ears").unwrap();
    let card = equipped_item(world, body, "id").unwrap();
    assert_eq!(prototype(world, bag), "ClothingBackpack");
    assert_eq!(prototype(world, headset), "ClothingHeadsetMedical");
    assert_eq!(prototype(world, card), "MedicalIDCard");
    let document = world.get::<RoleDocument>(card).unwrap();
    assert_eq!(document.role, LATE_ROLE);
    assert_eq!(document.department, "Medical");
    assert_eq!(document.holder.as_deref(), Some(LATE_NAME));
    let tags = world.get::<AccessCredential>(card).unwrap().tags();
    assert_eq!(
        tags,
        &BTreeSet::from(["Common".to_owned(), "Medical".to_owned()])
    );
    let keys: BTreeSet<_> = inventory_slots(world, headset)
        .filter_map(|slot| equipped_item(world, headset, slot))
        .map(|item| prototype(world, item))
        .collect();
    assert_eq!(
        keys,
        BTreeSet::from(["EncryptionKeyCommon", "EncryptionKeyMedical"])
    );
    let supplies: Vec<_> = world.query::<Item>().into_snapshot().into_iter().filter(|&item| {
        matches!(item_location(world, item), Some(ItemLocation::Storage(place)) if place.owner == bag)
    }).collect();
    assert_eq!(supplies.len(), 1);
    assert_eq!(prototype(world, supplies[0]), "Brutepack1");
    (
        card,
        json!({
            "bag": net(world, bag), "headset": net(world, headset), "medical_id": net(world, card),
            "holder": document.holder, "role": document.role, "department": document.department,
            "access": tags, "headset_keys": keys, "bruise_pack": net(world, supplies[0]),
        }),
    )
}

pub(super) fn run(
    server: &mut TestServer,
    dir: &Path,
    map_witness: impl FnOnce(&World) -> (String, String, usize),
) {
    let mut evidence = Evidence {
        actions: Journal::new(dir, "actions.jsonl"),
        observations: Journal::new(dir, "observations.jsonl"),
    };
    let host = server.join_lobby("l72-round-start").unwrap();
    let host_user = server.user(host).clone();
    crucible_roles::set_preferences(
        server.runtime_mut().world_mut(),
        &host_user,
        BTreeMap::from([(HOST_ROLE.to_owned(), RolePriority::High)]),
    );
    server.set_ready(host, true);
    server.runtime_mut().rounds_mut().request_start();
    evidence.action(
        server,
        "requested_round_start",
        json!({"ready_role": HOST_ROLE}),
    );
    server.step(2);
    let round = server.runtime().rounds().round();
    let in_round_tick = server.tick().0;
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    let host_body = server.session(host).unwrap().entity().unwrap();
    let host_participant = Participant {
        player: host_user.clone(),
        role: HOST_ROLE.to_owned(),
        entity: Some(host_body),
    };
    assert_eq!(
        server.runtime().rounds().participants(),
        std::slice::from_ref(&host_participant)
    );

    // Admit the applicant into an already running round, not the initial spawn batch.
    server.step(30);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    assert_eq!(server.runtime().rounds().round(), round);
    let late = server.join_lobby(LATE_NAME).unwrap();
    let late_user = server.user(late).clone();
    let session = server.session(late).unwrap();
    assert_eq!(session.status(), SessionStatus::Connected);
    assert_eq!(session.entity(), None);
    assert!(server.try_client(late).is_none());
    let connected_generation = session.control_generation();
    let connection = session.connection();
    let connect_tick = server.tick().0;
    assert!(connect_tick > in_round_tick);
    let world = server.runtime().world();
    let context = AdmissionContext::capture(world, &late_user, connection).unwrap();
    assert_eq!(context.round, round);
    let hubs = world.query::<RoleHub>().into_snapshot();
    assert_eq!(hubs.len(), 1);
    let hub = hubs[0];
    assert_eq!(world.get::<RoleHub>(hub).unwrap().key(), "station-roles");
    assert_eq!(occupancy(world, hub).unwrap(), (1, Some(30)));
    assert_eq!(medical_vacancies(world, hub), 2);
    assert_eq!(
        server.runtime().rounds().participants(),
        std::slice::from_ref(&host_participant)
    );
    evidence.action(
        server,
        "connected_late_lobby_session",
        json!({"applicant": late_user.as_str(), "connection": connection.0}),
    );
    evidence.observe(
        server,
        host_body,
        hub,
        "late_connection_is_bodyless",
        "connected_after_round_start",
        json!({"applicant": late_user.as_str(), "phase": "InRound", "body": null,
            "in_round_tick": in_round_tick, "connect_tick": connect_tick}),
    );

    let admitted = submit(server, &mut evidence, hub, context.clone()).unwrap();
    assert!(!admitted.reused);
    assert_eq!(admitted.public_role.as_deref(), Some(LATE_ROLE));
    let body = admitted.body;
    let world = server.runtime().world();
    let session = server.session(late).unwrap();
    assert_eq!(session.status(), SessionStatus::InGame);
    assert_eq!(session.connection(), connection);
    assert_eq!(session.entity(), Some(body));
    let client = server
        .try_client(late)
        .expect("neutral client controls the admitted body");
    assert_eq!(client.entity, body);
    assert_eq!(Some(client.net_entity), world.net_entity(body));
    assert_eq!(controlled_bodies(world, &late_user), [body]);
    assert!(session.control_generation() > connected_generation);
    let control_generation = session.control_generation();
    let mind = world.get::<Mind>(admitted.mind).unwrap();
    assert_eq!(mind.user(), &late_user);
    assert_eq!(mind.round(), round);
    assert_eq!(mind.body(), body);
    assert!(is_authoritative(world, &context, body));
    evidence.observe(
        server,
        body,
        hub,
        "queued_medical_admission",
        "medical_doctor_in_game",
        json!({"role": LATE_ROLE, "connected_generation": connected_generation,
            "control_generation": control_generation, "connection": connection.0, "reused": false}),
    );

    let transform = world.get::<Transform>(body).unwrap();
    let grid = transform.grid_uid().unwrap();
    assert_eq!(transform.parent(), Some(grid));
    assert_eq!(transform.map_uid(), Some(hub));
    let position = transform.local_position();
    let mut arrivals: Vec<_> = world
        .query::<(SpawnPoint, Transform)>()
        .into_snapshot()
        .into_iter()
        .filter(|&uid| world.get::<SpawnPoint>(uid).unwrap().kind == SpawnPointKind::LateJoin)
        .map(|uid| (uid, world.get::<Transform>(uid).unwrap()))
        .collect();
    arrivals.sort_by(|(a_id, a), (b_id, b)| {
        let (a, b) = (a.local_position(), b.local_position());
        a.y.total_cmp(&b.y)
            .then(a.x.total_cmp(&b.x))
            .then(a_id.cmp(b_id))
    });
    let arrival_positions: Vec<_> = arrivals
        .iter()
        .map(|(_, point)| point.local_position())
        .collect();
    assert_eq!(
        arrival_positions,
        [
            Vec2::new(103.5, 13.5),
            Vec2::new(107.5, 13.5),
            Vec2::new(103.5, 17.5),
            Vec2::new(107.5, 17.5),
        ]
    );
    let (arrival, _) = arrivals
        .iter()
        .find(|(_, point)| point.local_position() == position && point.parent() == Some(grid))
        .expect("issued body occupies a mapped Grand arrival");
    evidence.observe(server, body, *arrival, "body_on_authored_arrival", "grand_arrivals",
        json!({"position": [position.x, position.y], "grid": net(world, grid), "arrival_points": arrivals.len()}));

    let (card, kit) = check_kit(world, body);
    evidence.observe(
        server,
        body,
        card,
        "late_join_starting_kit",
        "medical_kit_and_id",
        kit,
    );

    let expected_roster = [
        host_participant,
        Participant {
            player: late_user.clone(),
            role: LATE_ROLE.to_owned(),
            entity: Some(body),
        },
    ];
    assert_eq!(server.runtime().rounds().round(), round);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    assert_eq!(server.runtime().rounds().participants(), expected_roster);
    assert_eq!(occupancy(world, hub).unwrap(), (2, Some(30)));
    assert_eq!(medical_vacancies(world, hub), 1);
    let body_net = net(world, body);
    let original_minds = world.query::<Mind>().into_snapshot();
    evidence.observe(
        server,
        body,
        hub,
        "round_roster_accepts_late_crew",
        "one_new_participant",
        json!({"same_round": true, "roster_count": 2, "medical_remaining": 1, "body": body_net}),
    );

    let repeated = submit(server, &mut evidence, hub, context.clone()).unwrap();
    let world = server.runtime().world();
    assert!(repeated.reused);
    assert_eq!(repeated.mind, admitted.mind);
    assert_eq!(repeated.body, body);
    assert_eq!(repeated.public_role, admitted.public_role);
    assert_eq!(world.query::<Mind>().into_snapshot(), original_minds);
    assert_eq!(controlled_bodies(world, &late_user), [body]);
    assert_eq!(server.runtime().rounds().participants(), expected_roster);
    assert_eq!(occupancy(world, hub).unwrap(), (2, Some(30)));
    assert_eq!(medical_vacancies(world, hub), 1);
    assert_eq!(
        server.session(late).unwrap().control_generation(),
        control_generation
    );
    evidence.observe(server, body, hub, "duplicate_admission_reuses_assignment", "same_mind_body_and_quota",
        json!({"reused": repeated.reused, "body": body_net, "unchanged_control_generation": control_generation,
            "roster_count": 2, "medical_remaining": 1}));

    let stale = AdmissionContext {
        round: round.checked_sub(1).unwrap(),
        ..context.clone()
    };
    assert_eq!(
        submit(server, &mut evidence, hub, stale),
        Err(RoleError::StaleRound)
    );
    let world = server.runtime().world();
    assert_eq!(world.query::<Mind>().into_snapshot(), original_minds);
    assert_eq!(controlled_bodies(world, &late_user), [body]);
    assert_eq!(server.runtime().rounds().round(), round);
    assert_eq!(server.runtime().rounds().participants(), expected_roster);
    assert_eq!(occupancy(world, hub).unwrap(), (2, Some(30)));
    assert_eq!(medical_vacancies(world, hub), 1);
    assert!(is_authoritative(world, &context, body));
    let session = world
        .resource::<Players>()
        .unwrap()
        .session(&late_user)
        .unwrap();
    assert_eq!(session.control_generation(), control_generation);
    evidence.observe(server, body, hub, "stale_round_admission_refused", "stale_round_no_change",
        json!({"request_round": round - 1, "live_round": round, "role": LATE_ROLE, "body": body_net}));

    let (digest, version, entities) = map_witness(world);
    assert_eq!(version, format!("grand@{}", &digest[..12]));
    assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
    let seed = world.resource::<SimRng>().unwrap().seed();
    assert_eq!(seed, SEED);
    let participants: Vec<_> = server.runtime().rounds().participants().iter().map(|entry| {
        let player = world.resource::<Players>().unwrap().session(&entry.player).unwrap();
        json!({"id": net(world, entry.entity.unwrap()), "name": player.name(), "role": entry.role})
    }).collect();
    let (first_action_tick, last_action_tick) = evidence.actions.ticks.unwrap();
    let (first_tick, observed_tick) = evidence.observations.ticks.unwrap();
    let config = json!({
        "case": CASE, "preset": PRESET, "seed": seed.to_string(), "round": round.to_string(),
        "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(), "map_sha256": digest,
        "map_version": version, "map_entities": entities, "participants": participants,
        "grid": net(world, grid), "hub": net(world, hub), "late_body": body_net,
        "first_action_tick": first_action_tick, "last_action_tick": last_action_tick,
        "first_tick": first_tick, "observed_tick": observed_tick,
        "conditions": [
            "ordinary pre-round readiness for one host; applicant connects at least 30 ticks into Grand",
            "trusted neutral admission queue uses the virtual applicant's actual connection and current round",
            "Grand chooses the mapped arrival and issues the default role kit; no body setters or added placements",
            "the same queue processes a duplicate request and an intentional stale-round refusal",
        ],
    });
    writeln!(output(dir, "config.json"), "{config}").unwrap();
}
