//! The installed Crucible Ring rounds share the original arena rules.

use crucible_loop::SpawnPolicy;
use sha2::{Digest, Sha256};

include!("../../../../extensions/ext-station/src/deathmatch.rs");

const ARENA_SOURCE: &[u8] = include_bytes!("../../../../extensions/ext-station/src/deathmatch.rs");

mod case;
pub(crate) use case::{SEED, run};

pub(super) fn prepare_signed(
    world: &mut World,
    preparation: &RoundPreparation,
    layout: &[u8],
) -> Result<(EntityUid, [u8; 32], usize), String> {
    if layout != ARENA_SOURCE {
        return Err("signed Crucible Ring layout does not match the host recipe".into());
    }
    let root = prepare_arena(world, preparation)?;
    Ok((root, Sha256::digest(layout).into(), world.entities().len()))
}

pub(super) struct ArenaSpawn;

impl SpawnPolicy for ArenaSpawn {
    fn spawn_prepared(
        &mut self,
        world: &mut World,
        _: &[(NetUserId, String)],
    ) -> Option<Vec<Participant>> {
        Some(initial_participants(world))
    }

    fn spawn(&mut self, _: &mut World, _: &NetUserId, _: &str) -> Option<EntityUid> {
        None
    }
}

pub(super) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    [
        (crucible_roles::ROLE_SLOT_SET_KIND, SLOT_SET),
        (crucible_ext::ENTITY_KIND, "Wrench"),
        (crucible_ext::ENTITY_KIND, "WallSolid"),
    ]
    .into_iter()
    .find_map(|(kind, id)| prototypes.get(kind, id).is_none().then_some(id))
}

pub(super) fn allows_weapon(world: &World, actor: EntityUid, weapon: EntityUid) -> bool {
    scoped_arena(world, RoundPhase::InRound).is_some_and(|arena| {
        arena.for_body(actor).is_some()
            && world.entity_meta(weapon).and_then(|meta| meta.prototype()) == Some("Wrench")
    })
}
