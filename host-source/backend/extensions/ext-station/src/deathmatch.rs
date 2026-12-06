use std::collections::BTreeMap;

use crucible_combat::{AppliedDamage, CombatOutcome, CombatResolved, CombatSource};
use crucible_damage::{
    BeforeDamageChanged, DamageAmount, DamageSpecifier, Damageable, apply_damage,
};
use crucible_ecs::{Cancellable, EntityUid, System, SystemInit, Tick, World};
use crucible_ext::{RegisterContext, SpawnExt};
use crucible_loop::{
    CurrentRoundPhase, ObjectiveOutcome, Participant, RoundPhase, RoundPreparation,
    RoundPreparationFailure, RoundRestartCleanup, TickPhase,
};
use crucible_map::{
    Map, Tile, TileDefinitions, Transform, Vec2, Vector2i, anchor, create_grid, create_map,
    get_tile, place, set_parent_with, set_tile, spawn_at, teleport_world_position, to_world,
};
use crucible_physics::ecs::Physics;
use crucible_players::{NetUserId, PlayerManager, Players, RolePriority, SessionStatus};
use crucible_replication::{ClientEventReceived, NeutralValue};
use crucible_roles::{
    AdmissionContext, AdmissionRequest, AdmissionSelection, ParticipantAdmitted, RoleHub,
    RoleSpawnPoint, SpawnKind, admit_batch, is_authoritative,
};
use crucible_rounds::{
    RoundObjectiveProvider, active_preset, register_completion, register_objective_provider,
};
use crucible_vitals::{BloodReserve, VitalProfile, VitalState, Vitals, revive};

pub(crate) const PRESET: &str = "StationArenaDeathmatch";
const HUB: &str = "station-roles";
const SLOT_SET: &str = "StationArenaDeathmatchRoles";
const ROLE: &str = "Passenger";
const SCORE_LIMIT: u32 = 3;
const RESPAWN_TICKS: u32 = 30;
const PROTECTION_TICKS: u32 = 10;
const END_REASON: &str = "Deathmatch score limit reached";
const ARENA: &str = "Crucible Ring";
const WIDTH: i32 = 19;
const HEIGHT: i32 = 15;

struct Pad {
    point: Vec2,
    start: EntityUid,
    late: EntityUid,
}

struct Arena {
    round: u32,
    map: EntityUid,
    grid: EntityUid,
    pads: Vec<Pad>,
    seats: BTreeMap<NetUserId, Seat>,
    winner: Option<NetUserId>,
}

struct Seat {
    body: EntityUid,
    pad: usize,
    score: u32,
    return_at: Option<Tick>,
    protected_until: Tick,
}

impl Arena {
    fn for_body(&self, body: EntityUid) -> Option<(&NetUserId, &Seat)> {
        self.seats.iter().find(|(_, seat)| seat.body == body)
    }
}

fn prepare_arena(
    world: &mut World,
    preparation: &RoundPreparation,
) -> Result<EntityUid, String> {
    if world.resource::<Arena>().is_some()
        || std::env::var_os("CRUCIBLE_STATION_INERT_MAP").is_some()
    {
        return Err("Deathmatch requires its own arena and a fresh round".into());
    }
    let ready: Vec<_> = preparation
        .players
        .iter()
        .filter_map(|user| {
            let session = world.resource::<Players>()?.session(user)?;
            if session.status() != SessionStatus::Connected {
                return None;
            }
            AdmissionContext::capture(world, user, session.connection()).ok()
        })
        .collect();
    if ready.len() < 2 {
        return Err("Deathmatch requires at least two connected ready players".into());
    }
    let arena = build_arena(world, preparation.round)?;
    let map = arena.map;
    register_completion(world, preparation.round, completion)?;
    register_objective_provider(world, preparation.round, "station.deathmatch", Scoreboard)?;
    world.insert_resource(arena);
    let tick = world.current_tick();
    let requests = ready
        .into_iter()
        .map(|context| AdmissionRequest {
            context,
            hub: map,
            tick,
            selection: AdmissionSelection::RoundStart {
                preferences: BTreeMap::from([(ROLE.to_owned(), RolePriority::High)]),
            },
        })
        .collect();
    let _ = admit_batch(world, requests);
    if initial_participants(world).len() < 2 {
        return Err("Deathmatch could not admit two arena players".into());
    }
    tracing::info!(target: "ext_station", round = preparation.round, arena = ARENA,
        map = ?world.net_entity(map), participants = initial_participants(world).len(), "Deathmatch prepared");
    Ok(map)
}

