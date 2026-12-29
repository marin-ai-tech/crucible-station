use std::sync::Arc;

use crate::{PowerCable, Side, VoltageLayer, attach_metered_source};
use crucible_ecs::{EntityUid, World};
use crucible_environment::{
    CellKey, CellSeed, GasMixerFeed, GasMixerTransfer, GasMixture, remove_cell, sample, set_cell,
};
use crucible_ext::{ENTITY_KIND, Prototypes, RegisterContext, SpawnExt};
use crucible_map::{
    Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, place, set_parent_with,
};
use crucible_physics::ecs::Fixtures;
use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype};

use super::{Site, Stage};

const KIND: &str = "containedEngineLayout";

fn coordinates() -> FieldType {
    FieldType::List(Box::new(FieldType::Int))
}

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    let entity = || FieldType::Prototype(ENTITY_KIND.into());
    let device = || {
        FieldType::Struct(vec![
            FieldDef::new("prototype", entity()),
            FieldDef::new("cell", coordinates()),
        ])
    };
    let mut fields = [
        "accelerator",
        "westEmitter",
        "eastEmitter",
        "chamber",
        "leftCollector",
        "rightCollector",
        "fuelFeed",
        "coolantFeed",
        "storage",
        "lamp",
    ]
    .into_iter()
    .map(|name| FieldDef::new(name, device()))
    .collect::<Vec<_>>();
    for name in ["field", "pulse", "core"] {
        fields.push(FieldDef::new(name, entity()));
    }
    for name in ["fuelGas", "coolantGas"] {
        fields.push(FieldDef::new(name, FieldType::String));
    }
    ctx.prototype_kind(KindDef::plain(KIND, fields));
}

struct Device<'a> {
    kind: &'a str,
    cell: Vector2i,
}

fn positioned<'a>(p: &'a Prototype, name: &str) -> Result<Device<'a>, String> {
    let invalid = || {
        format!(
            "{} requires a prototype and two coordinates for {name}",
            p.id
        )
    };
    let node = p.field(name).ok_or_else(invalid)?;
    let [x, y] = node
        .get("cell")
        .and_then(Node::as_seq)
        .ok_or_else(invalid)?
    else {
        return Err(invalid());
    };
    let coordinate = |n: &Node| {
        n.as_str()
            .and_then(|value| value.parse::<i32>().ok())
            .ok_or_else(invalid)
    };
    let kind = node
        .get("prototype")
        .and_then(Node::as_str)
        .ok_or_else(invalid)?;
    Ok(Device {
        kind,
        cell: Vector2i::new(coordinate(x)?, coordinate(y)?),
    })
}

fn definition(p: &Prototype, name: &str) -> Result<Arc<str>, String> {
    p.field(name)
        .and_then(Node::as_str)
        .map(Arc::from)
        .ok_or_else(|| format!("{} lacks {name}", p.id))
}

#[derive(Clone, Copy, Debug)]
pub struct Mount {
    pub entity: EntityUid,
    pub cell: Vector2i,
}

pub fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

fn device(
    world: &mut World,
    owned: &mut Vec<EntityUid>,
    grid: EntityUid,
    Device { kind, cell }: Device<'_>,
) -> Result<Mount, String> {
    if get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
        || entities_on_tile(world, grid, cell)
            .into_iter()
            .any(|entity| world.has::<Fixtures>(entity))
    {
        return Err(format!(
            "contained engine requires a clear deck at {cell:?}"
        ));
    }
    let entity = world
        .spawn_prototype(kind)
        .map_err(|error| error.to_string())?;
    owned.push(entity);
    if world.has::<Transform>(entity) {
        set_parent_with(world, entity, grid, center(cell), 0.0)
            .map_err(|error| error.to_string())?;
    } else {
        place(world, entity, Some(grid), center(cell), 0.0).map_err(|error| error.to_string())?;
    }
    anchor(world, entity).map_err(|error| error.to_string())?;
    Ok(Mount { entity, cell })
}

fn cable(
    world: &mut World,
    owned: &mut Vec<EntityUid>,
    grid: EntityUid,
    layer: VoltageLayer,
    cell: Vector2i,
    sides: impl IntoIterator<Item = Side>,
) -> Result<EntityUid, String> {
    if get_tile(world, grid, cell).is_none_or(|tile| tile.is_empty())
        || entities_on_tile(world, grid, cell)
            .into_iter()
            .any(|entity| {
                world
                    .get::<PowerCable>(entity)
                    .is_some_and(|cable| cable.layer == layer)
            })
    {
        return Err(format!(
            "contained engine expects a distinct {layer:?} cable terminal at {cell:?}"
        ));
    }
    let entity = world.spawn();
    owned.push(entity);
    place(world, entity, Some(grid), center(cell), 0.0).map_err(|error| error.to_string())?;
    crucible_map::anchor(world, entity).map_err(|error| error.to_string())?;
    world
        .add_component(
            entity,
            PowerCable {
                layer,
                connections: sides.into_iter().collect(),
                intact: true,
            },
        )
        .map_err(|error| error.to_string())?;
    Ok(entity)
}

fn closed_cell(
    world: &mut World,
    owned: &mut Vec<CellKey>,
    key: CellKey,
    mixture: GasMixture,
) -> Result<(), String> {
    if sample(world, key).cell.is_some() {
        return Err(format!(
            "contained engine gas cell {key:?} is already installed"
        ));
    }
    set_cell(world, key, CellSeed::new(2500.0, 295.0, mixture))
        .map_err(|error| error.to_string())?;
    owned.push(key);
    Ok(())
}

