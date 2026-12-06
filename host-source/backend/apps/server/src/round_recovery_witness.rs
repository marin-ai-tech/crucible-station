//! Authoritative observations at the round recovery boundary.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

use crucible_access::{AccessDoor, door_welded};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_ext::ServerRuntime;
use crucible_interaction::Hands;
use crucible_items::{Stack, StorageContainer, equipped_item, inventory_slots};
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::Transform;
use crucible_players::Players;
use crucible_replication::RoundInputs;
use crucible_robust_state::RoundAdmissions;
use serde::{Deserialize, Serialize};

use crate::station_package_runtime::LoadedSignedRoundMap;

const ADMISSION_ONLY_FORMAT: u32 = 2;
const FORMAT: u32 = 3;
const MAX_WITNESS_BYTES: u64 = 32 * 1024 * 1024;

#[derive(Serialize)]
struct Witness<'a> {
    format: u32,
    round: u32,
    tick: u32,
    tick_rate: u32,
    seed: u64,
    preset: &'a str,
    map_sha256: String,
    maps: Vec<u32>,
    entity_count: usize,
    players: BTreeMap<&'a str, Player<'a>>,
    doors: BTreeMap<u32, Door>,
    admissions: &'a RoundAdmissions,
    inputs: &'a RoundInputs,
}

#[derive(Deserialize)]
struct AdmissionReplay {
    format: u32,
    tick: u32,
    tick_rate: u32,
    seed: u64,
    preset: String,
    admissions: RoundAdmissions,
    inputs: Option<RoundInputs>,
}

#[derive(Serialize)]
struct Player<'a> {
    body: u32,
    role: Option<String>,
    map: u32,
    position_bits: [u32; 2],
    active_hand: Option<&'a str>,
    inventory: BTreeMap<u32, Item<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
enum Placement<'a> {
    Slot(&'a str),
    Cell([u16; 2]),
}

#[derive(Serialize)]
struct Item<'a> {
    owner: u32,
    placement: Placement<'a>,
    prototype: Option<&'a str>,
    quantity: Option<u32>,
}

#[derive(Serialize)]
struct Door {
    open: bool,
    locked: bool,
    welded: bool,
}

pub(crate) fn replay_admissions(
    runtime: &mut ServerRuntime,
    preset: &str,
    path: &Path,
) -> Result<(), String> {
    let mut bytes = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_WITNESS_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|err| format!("read round recovery witness: {err}"))?;
    if bytes.len() as u64 > MAX_WITNESS_BYTES {
        return Err("round recovery witness exceeds its size limit".into());
    }
    let source: AdmissionReplay =
        serde_json::from_slice(&bytes).map_err(|err| format!("read admission replay: {err}"))?;
    let input_journal = match (source.format, source.inputs) {
        (FORMAT, Some(inputs)) => inputs,
        (ADMISSION_ONLY_FORMAT, None) => RoundInputs::default(),
        _ => return Err("unsupported round recovery witness format".into()),
    };
    if source.preset != preset || source.tick == 0 {
        return Err("admission replay does not match this Station profile".into());
    }
    let world = runtime.world();
    if world.resource::<SimTime>().map(SimTime::tick_rate) != Some(source.tick_rate)
        || world.resource::<SimRng>().map(SimRng::seed) != Some(source.seed)
    {
        return Err("admission replay does not match the configured simulation clock".into());
    }
    input_journal.replay(runtime.world_mut(), Tick(source.tick))?;
    source.admissions.replay(runtime, Tick(source.tick))?;
    RoundInputs::finish_replay(runtime.world_mut())?;
    runtime.world_mut().insert_resource(source.admissions);
    let mut observed = serde_json::to_value(capture(runtime)?).map_err(|err| err.to_string())?;
    if source.format == ADMISSION_ONLY_FORMAT {
        let witness = observed
            .as_object_mut()
            .ok_or("invalid round recovery witness")?;
        witness.remove("inputs");
        witness.insert("format".into(), ADMISSION_ONLY_FORMAT.into());
    }
    let expected: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|err| err.to_string())?;
    if observed != expected {
        let field = observed.as_object().and_then(|witness| {
            witness
                .iter()
                .find(|(name, value)| expected.get(*name) != Some(*value))
        });
        return Err(match field {
            Some((name, _)) => format!("admission replay differs in witness field {name}"),
            None => "admission replay has a different witness schema".into(),
        });
    }
    RoundAdmissions::detach_replayed_connections(runtime.world_mut())?;
    runtime.game_mut().reset_realtime_clock();
    eprintln!(
        "Station round replay matched its witness at tick {}",
        source.tick
    );
    Ok(())
}

