//! Input and evidence helpers shared by the Grand power scenarios.

use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::{DoAfterOutcome, DoAfterProgress};
use crucible_map::{Transform, Vec2};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_testkit::TestServer;
use std::{
    fs::{File, OpenOptions},
    path::Path,
    sync::Arc,
};

pub(crate) fn position(world: &World, entity: EntityUid) -> Vec2 {
    world.get::<Transform>(entity).unwrap().world_position()
}

pub(crate) struct IssuedInput {
    pub(crate) client_tick: u32,
    pub(crate) sequence: u32,
}

pub(crate) fn walk_to(
    server: &mut TestServer,
    seat: usize,
    actor: EntityUid,
    sequence: &mut u32,
    direction: &str,
    reached: impl Fn(Vec2) -> bool,
) -> [IssuedInput; 2] {
    let down = command(server, seat, sequence, direction, ButtonState::Down, None);
    for _ in 0..120 {
        server.step(1);
        if reached(position(server.runtime().world(), actor)) {
            let up = command(server, seat, sequence, direction, ButtonState::Up, None);
            server.step(1);
            return [down, up];
        }
    }
    panic!("engineer did not reach the expected point while moving {direction}");
}

pub(crate) fn command(
    server: &mut TestServer,
    seat: usize,
    sequence: &mut u32,
    key: &str,
    state: ButtonState,
    target: Option<EntityUid>,
) -> IssuedInput {
    *sequence += 1;
    let client_tick = server.tick().0 + 1;
    let input = PlayerInput {
        client_tick: Tick(client_tick),
        sub_tick: 0,
        sequence: *sequence,
        payload: InputPayload::Command(InputCommand {
            function: Arc::from(key),
            state,
            coordinates: None,
            target: target.map(|uid| server.runtime().world().net_entity(uid).unwrap()),
        }),
    };
    assert_eq!(server.send_bound_input(seat, input), InputReceipt::Queued);
    server.step(1);
    IssuedInput {
        client_tick,
        sequence: *sequence,
    }
}

pub(crate) fn complete_service(server: &mut TestServer, actor: EntityUid, panel: EntityUid) {
    let action = *server
        .runtime()
        .world()
        .get::<DoAfterProgress>(actor)
        .unwrap();
    assert_eq!(action.request.target, panel);
    assert_eq!(action.outcome, None);
    let remaining = action.deadline.0 - server.tick().0;
    server.step(remaining);
    let progress = server
        .runtime()
        .world()
        .get::<DoAfterProgress>(actor)
        .unwrap();
    assert_eq!(progress.id, action.id);
    assert_eq!(
        progress.outcome,
        Some((action.deadline, DoAfterOutcome::Completed))
    );
}

pub(crate) fn evidence_file(root: &Path, name: &str) -> File {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(root.join(name))
        .unwrap_or_else(|error| panic!("create {name}: {error}"))
}

pub(crate) fn net(world: &World, entity: EntityUid) -> String {
    world
        .net_entity(entity)
        .expect("observed network entity")
        .to_string()
}
