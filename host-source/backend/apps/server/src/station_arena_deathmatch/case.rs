use std::path::Path;

use crucible_combat::COMBAT_INPUT_EVENT;
use crucible_ecs::NetEntity;
use crucible_interaction::active_hand_item;
use crucible_loop::{RoundEndSource, SimTime};
use crucible_map::set_local_position;
use crucible_players::{ConnectionId, DisconnectReason};
use crucible_replication::{
    ButtonState, ClientEvent, InputCommand, InputPayload, InputReceipt, PlayerInput,
};
#[cfg(test)]
use crucible_roles::{RoleError, admit, occupancy};
use crucible_status::{Actions, ActiveAction, PERFORM_ACTION_EVENT};
use crucible_testkit::TestServer;
use serde_json::json;

use super::*;

#[path = "evidence.rs"]
mod evidence;
pub(crate) use evidence::SEED;

fn ready(server: &mut TestServer, name: &str) -> usize {
    let player = server.join_lobby(name).unwrap();
    server.set_ready(player, true);
    player
}

fn start(server: &mut TestServer) {
    server.runtime_mut().rounds_mut().request_start();
    server.step(2);
}

fn arena(server: &TestServer) -> &Arena {
    server.runtime().world().resource::<Arena>().unwrap()
}

fn body(server: &TestServer, seat: usize) -> EntityUid {
    server.session(seat).unwrap().entity().unwrap()
}

fn uid(server: &TestServer, entity: EntityUid) -> NetEntity {
    server.runtime().world().net_entity(entity).unwrap()
}

fn position(server: &TestServer, entity: EntityUid) -> Vec2 {
    server
        .runtime()
        .world()
        .get::<Transform>(entity)
        .unwrap()
        .local_position()
}

fn score(server: &TestServer, player: usize) -> u32 {
    arena(server).seats[server.user(player)].score
}

fn send(server: &mut TestServer, seat: usize, payload: InputPayload, sequence: u32, bound: bool) {
    let input = PlayerInput {
        client_tick: Tick(server.tick().0 + 1),
        sub_tick: 0,
        sequence,
        payload,
    };
    evidence::input(server, seat, &input, bound);
    let result = if bound {
        server.send_bound_input(seat, input)
    } else {
        server.send_input(seat, input)
    };
    assert_eq!(result, InputReceipt::Queued);
    server.step(1);
}

