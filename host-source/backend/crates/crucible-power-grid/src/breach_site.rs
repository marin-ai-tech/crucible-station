//! A scheduled physical breach and finite, power-gated compartment recovery site.

use std::collections::BTreeSet;

use crucible_damage::{DamageAmount, DamageOutcome, DamageSpecifier, apply_damage};
use crucible_ecs::{Component, EntityUid, NetEntity, System, SystemInit, Tick, World};
use crucible_environment::{
    BulkGasTransfer, CellKey, QUANTA_PER_UNIT,
    grid_impact::launch_fragment,
    pressure_site::{SitePrototypes, air, install_site},
    pressure_window::frame_cells,
    remove_cell, sample, set_cell,
};
use crucible_ext::{ComponentSpec, Prototypes, RegisterContext, SpawnExt};
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundRestartCleanup};
use crucible_map::{
    TileDefinitions, Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile,
    set_parent_with, spawn_at,
};
use crucible_physics::{
    Fixture, Polygon, Shape, Vec2 as PhysicsVec,
    ecs::{Fixtures, StartSensorCollide},
};
use crucible_proto::{FieldDef, FieldType, KindDef, Node};
use crucible_rounds::{RoundRuleInvoked, active_preset};

use crate::{
    FixedPowerSource, PowerCable, Side, VoltageLayer, vent_control::install_return_vent_for_round,
};

const KIND: &str = "pressureBreachSite";

#[derive(Clone, Copy)]
pub struct BreachPolicy {
    pub preset: &'static str,
    pub event: &'static str,
    pub rule: &'static str,
    pub fragment: &'static str,
    pub pane: &'static str,
    pub frame: &'static str,
    pub glass: &'static str,
    pub vent: &'static str,
    pub reservoir: &'static str,
    pub floor: &'static str,
    pub impact_marker: &'static str,
}

pub const IMPACT: &str = "d21-impact";
const TRIAL_LAYER: u32 = 1 << 30;
pub const WARNING: u32 = 8;
pub const FLIGHT: u32 = 24;

#[derive(Default)]
struct ImpactPane;

impl Component for ImpactPane {}

#[derive(Clone, Copy, Debug)]
pub enum Flight {
    Waiting,
    Warned(Tick),
    Flying {
        fragment: EntityUid,
        expires: Tick,
    },
    Hit {
        fragment: EntityUid,
        network_id: NetEntity,
        tick: Tick,
        damage: DamageAmount,
    },
    Miss,
}

#[derive(Clone, Copy)]
pub struct Site {
    policy: BreachPolicy,
    pub round: u32,
    pub map: EntityUid,
    pub grid: EntityUid,
    pub frame: EntityUid,
    pub pane: EntityUid,
    pub glass: EntityUid,
    pub vent: EntityUid,
    pub feeder: EntityUid,
    pub cells: [CellKey; 3],
    launch: Vector2i,
    pub warning_tick: Option<Tick>,
    pub flight: Flight,
}

fn center(tile: Vector2i) -> Vec2 {
    Vec2::new(tile.x as f32 + 0.5, tile.y as f32 + 0.5)
}

fn owned_fixture(world: &World, entity: EntityUid, site: Site) -> bool {
    !world.terminating_or_deleted(entity)
        && world.get::<Transform>(entity).is_some_and(|pose| {
            pose.grid_uid() == Some(site.grid) && pose.map_uid() == Some(site.map)
        })
}

fn current(world: &World) -> Option<Site> {
    let site = *world.resource::<Site>()?;
    let phase = world.resource::<CurrentRoundPhase>()?;
    (active_preset(world) == Some(site.policy.preset)
        && phase.round == site.round
        && phase.phase == RoundPhase::InRound
        && owned_fixture(world, site.frame, site)
        && frame_cells(world, site.frame) == Some([site.cells[0], site.cells[1]]))
    .then_some(site)
}

fn forecast(world: &mut World, event: &RoundRuleInvoked) {
    let Some(site) = current(world) else { return };
    if event.event != site.policy.event
        || event.round != site.round
        || event.tick != world.current_tick()
        || event.ordinal != 0
        || !matches!(site.flight, Flight::Waiting)
        || !owned_fixture(world, site.pane, site)
        || world.terminating_or_deleted(event.entity)
        || world
            .entity_meta(event.entity)
            .and_then(|meta| meta.prototype())
            != Some(site.policy.rule)
    {
        return;
    }
    let Some(at) = event.tick.0.checked_add(WARNING).map(Tick) else {
        return;
    };
    let state = world.resource_mut::<Site>().unwrap();
    state.warning_tick = Some(event.tick);
    state.flight = Flight::Warned(at);
}

