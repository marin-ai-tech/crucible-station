//! Authored, independently powered gas pipeline on the loaded Grand grid.

use crucible_ecs::{EntityUid, World};
use crucible_environment::{
    BulkGasTransfer, CellKey, CellSeed, GasMixerFeed, GasMixerTransfer, GasMixture, GasVessel,
    QUANTA_PER_UNIT, SelectiveGasTransfer, VesselFillTransfer, remove_cell, sample, set_cell,
};
use crucible_ext::{Prototypes, RegisterContext, SpawnExt};
use crucible_map::{
    Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, set_parent_with, spawn_at,
};
use crucible_physics::ecs::Physics;
use crucible_power_grid::{
    FixedPowerSource, PowerCable, PowerCellMount, PowerRelay, Side, VoltageLayer,
    gas_mixer_control::install_gas_mixer, gas_pump_control::install_gas_pump,
    scrubber_control::GasScrubber, vent_control::install_return_vent,
};
use crucible_proto::{FieldDef, FieldType, KindDef, Node};
use crucible_rounds::active_preset;

const KIND: &str = "gasPipelineSite";
const PRESET: &str = "StationGrand";
const FIELDS: [&str; 6] = [
    "filter", "feeder", "receiver", "mixer", "socket", "canister",
];
pub(crate) const TRACER: &str = "GrandLeakTracer";
pub(crate) const PORTION: u64 = QUANTA_PER_UNIT;
pub(crate) const FILL_BATCH: u64 = PORTION / 2;
pub(crate) const VESSEL_LIMIT: u32 = 1500;

pub(crate) struct Filter {
    pub(crate) device: EntityUid,
    pub(crate) waste: EntityUid,
    pub(crate) feeder: EntityUid,
    pub(crate) main: EntityUid,
    pub(crate) switch_cable: EntityUid,
    pub(crate) inlet: CellKey,
    pub(crate) outlet: CellKey,
    pub(crate) witness: CellKey,
}

pub(crate) struct Site {
    pub(crate) room: Filter,
    pub(crate) mixer: EntityUid,
    pub(crate) coupler: EntityUid,
    pub(crate) pump: EntityUid,
    pub(crate) vessel: EntityUid,
    pub(crate) mixing: CellKey,
    pub(crate) pump_inlet: CellKey,
}

pub(crate) fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

fn decode(node: &Node) -> Option<Vector2i> {
    let [x, y] = node.as_seq()? else { return None };
    Some(Vector2i::new(
        x.as_str()?.parse().ok()?,
        y.as_str()?.parse().ok()?,
    ))
}

fn east(left: Vector2i, right: Vector2i) -> bool {
    left.x.checked_add(1) == Some(right.x) && left.y == right.y
}

