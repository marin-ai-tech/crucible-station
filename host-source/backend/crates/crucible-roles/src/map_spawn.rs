//! Map markers read by extensions before choosing an admission policy.

use crucible_ecs::{Component, World};
use crucible_ext::{ComponentData, ComponentSpec, FieldError, RegisterContext};
use crucible_map::{LoadedMap, Transform};
use crucible_proto::FieldType;

use crate::{RoleHub, RoleSpawnPoint, SpawnKind};

/// Kind recorded in the map marker's `spawn_type` field.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum SpawnPointKind {
    /// The map did not select a kind.
    #[default]
    Unset,
    /// Job spawn at round start.
    Job,
    /// Late join spawn.
    LateJoin,
}

/// A map's spawn marker prior to binding it to a role hub.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SpawnPoint {
    /// Marker kind.
    pub kind: SpawnPointKind,
    /// Optional job identifier from `job_id`.
    pub job: Option<String>,
}
impl Component for SpawnPoint {}

/// Binds file-owned markers to a role hub during round preparation.
/// A job marker for the fallback role can be used by any role.
pub fn bind_map_role_spawns(
    world: &mut World,
    map: &LoadedMap,
    hub: RoleHub,
    fallback_role: &str,
) -> Result<(), String> {
    bind_role_spawns(world, map, hub, |marker| {
        marker.job.clone().filter(|role| role != fallback_role)
    })
}

/// Binds file-owned markers when every start position accepts any eligible job.
pub fn bind_unrestricted_map_role_spawns(
    world: &mut World,
    map: &LoadedMap,
    hub: RoleHub,
) -> Result<(), String> {
    bind_role_spawns(world, map, hub, |_| None)
}

fn bind_role_spawns(
    world: &mut World,
    map: &LoadedMap,
    hub: RoleHub,
    job: impl Fn(&SpawnPoint) -> Option<String>,
) -> Result<(), String> {
    let mut points = Vec::new();
    for (_, uid) in map.entities.iter() {
        let Some(marker) = world.get::<SpawnPoint>(uid) else {
            continue;
        };
        if world.get::<Transform>(uid).and_then(Transform::map_uid) != Some(map.map_uid) {
            continue;
        }
        let (kind, role) = match marker.kind {
            SpawnPointKind::Unset => continue,
            SpawnPointKind::Job => (SpawnKind::RoundStart, job(marker)),
            SpawnPointKind::LateJoin => (SpawnKind::LateJoin, None),
        };
        points.push((uid, kind, role));
    }
    for required in [SpawnKind::RoundStart, SpawnKind::LateJoin] {
        if !points.iter().any(|(_, kind, _)| *kind == required) {
            return Err(format!(
                "map role hub {} lacks {required:?} markers",
                hub.key()
            ));
        }
    }
    if world.has::<RoleHub>(map.map_uid)
        || points
            .iter()
            .any(|(uid, _, _)| world.has::<RoleSpawnPoint>(*uid))
    {
        return Err(format!("map role hub {} is already bound", hub.key()));
    }
    let key = hub.key().to_owned();
    world
        .add_component(map.map_uid, hub)
        .map_err(|error| error.to_string())?;
    points.sort_by_key(|(uid, _, _)| *uid);
    for (uid, kind, role) in points {
        world
            .add_component(uid, RoleSpawnPoint::new(&key, kind, role))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

/// Registers the map format used by authored job and late join markers.
pub fn register_map_spawn_points(ctx: &mut RegisterContext<'_>) {
    ctx.component(
        ComponentSpec::<SpawnPoint>::new("SpawnPoint")
            .field("spawn_type", FieldType::String)
            .field("job_id", FieldType::String)
            .from_prototype(read_spawn_point),
    );
}

fn read_spawn_point(d: &ComponentData<'_>) -> Result<SpawnPoint, FieldError> {
    let kind = match d.string("spawn_type")?.as_deref() {
        None | Some("Unset") => SpawnPointKind::Unset,
        Some("Job") => SpawnPointKind::Job,
        Some("LateJoin") => SpawnPointKind::LateJoin,
        Some(other) => {
            return Err(FieldError {
                component: d.component().to_owned(),
                field: "spawn_type".to_owned(),
                pos: d.get("spawn_type").map(|n| n.pos),
                message: format!("unfamiliar spawn point kind «{other}» (Unset, Job, LateJoin)"),
            });
        }
    };
    Ok(SpawnPoint {
        kind,
        job: d.string("job_id")?,
    })
}