fn event(name: &str, fields: Vec<(&'static str, NeutralValue)>) -> InputPayload {
    InputPayload::Event(ClientEvent {
        name: name.into(),
        value: NeutralValue::Struct(
            fields
                .into_iter()
                .map(|(key, value)| (key.into(), value))
                .collect(),
        ),
    })
}

fn ready_tool(server: &mut TestServer, player: usize) -> EntityUid {
    let actor = body(server, player);
    let state = server.runtime().world();
    let pad = position(server, actor);
    let tool = state
        .entities()
        .into_iter()
        .find(|&item| {
            state.entity_meta(item).and_then(|meta| meta.prototype()) == Some("Wrench")
                && state.get::<Transform>(item).is_some_and(|transform| {
                    transform.parent() == Some(arena(server).grid)
                        && (transform.local_position() - pad).length_squared() <= 1.1
                })
        })
        .unwrap();
    let target = uid(server, tool);
    send(
        server,
        player,
        InputPayload::Command(InputCommand {
            function: "Use".into(),
            state: ButtonState::Down,
            target: Some(target),
            coordinates: None,
        }),
        1,
        true,
    );
    server.step(1);
    let world = server.runtime().world();
    assert_eq!(active_hand_item(world, actor), Ok(Some(tool)));
    let action = world
        .get::<Actions>(actor)
        .unwrap()
        .iter()
        .find(|&action| {
            world
                .get::<ActiveAction>(action)
                .is_some_and(|state| state.definition_id() == "StationToggleCombat")
        })
        .unwrap();
    let toggle = event(
        PERFORM_ACTION_EVENT,
        vec![
            ("actor", NeutralValue::Entity(uid(server, actor))),
            ("action", NeutralValue::Entity(uid(server, action))),
            (
                "connection",
                NeutralValue::UInt(server.session(player).unwrap().connection().0),
            ),
            ("target", NeutralValue::Null),
        ],
    );
    send(server, player, toggle, 2, true);
    tool
}

fn strike(
    server: &mut TestServer,
    player: usize,
    tool: EntityUid,
    target: EntityUid,
    sequence: u32,
    bound: bool,
) {
    let aim = position(server, target);
    let input = event(
        COMBAT_INPUT_EVENT,
        vec![
            (
                "actor",
                NeutralValue::Entity(uid(server, body(server, player))),
            ),
            (
                "connection",
                NeutralValue::UInt(server.session(player).unwrap().connection().0),
            ),
            ("sequence", NeutralValue::UInt(u64::from(sequence))),
            ("kind", NeutralValue::str("light")),
            ("weapon", NeutralValue::Entity(uid(server, tool))),
            (
                "frame",
                NeutralValue::Entity(uid(server, arena(server).grid)),
            ),
            ("position", NeutralValue::Vec2([aim.x, aim.y])),
            ("target", NeutralValue::Entity(uid(server, target))),
        ],
    );
    send(server, player, input, sequence, bound);
}

fn play_score_limit(server: &mut TestServer, witnessed: impl FnOnce(&World)) {
    let a = ready(server, "arena-one");
    let b = ready(server, "arena-two");
    start(server);
    witnessed(server.runtime().world());
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    let round = server.runtime().rounds().round();
    let alpha = body(server, a);
    let bravo = body(server, b);
    let pad = position(server, bravo);
    evidence::start(server, a, b);
    let tool = ready_tool(server, a);
    let mut sequence = 3;
    for point in 1..=SCORE_LIMIT {
        let world = server.runtime_mut().world_mut();
        set_local_position(world, alpha, Vec2::new(8.5, 7.5)).unwrap();
        set_local_position(world, bravo, Vec2::new(9.65, 7.5)).unwrap();
        server.step(1);
        evidence::action(
            server,
            "fixture_positions",
            json!({"alpha": [8.5, 7.5], "bravo": [9.65, 7.5]}),
        );
        let generation = server.session(b).unwrap().control_generation();
        if point == 1 {
            strike(server, a, tool, bravo, sequence, false);
            sequence += 1;
            assert_eq!(
                server
                    .runtime()
                    .world()
                    .get::<Damageable>(bravo)
                    .unwrap()
                    .total(),
                DamageAmount::ZERO,
            );
        }
        for hit in 1..=3 {
            strike(server, a, tool, bravo, sequence, true);
            sequence += 1;
            let damage = server.runtime().world().get::<Damageable>(bravo).unwrap();
            assert_eq!(damage.total().raw(), 450 * hit);
            assert_eq!(score(server, a), if hit == 3 { point } else { point - 1 });
            if hit < 3 {
                server.step(20);
            }
        }
        assert_eq!(
            server
                .runtime()
                .world()
                .get::<Vitals>(bravo)
                .unwrap()
                .state(),
            VitalState::Dead
        );
        evidence::observe(
            server,
            &format!("lethal_opponent_score_{point}"),
            alpha,
            bravo,
            json!({"point": point, "damage_raw": 1350, "state": "Dead"}),
        );
        if point < SCORE_LIMIT {
            assert_ne!(position(server, bravo), pad);
            if point == 1 {
                let world = server.runtime_mut().world_mut();
                set_local_position(world, alpha, pad).unwrap();
                evidence::action(
                    server,
                    "fixture_occupies_pad",
                    json!({"pad": [pad.x, pad.y]}),
                );
                server.step(RESPAWN_TICKS + 1);
                assert_ne!(position(server, bravo), pad);
                assert_eq!(server.session(b).unwrap().control_generation(), generation);
                assert!(arena(server).seats[server.user(b)].return_at.is_some());
                set_local_position(server.runtime_mut().world_mut(), alpha, Vec2::new(8.5, 7.5))
                    .unwrap();
                server.step(1);
            } else {
                let user = server.user(b).clone();
                let connection = server.session(b).unwrap().connection();
                let world = server.runtime_mut().world_mut();
                let now = world.resource::<SimTime>().unwrap().elapsed();
                assert!(PlayerManager::disconnect(
                    world,
                    &user,
                    connection,
                    DisconnectReason::Requested,
                    now
                ));
                evidence::action(
                    server,
                    "fixture_disconnects_seat",
                    json!({"player": user.as_str(), "connection": connection.0}),
                );
                server.step(RESPAWN_TICKS + 1);
                assert_ne!(position(server, bravo), pad);
                assert_eq!(score(server, a), point);
                assert!(arena(server).seats[&user].return_at.is_some());
                let world = server.runtime_mut().world_mut();
                let now = world.resource::<SimTime>().unwrap().elapsed();
                PlayerManager::begin_connect(world, &user, "arena-two", ConnectionId(101), now);
                PlayerManager::finish_connect(world, &user).unwrap();
                server.step(1);
            }
            assert_eq!(body(server, b), bravo);
            assert_eq!(position(server, bravo), pad);
            assert!(server.session(b).unwrap().control_generation() > generation);
            assert_eq!(
                server
                    .runtime()
                    .world()
                    .get::<Vitals>(bravo)
                    .unwrap()
                    .state(),
                VitalState::Alive
            );
            assert_eq!(
                server
                    .runtime()
                    .world()
                    .get::<Damageable>(bravo)
                    .unwrap()
                    .total(),
                DamageAmount::ZERO
            );
            evidence::observe(
                server,
                &format!("return_to_own_pad_{point}"),
                bravo,
                bravo,
                json!({"point": point, "position": [pad.x, pad.y], "damage_raw": 0, "state": "Alive"}),
            );
            server.step(PROTECTION_TICKS);
        }
    }

    server.step(1);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::PostRound);
    let summary = server.runtime().rounds().last_summary().unwrap().clone();
    assert_eq!(summary.round, round);
    assert_eq!(summary.participants.len(), 2);
    assert_eq!(summary.end_reason.source, RoundEndSource::Rule);
    assert_eq!(summary.end_reason.text, END_REASON);
    assert_eq!(summary.objectives.len(), 2);
    assert!(summary.objectives.iter().any(|row| {
        row.completed
            && row
                .description
                .as_deref()
                .unwrap()
                .contains("arena-one scored 3")
    }));
    assert!(summary.objectives.iter().any(|row| {
        !row.completed
            && row
                .description
                .as_deref()
                .unwrap()
                .contains("arena-two scored 0")
    }));
    server.step(3);
    assert_eq!(server.runtime().rounds().last_summary(), Some(&summary));
    let rows: Vec<_> = summary
        .objectives
        .iter()
        .map(|row| json!({"completed": row.completed, "description": row.description}))
        .collect();
    evidence::observe(
        server,
        "frozen_score_results",
        alpha,
        bravo,
        json!({"source": format!("{:?}", summary.end_reason.source),
            "reason": summary.end_reason.text, "rows": rows}),
    );
    server.step(40);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(server.runtime().world().resource::<Arena>().is_none());
    assert!(!server.runtime().world().exists(bravo));
    server.set_ready(a, true);
    server.set_ready(b, true);
    start(server);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    assert_ne!(server.runtime().rounds().round(), round);
    assert_eq!(score(server, a), 0);
    assert_eq!(score(server, b), 0);
    assert_ne!(body(server, b), bravo);
}

