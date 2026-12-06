//! Records panel and HUD projected only to the current authorized officer.

use crucible_ecs::{Component, ComponentRegistry, NetEntity, NetworkPolicy};
use crucible_ext::ComponentSpec;
use crucible_map::{MapGrid, to_local};
use crucible_physics::BodyType;
use crucible_physics::ecs::{Fixtures, Physics};
use crucible_replication::{FieldSelection, ReplicatedComponents, ReplicationError, StateContext};

use super::*;

pub(super) const COMPONENT: &str = "StationSecurityRecordsView";
const HUD_RANGE: f32 = 5.0;

#[derive(PartialEq, Eq)]
struct Row {
    record: u64,
    actor: NetEntity,
    name: String,
    status: Status,
    revision: u64,
}

#[derive(PartialEq, Eq)]
struct Panel {
    token: u64,
    terminal: NetEntity,
    rows: Vec<Row>,
}

#[derive(PartialEq, Eq)]
struct Marker {
    actor: NetEntity,
    revision: u64,
}

#[derive(PartialEq, Eq)]
struct SecurityView {
    officer: Officer,
    panel: Option<Panel>,
    markers: Vec<Marker>,
}

impl Component for SecurityView {}

fn projected(
    world: &World,
    site: Site,
    actor: EntityUid,
    records: &Records,
) -> Option<SecurityView> {
    let officer = observer(world, site, actor)?;
    let panel = live_window(world, site, actor).and_then(|window| {
        Some(Panel {
            token: window.token,
            terminal: world.net_entity(site.terminal)?,
            rows: window
                .rows
                .iter()
                .filter_map(|record| {
                    let row = records.entries.get(record)?;
                    let (actor, name) = subject(world, site, row.mind)?;
                    Some(Row {
                        record: *record,
                        actor: world.net_entity(actor)?,
                        name: name.to_owned(),
                        status: row.status,
                        revision: row.revision,
                    })
                })
                .collect(),
        })
    });
    let markers = records
        .entries
        .values()
        .filter(|row| row.status == Status::Wanted)
        .filter_map(|row| {
            let (target, _) = subject(world, site, row.mind)?;
            visible(world, site, actor, target).then_some(Marker {
                actor: world.net_entity(target)?,
                revision: row.revision,
            })
        })
        .collect::<Vec<_>>();
    (panel.is_some() || !markers.is_empty()).then_some(SecurityView {
        officer,
        panel,
        markers,
    })
}

pub(super) fn refresh(world: &mut World) {
    let Some(records) = world.resource::<Records>() else {
        return;
    };
    if records.observers.is_empty()
        && records.windows.is_empty()
        && records
            .entries
            .values()
            .all(|record| record.status == Status::Clear)
    {
        return;
    }
    let Some(site) = current(world) else {
        remove_views(world);
        return;
    };
    let Some(players) = world.resource::<Players>() else {
        remove_views(world);
        return;
    };
    let projected: BTreeMap<_, _> = players
        .sessions()
        .filter_map(|session| {
            let actor = session.entity()?;
            Some((actor, projected(world, site, actor, records)?))
        })
        .collect();
    let revoked: Vec<_> = records
        .observers
        .iter()
        .filter(|actor| !projected.contains_key(actor))
        .copied()
        .collect();
    let expired: Vec<_> = records
        .windows
        .keys()
        .filter(|&&actor| live_window(world, site, actor).is_none())
        .copied()
        .collect();
    let mut active = BTreeSet::new();
    for (actor, projection) in projected {
        if let Some(view) = world.get_mut::<SecurityView>(actor) {
            if *view != projection {
                *view = projection;
                world.dirty::<SecurityView>(actor);
            }
            active.insert(actor);
        } else if world.add_component(actor, projection).is_ok() {
            active.insert(actor);
        }
    }
    for actor in revoked {
        world.remove_component::<SecurityView>(actor);
    }
    let records = world
        .resource_mut::<Records>()
        .expect("records still installed");
    records.observers = active;
    for actor in expired {
        records.windows.remove(&actor);
    }
}

fn remove_views(world: &mut World) {
    let Some(records) = world.resource_mut::<Records>() else {
        return;
    };
    records.windows.clear();
    for actor in std::mem::take(&mut records.observers) {
        world.remove_component::<SecurityView>(actor);
    }
}