fn impact(world: &mut World, pane: EntityUid, event: &StartSensorCollide) {
    let Some(site) = current(world) else { return };
    let Flight::Flying { fragment, expires } = site.flight else {
        return;
    };
    let tick = world.current_tick();
    if pane != site.pane
        || event.our_entity != pane
        || event.other_entity != fragment
        || tick >= expires
        || !owned_fixture(world, pane, site)
        || !owned_fixture(world, fragment, site)
        || !world
            .get::<Transform>(pane)
            .is_some_and(Transform::anchored)
        || world
            .get::<Fixtures>(pane)
            .and_then(|items| items.id(event.our_fixture))
            != Some(IMPACT)
        || world
            .get::<Fixtures>(fragment)
            .and_then(|items| items.id(event.other_fixture))
            != Some("trial")
    {
        return;
    }
    let Some(network_id) = world.net_entity(fragment) else {
        return;
    };
    world.resource_mut::<Site>().unwrap().flight = Flight::Miss;
    let mut impact = DamageSpecifier::default();
    impact.set(
        "Blunt",
        DamageAmount::from_decimal("20").expect("authored impact damage"),
    );
    if let Ok(DamageOutcome::Changed(change)) = apply_damage(world, pane, impact) {
        world.resource_mut::<Site>().unwrap().flight = Flight::Hit {
            fragment,
            network_id,
            tick,
            damage: change.total(),
        };
    }
    world.queue_delete(fragment);
}

struct BreachSystem;

impl System for BreachSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundRuleInvoked, _>(|world, event| forecast(world, event));
        init.subscribe::<ImpactPane, StartSensorCollide, _>(|world, entity, event| {
            impact(world, entity, event)
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Site>()
                .is_some_and(|site| site.round == event.round)
            {
                let site = world.remove_resource::<Site>().unwrap();
                if let Flight::Flying { fragment, .. } = site.flight {
                    world.queue_delete(fragment);
                }
                for cell in site.cells {
                    let _ = remove_cell(world, cell);
                }
            }
        });
    }

    fn update(&mut self, world: &mut World, _: f32) {
        let Some(site) = world.resource::<Site>().copied() else {
            return;
        };
        let now = world.current_tick();
        match site.flight {
            Flight::Warned(at) if now >= at => {
                let next = if current(world).is_some() && owned_fixture(world, site.pane, site) {
                    now.0.checked_add(FLIGHT).and_then(|expires| {
                        launch_fragment(world, site.policy.fragment, site.grid, site.launch).map(
                            |fragment| Flight::Flying {
                                fragment,
                                expires: Tick(expires),
                            },
                        )
                    })
                } else {
                    None
                };
                world.resource_mut::<Site>().unwrap().flight = next.unwrap_or(Flight::Miss);
            }
            Flight::Flying { fragment, expires }
                if now >= expires
                    || current(world).is_none()
                    || !owned_fixture(world, site.pane, site) =>
            {
                world.resource_mut::<Site>().unwrap().flight = Flight::Miss;
                world.queue_delete(fragment);
            }
            _ => {}
        }
    }
}

pub fn register(ctx: &mut RegisterContext<'_>, policy: BreachPolicy) {
    let coordinate = || FieldType::List(Box::new(FieldType::Int));
    let fields = ["roomCell", "buffer", "supply", "glass", "feeder", "launch"]
        .into_iter()
        .map(|name| FieldDef::new(name, coordinate()))
        .chain(std::iter::once(FieldDef::new(
            "feederTurns",
            FieldType::List(Box::new(coordinate())),
        )))
        .collect();
    ctx.prototype_kind(KindDef::plain(KIND, fields))
        .component(ComponentSpec::<ImpactPane>::new(policy.impact_marker).from_default())
        .system(BreachSystem);
}

fn decode_cell(node: &Node) -> Option<Vector2i> {
    let [x, y] = node.as_seq()? else {
        return None;
    };
    Some(Vector2i::new(
        x.as_str()?.parse().ok()?,
        y.as_str()?.parse().ok()?,
    ))
}