pub(crate) fn write(runtime: &ServerRuntime, path: &Path) -> Result<(), String> {
    let observed = capture(runtime)?;
    let file = OpenOptions::new()
        .mode(0o600)
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|err| format!("open round recovery witness: {err}"))?;
    let mut output = BufWriter::new(file);
    serde_json::to_writer(&mut output, &observed)
        .map_err(|err| format!("encode round recovery witness: {err}"))?;
    output
        .write_all(b"\n")
        .and_then(|()| output.flush())
        .and_then(|()| output.get_ref().sync_all())
        .map_err(|err| format!("persist round recovery witness: {err}"))
}

fn capture(runtime: &ServerRuntime) -> Result<Witness<'_>, String> {
    let world = runtime.world();
    let rounds = runtime.rounds();
    let clock = world
        .resource::<SimTime>()
        .ok_or("missing simulation clock")?;
    let tick = runtime.game().current_tick();
    if rounds.phase() != RoundPhase::InRound
        || rounds.maps().is_empty()
        || tick != world.current_tick()
        || tick != clock.tick()
    {
        return Err("round recovery witness requires a completed tick in an active round".into());
    }
    let map = world
        .resource::<LoadedSignedRoundMap>()
        .filter(|map| rounds.maps() == [map.root])
        .ok_or("missing signed map admission for the active round")?;
    let mut players = BTreeMap::new();
    for session in world
        .resource::<Players>()
        .ok_or("missing player sessions")?
        .sessions()
    {
        if let Some(body) = session.entity() {
            let transform = world
                .get::<Transform>(body)
                .ok_or("attached body has no transform")?;
            let position = transform.world_position();
            players.insert(
                session.user().as_str(),
                Player {
                    body: net(world, body)?,
                    role: crucible_roles::round_role(world, body),
                    map: transform.map_id().0,
                    position_bits: [position.x.to_bits(), position.y.to_bits()],
                    active_hand: world.get::<Hands>(body).map(Hands::active_slot),
                    inventory: inventory(world, body)?,
                },
            );
        }
    }
    let mut doors = BTreeMap::new();
    for entity in world.query::<AccessDoor>().into_snapshot() {
        let door = world
            .get::<AccessDoor>(entity)
            .ok_or("missing queried door")?;
        doors.insert(
            net(world, entity)?,
            Door {
                open: door.is_open(),
                locked: door.is_locked(),
                welded: door_welded(world, entity),
            },
        );
    }
    Ok(Witness {
        format: FORMAT,
        round: rounds.round(),
        tick: tick.0,
        tick_rate: clock.tick_rate(),
        seed: world
            .resource::<SimRng>()
            .ok_or("missing simulation random streams")?
            .seed(),
        preset: crucible_rounds::active_preset(world).ok_or("missing active preset")?,
        map_sha256: map
            .sha256
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        maps: rounds
            .maps()
            .iter()
            .map(|&entity| net(world, entity))
            .collect::<Result<_, _>>()?,
        entity_count: world.entity_count(),
        players,
        doors,
        admissions: RoundAdmissions::recorded(world)?,
        inputs: RoundInputs::recorded(world)?,
    })
}

fn net(world: &World, entity: EntityUid) -> Result<u32, String> {
    world
        .net_entity(entity)
        .map(|id| id.raw())
        .ok_or_else(|| format!("missing network identity for {entity}"))
}

fn inventory(world: &World, body: EntityUid) -> Result<BTreeMap<u32, Item<'_>>, String> {
    let mut items = BTreeMap::new();
    let mut visited = BTreeSet::from([body]);
    let mut pending = vec![body];
    while let Some(owner) = pending.pop() {
        let slots = inventory_slots(world, owner).filter_map(|slot| {
            equipped_item(world, owner, slot).map(|item| (item, Placement::Slot(slot)))
        });
        let cells = world
            .get::<StorageContainer>(owner)
            .into_iter()
            .flat_map(|container| {
                container
                    .grid()
                    .items()
                    .map(|(item, cell)| (item, Placement::Cell([cell.position.x, cell.position.y])))
            });
        for (entity, placement) in slots.chain(cells) {
            if !visited.insert(entity) {
                return Err(format!("repeated item {entity} in inventory"));
            }
            let meta = world
                .entity_meta(entity)
                .ok_or("inventory contains a missing item")?;
            items.insert(
                net(world, entity)?,
                Item {
                    owner: net(world, owner)?,
                    placement,
                    prototype: meta.prototype(),
                    quantity: world.get::<Stack>(entity).map(Stack::count),
                },
            );
            pending.push(entity);
        }
    }
    Ok(items)
}
