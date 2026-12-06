use std::collections::BTreeSet;

use crucible_comms::{CommsEvent, MessageKind, drain_events};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_ext::{RegisterContext, ServerRuntime};
use crucible_light::{ExternalLightPower, LightState, illumination_at};
use crucible_map::{LoadedMap, MapRoom, Transform, Vec2, Vector2i, set_local_position};
use crucible_physics::{InputMover, ecs::MOVE_LEFT};
use crucible_players::{NetUserId, Players};
use crucible_power_grid::{PowerLoad, PowerRelay, VoltageStep, is_load_powered};
use crucible_replication::{
    BoundClientEventPreparing, ButtonState, ClientEvent, InputCommand, InputControl, InputPayload,
    NeutralValue as N,
};
use crucible_rounds::console::{
    self, ALERT_CONFIRM_EVENT, ANNOUNCEMENT_EVENT, CALL_EVENT, ConsolePolicy,
    StationEmergencyConsole, alert_level,
};
use crucible_rounds::{EvacuationZone, active_preset, bind_hub, evacuation_countdown};

use super::{
    GRAND_GREENSHIFT, queue_bound_payload, queue_bound_use, station_grand_evacuation,
    station_grand_zombie,
};

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    console::register(
        ctx,
        ConsolePolicy {
            may_operate: station_grand_zombie::may_operate_console,
            command_events: |world| {
                active_preset(world).is_some_and(|preset| {
                    preset == GRAND_GREENSHIFT || station_grand_evacuation::supports_preset(preset)
                })
            },
            reject_recall: station_grand_evacuation::reject_recall,
            ..ConsolePolicy::default()
        },
    );
}

pub(super) fn bind_grand_console(world: &mut World, map: &LoadedMap) -> Result<(), String> {
    let mut consoles = map
        .entities
        .iter()
        .map(|(_, uid)| uid)
        .filter(|&uid| world.has::<StationEmergencyConsole>(uid));
    let Some(console) = consoles.next() else {
        return Ok(());
    };
    if consoles.next().is_some() {
        return Err("the signed Grand map has more than one communications console".to_owned());
    }
    let [grid] = map.grids.as_slice() else {
        return Err("the signed Grand console needs one station grid".to_owned());
    };
    console::bind_console(world, console, map.map_uid)?;
    if active_preset(world).is_some_and(station_grand_evacuation::supports_preset) {
        return Ok(());
    }
    bind_hub(
        world,
        map.map_uid,
        vec![EvacuationZone {
            grid: *grid,
            min: Vector2i::new(101, 67),
            max: Vector2i::new(111, 81),
        }],
    )
    .map_err(|error| error.to_string())
}

pub(crate) fn verify_fixture(runtime: &mut ServerRuntime) -> Option<bool> {
    let world = runtime.world();
    let Some(console) = world
        .query::<StationEmergencyConsole>()
        .into_snapshot()
        .first()
        .copied()
    else {
        return Some(false);
    };
    verify_round_console(runtime, console)
}

fn verify_round_console(runtime: &mut ServerRuntime, console: EntityUid) -> Option<bool> {
    let captain_user = NetUserId::new("signed-map-player-1");
    let engineer_user = NetUserId::new("signed-map-player-2");
    let round = runtime.rounds().round();
    let world = runtime.world_mut();
    let players = world.resource::<Players>()?;
    let captain = players.session(&captain_user)?.entity()?;
    let engineer = players.session(&engineer_user)?.entity()?;
    let console_pose = world.get::<Transform>(console)?;
    let map = console_pose.map_uid()?;
    (world.query::<MapRoom>().into_snapshot().len() == 40).then_some(())?;
    let at = console_pose.local_position() + Vec2::new(1.0, 0.0);
    (world.get::<Transform>(captain)?.local_position() == Vec2::new(14.5, 13.5)).then_some(())?;
    let engineer_spawn = world.get::<Transform>(engineer)?.local_position();
    verify_grand_lighting(runtime, captain)?;
    set_local_position(runtime.world_mut(), engineer, at).ok()?;
    queue_bound_use(runtime, &engineer_user, console, 1)?;
    runtime.run_ticks(2);
    let world = runtime.world_mut();
    (!world
        .get::<StationEmergencyConsole>(console)?
        .has_viewer(engineer))
    .then_some(())?;
    set_local_position(world, engineer, engineer_spawn).ok()?;
    let crew_can_move = world.has::<InputMover>(captain);
    let use_sequence = if crew_can_move {
        approach_console(runtime, &captain_user, captain)?;
        3
    } else {
        // Station 0.18.0 remains playable by the archival lab probe.
        set_local_position(world, captain, at).ok()?;
        1
    };
    eprintln!("Grand command fixture: tested unauthorised console use");

    queue_bound_use(runtime, &captain_user, console, use_sequence)?;
    runtime.run_ticks(2);
    let world = runtime.world();
    world
        .get::<StationEmergencyConsole>(console)?
        .has_viewer(captain)
        .then_some(())?;
    let console_net = world.net_entity(console)?;
    (alert_level(world, map, round) == Some("green")).then_some(())?;
    let notice = "Grand round muster";
    prepare_and_queue(
        runtime,
        &captain_user,
        use_sequence + 1,
        ANNOUNCEMENT_EVENT,
        N::Struct(vec![
            ("console".into(), N::Entity(console_net)),
            ("text".into(), N::str(notice)),
        ]),
    )?;
    runtime.run_ticks(2);
    verify_delivery(runtime.world_mut(), round, notice, [captain, engineer])?;
    eprintln!("Grand command fixture: announcement delivered to both crew");
    prepare_and_queue(
        runtime,
        &captain_user,
        use_sequence + 2,
        ALERT_CONFIRM_EVENT,
        N::Struct(vec![
            ("console".into(), N::Entity(console_net)),
            ("level".into(), N::str("red")),
        ]),
    )?;
    runtime.run_ticks(2);
    let world = runtime.world_mut();
    (alert_level(world, map, round) == Some("red")).then_some(())?;
    verify_delivery(
        world,
        round,
        "Red alert declared for the station.",
        [captain, engineer],
    )?;
    eprintln!("Grand command fixture: red alert delivered to both crew");

    let world = runtime.world();
    let connection = world
        .resource::<Players>()?
        .session(&captain_user)?
        .connection();
    let call = ClientEvent {
        name: CALL_EVENT.into(),
        value: N::Struct(vec![
            ("actor".into(), N::Entity(world.net_entity(captain)?)),
            ("console".into(), N::Entity(console_net)),
            ("connection".into(), N::UInt(connection.0)),
            ("round".into(), N::UInt(u64::from(round))),
            (
                "source_tick".into(),
                N::UInt(u64::from(world.current_tick().0)),
            ),
        ]),
    };
    queue_bound_payload(
        runtime,
        &captain_user,
        use_sequence + 3,
        InputPayload::Event(call),
    )?;
    runtime.run_ticks(2);
    let countdown = evacuation_countdown(runtime.world())?;
    (countdown.round == round
        && countdown.hub == map
        && countdown.deadline.0 - countdown.requested_at.0 == 1800)
        .then_some(crew_can_move)
}

