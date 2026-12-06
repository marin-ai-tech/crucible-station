//! The authored gas response site for the signed Grand plasma preset.

use crucible_device_network::{activate_binary_receiver, install_gas_alarm};
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_environment::{
    BulkGasTransfer, CellKey, CellSeed, GasCellObserver, GasMixture, QUANTA_PER_UNIT,
    SelectiveGasTransfer, install_gas_cell_observer, remove_cell, sample, set_cell,
};
use crucible_ext::{Prototypes, RegisterContext, SpawnExt};
use crucible_loop::{RoundRestartCleanup, RoundStarted};
use crucible_map::{
    TileDefinitions, Vec2, Vector2i, anchor, entities_on_tile, get_tile, set_parent_with, spawn_at,
};
use crucible_physics::ecs::Physics;
use crucible_power_grid::{
    FixedPowerSource, PowerCable, PowerCellMount, PowerRelay, Side, VoltageLayer,
    scheduled_release::{self, ReleasePolicy},
    scrubber_control::install_for_round,
    vent_control::install_return_vent_for_round,
};
use crucible_proto::{FieldDef, FieldType, KindDef, Node};

pub(crate) const PRESET: &str = "StationGrandPlasmaLeak";
const KIND: &str = "plasmaResponseSite";
const POSITIONS: [&str; 7] = ["room", "feed", "waste", "clean", "witness", "alarm", "tool"];
const PLASMA: &str = "Plasma";
const FLOOR: &str = "FloorSteel";

#[derive(Clone, Copy)]
pub(crate) struct Site {
    round: u32,
    pub(crate) cells: [CellKey; 4],
    pub(crate) emitter: EntityUid,
    pub(crate) vent: EntityUid,
    pub(crate) scrubber: EntityUid,
    pub(crate) waste: EntityUid,
    pub(crate) supply: EntityUid,
    pub(crate) feeder: EntityUid,
    pub(crate) main: EntityUid,
    pub(crate) room_cable: EntityUid,
    pub(crate) alarm: EntityUid,
    pub(crate) witness: EntityUid,
    pub(crate) tool: EntityUid,
}

fn center(tile: Vector2i) -> Vec2 {
    Vec2::new(tile.x as f32 + 0.5, tile.y as f32 + 0.5)
}

fn decode_cell(node: &Node) -> Option<Vector2i> {
    let [x, y] = node.as_seq()? else { return None };
    Some(Vector2i::new(
        x.as_str()?.parse().ok()?,
        y.as_str()?.parse().ok()?,
    ))
}

fn positions(world: &World, grid: EntityUid) -> Result<[Vector2i; 7], String> {
    let record = world
        .resource::<Prototypes>()
        .and_then(|data| data.set.get(KIND, PRESET))
        .ok_or("The signed plasma preset requires an authored response site")?;
    let mut tiles = [Vector2i::new(0, 0); 7];
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|definitions| definitions.id(FLOOR))
        .ok_or("The plasma site requires the authored floor")?;
    for (index, name) in POSITIONS.into_iter().enumerate() {
        let tile = record
            .field(name)
            .and_then(decode_cell)
            .ok_or_else(|| format!("Invalid plasma site position {name}"))?;
        if tiles[..index].contains(&tile)
            || get_tile(world, grid, tile).is_none_or(|at| at.type_id != steel)
            || sample(world, CellKey::new(grid, tile)).cell.is_some()
            || entities_on_tile(world, grid, tile).into_iter().any(|uid| {
                world
                    .get::<Physics>(uid)
                    .is_some_and(|body| body.can_collide)
                    || world.has::<FixedPowerSource>(uid)
                    || world.has::<PowerRelay>(uid)
                    || world.has::<PowerCellMount>(uid)
                    || world
                        .get::<PowerCable>(uid)
                        .is_some_and(|cable| cable.layer == VoltageLayer::High)
            })
        {
            return Err(format!("Occupied or invalid plasma site position {name}"));
        }
        tiles[index] = tile;
    }
    if tiles[0].x.checked_add(1) != Some(tiles[1].x) || tiles[0].y != tiles[1].y {
        return Err("Plasma site feeder must be directly east of the room".into());
    }
    Ok(tiles)
}

fn air(oxygen: f64, nitrogen: f64) -> GasMixture {
    GasMixture::try_from_moles([("Oxygen", oxygen), ("Nitrogen", nitrogen)])
        .expect("valid authored air mixture")
}