pub(super) fn cleanup(world: &mut World) {
    remove_views(world);
    world.remove_resource::<Records>();
}

fn visible(world: &World, site: Site, actor: EntityUid, target: EntityUid) -> bool {
    actor != target
        && check_reach(world, interaction(actor, target, HUD_RANGE)).is_ok()
        && clear_path(world, site, actor, target)
}

pub(super) fn clear_path(world: &World, site: Site, actor: EntityUid, target: EntityUid) -> bool {
    let local = |entity| {
        let pose = world.get::<Transform>(entity)?;
        to_local(world, site.grid, pose.world_position())
    };
    let (Some(from), Some(to)) = (local(actor), local(target)) else {
        return false;
    };
    let start = MapGrid::tile_indices(from);
    let end = MapGrid::tile_indices(to);
    for y in start.y.min(end.y)..=start.y.max(end.y) {
        for x in start.x.min(end.x)..=start.x.max(end.x) {
            let cell = Vector2i::new(x, y);
            if !crosses_tile(from, to, cell) {
                continue;
            }
            if get_tile(world, site.grid, cell).is_none_or(|tile| tile.is_empty()) {
                return false;
            }
            if entities_on_tile(world, site.grid, cell)
                .into_iter()
                .any(|entity| {
                    entity != actor
                        && entity != target
                        && world.get::<Physics>(entity).is_some_and(|body| {
                            body.body_type == BodyType::Static && body.can_collide
                        })
                        && world.get::<Fixtures>(entity).is_some_and(|fixtures| {
                            fixtures.fixtures.iter().any(|(_, fixture)| fixture.hard)
                        })
                })
            {
                return false;
            }
        }
    }
    true
}

/// A hard static fixture on a crossed grid cell blocks the scoped HUD view.
fn crosses_tile(from: Vec2, to: Vec2, cell: Vector2i) -> bool {
    let mut enter: f32 = 0.0;
    let mut exit: f32 = 1.0;
    for (start, finish, min) in [(from.x, to.x, cell.x as f32), (from.y, to.y, cell.y as f32)] {
        let delta = finish - start;
        let max = min + 1.0;
        if delta == 0.0 {
            if !(min..=max).contains(&start) {
                return false;
            }
        } else {
            let a = (min - start) / delta;
            let b = (max - start) / delta;
            enter = enter.max(a.min(b));
            exit = exit.min(a.max(b));
        }
    }
    enter <= exit
}

pub(super) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<SecurityView>::new(COMPONENT).network(NetworkPolicy::OwnerOnly));
}

pub(crate) fn register_replicated(
    states: &mut ReplicatedComponents,
    registry: &ComponentRegistry,
) -> Result<(), ReplicationError> {
    states.register::<SecurityView>(registry, snapshot)
}

fn snapshot(ctx: &StateContext<'_>, state: &SecurityView, _: FieldSelection) -> N {
    let world = ctx.world();
    // The frame is later than gameplay input. Recheck authorization at delivery as well.
    let visible = current(world)
        .filter(|&site| observer(world, site, ctx.uid()) == Some(state.officer))
        .and_then(|site| projected(world, site, ctx.uid(), world.resource::<Records>()?));
    let panel = visible
        .as_ref()
        .and_then(|view| view.panel.as_ref())
        .map_or(N::Null, |panel| {
            let rows = panel.rows.iter().map(|row| {
                N::Struct(vec![
                    ("record".into(), N::UInt(row.record)),
                    ("actor".into(), N::Entity(row.actor)),
                    ("name".into(), N::str(row.name.as_str())),
                    ("status".into(), N::str(row.status.label())),
                    ("revision".into(), N::UInt(row.revision)),
                ])
            });
            N::Struct(vec![
                ("terminal".into(), N::Entity(panel.terminal)),
                ("window".into(), N::UInt(panel.token)),
                ("rows".into(), N::List(rows.collect())),
            ])
        });
    let markers = visible
        .into_iter()
        .flat_map(|view| view.markers)
        .map(|marker| {
            N::Struct(vec![
                ("actor".into(), N::Entity(marker.actor)),
                ("icon".into(), N::str("wanted")),
                ("revision".into(), N::UInt(marker.revision)),
            ])
        });
    N::Struct(vec![
        ("panel".into(), panel),
        ("markers".into(), N::List(markers.collect())),
    ])
}