pub(crate) fn initial_participants(world: &World) -> Vec<Participant> {
    world
        .resource::<Arena>()
        .into_iter()
        .flat_map(|arena| &arena.seats)
        .filter_map(|(user, seat)| {
            let session = world.resource::<Players>()?.session(user)?;
            let context = AdmissionContext::capture(world, user, session.connection()).ok()?;
            is_authoritative(world, &context, seat.body).then(|| Participant {
                player: user.clone(),
                role: ROLE.to_owned(),
                entity: Some(seat.body),
            })
        })
        .collect()
}

fn build_arena(world: &mut World, round: u32) -> Result<Arena, String> {
    let floor = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Deathmatch requires FloorSteel")?;
    let (map, map_id) = create_map(world);
    Map::set_map_lighting_enabled(world, map_id, false);
    if world.get::<Map>(map).is_none_or(Map::lighting_enabled) {
        return Err("Deathmatch arena lighting is unavailable".into());
    }
    let grid =
        create_grid(world, map_id, Vec2::ZERO).ok_or("Deathmatch arena grid is unavailable")?;
    for y in 0..HEIGHT {
        for x in 0..WIDTH {
            set_tile(world, grid, Vector2i::new(x, y), Tile::new(floor))
                .ok_or("Deathmatch arena floor is invalid")?;
            if x == 0 || x == WIDTH - 1 || y == 0 || y == HEIGHT - 1 {
                wall(world, grid, x, y)?;
            }
        }
    }
    for (x, y) in [(5, 5), (6, 5), (5, 6), (12, 8), (13, 8), (13, 9)] {
        wall(world, grid, x, y)?;
    }
    world
        .add_component(map, RoleHub::new(HUB, SLOT_SET))
        .map_err(|error| error.to_string())?;
    let mut pads = Vec::with_capacity(15);
    for (x, y, tool_offset) in [
        (2.5, 3.5, 1.0),
        (16.5, 3.5, -1.0),
        (2.5, 6.5, 1.0),
        (16.5, 6.5, -1.0),
        (2.5, 9.5, 1.0),
        (16.5, 9.5, -1.0),
        (2.5, 11.5, 1.0),
        (16.5, 11.5, -1.0),
        (5.5, 2.5, 1.0),
        (13.5, 2.5, -1.0),
        (5.5, 12.5, 1.0),
        (13.5, 12.5, -1.0),
        (8.5, 2.5, 1.0),
        (10.5, 12.5, -1.0),
        (9.5, 7.5, 1.0),
    ] {
        let point = Vec2::new(x, y);
        let start = marker(world, grid, point, SpawnKind::RoundStart)?;
        let late = marker(world, grid, point, SpawnKind::LateJoin)?;
        let wrench = world
            .spawn_prototype("Wrench")
            .map_err(|error| error.to_string())?;
        place(
            world,
            wrench,
            Some(grid),
            Vec2::new(x + tool_offset, y),
            0.0,
        )
        .map_err(|error| error.to_string())?;
        pads.push(Pad { point, start, late });
    }
    marker(world, grid, Vec2::new(9.5, 1.5), SpawnKind::Observe)?;
    Ok(Arena {
        round,
        map,
        grid,
        pads,
        seats: BTreeMap::new(),
        winner: None,
    })
}