pub(crate) fn install(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    round: u32,
) -> Result<(), String> {
    if world.resource::<Site>().is_some() {
        return Err("A plasma response site is already active".into());
    }
    let [room, feed, waste, clean, witness, alarm, tool] = positions(world, grid)?;
    let mains = world.query::<FixedPowerSource>().into_snapshot();
    let [main] = mains.as_slice() else {
        return Err("Expected one mapped Grand feeder".into());
    };
    let emitter = scheduled_release::install(
        world,
        map,
        grid,
        round,
        ReleasePolicy {
            preset: PRESET,
            event: "station-grand-gas-leak",
            rule: "StationGrandGasLeakRule",
            emitter: "GrandScheduledLeakEmitter",
            floor: FLOOR,
            deck: room,
            substance: PLASMA,
        },
    )?;
    let cells = [room, clean, waste, witness].map(|tile| CellKey::new(grid, tile));
    let [affected, reservoir, outlet, control] = cells;
    let mut mounted = Vec::new();
    let result = (|| {
        for (cell, mixture) in [
            (affected, air(20.0, 76.0)),
            (reservoir, air(22.0, 82.0)),
            (outlet, GasMixture::default()),
            (control, air(22.0, 82.0)),
        ] {
            set_cell(world, cell, CellSeed::new(2500.0, 293.15, mixture))
                .map_err(|error| error.to_string())?;
        }
        let mut mount = |id, tile, anchored| -> Result<EntityUid, String> {
            let uid = world
                .spawn_prototype(id)
                .map_err(|error| error.to_string())?;
            mounted.push(uid);
            set_parent_with(world, uid, grid, center(tile), 0.0)
                .map_err(|error| error.to_string())?;
            if anchored {
                anchor(world, uid).map_err(|error| error.to_string())?;
            }
            Ok(uid)
        };
        let vent = mount("GrandReturnVent", room, true)?;
        let scrubber = mount("GrandGasScrubber", room, true)?;
        let waste = mount("GrandGasWaste", waste, true)?;
        let supply = mount("GrandCleanAirReservoir", clean, true)?;
        let feeder = mount("GrandGasScrubberFeed", feed, true)?;
        let alarm = mount("GrandGasReceiver", alarm, true)?;
        let witness = mount("GrandGasReceiver", witness, true)?;
        let tool = mount("GrandGasWireTool", tool, false)?;

        let mut cable = |tile, side| -> Result<EntityUid, String> {
            let uid = spawn_at(world, grid, center(tile)).map_err(|error| error.to_string())?;
            mounted.push(uid);
            anchor(world, uid).map_err(|error| error.to_string())?;
            world
                .add_component(
                    uid,
                    PowerCable {
                        layer: VoltageLayer::High,
                        connections: [side].into_iter().collect(),
                        intact: true,
                    },
                )
                .map_err(|error| error.to_string())?;
            Ok(uid)
        };
        let room_cable = cable(room, Side::East)?;
        cable(feed, Side::West)?;

        if !install_for_round(
            world,
            SelectiveGasTransfer {
                device: scrubber,
                waste,
                inlet: affected,
                outlet,
                substance: PLASMA.into(),
                limit_quanta: 3 * QUANTA_PER_UNIT / 4,
            },
            Some(feeder),
            round,
        ) || !install_return_vent_for_round(
            world,
            BulkGasTransfer {
                supply,
                vent,
                inlet: reservoir,
                outlet: affected,
                limit_quanta: 2 * QUANTA_PER_UNIT,
                outlet_limit_milli_kpa: 101_300,
            },
            feeder,
            round,
        ) {
            return Err("Could not connect the signed gas response circuit".to_owned());
        }
        for receiver in [alarm, witness] {
            activate_binary_receiver(world, receiver).map_err(|error| error.to_string())?;
        }
        Ok(Site {
            round,
            cells,
            emitter,
            vent,
            scrubber,
            waste,
            supply,
            feeder,
            main: *main,
            room_cable,
            alarm,
            witness,
            tool,
        })
    })();
    match result {
        Ok(site) => {
            world.insert_resource(site);
        }
        Err(error) => {
            for cell in [reservoir, outlet, control] {
                let _ = remove_cell(world, cell);
            }
            for uid in mounted.into_iter().rev() {
                world.delete(uid);
            }
            scheduled_release::remove(world, map);
            return Err(error);
        }
    };
    Ok(())
}

fn activate(world: &mut World, site: Site) -> Result<(), String> {
    let room = site.cells[0];
    if !world.has::<GasCellObserver>(site.emitter) {
        install_gas_cell_observer(world, site.emitter, room, PLASMA)
            .map_err(|error| error.to_string())?;
    }
    install_gas_alarm(
        world,
        site.emitter,
        room,
        PLASMA,
        QUANTA_PER_UNIT,
        site.alarm,
    )
    .map_err(|error| error.to_string())
}

struct ResponseSite;

impl System for ResponseSite {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundStarted, _>(|world, event| {
            if let Some(site) = world
                .resource::<Site>()
                .copied()
                .filter(|site| site.round == event.round)
                && let Err(error) = activate(world, site)
            {
                eprintln!(
                    "Grand plasma alarm failed to activate in round {}: {error}",
                    event.round
                );
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Site>()
                .is_some_and(|site| site.round == event.round)
            {
                let site = world
                    .remove_resource::<Site>()
                    .expect("completed plasma site");
                for &cell in &site.cells[1..] {
                    let _ = remove_cell(world, cell);
                }
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    let fields = POSITIONS
        .into_iter()
        .map(|name| FieldDef::new(name, FieldType::List(Box::new(FieldType::Int))))
        .collect();
    ctx.prototype_kind(KindDef::plain(KIND, fields))
        .system(ResponseSite);
}