fn verify_grand_lighting(runtime: &mut ServerRuntime, captain: EntityUid) -> Option<()> {
    let world = runtime.world();
    let pose = world.get::<Transform>(captain)?;
    let map = pose.map_id();
    (illumination_at(world, map, pose.world_position()) > 0).then_some(())?;
    check_grand_lamps(world, true)?;

    let panel = world
        .query::<(PowerRelay, Transform)>()
        .into_snapshot()
        .into_iter()
        .find(|&entity| {
            world
                .get::<PowerRelay>(entity)
                .is_some_and(|relay| relay.step == VoltageStep::MediumToLow && relay.closed)
                && world.get::<Transform>(entity).is_some_and(|transform| {
                    transform.map_id() == map && transform.local_position() == Vec2::new(12.5, 27.5)
                })
        })?;
    runtime.world_mut().get_mut::<PowerRelay>(panel)?.closed = false;
    runtime.tick();
    let outage = check_grand_lamps(runtime.world(), false);
    runtime.world_mut().get_mut::<PowerRelay>(panel)?.closed = true;
    runtime.tick();
    outage?;
    check_grand_lamps(runtime.world(), true)
}

fn check_grand_lamps(world: &World, engineering_powered: bool) -> Option<()> {
    let mut emitters = world.query::<ExternalLightPower>();
    let mut total = 0;
    let mut engineering = 0;
    while let Some(lamp) = emitters.next(world) {
        world.get::<PowerLoad>(lamp)?;
        let pose = world.get::<Transform>(lamp)?;
        let is_engineering = (22.0..36.0).contains(&pose.local_position().y);
        let expected = engineering_powered || !is_engineering;
        (world.get::<LightState>(lamp)?.enabled() == expected
            && is_load_powered(world, lamp) == expected)
            .then_some(())?;
        total += 1;
        engineering += usize::from(is_engineering);
    }
    (total >= 267 && engineering > 0 && engineering < total).then_some(())
}

fn approach_console(
    runtime: &mut ServerRuntime,
    user: &NetUserId,
    captain: EntityUid,
) -> Option<()> {
    let start = runtime.world().get::<Transform>(captain)?.local_position();
    let command = |state| {
        InputPayload::Command(InputCommand {
            function: MOVE_LEFT.into(),
            state,
            coordinates: None,
            target: None,
        })
    };
    queue_bound_payload(runtime, user, 1, command(ButtonState::Down))?;
    runtime.run_ticks(9);
    queue_bound_payload(runtime, user, 2, command(ButtonState::Up))?;
    runtime.run_ticks(2);
    let end = runtime.world().get::<Transform>(captain)?.local_position();
    (start.x - end.x > 0.25 && (start.y - end.y).abs() < 0.10).then_some(())?;
    eprintln!("Grand command fixture: captain walked from spawn using bound input");
    Some(())
}

fn prepare_and_queue(
    runtime: &mut ServerRuntime,
    user: &NetUserId,
    seq: u32,
    name: &'static str,
    value: N,
) -> Option<()> {
    let round = runtime.rounds().round();
    let world = runtime.world_mut();
    let session = world.resource::<Players>()?.session(user)?;
    let actor = session.entity()?;
    let mut request = BoundClientEventPreparing {
        event: ClientEvent {
            name: name.into(),
            value,
        },
        origin: (
            session.connection(),
            InputControl {
                entity: actor,
                generation: session.control_generation(),
                round,
                track_held: false,
            },
        ),
        source_tick: Tick(world.current_tick().0.checked_add(1)?),
        accepted: false,
    };
    world.raise(actor, &mut request);
    request.accepted.then_some(())?;
    queue_bound_payload(runtime, user, seq, InputPayload::Event(request.event))
}

fn verify_delivery(
    world: &mut World,
    round: u32,
    message: &str,
    crew: [EntityUid; 2],
) -> Option<()> {
    let events = drain_events(world);
    (events.len() == crew.len()).then_some(())?;
    let mut received = BTreeSet::new();
    for event in events {
        let CommsEvent::Delivery(delivery) = event else {
            return None;
        };
        (delivery.kind == MessageKind::Announcement
            && delivery.recipient.round == round
            && delivery.text.as_ref() == message)
            .then_some(())?;
        received.insert(delivery.recipient.body?);
    }
    (received == BTreeSet::from(crew)).then_some(())
}