/// Installs the authored site before the host admits players to the selected map.
pub fn install(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    round: u32,
    policy: BreachPolicy,
) -> Result<(), String> {
    if active_preset(world) != Some(policy.preset) || world.resource::<Site>().is_some() {
        return Err(format!(
            "{} already has a site or is not active",
            policy.preset
        ));
    }
    let invalid = || format!("invalid pressure-breach layout for {}", policy.preset);
    let authored = world
        .resource::<Prototypes>()
        .and_then(|protos| protos.set.get(KIND, policy.preset))
        .ok_or_else(invalid)?;
    let position = |name| {
        authored
            .field(name)
            .and_then(decode_cell)
            .ok_or_else(invalid)
    };
    let (room, buffer, supply) = (
        position("roomCell")?,
        position("buffer")?,
        position("supply")?,
    );
    let (glass, feeder, launch) = (position("glass")?, position("feeder")?, position("launch")?);
    let mut circuit = vec![feeder];
    for point in authored
        .field("feederTurns")
        .and_then(Node::as_seq)
        .ok_or_else(invalid)?
    {
        circuit.push(decode_cell(point).ok_or_else(invalid)?);
    }
    if circuit.len() < 2
        || circuit.last() != Some(&room)
        || circuit
            .iter()
            .map(|p| (p.x, p.y))
            .collect::<BTreeSet<_>>()
            .len()
            != circuit.len()
        || circuit.windows(2).any(|pair| {
            let x = pair[0].x.abs_diff(pair[1].x);
            let y = pair[0].y.abs_diff(pair[1].y);
            !matches!((x, y), (0, 1) | (1, 0))
        })
    {
        return Err(invalid());
    }
    let cells = [room, buffer, supply].map(|point| CellKey::new(grid, point));
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id(policy.floor))
        .ok_or("pressure-breach steel floor")?;
    for point in [room, buffer, supply, glass, launch]
        .into_iter()
        .chain(circuit.iter().copied())
    {
        if get_tile(world, grid, point).is_none_or(|floor| floor.type_id != steel)
            || !entities_on_tile(world, grid, point).is_empty()
        {
            return Err(format!("pressure-breach occupied deck tile {point:?}"));
        }
    }
    if cells
        .into_iter()
        .any(|cell| sample(world, cell).cell.is_some())
    {
        return Err("pressure-breach atmosphere cells already exist".into());
    }
    let mut entities = Vec::new();
    let mut installed_cells = Vec::new();
    let result = (|| {
        let [frame, pane, glass] = install_site(
            world,
            grid,
            [room, buffer, glass],
            [air(16.0, 60.0)?, air(2.0, 6.0)?],
            0,
            SitePrototypes {
                frame: policy.frame,
                pane: policy.pane,
                glass: policy.glass,
                floor: policy.floor,
            },
        )?;
        entities.extend([frame, pane, glass]);
        installed_cells.extend([cells[0], cells[1]]);
        let sensor = Fixture::new(Shape::Polygon(Polygon::rect(
            PhysicsVec::new(-0.22, -0.32),
            PhysicsVec::new(-0.12, 0.32),
        )))
        .with_collision(TRIAL_LAYER, TRIAL_LAYER)
        .sensor();
        world
            .get_mut::<Fixtures>(pane)
            .ok_or("pressure-breach base pane fixture")?
            .fixtures
            .push((IMPACT.into(), sensor));
        world.dirty::<Fixtures>(pane);
        world
            .add_component(pane, ImpactPane)
            .map_err(|error| error.to_string())?;
        let source = world
            .spawn_prototype(policy.reservoir)
            .map_err(|error| error.to_string())?;
        entities.push(source);
        set_parent_with(world, source, grid, center(supply), 0.0)
            .map_err(|error| error.to_string())?;
        anchor(world, source).map_err(|error| error.to_string())?;
        set_cell(world, cells[2], air(12.0, 44.0)?).map_err(|error| error.to_string())?;
        installed_cells.push(cells[2]);
        let vent = world
            .spawn_prototype(policy.vent)
            .map_err(|error| error.to_string())?;
        entities.push(vent);
        set_parent_with(world, vent, grid, center(room) - Vec2::new(0.3, 0.25), 0.0)
            .map_err(|error| error.to_string())?;
        anchor(world, vent).map_err(|error| error.to_string())?;
        let feeder = spawn_at(world, grid, center(feeder)).map_err(|error| error.to_string())?;
        entities.push(feeder);
        anchor(world, feeder).map_err(|error| error.to_string())?;
        world
            .add_component(
                feeder,
                FixedPowerSource {
                    layer: VoltageLayer::High,
                    available: 2,
                },
            )
            .map_err(|error| error.to_string())?;
        for (i, &point) in circuit.iter().enumerate() {
            let cable = spawn_at(world, grid, center(point)).map_err(|error| error.to_string())?;
            entities.push(cable);
            anchor(world, cable).map_err(|error| error.to_string())?;
            let connections = [i.checked_sub(1), Some(i + 1)]
                .into_iter()
                .flatten()
                .filter_map(|index| circuit.get(index))
                .map(
                    |neighbor| match (neighbor.x - point.x, neighbor.y - point.y) {
                        (1, 0) => Side::East,
                        (-1, 0) => Side::West,
                        (0, 1) => Side::North,
                        (0, -1) => Side::South,
                        _ => panic!("disconnected pressure-breach feeder route"),
                    },
                )
                .collect();
            world
                .add_component(
                    cable,
                    PowerCable {
                        layer: VoltageLayer::High,
                        intact: true,
                        connections,
                    },
                )
                .map_err(|error| error.to_string())?;
        }
        let transfer = BulkGasTransfer {
            supply: source,
            vent,
            inlet: cells[2],
            outlet: cells[0],
            limit_quanta: 2 * QUANTA_PER_UNIT,
            outlet_limit_milli_kpa: 80_000,
        };
        if !install_return_vent_for_round(world, transfer, feeder, round) {
            return Err("pressure-breach return vent cannot bind its supply and feeder".into());
        }
        let site = Site {
            policy,
            round,
            map,
            grid,
            frame,
            pane,
            glass,
            vent,
            feeder,
            cells,
            launch,
            warning_tick: None,
            flight: Flight::Waiting,
        };
        world.insert_resource(site);
        Ok(())
    })();
    if result.is_err() {
        for cell in installed_cells {
            let _ = remove_cell(world, cell);
        }
        for entity in entities.into_iter().rev() {
            world.delete(entity);
        }
    }
    result
}
