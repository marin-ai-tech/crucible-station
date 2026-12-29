//! The authored Grand panic exhaust circuit and its independently metered feed.

use crucible_ecs::{EntityUid, World};
use crucible_environment::{
    BulkGasTransfer, CellKey, CellSeed, GasMixture, QUANTA_PER_UNIT, SelectiveGasTransfer,
    remove_cell, sample, set_cell,
};
use crucible_ext::{Prototypes, RegisterContext, SpawnExt};
use crucible_map::{Vec2, Vector2i, anchor, entities_on_tile, get_tile, set_parent_with, spawn_at};
use crucible_physics::ecs::Physics;
use crucible_power_grid::{
    FixedPowerSource, PowerCable, PowerCellMount, PowerRelay, Side, VoltageLayer,
    scrubber_control::install_gas_scrubber,
    vent_control::{install_panic_alarm, install_return_vent},
};
use crucible_proto::{FieldDef, FieldType, KindDef, Node};
use crucible_rounds::active_preset;

const KIND: &str = "panicExhaustSite";
pub(crate) const PRESET: &str = "StationGrand";
const FIELDS: [&str; 5] = ["room", "feed", "exhaust", "reservoir", "witness"];
pub(crate) const RATE: u64 = 2 * QUANTA_PER_UNIT;
const CAP_MILLI_KPA: u32 = 101_300;

#[derive(Clone, Copy)]
pub(crate) struct Site {
    pub(crate) alarm: EntityUid,
    pub(crate) exhaust: EntityUid,
    pub(crate) feeder: EntityUid,
    pub(crate) other_feeder: EntityUid,
    pub(crate) cells: [CellKey; 4],
}

fn center(tile: Vector2i) -> Vec2 {
    Vec2::new(tile.x as f32 + 0.5, tile.y as f32 + 0.5)
}

fn decode(node: &Node) -> Option<Vector2i> {
    let [x, y] = node.as_seq()? else { return None };
    Some(Vector2i::new(
        x.as_str()?.parse().ok()?,
        y.as_str()?.parse().ok()?,
    ))
}

fn positions(world: &World, grid: EntityUid) -> Result<[Vector2i; 5], String> {
    let site = world
        .resource::<Prototypes>()
        .and_then(|data| data.set.get(KIND, PRESET))
        .ok_or("The active package has no authored panic exhaust site")?;
    let mut positions = [Vector2i::new(0, 0); 5];
    for (index, name) in FIELDS.into_iter().enumerate() {
        let tile = site
            .field(name)
            .and_then(decode)
            .ok_or_else(|| format!("Invalid exhaust site position {name}"))?;
        if positions[..index].contains(&tile)
            || get_tile(world, grid, tile).is_none_or(|tile| tile.is_empty())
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
            return Err(format!("Occupied or invalid exhaust site position {name}"));
        }
        positions[index] = tile;
    }
    let [room, feed, exhaust, _, _] = positions;
    if room.x.checked_add(1) != Some(feed.x)
        || feed.x.checked_add(1) != Some(exhaust.x)
        || room.y != feed.y
        || feed.y != exhaust.y
    {
        return Err("The exhaust branch must line up with its two local feeders".into());
    }
    Ok(positions)
}

fn air(oxygen: f64, nitrogen: f64) -> GasMixture {
    GasMixture::try_from_moles([("Oxygen", oxygen), ("Nitrogen", nitrogen)])
        .expect("authored exhaust site air")
}

/// Uses the exhaust of the running shift, or installs one.
pub(crate) fn prepared(world: &mut World, grid: EntityUid) -> Result<Site, String> {
    match world.resource::<Site>() {
        Some(site) => Ok(*site),
        None => install(world, grid),
    }
}

pub(crate) fn install(world: &mut World, grid: EntityUid) -> Result<Site, String> {
    if active_preset(world) != Some(PRESET) {
        return Err("The exhaust can only be prepared on its authored Grand preset".into());
    }
    let [room, feed, receiver, clean, witness] = positions(world, grid)?;
    let cells = [room, clean, receiver, witness].map(|p| CellKey::new(grid, p));
    let [affected, reservoir, outlet, control] = cells;
    let mut placed = Vec::new();
    let mut seeded = Vec::new();
    let result = (|| {
        for (cell, mixture) in [
            (affected, air(5.0, 15.0)),
            (reservoir, air(22.0, 82.0)),
            (outlet, GasMixture::default()),
            (control, air(22.0, 82.0)),
        ] {
            set_cell(world, cell, CellSeed::new(2500.0, 293.15, mixture))
                .map_err(|error| error.to_string())?;
            seeded.push(cell);
        }
        let mut mount = |id, tile| -> Result<EntityUid, String> {
            let uid = world
                .spawn_prototype(id)
                .map_err(|error| error.to_string())?;
            placed.push(uid);
            set_parent_with(world, uid, grid, center(tile), 0.0)
                .map_err(|error| error.to_string())?;
            anchor(world, uid).map_err(|error| error.to_string())?;
            Ok(uid)
        };
        let vent = mount("GrandReturnVent", room)?;
        let scrubber = mount("GrandGasScrubber", room)?;
        let alarm = mount("GrandPanicAlarm", room)?;
        let exhaust = mount("GrandPanicExhaust", receiver)?;
        let supply = mount("GrandCleanAirReservoir", clean)?;
        let feeder = mount("GrandGasScrubberFeed", feed)?;
        let other_feeder = mount("GrandGasScrubberFeed", feed)?;
        world
            .get_mut::<FixedPowerSource>(other_feeder)
            .ok_or("Alternate feeder has no supply")?
            .available = 0;

        for (tile, sides) in [
            (room, &[Side::East][..]),
            (feed, &[Side::West, Side::East][..]),
        ] {
            let uid = spawn_at(world, grid, center(tile)).map_err(|error| error.to_string())?;
            placed.push(uid);
            anchor(world, uid).map_err(|error| error.to_string())?;
            world
                .add_component(
                    uid,
                    PowerCable {
                        layer: VoltageLayer::High,
                        connections: sides.iter().copied().collect(),
                        intact: true,
                    },
                )
                .map_err(|error| error.to_string())?;
        }

        if !install_gas_scrubber(
            world,
            SelectiveGasTransfer {
                device: scrubber,
                waste: exhaust,
                inlet: affected,
                outlet,
                substance: "GrandLeakTracer".into(),
                limit_quanta: 3 * QUANTA_PER_UNIT / 4,
            },
        ) || !install_return_vent(
            world,
            BulkGasTransfer {
                supply,
                vent,
                inlet: reservoir,
                outlet: affected,
                limit_quanta: RATE,
                outlet_limit_milli_kpa: CAP_MILLI_KPA,
            },
            feeder,
        ) || !install_panic_alarm(
            world,
            BulkGasTransfer {
                supply: alarm,
                vent: exhaust,
                inlet: affected,
                outlet,
                limit_quanta: RATE,
                outlet_limit_milli_kpa: CAP_MILLI_KPA,
            },
            feeder,
        ) {
            return Err("Unable to bind the authored panic exhaust and standby devices".into());
        }

        Ok(Site {
            alarm,
            exhaust,
            feeder,
            other_feeder,
            cells,
        })
    })();
    if result.is_err() {
        for cell in seeded {
            let _ = remove_cell(world, cell);
        }
        for entity in placed.into_iter().rev() {
            world.delete(entity);
        }
    }
    result
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    let fields = FIELDS
        .into_iter()
        .map(|name| FieldDef::new(name, FieldType::List(Box::new(FieldType::Int))))
        .collect();
    ctx.prototype_kind(KindDef::plain(KIND, fields));
}