pub(crate) fn run(server: &mut TestServer, root: &Path, witnessed: impl FnOnce(&World)) {
    evidence::run(server, root, witnessed);
}

#[cfg(test)]
pub(crate) fn play(server: &mut TestServer) {
    play_score_limit(server, |_| {});
}

#[cfg(test)]
pub(crate) fn deathmatch_tie_will_not_finish_until_an_actual_point_breaks_it(
    server: &mut TestServer,
) {
    let a = ready(server, "extra-time-one");
    let b = ready(server, "extra-time-two");
    start(server);
    let alpha = body(server, a);
    let bravo = body(server, b);
    let tool = ready_tool(server, a);
    let world = server.runtime_mut().world_mut();
    // Start from a controlled tied scoreboard to isolate the end policy.
    for seat in world.resource_mut::<Arena>().unwrap().seats.values_mut() {
        seat.score = SCORE_LIMIT;
    }
    set_local_position(world, alpha, Vec2::new(8.5, 7.5)).unwrap();
    set_local_position(world, bravo, Vec2::new(9.65, 7.5)).unwrap();
    server.step(2);
    assert!(arena(server).winner.is_none());
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    for sequence in 3..=5 {
        strike(server, a, tool, bravo, sequence, true);
        if sequence < 5 {
            assert_eq!(score(server, a), SCORE_LIMIT);
            server.step(20);
        }
    }
    assert_eq!(score(server, a), SCORE_LIMIT + 1);
    assert_eq!(score(server, b), SCORE_LIMIT);
    server.step(1);
    let result = server.runtime().rounds().last_summary().unwrap();
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::PostRound);
    assert_eq!(result.end_reason.source, RoundEndSource::Rule);
    assert_eq!(result.end_reason.text, END_REASON);
}

#[cfg(test)]
pub(crate) fn deathmatch_requires_two_and_reserves_exactly_fifteen_arena_pads(
    server: &mut TestServer,
) {
    let first = ready(server, "ready-one");
    start(server);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(server.runtime().world().resource::<Arena>().is_none());
    server.set_ready(first, true);
    let mut contenders = vec![first];
    contenders.extend((1..16).map(|index| ready(server, &format!("arena-entrant-{index}"))));
    start(server);
    assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
    assert_eq!(server.runtime().rounds().participants().len(), 15);
    assert_eq!(arena(server).pads.len(), 15);
    let world = server.runtime().world();
    let hub = arena(server).map;
    let slots: std::collections::BTreeSet<_> =
        arena(server).seats.values().map(|seat| seat.pad).collect();
    assert_eq!(slots.len(), 15);
    assert_eq!(occupancy(world, hub), Ok((15, Some(15))));
    let last = contenders
        .into_iter()
        .find(|&seat| server.session(seat).unwrap().entity().is_none())
        .unwrap();
    let context = AdmissionContext::capture(
        world,
        server.user(last),
        server.session(last).unwrap().connection(),
    )
    .unwrap();
    let request = AdmissionRequest {
        context,
        hub,
        tick: world.current_tick(),
        selection: AdmissionSelection::LateJoin {
            role: ROLE.to_owned(),
        },
    };
    assert_eq!(
        admit(server.runtime_mut().world_mut(), &request),
        Err(RoleError::LimitReached)
    );
}
