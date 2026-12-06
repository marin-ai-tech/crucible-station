use crucible_ecs::{EntityUid, World};
use crucible_loop::{Participant, SpawnPolicy};
use crucible_map::Transform;
use crucible_players::NetUserId;
use crucible_roles::{RoleHub, admit_batch, round_start_requests};

use crate::map_role_layout;

/// Admits ready players through the role hub prepared from the selected map.
pub struct MapRoleSpawn;

impl SpawnPolicy for MapRoleSpawn {
    fn spawn_prepared(
        &mut self,
        world: &mut World,
        ready: &[(NetUserId, String)],
    ) -> Option<Vec<Participant>> {
        let layout = map_role_layout(world)?;
        let mut hubs = world
            .query::<RoleHub>()
            .into_snapshot()
            .into_iter()
            .filter(|&uid| {
                !world.terminating_or_deleted(uid)
                    && world.get::<Transform>(uid).and_then(Transform::map_uid) == Some(uid)
                    && world
                        .get::<RoleHub>(uid)
                        .is_some_and(|hub| hub.key() == layout.hub)
            });
        let hub = hubs.next()?;
        if hubs.next().is_some() {
            return None;
        }
        let requests = round_start_requests(world, hub, ready, &layout.fallback);
        let users: Vec<_> = requests
            .iter()
            .map(|request| request.context.user.clone())
            .collect();
        Some(
            users
                .into_iter()
                .zip(admit_batch(world, requests))
                .filter_map(|(player, result)| {
                    let admission = result.ok()?;
                    Some(Participant {
                        player,
                        role: admission.public_role?,
                        entity: Some(admission.body),
                    })
                })
                .collect(),
        )
    }

    fn spawn(&mut self, _: &mut World, _: &NetUserId, _: &str) -> Option<EntityUid> {
        None
    }
}