fn wall(world: &mut World, grid: EntityUid, x: i32, y: i32) -> Result<(), String> {
    let wall = world
        .spawn_prototype("WallSolid")
        .map_err(|error| error.to_string())?;
    set_parent_with(
        world,
        wall,
        grid,
        Vec2::new(x as f32 + 0.5, y as f32 + 0.5),
        0.0,
    )
    .map_err(|error| error.to_string())?;
    anchor(world, wall)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn marker(
    world: &mut World,
    grid: EntityUid,
    point: Vec2,
    kind: SpawnKind,
) -> Result<EntityUid, String> {
    let marker = spawn_at(world, grid, point).map_err(|error| error.to_string())?;
    world
        .add_component(marker, RoleSpawnPoint::new(HUB, kind, None))
        .map_err(|error| error.to_string())?;
    Ok(marker)
}

fn scoped_arena(world: &World, phase: RoundPhase) -> Option<&Arena> {
    let arena = world.resource::<Arena>()?;
    let current = world.resource::<CurrentRoundPhase>()?;
    (active_preset(world) == Some(PRESET)
        && current.round == arena.round
        && current.phase == phase
        && !world.terminating_or_deleted(arena.grid))
    .then_some(arena)
}

fn claim_pad(world: &mut World, event: &mut ParticipantAdmitted) {
    let Some(arena) = scoped_arena(world, RoundPhase::PreRound)
        .or_else(|| scoped_arena(world, RoundPhase::InRound))
    else {
        return;
    };
    let body = event.admission.body;
    if event.admission.public_role.as_deref() != Some(ROLE)
        || event.context.round != arena.round
        || arena.seats.contains_key(&event.context.user)
        || !is_authoritative(world, &event.context, body)
    {
        return;
    }
    let Some(transform) = world.get::<Transform>(body) else {
        return;
    };
    if transform.parent() != Some(arena.grid) {
        return;
    }
    let Some((index, pad)) = arena.pads.iter().enumerate().find(|(index, pad)| {
        pad.point == transform.local_position()
            && !arena.seats.values().any(|seat| seat.pad == *index)
    }) else {
        RoundPreparationFailure::reject(world, "Deathmatch admitted body has no unique arena pad");
        return;
    };
    let (start, late) = (pad.start, pad.late);
    let recovery =
        VitalProfile::new(DamageAmount::from_raw(900), DamageAmount::from_raw(1350)).unwrap();
    let Some(vitals) = world.get_mut::<Vitals>(body) else {
        RoundPreparationFailure::reject(world, "Deathmatch participant has no vital state");
        return;
    };
    *vitals = Vitals::new(recovery);
    world.dirty::<Vitals>(body);
    world.remove_component::<BloodReserve>(body);
    world.remove_component::<RoleSpawnPoint>(start);
    world.remove_component::<RoleSpawnPoint>(late);
    world.resource_mut::<Arena>().unwrap().seats.insert(
        event.context.user.clone(),
        Seat {
            body,
            pad: index,
            score: 0,
            return_at: None,
            protected_until: Tick::ZERO,
        },
    );
}

pub(crate) fn allows_combat_input(
    world: &World,
    actor: EntityUid,
    input: &ClientEventReceived,
) -> bool {
    if active_preset(world) != Some(PRESET) {
        return true;
    }
    let Some(arena) = scoped_arena(world, RoundPhase::InRound) else {
        return false;
    };
    let Some((user, seat)) = arena.for_body(actor) else {
        return false;
    };
    let Some(session) = world
        .resource::<Players>()
        .and_then(|players| players.session(user))
    else {
        return false;
    };
    arena.winner.is_none()
        && seat.return_at.is_none()
        && session.status() == SessionStatus::InGame
        && session.entity() == Some(actor)
        && input.origin.is_some_and(|(connection, control)| {
            connection == session.connection()
                && control.entity == actor
                && control.generation == session.control_generation()
                && control.round == arena.round
        })
        && matches!(input.event.value.field("kind"), Some(NeutralValue::Str(kind)) if matches!(kind.as_ref(), "light" | "stop-melee"))
}

fn live_session(world: &World, user: &NetUserId, body: EntityUid) -> Option<AdmissionContext> {
    let session = world.resource::<Players>()?.session(user)?;
    let context = AdmissionContext::capture(world, user, session.connection()).ok()?;
    is_authoritative(world, &context, body).then_some(context)
}

fn defeat(world: &mut World, event: &mut CombatResolved) {
    let Some(arena) = scoped_arena(world, RoundPhase::InRound) else {
        return;
    };
    let CombatSource::Player { user, connection } = &event.request.source else {
        return;
    };
    let CombatOutcome::Melee { contacts, .. } = &event.outcome else {
        return;
    };
    let Some(attacker) = arena.seats.get(user) else {
        return;
    };
    if arena.winner.is_some()
        || attacker.body != event.request.actor
        || attacker.return_at.is_some()
        || !live_session(world, user, attacker.body)
            .is_some_and(|context| context.connection == *connection)
        || world
            .get::<Transform>(attacker.body)
            .and_then(Transform::grid_uid)
            != Some(arena.grid)
    {
        return;
    }
    let victims: Vec<_> = contacts
        .iter()
        .filter_map(|impact| {
            let AppliedDamage::Changed(applied) = &impact.damage else {
                return None;
            };
            let (victim, seat) = arena.for_body(impact.target)?;
            let vitals = world.get::<Vitals>(seat.body)?;
            let floor = i64::from(vitals.profile().dead_at().raw());
            let total = i64::from(world.get::<Damageable>(seat.body)?.total().raw());
            let gain: i64 = applied
                .iter()
                .map(|(_, amount)| i64::from(amount.raw()))
                .sum();
            (victim != user
                && seat.return_at.is_none()
                && vitals.state() == VitalState::Dead
                && total >= floor
                && total - gain < floor
                && live_session(world, victim, seat.body).is_some()
                && world
                    .get::<Transform>(seat.body)
                    .and_then(Transform::grid_uid)
                    == Some(arena.grid))
            .then_some((victim.clone(), seat.body))
        })
        .collect();
    let now = world.current_tick();
    let attacker = event.request.actor;
    for (victim, body) in victims {
        let arena = world.resource_mut::<Arena>().unwrap();
        let seat = arena.seats.get_mut(&victim).unwrap();
        if seat.return_at.is_some() {
            continue;
        }
        seat.return_at = Some(Tick(now.0.saturating_add(RESPAWN_TICKS)));
        let score = &mut arena.seats.get_mut(user).unwrap().score;
        *score = score.saturating_add(1);
        let scored = *score;
        tracing::info!(target: "ext_station", scorer = ?world.net_entity(attacker), defeated = ?world.net_entity(body),
            score = scored, tick = now.0, "Deathmatch point awarded");
    }
}

fn sole_leader(arena: &Arena) -> Option<NetUserId> {
    let best = arena.seats.values().map(|seat| seat.score).max()?;
    if best < SCORE_LIMIT {
        return None;
    }
    let mut leaders = arena.seats.iter().filter(|(_, seat)| seat.score == best);
    let (leader, _) = leaders.next()?;
    leaders.next().is_none().then(|| leader.clone())
}

fn after_combat(world: &mut World, _: f32) {
    let Some(arena) = scoped_arena(world, RoundPhase::InRound) else {
        return;
    };
    if arena.winner.is_some() {
        return;
    }
    if let Some(winner) = sole_leader(arena) {
        world.resource_mut::<Arena>().unwrap().winner = Some(winner);
        return;
    }
    let now = world.current_tick();
    let defeated: Vec<_> = arena
        .seats
        .iter()
        .filter_map(|(user, seat)| {
            (seat.return_at.is_none()
                && world
                    .get::<Vitals>(seat.body)
                    .is_some_and(|vitals| vitals.state() == VitalState::Dead))
            .then_some(user.clone())
        })
        .collect();
    let arena = world.resource_mut::<Arena>().unwrap();
    for user in defeated {
        arena.seats.get_mut(&user).unwrap().return_at =
            Some(Tick(now.0.saturating_add(RESPAWN_TICKS)));
    }
    let due: Vec<_> = arena
        .seats
        .iter()
        .filter(|(_, seat)| seat.return_at.is_some_and(|tick| tick <= now))
        .map(|(user, _)| user.clone())
        .collect();
    for user in due {
        respawn(world, &user, now);
    }
}

fn respawn(world: &mut World, user: &NetUserId, now: Tick) {
    let Some(arena) = scoped_arena(world, RoundPhase::InRound) else {
        return;
    };
    let seat = &arena.seats[user];
    let (body, pad, grid) = (seat.body, seat.pad, arena.grid);
    let Some(context) = live_session(world, user, body) else {
        return;
    };
    let position = arena.pads[pad].point;
    if arena.seats.values().any(|other| {
        other.body != body
            && world.get::<Transform>(other.body).is_some_and(|transform| {
                transform.parent() == Some(grid)
                    && (transform.local_position() - position).length_squared() < 0.75 * 0.75
            })
    }) || get_tile(
        world,
        grid,
        Vector2i::new(position.x as i32, position.y as i32),
    )
    .is_none_or(|tile| tile.is_empty())
        || world.get::<Transform>(body).and_then(Transform::grid_uid) != Some(grid)
    {
        return;
    }
    let Some(position_world) = to_world(world, grid, position) else {
        return;
    };
    let mut delta = DamageSpecifier::default();
    let Some(damage) = world.get::<Damageable>(body) else {
        return;
    };
    for (kind, amount) in damage.damage().iter() {
        delta.set(kind, DamageAmount::from_raw(-amount.raw()));
    }
    if teleport_world_position(world, body, position_world).is_err()
        || apply_damage(world, body, delta).is_err()
        || world
            .get::<Damageable>(body)
            .is_none_or(|damage| damage.total() != DamageAmount::ZERO)
        || !is_authoritative(world, &context, body)
    {
        return;
    }
    if let Some(physics) = world.get_mut::<Physics>(body) {
        physics.linear_velocity = crucible_physics::Vec2::ZERO;
        world.dirty::<Physics>(body);
    }
    if !PlayerManager::detach(world, user)
        || world
            .resource::<Players>()
            .and_then(|players| players.session(user))
            .is_none_or(|session| {
                session.connection() != context.connection || session.entity().is_some()
            })
        || crucible_roles::resume(world, &context).is_err()
    {
        return;
    }
    if !revive(world, body) {
        return;
    }
    let Some(seat) = world
        .resource_mut::<Arena>()
        .and_then(|arena| arena.seats.get_mut(user))
    else {
        return;
    };
    seat.return_at = None;
    seat.protected_until = Tick(now.0.saturating_add(PROTECTION_TICKS));
    tracing::info!(target: "ext_station", body = ?world.net_entity(body), pad, tick = now.0, "Deathmatch player returned");
}

fn completion(world: &World) -> Option<&'static str> {
    scoped_arena(world, RoundPhase::InRound)?
        .winner
        .as_ref()
        .map(|_| END_REASON)
}