/// Installs the optional site defined by the selected preset. Ordinary rounds have no site.
pub fn install(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    round: u32,
    preset: &str,
) -> Result<(), String> {
    if world.resource::<Site>().is_some() {
        return Err("contained engine site is already installed".into());
    }
    let prototype = world
        .resource::<Prototypes>()
        .and_then(|prototypes| prototypes.set.get(KIND, preset))
        .cloned()
        .ok_or_else(|| format!("no contained engine layout for {preset}"))?;
    let p = &*prototype;
    let field_prototype = definition(p, "field")?;
    let pulse_prototype = definition(p, "pulse")?;
    let core_prototype = definition(p, "core")?;
    let fuel_gas = definition(p, "fuelGas")?;
    let coolant_gas = definition(p, "coolantGas")?;
    let mut owned = Vec::new();
    let mut gas = Vec::new();
    let result = (|| {
        let mut mount = |name| device(world, &mut owned, grid, positioned(p, name)?);
        let accelerator = mount("accelerator")?;
        let emitters = [mount("westEmitter")?, mount("eastEmitter")?];
        let chamber = mount("chamber")?;
        let collectors = [mount("leftCollector")?, mount("rightCollector")?];
        let fuel_feed = mount("fuelFeed")?;
        let coolant_feed = mount("coolantFeed")?;
        let bank = mount("storage")?;
        let lamp = mount("lamp")?;

        // The two straight runs cross only at the storage device, on separate layers.
        let bridge_y = chamber
            .cell
            .y
            .checked_add(1)
            .ok_or("engine chamber outside the grid")?;
        let bridge_x = bank
            .cell
            .x
            .checked_add(1)
            .ok_or("engine bank outside the grid")?;
        let hv_cells = [
            collectors[0].cell,
            chamber.cell,
            Vector2i::new(chamber.cell.x, bridge_y),
            collectors[1].cell,
            bank.cell,
        ];
        let mv_cells = [bank.cell, Vector2i::new(bridge_x, bank.cell.y), lamp.cell];
        if hv_cells
            .windows(2)
            .any(|pair| pair[0].x != pair[1].x || pair[0].y.checked_add(1) != Some(pair[1].y))
            || mv_cells
                .windows(2)
                .any(|pair| pair[0].y != pair[1].y || pair[0].x.checked_add(1) != Some(pair[1].x))
        {
            return Err("contained engine storage terminals must form two contiguous runs".into());
        }
        let mut hv = Vec::new();
        for (index, cell) in hv_cells.into_iter().enumerate() {
            let sides = [
                (index > 0).then_some(Side::South),
                (index + 1 < hv_cells.len()).then_some(Side::North),
            ];
            hv.push(cable(
                world,
                &mut owned,
                grid,
                VoltageLayer::High,
                cell,
                sides.into_iter().flatten(),
            )?);
        }
        for (index, cell) in mv_cells.into_iter().enumerate() {
            let sides = [
                (index > 0).then_some(Side::West),
                (index + 1 < mv_cells.len()).then_some(Side::East),
            ];
            cable(
                world,
                &mut owned,
                grid,
                VoltageLayer::Medium,
                cell,
                sides.into_iter().flatten(),
            )?;
        }
        if !attach_metered_source(world, collectors[0].entity, hv[0])
            || !attach_metered_source(world, collectors[1].entity, hv[3])
        {
            return Err("contained engine collector is missing its exact outlet".into());
        }

        let key = |cell| CellKey::new(grid, cell);
        let mixture =
            |gas| GasMixture::try_from_moles([(gas, 18.0)]).map_err(|error| error.to_string());
        closed_cell(world, &mut gas, key(fuel_feed.cell), mixture(&fuel_gas)?)?;
        closed_cell(
            world,
            &mut gas,
            key(coolant_feed.cell),
            mixture(&coolant_gas)?,
        )?;
        for source in [accelerator, collectors[0], collectors[1]] {
            closed_cell(world, &mut gas, key(source.cell), GasMixture::default())?;
        }
        let mix = |source: Mount| GasMixerTransfer {
            mixer: source.entity,
            feeds: [
                GasMixerFeed {
                    owner: fuel_feed.entity,
                    cell: key(fuel_feed.cell),
                    take_quanta: super::BATCH,
                },
                GasMixerFeed {
                    owner: coolant_feed.entity,
                    cell: key(coolant_feed.cell),
                    take_quanta: super::BATCH,
                },
            ],
            outlet: key(source.cell),
            outlet_limit_milli_kpa: 100_000,
        };
        let feeds = [mix(accelerator), mix(collectors[0]), mix(collectors[1])];
        if feeds.iter().any(|feed| !feed.is_configured(world)) {
            return Err("contained engine could not bind its physical gas cells".into());
        }
        Ok(Site {
            preset: preset.into(),
            fuel_gas,
            coolant_gas,
            field_prototype,
            pulse_prototype,
            core_prototype,
            map,
            grid,
            round,
            accelerator,
            emitters,
            chamber,
            collectors,
            bank,
            lamp,
            feeds,
            switches: [false; 2],
            stage: Stage::Idle,
            field: None,
            processed_balance: None,
            charged_batches: [0; 2],
            doses: 0,
            launched_at: None,
            formed_at: None,
            level: 1,
            mass: 0,
            field_milli: 0,
            emitter_base: [None; 2],
            bank_caps: None,
        })
    })();
    match result {
        Ok(site) => {
            world.insert_resource(site);
            Ok(())
        }
        Err(error) => {
            for cell in gas {
                let _ = remove_cell(world, cell);
            }
            for entity in owned.into_iter().rev() {
                world.delete(entity);
            }
            Err(error)
        }
    }
}