fn layout(world: &World, grid: EntityUid, engineer: EntityUid) -> Result<[Vector2i; 6], String> {
    let site = world
        .resource::<Prototypes>()
        .and_then(|data| data.set.get(KIND, PRESET))
        .ok_or("The active package has no authored gas pipeline")?;
    let mut positions = [Vector2i::new(0, 0); 6];
    for (index, name) in FIELDS.into_iter().enumerate() {
        let point = site
            .field(name)
            .and_then(decode)
            .ok_or_else(|| format!("Invalid gas pipeline position {name}"))?;
        if positions[..index].contains(&point)
            || get_tile(world, grid, point).is_none_or(|tile| tile.is_empty())
            || sample(world, CellKey::new(grid, point)).cell.is_some()
            || entities_on_tile(world, grid, point)
                .into_iter()
                .filter(|&uid| name != "canister" || uid != engineer)
                .any(|uid| {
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
            return Err(format!("Occupied or invalid gas pipeline position {name}"));
        }
        positions[index] = point;
    }
    let [filter, feeder, receiver, mixer, socket, canister] = positions;
    if !east(filter, feeder)
        || !east(feeder, receiver)
        || filter.x != mixer.x
        || mixer.y.checked_add(1) != Some(filter.y)
        || !east(socket, mixer)
        || !east(canister, socket)
    {
        return Err("The authored positions cannot form the isolated pipeline branch".into());
    }
    Ok(positions)
}

fn mount(
    world: &mut World,
    placed: &mut Vec<EntityUid>,
    id: &str,
    grid: EntityUid,
    tile: Vector2i,
    fixed: bool,
) -> Result<EntityUid, String> {
    let entity = world
        .spawn_prototype(id)
        .map_err(|error| error.to_string())?;
    placed.push(entity);
    set_parent_with(world, entity, grid, center(tile), 0.0).map_err(|error| error.to_string())?;
    if fixed {
        anchor(world, entity).map_err(|error| error.to_string())?;
    }
    Ok(entity)
}

fn anchor_at(
    world: &mut World,
    placed: &mut Vec<EntityUid>,
    grid: EntityUid,
    tile: Vector2i,
) -> Result<EntityUid, String> {
    let entity = spawn_at(world, grid, center(tile)).map_err(|error| error.to_string())?;
    placed.push(entity);
    anchor(world, entity).map_err(|error| error.to_string())?;
    Ok(entity)
}

pub(crate) fn install(
    world: &mut World,
    grid: EntityUid,
    engineer: EntityUid,
) -> Result<Site, String> {
    if active_preset(world) != Some(PRESET) {
        return Err("The gas pipeline is limited to the authored Grand preset".into());
    }
    if world
        .get::<Transform>(engineer)
        .and_then(Transform::grid_uid)
        != Some(grid)
    {
        return Err("The pipeline requires an admitted engineer on the authored grid".into());
    }
    let [filter, feeder, receiver, mixer, socket, canister] = layout(world, grid, engineer)?;
    let sources = world.query::<FixedPowerSource>().into_snapshot();
    let [main] = sources.as_slice() else {
        return Err("Expected the mapped Grand power source".into());
    };
    let main = *main;
    let mut placed = Vec::new();
    let mut seeded = Vec::new();
    let result = (|| {
        let device = mount(world, &mut placed, "GrandGasScrubber", grid, filter, true)?;
        let waste = mount(world, &mut placed, "GrandGasWaste", grid, receiver, true)?;
        let power = mount(
            world,
            &mut placed,
            "GrandGasScrubberFeed",
            grid,
            feeder,
            true,
        )?;
        let chamber = mount(
            world,
            &mut placed,
            "GrandFilterMixChamber",
            grid,
            mixer,
            true,
        )?;
        let coupler = mount(world, &mut placed, "GrandReturnVent", grid, socket, true)?;
        let pump = mount(
            world,
            &mut placed,
            "GrandCanisterFillPump",
            grid,
            socket,
            true,
        )?;
        let vessel = mount(
            world,
            &mut placed,
            "GrandPortableGasCanister",
            grid,
            canister,
            false,
        )?;
        let inventory =
            GasVessel::empty(world, 2500.0, VESSEL_LIMIT).map_err(|error| error.to_string())?;
        world
            .add_component(vessel, inventory)
            .map_err(|error| error.to_string())?;
        let second_feed = anchor_at(world, &mut placed, grid, feeder)?;
        let [inlet, outlet, witness, mixing, pump_inlet] =
            [filter, receiver, feeder, mixer, socket].map(|tile| CellKey::new(grid, tile));
        for (cell, gases) in [
            (inlet, &[(TRACER, 1.0), ("Oxygen", 3.0)][..]),
            (outlet, &[]),
            (witness, &[("Nitrogen", 1.0)]),
            (mixing, &[]),
            (pump_inlet, &[]),
        ] {
            let mixture = GasMixture::try_from_moles(gases.iter().copied())
                .map_err(|error| error.to_string())?;
            set_cell(world, cell, CellSeed::new(2500.0, 290.0, mixture))
                .map_err(|error| error.to_string())?;
            seeded.push(cell);
        }
        world
            .get_mut::<FixedPowerSource>(power)
            .ok_or("The pipeline feeder has no supply")?
            .available = 8;
        let mut cable = |tile, sides: &[Side]| -> Result<EntityUid, String> {
            let entity = anchor_at(world, &mut placed, grid, tile)?;
            world
                .add_component(
                    entity,
                    PowerCable {
                        layer: VoltageLayer::High,
                        intact: true,
                        connections: sides.iter().copied().collect(),
                    },
                )
                .map_err(|error| error.to_string())?;
            Ok(entity)
        };
        let switch_cable = cable(filter, &[Side::East, Side::South])?;
        cable(feeder, &[Side::West])?;
        cable(mixer, &[Side::North, Side::West])?;
        cable(socket, &[Side::East])?;
        if !GasScrubber::install_filter(
            world,
            SelectiveGasTransfer {
                device,
                waste,
                inlet,
                outlet,
                substance: TRACER.into(),
                limit_quanta: PORTION,
            },
            power,
        ) || !install_gas_mixer(
            world,
            GasMixerTransfer {
                mixer: chamber,
                feeds: [
                    GasMixerFeed {
                        owner: waste,
                        cell: outlet,
                        take_quanta: PORTION,
                    },
                    GasMixerFeed {
                        owner: second_feed,
                        cell: witness,
                        take_quanta: PORTION,
                    },
                ],
                outlet: mixing,
                outlet_limit_milli_kpa: 3000,
            },
            power,
        ) || !install_return_vent(
            world,
            BulkGasTransfer {
                supply: chamber,
                vent: coupler,
                inlet: mixing,
                outlet: pump_inlet,
                limit_quanta: 2 * PORTION,
                outlet_limit_milli_kpa: 3000,
            },
            power,
        ) || !install_gas_pump(
            world,
            VesselFillTransfer {
                pump,
                inlet: pump_inlet,
                vessel,
                limit_quanta: FILL_BATCH,
            },
            power,
        ) {
            return Err("Unable to bind the authored gas pipeline".into());
        }
        Ok(Site {
            room: Filter {
                device,
                waste,
                feeder: power,
                main,
                switch_cable,
                inlet,
                outlet,
                witness,
            },
            mixer: chamber,
            coupler,
            pump,
            vessel,
            mixing,
            pump_inlet,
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
