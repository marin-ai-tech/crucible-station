use super::*;
use std::{
    fs::{File, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::Arc,
};

use crucible_ecs::Tick;
use crucible_interaction::{ActionStage, INTERACTION_FEEDBACK, check_actor_action};
use crucible_loop::{RoundEndSource, SimRng, SimTime};
use crucible_physics::ecs::{MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::{ConnectionId, RolePriority};
use crucible_replication::{
    InputCommand, InputPayload, InputReceipt, NeutralValue, PlayerInput, ReplicationState,
};
use crucible_roles::{LobbyRoleConsentChanged, character_info};
use crucible_testkit::TestServer;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const CASE: &str = "M-74";
pub(crate) const SEED: u64 = 74_001;
const THIEF: usize = 0;
const WITNESS: usize = 1;

fn open(root: &std::path::Path, name: &str) -> File {
    OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(root.join(name))
        .unwrap()
}

fn net(world: &World, entity: EntityUid) -> String {
    world.net_entity(entity).unwrap().to_string()
}

struct Recording {
    root: PathBuf,
    actions: File,
    observations: File,
    first_tick: u32,
}

impl Recording {
    fn new(root: PathBuf, first_tick: u32) -> Self {
        Self {
            actions: open(&root, "actions.jsonl"),
            observations: open(&root, "observations.jsonl"),
            root,
            first_tick,
        }
    }
}

struct Trial<'a> {
    server: &'a mut TestServer,
    sequence: [u32; 2],
    round: u32,
    recording: Option<Recording>,
}

impl<'a> Trial<'a> {
    fn prepare(server: &'a mut TestServer, root: Option<PathBuf>) -> Self {
        for index in 0..CREW {
            let role = match index {
                THIEF => "ChiefEngineer",
                WITNESS => "StationEngineer",
                _ => "Passenger",
            };
            let seat = server
                .join_lobby(&format!("CollectionCrew{index}"))
                .unwrap();
            let user = server.user(seat).clone();
            crucible_roles::set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.to_owned(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
        }
        let user = server.user(THIEF).clone();
        let connection = server.session(THIEF).unwrap().connection();
        let world = server.runtime_mut().world_mut();
        let mut consent = LobbyRoleConsentChanged {
            user,
            connection: ConnectionId(u64::MAX),
            enabled: true,
            accepted: false,
        };
        world.raise_broadcast(&mut consent);
        assert!(!consent.accepted);
        consent.connection = connection;
        world.raise_broadcast(&mut consent);
        assert!(consent.accepted);
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
        assert_eq!(server.runtime().rounds().participants().len(), CREW);
        let round = server.runtime().rounds().round();
        let recording = root.map(|root| Recording::new(root, server.tick().0));
        Self {
            server,
            sequence: [0; 2],
            round,
            recording,
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }
    fn body(&self, seat: usize) -> EntityUid {
        self.server.session(seat).unwrap().entity().unwrap()
    }

    fn record(&mut self, operation: &str, details: Value) {
        if let Some(recording) = self.recording.as_mut() {
            writeln!(
                recording.actions,
                "{}",
                json!({"case": CASE, "tick": self.server.tick().0,
                "round": self.round.to_string(), "operation": operation, "details": details})
            )
            .unwrap();
        }
    }

    fn observe(
        &mut self,
        id: &str,
        result: &str,
        actor: EntityUid,
        target: EntityUid,
        details: Value,
    ) {
        if self.recording.is_some() {
            let row = json!({"case": CASE, "id": id, "expected": result, "actual": result,
                "tick": self.server.tick().0, "round": self.round.to_string(),
                "actor": net(self.world(), actor), "target": net(self.world(), target), "details": details});
            if let Some(recording) = &mut self.recording {
                writeln!(recording.observations, "{row}").unwrap();
            }
        }
    }

    fn command(
        &mut self,
        seat: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.sequence[seat] += 1;
        let sequence = self.sequence[seat];
        let actor = self.body(seat);
        let target = target.map(|uid| self.world().net_entity(uid).unwrap());
        let tick = Tick(self.server.tick().0 + 1);
        let input = PlayerInput {
            client_tick: tick,
            sub_tick: 0,
            sequence,
            payload: InputPayload::Command(InputCommand {
                function: Arc::from(function),
                state,
                target,
                coordinates: None,
            }),
        };
        let receipt = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        self.record("player_input", json!({"actor": net(self.world(), actor), "function": function,
            "target": target.map(|uid| uid.to_string()), "state": format!("{state:?}"), "sequence": sequence, "bound": bound}));
        self.server.step(1);
    }

    fn action(&mut self, seat: usize, function: &str, target: Option<EntityUid>) {
        self.command(seat, function, ButtonState::Down, target, true);
    }

    fn walk(&mut self, seat: usize, direction: &str, reached: impl Fn(Vec2) -> bool) {
        self.action(seat, direction, None);
        let actor = self.body(seat);
        for _ in 0..120 {
            if reached(
                self.world()
                    .get::<Transform>(actor)
                    .unwrap()
                    .local_position(),
            ) {
                self.command(seat, direction, ButtonState::Up, None, true);
                return;
            }
            self.server.step(1);
        }
        panic!("Grand body did not reach the collection route");
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    root: Option<PathBuf>,
    map_version: impl FnOnce(&World) -> String,
) {
    let mut trial = Trial::prepare(server, root);
    let (actor, witness) = (trial.body(THIEF), trial.body(WITNESS));
    let stage = scene(trial.world()).unwrap();
    let exhibit = stage.exhibit;
    let beacon = stage.thief.as_ref().unwrap().beacon;
    let original = exhibit.medal;
    let initial_teleports = trial
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .teleport_count();
    for seat in 0..CREW {
        let world = trial.world();
        let session = trial.server.session(seat).unwrap();
        let context =
            AdmissionContext::capture(world, trial.server.user(seat), session.connection())
                .unwrap();
        let info = character_info(world, &context, session.entity().unwrap()).unwrap();
        let private = info.private_roles.iter().any(|role| {
            role.id == ROLE && role.objectives.len() == 1 && role.objectives[0] == GOAL
        });
        assert_eq!(private, seat == THIEF);
        assert_eq!(
            trial
                .server
                .client(seat)
                .events
                .iter()
                .filter(|event| event.event.name.as_ref() == INTERACTION_FEEDBACK
                    && event.event.value == NeutralValue::str(briefing([EXHIBIT, EXTRACT])))
                .count(),
            usize::from(seat == THIEF)
        );
    }
    assert_eq!(active_hand_item(trial.world(), actor), Ok(Some(beacon)));
    assert_eq!(
        equipment_location(trial.world(), original).unwrap().owner,
        exhibit.case
    );
    assert!(
        check_actor_action(
            trial.server.runtime_mut().world_mut(),
            actor,
            ACTION_ATTACK,
            ActionStage::Start
        )
        .is_err()
    );
    assert!(
        check_actor_action(
            trial.server.runtime_mut().world_mut(),
            witness,
            ACTION_ATTACK,
            ActionStage::Start
        )
        .is_ok()
    );
    trial.record(
        "authorized_lobby_consent_and_round_admission",
        json!({"crew_count": CREW, "thief_public_role": "ChiefEngineer"}),
    );
    trial.observe("credentialed_thief_receives_private_role_and_beacon", "one_pacifist_thief_with_personal_beacon", actor, beacon,
        json!({"crew_count": CREW, "private_notifications": 1, "display": net(trial.world(), exhibit.case), "original": net(trial.world(), original)}));

    trial.action(THIEF, "Drop", None);
    let pose = trial.world().get::<Transform>(beacon).unwrap();
    assert_eq!(pose.parent(), Some(exhibit.grid));
    assert_eq!(MapGrid::tile_indices(pose.local_position()), EXTRACT);
    assert!(item_location(trial.world(), beacon).is_none());
    assert!(!outcome(trial.world()).unwrap().completed);
    trial.observe(
        "ordinary_drop_deploys_the_assigned_beacon",
        "live_beacon_on_its_extraction_cell",
        actor,
        beacon,
        json!({"grid": net(trial.world(), exhibit.grid), "cell": [EXTRACT.x, EXTRACT.y]}),
    );

    trial.action(THIEF, "Use", Some(exhibit.case));
    assert_eq!(active_hand_item(trial.world(), actor), Ok(None));
    trial.walk(WITNESS, MOVE_UP, |pose| pose.y >= 28.2);
    trial.walk(WITNESS, MOVE_RIGHT, |pose| pose.x >= 17.5);
    assert!(
        check_reach(
            trial.world(),
            InteractionRequest {
                actor: witness,
                target: exhibit.case,
                kind: InteractionKind::Hand,
                range: RANGE
            }
        )
        .is_ok()
    );
    trial.action(WITNESS, "Use", Some(exhibit.case));
    assert_eq!(
        equipment_location(trial.world(), original).unwrap().owner,
        exhibit.case
    );
    assert_eq!(active_hand_item(trial.world(), witness), Ok(None));
    trial.observe("exhibit_refuses_far_thief_and_near_ordinary_crew", "original_stays_in_protected_display", witness, exhibit.case,
        json!({"original": net(trial.world(), original), "inventory_owner": net(trial.world(), exhibit.case)}));
    trial.walk(WITNESS, MOVE_LEFT, |pose| pose.x <= 15.0);

    trial.walk(THIEF, MOVE_RIGHT, |pose| pose.x >= 17.5);
    trial.command(THIEF, "Use", ButtonState::Down, Some(exhibit.case), false);
    assert_eq!(
        equipment_location(trial.world(), original).unwrap().owner,
        exhibit.case
    );
    trial.action(THIEF, "Use", Some(exhibit.case));
    assert_eq!(active_hand_item(trial.world(), actor), Ok(Some(original)));
    assert_eq!(scene(trial.world()).unwrap().recovery, Recovery::Stolen);
    assert!(!outcome(trial.world()).unwrap().completed);
    trial.observe("ordinary_bound_theft_moves_the_original_into_the_hand", "original_owned_by_thief_and_goal_pending", actor, original,
        json!({"display": net(trial.world(), exhibit.case), "current_custodian": net(trial.world(), actor)}));

    trial.walk(THIEF, MOVE_LEFT, |pose| pose.x <= 15.1);
    trial.action(THIEF, "Drop", None);
    assert!(!outcome(trial.world()).unwrap().completed);
    let copy = {
        let world = trial.server.runtime_mut().world_mut();
        let floor = world.get::<Transform>(actor).unwrap().local_position();
        let copy = world.spawn_prototype(MEDAL).unwrap();
        place(world, copy, Some(exhibit.grid), floor, 0.0).unwrap();
        copy
    };
    trial.record(
        "controlled_same_prototype_counterfeit",
        json!({"copy": net(trial.world(), copy), "original": net(trial.world(), original)}),
    );
    let player = trial.server.user(THIEF).clone();
    let visible = |world: &World| {
        world
            .resource::<ReplicationState>()
            .unwrap()
            .lock()
            .is_visible(&player, copy)
    };
    assert!(
        !visible(trial.world()),
        "the fresh control is not in a sent frame yet"
    );
    for _ in 0..5 {
        trial.server.step(1);
        if visible(trial.world()) {
            break;
        }
    }
    assert!(
        visible(trial.world()),
        "ordinary pickup requires current actor visibility"
    );
    trial.record(
        "counterfeit_observed_by_current_actor",
        json!({"copy": net(trial.world(), copy)}),
    );
    trial.action(THIEF, "Use", Some(copy));
    assert_eq!(active_hand_item(trial.world(), actor), Ok(Some(copy)));
    trial.action(THIEF, "Use", Some(beacon));
    assert_eq!(active_hand_item(trial.world(), actor), Ok(Some(copy)));
    assert!(!outcome(trial.world()).unwrap().completed);
    trial.observe(
        "beacon_rejects_counterfeit_and_ground_placement",
        "same_prototype_copy_does_not_clear_goal",
        actor,
        beacon,
        json!({"copy": net(trial.world(), copy), "original": net(trial.world(), original)}),
    );

    trial.action(THIEF, "Drop", None);
    trial.action(THIEF, "Use", Some(original));
    assert_eq!(active_hand_item(trial.world(), actor), Ok(Some(original)));
    trial.action(THIEF, "Use", Some(beacon));
    assert_eq!(
        equipment_location(trial.world(), original).unwrap().owner,
        beacon
    );
    assert_eq!(
        trial.world().get::<Transform>(original).unwrap().parent(),
        Some(beacon)
    );
    assert_eq!(active_hand_item(trial.world(), actor), Ok(None));
    assert!(trial.world().get::<Transform>(beacon).unwrap().anchored());
    assert!(outcome(trial.world()).unwrap().completed);
    trial.action(THIEF, "Use", Some(beacon));
    assert_eq!(active_hand_item(trial.world(), actor), Ok(None));
    assert_eq!(
        equipment_location(trial.world(), original).unwrap().owner,
        beacon
    );
    assert_eq!(
        trial
            .world()
            .get::<Transform>(actor)
            .unwrap()
            .teleport_count(),
        initial_teleports
    );
    trial.observe("beacon_secures_original_once_through_the_bound_action", "exact_original_in_beacon_custody", actor, beacon,
        json!({"original": net(trial.world(), original), "beacon_custody": true, "actor_teleports_before_and_after": initial_teleports}));

    for _ in 0..1100 {
        if trial.server.runtime().rounds().phase() == RoundPhase::PostRound {
            break;
        }
        trial.server.step(1);
    }
    let summary = trial
        .server
        .runtime()
        .rounds()
        .last_summary()
        .expect("ordinary policy result");
    assert_eq!(summary.round, trial.round);
    assert_eq!(summary.end_reason.source, RoundEndSource::Policy);
    let goals: Vec<_> = summary
        .objectives
        .iter()
        .filter(|row| row.objective == ROLE)
        .collect();
    assert_eq!(goals.len(), 1);
    assert_eq!(goals[0].player.as_ref(), Some(trial.server.user(THIEF)));
    assert!(goals[0].completed);
    trial.observe(
        "same_round_results_credit_the_thief_objective",
        "one_completed_original_collection_objective",
        actor,
        original,
        json!({"goal": ROLE, "result_source": "Policy", "no_duplicate_objectives": true}),
    );
    if let Some(recording) = trial.recording.as_ref() {
        let world = trial.world();
        let map = recording.root.join("grand.yml");
        let hash = format!("{:x}", Sha256::digest(std::fs::read(map).unwrap()));
        assert_eq!(map_version(world), format!("grand@{}", &hash[..12]));
        assert_eq!(world.resource::<SimRng>().unwrap().seed(), SEED);
        let participants: Vec<_> = trial.server.runtime().rounds().participants().iter().map(|row| {
            json!({"id": net(world, row.entity.unwrap()), "role": row.role, "name": row.player.as_str()})
        }).collect();
        assert_eq!(participants.len(), CREW);
        let fixture = format!(
            "{:x}",
            Sha256::digest(std::fs::read(recording.root.join("grand-thief.yml")).unwrap())
        );
        let config = json!({"case": CASE, "preset": PRESET, "seed": SEED.to_string(), "round": trial.round.to_string(),
            "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(), "map_sha256": hash,
            "first_tick": recording.first_tick, "observed_tick": trial.server.tick().0, "participants": participants,
            "map_source": "content/station/maps/grand.yml", "fixture_sources": [{"name": "grand-thief.yml",
                "source": "content/station/prototypes/grand-thief.yml", "sha256": fixture}],
            "conditions": ["Ordinary 20-seat StationGrand role admission with one explicit lobby volunteer.",
                "Authored opt-in display and original collection item on the pinned Grand map.",
                "Only the counterfeit negative control is placed by the fixture. The admitted actor takes and extracts the original.",
                "Server policy timer produces the round result after ordinary bound input."] });
        writeln!(open(&recording.root, "config.json"), "{config}").unwrap();
    }
    trial.server.step(32);
    assert_eq!(trial.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(trial.world().resource::<Scene>().is_none());
}
