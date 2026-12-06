use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use crucible_loop::{RoundEndSource, SimRng};
use crucible_physics::ecs::{MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use std::collections::BTreeMap;

use crucible_ecs::Tick;
use crucible_interaction::context_actions;
use crucible_map::Vec2;
use crucible_players::RolePriority;
use crucible_replication::{ClientEvent, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{LobbyRoleConsentChanged, character_info, set_preferences};
use crucible_testkit::TestServer;

use super::*;

struct Trial<'a> {
    server: &'a mut TestServer,
    sequence: [u32; 3],
}

pub(crate) const SEED: u64 = 73_001;

impl<'a> Trial<'a> {
    fn start_round(server: &'a mut TestServer, engineer_witness: bool) -> Self {
        for seat in 0..CREW {
            let job = match seat {
                0 => "ChiefEngineer",
                1 => "StationEngineer",
                2 if engineer_witness => "StationEngineer",
                _ => "Passenger",
            };
            assert_eq!(
                server.join_lobby(&format!("GenomeCrew{seat}")).unwrap(),
                seat
            );
            let user = server.user(seat).clone();
            set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(job.to_owned(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
        }
        let user = server.user(0).clone();
        let connection = server.session(0).unwrap().connection();
        let mut consent = LobbyRoleConsentChanged {
            user,
            connection,
            enabled: true,
            accepted: false,
        };
        server
            .runtime_mut()
            .world_mut()
            .raise_broadcast(&mut consent);
        assert!(consent.accepted);
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
        Self {
            server,
            sequence: [0; 3],
        }
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    fn body(&self, seat: usize) -> EntityUid {
        self.server.session(seat).unwrap().entity().unwrap()
    }

    fn send(&mut self, seat: usize, payload: InputPayload, bound: bool) {
        self.sequence[seat] += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence[seat],
            payload,
        };
        let result = if bound {
            self.server.send_bound_input(seat, input)
        } else {
            self.server.send_input(seat, input)
        };
        assert_eq!(result, InputReceipt::Queued);
        self.server.step(1);
    }

    fn use_body(&mut self, target: EntityUid, bound: bool) {
        let target = self.world().net_entity(target).unwrap();
        self.send(
            0,
            InputPayload::Command(InputCommand {
                function: "Use".into(),
                state: ButtonState::Down,
                target: Some(target),
                coordinates: None,
            }),
            bound,
        );
    }

    fn select(&mut self, seat: usize, target: EntityUid, label: &str, bound: bool) {
        let target = self.world().net_entity(target).unwrap();
        self.send(
            seat,
            InputPayload::Event(ClientEvent {
                name: SELECT_CONTEXT_ACTION.into(),
                value: NeutralValue::Struct(vec![
                    ("target".into(), NeutralValue::Entity(target)),
                    ("text".into(), NeutralValue::str(label)),
                ]),
            }),
            bound,
        );
    }

    fn state(&self) -> &Changeling {
        scene(self.world()).unwrap().changeling.as_ref().unwrap()
    }
}

fn damage(world: &mut World, actor: EntityUid, amount: &str) {
    let mut delta = DamageSpecifier::default();
    delta.set("Blunt", DamageAmount::from_decimal(amount).unwrap());
    assert!(matches!(
        apply_damage(world, actor, delta),
        Ok(DamageOutcome::Changed(_))
    ));
}

const CASE: &str = "M-73";
const DONOR_SKIN: &str = "#916547FF";
const DONOR_EYES: &str = "#527665FF";

struct Record {
    actions: File,
    observations: File,
    round: String,
    first_tick: u32,
}

impl Record {
    fn new(root: &Path, trial: &Trial) -> Self {
        let open = |name: &str| {
            File::options()
                .write(true)
                .create_new(true)
                .open(root.join(name))
                .unwrap()
        };
        Self {
            actions: open("actions.jsonl"),
            observations: open("observations.jsonl"),
            round: trial.server.runtime().rounds().round().to_string(),
            first_tick: trial.server.tick().0,
        }
    }

    fn action(&mut self, trial: &Trial, operation: &str, details: Value) {
        writeln!(
            self.actions,
            "{}",
            json!({"case": CASE, "tick": trial.server.tick().0,
            "round": self.round, "operation": operation, "details": details})
        )
        .unwrap();
    }

    fn observe(
        &mut self,
        trial: &Trial,
        id: &str,
        result: &str,
        actor: EntityUid,
        target: EntityUid,
        data: Value,
    ) {
        writeln!(
            self.observations,
            "{}",
            json!({"case": CASE, "tick": trial.server.tick().0,
            "round": self.round, "id": id, "expected": result, "actual": result,
            "actor": net(trial, actor), "target": net(trial, target), "details": data})
        )
        .unwrap();
    }
}

fn net(trial: &Trial, entity: EntityUid) -> String {
    trial.world().net_entity(entity).unwrap().to_string()
}

fn position(trial: &Trial, seat: usize) -> Vec2 {
    trial
        .world()
        .get::<Transform>(trial.body(seat))
        .unwrap()
        .local_position()
}

fn walk(
    trial: &mut Trial,
    record: &mut Record,
    seat: usize,
    direction: &str,
    arrived: impl Fn(Vec2) -> bool,
) {
    let actor = net(trial, trial.body(seat));
    let mut input = |trial: &mut Trial, state| {
        record.action(
            trial,
            "bound_movement",
            json!({"actor": actor, "function": direction, "state": format!("{state:?}")}),
        );
        trial.send(
            seat,
            InputPayload::Command(InputCommand {
                function: direction.into(),
                state,
                target: None,
                coordinates: None,
            }),
            true,
        );
    };
    input(trial, ButtonState::Down);
    for _ in 0..120 {
        if arrived(position(trial, seat)) {
            input(trial, ButtonState::Up);
            return;
        }
        trial.server.step(1);
    }
    panic!(
        "{actor} did not reach the Grand corridor using {direction}: {:?}",
        position(trial, seat)
    );
}

fn request(trial: &Trial, target: EntityUid) -> InteractionRequest {
    InteractionRequest {
        actor: trial.body(0),
        target,
        kind: InteractionKind::Hand,
        range: RANGE,
    }
}

fn corpse_use(trial: &mut Trial, record: &mut Record, target: EntityUid, bound: bool) {
    record.action(
        trial,
        "empty_hand_use",
        json!({"actor": net(trial, trial.body(0)), "body": net(trial, target), "bound": bound}),
    );
    trial.use_body(target, bound);
}

fn own_menu(trial: &mut Trial, record: &mut Record, label: &str, bound: bool) {
    let actor = trial.body(0);
    record.action(trial, "context_selection", json!({"actor": net(trial, actor), "target": net(trial, actor), "label": label, "bound": bound}));
    trial.select(0, actor, label, bound);
}

pub(crate) fn run(
    server: &mut TestServer,
    root: &Path,
    map_version: impl FnOnce(&World) -> String,
) {
    let mut trial = Trial::start_round(server, true);
    let mut record = Record::new(root, &trial);
    let (actor, target, witness) = (trial.body(0), trial.body(1), trial.body(2));
    let owner = trial.state().mind;
    let crew = trial.server.runtime().rounds().participants().len();
    assert_eq!(crew, CREW);
    let public_role = trial
        .world()
        .get::<Mind>(owner)
        .unwrap()
        .public_role()
        .unwrap()
        .to_owned();
    let owner_teleports = trial
        .world()
        .get::<Transform>(actor)
        .unwrap()
        .teleport_count();
    let donor_teleports = trial
        .world()
        .get::<Transform>(target)
        .unwrap()
        .teleport_count();
    let scene = scene(trial.world()).unwrap();
    let donor_mind = trial
        .world()
        .query::<Mind>()
        .into_snapshot()
        .into_iter()
        .find(|&uid| {
            trial
                .world()
                .get::<Mind>(uid)
                .is_some_and(|mind| mind.body() == target && mind.round() == scene.round)
        })
        .unwrap();
    for seat in 0..CREW {
        let joined = trial.server.session(seat).unwrap();
        let context =
            AdmissionContext::capture(trial.world(), joined.user(), joined.connection()).unwrap();
        let info = character_info(trial.world(), &context, trial.body(seat)).unwrap();
        assert_eq!(
            info.private_roles.iter().any(|role| role.id == ROLE),
            seat == 0
        );
    }
    assert_eq!(trial.state().evolution, 0);
    assert!(!trial.state().ability_bought);
    record.action(
        &trial,
        "admission",
        json!({"crew": crew, "public_role": public_role, "volunteer": net(&trial, actor)}),
    );
    record.observe(
        &trial,
        "volunteer_has_private_role_and_empty_store",
        "one_current_changeling_without_evolution_credit",
        actor,
        actor,
        json!({"crew": crew, "mind": net(&trial, owner), "evolution": trial.state().evolution}),
    );

    let original = capture_appearance(trial.world(), actor).unwrap();
    for uid in visual_organs(trial.world(), target).unwrap().into_values() {
        let world = trial.world_mut();
        let profile = &mut world.get_mut::<VisualOrgan>(uid).unwrap().profile;
        profile.skin_color = DONOR_SKIN.into();
        profile.eye_color = DONOR_EYES.into();
        world.dirty::<VisualOrgan>(uid);
    }
    record.action(
        &trial,
        "operator_configures_donor_cosmetic_profile",
        json!({"target": net(&trial, target), "skin_color": DONOR_SKIN, "eye_color": DONOR_EYES}),
    );
    walk(&mut trial, &mut record, 1, MOVE_UP, |pose| pose.y >= 28.2);
    walk(&mut trial, &mut record, 1, MOVE_RIGHT, |pose| {
        pose.x >= 17.5
    });
    walk(&mut trial, &mut record, 1, MOVE_LEFT, |pose| pose.x <= 15.0);
    walk(&mut trial, &mut record, 2, MOVE_UP, |pose| pose.y >= 28.2);
    walk(&mut trial, &mut record, 2, MOVE_RIGHT, |pose| {
        pose.x >= 17.5
    });
    assert!(check_reach(trial.world(), request(&trial, target)).is_ok());
    corpse_use(&mut trial, &mut record, target, true);
    assert!(
        trial.state().absorption.is_none(),
        "a living crew member must be rejected"
    );
    damage(trial.world_mut(), target, "2000");
    trial.server.step(1);
    assert_eq!(
        trial.world().get::<Vitals>(target).unwrap().state(),
        VitalState::Dead
    );
    record.action(
        &trial,
        "operator_supplies_deceased_crew_control",
        json!({"target": net(&trial, target), "damage": "2000 Blunt", "state": "Dead"}),
    );
    corpse_use(&mut trial, &mut record, target, false);
    assert!(trial.state().absorption.is_none());
    corpse_use(&mut trial, &mut record, target, true);
    assert!(trial.state().absorption.is_some());
    let start = position(&trial, 0).x;
    walk(&mut trial, &mut record, 0, MOVE_LEFT, |pose| {
        pose.x <= start - 0.4
    });
    assert!(trial.state().absorption.is_none());
    assert!(trial.state().sample.is_none());
    assert_eq!(trial.state().evolution, 0);
    record.observe(
        &trial,
        "living_unbound_and_interrupted_absorption_refused",
        "no_sample_or_points_after_failed_uses",
        actor,
        target,
        json!({"evolution": 0, "actor_moved": start - position(&trial, 0).x}),
    );

    walk(&mut trial, &mut record, 0, MOVE_RIGHT, |pose| {
        pose.x >= start
    });
    corpse_use(&mut trial, &mut record, target, true);
    assert!(trial.state().absorption.is_some());
    trial.server.step(62);
    let sample = trial.state().sample.as_ref().unwrap();
    assert_eq!(sample.donor_mind, donor_mind);
    assert_ne!(sample.appearance.organs, original.organs);
    corpse_use(&mut trial, &mut record, target, true);
    assert!(trial.state().absorption.is_none());
    assert_eq!(trial.state().evolution, MEND_PRICE);
    assert!(!ResultProvider.objectives(trial.world())[0].completed);
    record.observe(
        &trial,
        "bound_absorption_commits_actual_crew_sample_once",
        "donor_mind_and_evolution_credit_committed_once",
        actor,
        target,
        json!({"donor_mind": net(&trial, donor_mind), "evolution": MEND_PRICE}),
    );

    let seen: Vec<_> = visual_organs(trial.world(), actor)
        .unwrap()
        .into_values()
        .map(|uid| trial.world().net_entity(uid).unwrap())
        .collect();
    let first_witness_frame = trial.server.client(2).frames.len();
    own_menu(&mut trial, &mut record, MASK_LABEL, true);
    assert_eq!(
        capture_appearance(trial.world(), actor).unwrap().organs,
        trial.state().sample.as_ref().unwrap().appearance.organs
    );
    let delta = trial.server.client(2).frames[first_witness_frame..]
        .iter()
        .find_map(|frame| {
            frame
                .entities
                .iter()
                .find(|entity| {
                    !entity.full
                        && seen.contains(&entity.entity)
                        && entity
                            .component("VisualOrgan")
                            .and_then(|component| component.value.field("profile"))
                            .and_then(|profile| profile.field("skin_color"))
                            == Some(&NeutralValue::str(DONOR_SKIN))
                })
                .map(|entity| (frame.to_tick.0, entity.entity.to_string()))
        })
        .expect("already-present witness received a live changed-organ delta");
    assert_eq!(trial.body(0), actor);
    assert_eq!(
        trial.world().get::<Mind>(owner).unwrap().public_role(),
        Some(public_role.as_str())
    );
    record.observe(&trial, "same_body_disguise_reaches_existing_witness", "copied_visual_profile_on_same_body_and_mind",
        actor, witness, json!({"organ": delta.1, "delta_tick": delta.0, "mind": net(&trial, owner), "skin_color": DONOR_SKIN}));

    own_menu(&mut trial, &mut record, PURCHASE_LABEL, false);
    assert_eq!(trial.state().evolution, MEND_PRICE);
    own_menu(&mut trial, &mut record, PURCHASE_LABEL, true);
    own_menu(&mut trial, &mut record, PURCHASE_LABEL, true);
    assert!(trial.state().ability_bought);
    assert_eq!(trial.state().evolution, 0);
    damage(trial.world_mut(), actor, "20");
    record.action(
        &trial,
        "operator_supplies_regeneration_injury",
        json!({"actor": net(&trial, actor), "damage": "20 Blunt"}),
    );
    let before = trial.state().chemicals;
    own_menu(&mut trial, &mut record, MEND_LABEL, true);
    let after = trial.state().chemicals;
    let injury = trial
        .world()
        .get::<Damageable>(actor)
        .unwrap()
        .damage()
        .amount("Blunt");
    assert_eq!(before - after, MEND_COST);
    assert_eq!(injury, DamageAmount::from_decimal("8").unwrap());
    own_menu(&mut trial, &mut record, RESTORE_LABEL, true);
    assert!(capture_appearance(trial.world(), actor).unwrap() == original);
    for (body, count) in [(actor, owner_teleports), (target, donor_teleports)] {
        assert_eq!(
            trial
                .world()
                .get::<Transform>(body)
                .unwrap()
                .teleport_count(),
            count
        );
    }
    record.observe(&trial, "paid_ability_uses_gland_chemicals_and_has_real_effect", "one_paid_regeneration_and_reversible_disguise",
        actor, actor, json!({"chemicals_before": before, "chemicals_after": after, "injury_after_raw": injury.raw(), "evolution_after": 0}));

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
        .expect("ordinary round result");
    assert_eq!(summary.round.to_string(), record.round);
    assert_eq!(summary.end_reason.source, RoundEndSource::Policy);
    let results: Vec<_> = summary
        .objectives
        .iter()
        .filter(|outcome| outcome.objective == ROLE)
        .collect();
    assert_eq!(results.len(), 1);
    assert!(results[0].completed);
    assert_eq!(results[0].player.as_ref(), Some(trial.server.user(0)));
    record.observe(
        &trial,
        "same_round_results_credit_the_changeling_objective",
        "only_one_completed_same_round_goal_for_owner",
        actor,
        target,
        json!({"result_source": "Policy", "goals": results.len()}),
    );

    let world = trial.world();
    let map = root.join("grand.yml");
    let map_sha256 = format!("{:x}", Sha256::digest(fs::read(map).unwrap()));
    assert_eq!(map_version(world), format!("grand@{}", &map_sha256[..12]));
    let fixture = format!(
        "{:x}",
        Sha256::digest(fs::read(root.join("grand-changeling.yml")).unwrap())
    );
    let seed = world.resource::<SimRng>().unwrap().seed();
    assert_eq!(seed, SEED);
    let participants: Vec<_> = trial.server.runtime().rounds().participants().iter().map(|row| {
        json!({"id": net(&trial, row.entity.unwrap()), "role": row.role, "name": row.player.as_str()})
    }).collect();
    assert_eq!(participants.len(), CREW);
    let config = json!({"case": CASE, "preset": PRESET, "seed": seed.to_string(), "round": record.round,
        "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(), "map_sha256": map_sha256,
        "first_tick": record.first_tick, "observed_tick": trial.server.tick().0, "participants": participants,
        "conditions": [
            "Ordinary 20-seat Grand admission with one explicit lobby volunteer and two engineering-route witnesses.",
            "The operator configures the donor's cosmetic profile and supplies the deceased body and injury stimuli. Walking, absorption, disguise, purchase, and use are actual bound player inputs.",
            "A third player receives a live VisualOrgan delta for the same already visible entity. The normal policy timer freezes the same-round objective."
        ],
        "map_source": "content/station/maps/grand.yml", "fixture_sources": [{"name": "grand-changeling.yml",
            "source": "content/station/prototypes/grand-changeling.yml", "sha256": fixture}]});
    let config_file = File::options()
        .write(true)
        .create_new(true)
        .open(root.join("config.json"))
        .unwrap();
    serde_json::to_writer_pretty(config_file, &config).unwrap();
}

#[cfg(test)]
pub(crate) fn run_focused(server: &mut TestServer) {
    use crucible_map::set_local_position;
    const DONOR_SKIN: &str = "#916547FF";
    let mut trial = Trial::start_round(server, false);
    let (actor, target) = (trial.body(0), trial.body(1));
    let witness = trial.body(2);
    let owner = trial.state().mind;
    let public_role = trial
        .world()
        .get::<Mind>(owner)
        .unwrap()
        .public_role()
        .unwrap()
        .to_owned();
    let donor_name = trial.server.session(1).unwrap().name().to_owned();
    let actor_session = trial.server.session(0).unwrap();
    let actor_context = AdmissionContext::capture(
        trial.world(),
        actor_session.user(),
        actor_session.connection(),
    )
    .unwrap();
    assert!(
        character_info(trial.world(), &actor_context, actor)
            .unwrap()
            .private_roles
            .iter()
            .any(|role| role.id == ROLE)
    );
    let menu = ContextRequest {
        actor,
        target: actor,
        range: RANGE,
    };

    // Positions and damage arrange a scoped control. This is a focused test, not a canonical route.
    set_local_position(trial.world_mut(), actor, Vec2::new(14.5, 28.5)).unwrap();
    set_local_position(trial.world_mut(), target, Vec2::new(15.1, 28.5)).unwrap();
    set_local_position(trial.world_mut(), witness, Vec2::new(16.5, 28.5)).unwrap();
    let original = capture_appearance(trial.world(), actor).unwrap();
    for uid in visual_organs(trial.world(), target).unwrap().into_values() {
        let world = trial.world_mut();
        world
            .get_mut::<VisualOrgan>(uid)
            .unwrap()
            .profile
            .skin_color = DONOR_SKIN.to_owned();
        world.dirty::<VisualOrgan>(uid);
    }
    trial.server.step(2);
    assert!(
        context_actions(trial.world_mut(), menu)
            .unwrap()
            .iter()
            .all(|action| action.id != PURCHASE)
    );
    trial.use_body(target, true);
    assert!(trial.state().absorption.is_none());
    damage(trial.world_mut(), target, "2000");
    trial.server.step(1);
    assert_eq!(
        trial.world().get::<Vitals>(target).unwrap().state(),
        VitalState::Dead
    );

    trial.use_body(target, false);
    assert!(trial.state().absorption.is_none());
    trial.use_body(target, true);
    assert!(trial.state().absorption.is_some());
    set_local_position(trial.world_mut(), actor, Vec2::new(14.1, 28.5)).unwrap();
    trial.server.step(2);
    assert!(trial.state().absorption.is_none());
    assert!(trial.state().sample.is_none());
    set_local_position(trial.world_mut(), actor, Vec2::new(14.5, 28.5)).unwrap();
    trial.server.step(1);
    trial.use_body(target, true);
    assert!(trial.state().absorption.is_some());
    trial.server.step(62);
    assert_eq!(
        trial
            .state()
            .sample
            .as_ref()
            .unwrap()
            .appearance
            .name
            .as_ref()
            .unwrap()
            .0
            .as_ref(),
        donor_name
    );
    assert_eq!(trial.state().evolution, MEND_PRICE);
    assert!(!ResultProvider.objectives(trial.world())[0].completed);

    let store = context_actions(trial.world_mut(), menu).unwrap();
    assert!(store.iter().any(|action| action.id == PURCHASE));
    trial.select(0, actor, PURCHASE_LABEL, false);
    assert!(!trial.state().ability_bought);
    trial.select(0, actor, PURCHASE_LABEL, true);
    trial.select(0, actor, PURCHASE_LABEL, true);
    assert!(trial.state().ability_bought);
    assert_eq!(trial.state().evolution, 0);
    let visible_organs: Vec<_> = visual_organs(trial.world(), actor)
        .unwrap()
        .into_values()
        .map(|uid| trial.world().net_entity(uid).unwrap())
        .collect();
    let witness_frames = trial.server.client(2).frames.len();
    trial.select(0, actor, MASK_LABEL, true);
    assert_eq!(
        trial
            .world()
            .get::<PresentationName>(actor)
            .unwrap()
            .0
            .as_ref(),
        donor_name
    );
    let changed = capture_appearance(trial.world(), actor).unwrap();
    assert_ne!(changed.organs, original.organs);
    assert_eq!(
        changed.organs,
        trial.state().sample.as_ref().unwrap().appearance.organs
    );
    assert!(
        trial.server.client(2).frames[witness_frames..]
            .iter()
            .any(|frame| {
                frame.entities.iter().any(|entity| {
                    !entity.full
                        && visible_organs.contains(&entity.entity)
                        && entity.components.iter().any(|component| {
                            component.name.as_ref() == "VisualOrgan"
                                && component
                                    .value
                                    .field("profile")
                                    .and_then(|profile| profile.field("skin_color"))
                                    == Some(&NeutralValue::str(DONOR_SKIN))
                        })
                })
            })
    );
    assert_eq!(trial.state().chemicals, MAX_CHEMICALS - MASK_COST);
    assert_eq!(trial.body(0), actor);
    assert_eq!(
        trial.world().get::<Mind>(owner).unwrap().public_role(),
        Some(public_role.as_str())
    );
    damage(trial.world_mut(), actor, "20");
    trial.select(0, actor, MEND_LABEL, true);
    assert_eq!(
        trial
            .world()
            .get::<Damageable>(actor)
            .unwrap()
            .damage()
            .amount("Blunt"),
        DamageAmount::from_decimal("8").unwrap()
    );
    assert_eq!(
        trial.state().chemicals,
        MAX_CHEMICALS - MASK_COST - MEND_COST
    );
    trial.select(0, actor, RESTORE_LABEL, true);
    assert!(trial.state().restore.is_none());
    assert!(capture_appearance(trial.world(), actor).unwrap() == original);
    assert!(ResultProvider.objectives(trial.world())[0].completed);
    for _ in 0..500 {
        if trial.server.runtime().rounds().phase() == RoundPhase::PostRound {
            break;
        }
        trial.server.step(1);
    }
    let summary = trial.server.runtime().rounds().last_summary().unwrap();
    let result: Vec<_> = summary
        .objectives
        .iter()
        .filter(|outcome| outcome.objective == ROLE)
        .collect();
    assert_eq!(result.len(), 1);
    assert_eq!(result[0].player.as_ref(), Some(trial.server.user(0)));
    assert!(result[0].completed);
}