struct Scoreboard;

impl RoundObjectiveProvider for Scoreboard {
    fn objectives(&self, world: &World) -> Vec<ObjectiveOutcome> {
        let Some(arena) = scoped_arena(world, RoundPhase::PostRound) else {
            return Vec::new();
        };
        let players = world.resource::<Players>();
        arena
            .seats
            .iter()
            .map(|(user, seat)| {
                let name = players
                    .and_then(|players| players.session(user))
                    .map_or("Arena participant", |session| session.name());
                ObjectiveOutcome {
                    player: None,
                    objective: format!("station.deathmatch.score.{}", seat.pad),
                    completed: arena.winner.as_ref() == Some(user),
                    private_role_name: None,
                    description: Some(format!("{name} scored {} in {ARENA}", seat.score)),
                }
            })
            .collect()
    }
}

struct ArenaEvents;

impl System for ArenaEvents {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<ParticipantAdmitted, _>(claim_pad);
        init.subscribe_broadcast::<CombatResolved, _>(defeat);
        init.subscribe::<Vitals, BeforeDamageChanged, _>(|world, target, event| {
            if scoped_arena(world, RoundPhase::InRound).is_some_and(|arena| {
                arena.for_body(target).is_some_and(|(_, seat)| {
                    arena.winner.is_some()
                        || seat.return_at.is_some()
                        || seat.protected_until > world.current_tick()
                })
            }) && event
                .requested()
                .iter()
                .any(|(_, amount)| amount > DamageAmount::ZERO)
            {
                event.cancel();
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Arena>()
                .is_some_and(|arena| arena.round == event.round)
            {
                world.remove_resource::<Arena>();
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(ArenaEvents)
        .tick_phase(TickPhase::PostPhysics, "station.deathmatch", after_combat);
}
