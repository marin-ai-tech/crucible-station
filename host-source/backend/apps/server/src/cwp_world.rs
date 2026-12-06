//! `station.world` 1.0 records for CWP peers of the own Station client
//! (`add-station-hands-and-doors`): the state of access-controlled doors and power panels for
//! every viewer and the access tags of the owner's worn ID.
//!
//! Everything is read from the authoritative world when a snapshot is built: `AccessDoor` (open,
//! locked), the powered door state of `StationAirlock` (power, the denial flash), the door service
//! (welded), the `AccessReader` alternatives and, for the viewer's controlled entity, the ordinary
//! worn-ID access check `check_worn_access`. No door rule is evaluated here beyond that check.

use crucible_access::{
    AccessCredential, AccessDoor, AccessReader, PoweredDoor, check_worn_access, door_welded,
};
use crucible_cwp_state::station_world::{CredentialRecord, DoorAccess, DoorRecord, PanelRecord};
use crucible_ecs::{EntityUid, NetEntity, World};
use crucible_interaction::Hands;
use crucible_items::{equipped_item, inventory_slots};

/// The door record of entity `net` for a viewer controlling `viewer`; `None` for other entities.
pub(crate) fn door(world: &World, viewer: Option<EntityUid>, net: u32) -> Option<DoorRecord> {
    let uid = world.entity_by_net(NetEntity::from_raw(net))?;
    let door = world.get::<AccessDoor>(uid)?;
    let powered = world.get::<PoweredDoor>(uid);
    let reader = world.get::<AccessReader>(uid);
    let access: Vec<Vec<String>> = reader
        .map(|reader| {
            reader
                .alternatives()
                .iter()
                .map(|tags| tags.iter().cloned().collect())
                .collect()
        })
        .unwrap_or_default();
    let allowed = match (reader, viewer) {
        (None, _) => DoorAccess::NoReader,
        (Some(_), Some(body)) if check_worn_access(world, body, uid) => DoorAccess::Allowed,
        (Some(_), _) => DoorAccess::Denied,
    };
    Some(DoorRecord {
        open: door.is_open(),
        locked: door.is_locked(),
        welded: door_welded(world, uid),
        powered: powered.is_none_or(PoweredDoor::powered),
        denying: powered.is_some_and(PoweredDoor::denying),
        access,
        allowed,
    })
}

/// The panel record of entity `net`; `None` for other entities.
pub(crate) fn panel(world: &World, net: u32) -> Option<PanelRecord> {
    #[cfg(feature = "builtin-station")]
    {
        let uid = world.entity_by_net(NetEntity::from_raw(net))?;
        let panel = world.get::<ext_station::expanded::StationPowerPanel>(uid)?;
        Some(PanelRecord {
            sector: panel.sector().to_owned(),
            operational: panel.operational(),
        })
    }
    #[cfg(not(feature = "builtin-station"))]
    {
        let _ = (world, net);
        None
    }
}

/// Access tags of every ID worn by `body` outside its hands.
pub(crate) fn credential(world: &World, body: EntityUid) -> CredentialRecord {
    let hands: Vec<String> = world
        .get::<Hands>(body)
        .map(|hands| hands.slots().to_vec())
        .unwrap_or_default();
    let mut tags = Vec::new();
    for slot in inventory_slots(world, body) {
        if hands.iter().any(|hand| hand == slot) {
            continue;
        }
        if let Some(card) =
            equipped_item(world, body, slot).and_then(|item| world.get::<AccessCredential>(item))
        {
            tags.extend(card.tags().iter().cloned());
        }
    }
    CredentialRecord { tags }
}
