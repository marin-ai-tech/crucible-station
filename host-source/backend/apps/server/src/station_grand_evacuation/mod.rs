//! Evacuation shuttle loaded from the installed, signed Grand package.

use super::station_device_input::{Origin, device_use_tick_is_current};
use super::station_grand_freight::dock;
use super::station_grand_zombie;
use crucible_interaction::INTERACTION_FEEDBACK;
use crucible_players::Players;
use crucible_replication::{EventTarget, NeutralValue, send_network_event};

include!("shared.rs");

pub(super) fn supports_preset(preset: &str) -> bool {
    preset == PRESET || station_grand_zombie::supports_preset(preset)
}

pub(super) fn missing_prototype(prototypes: &crucible_proto::PrototypeSet) -> Option<&'static str> {
    prototypes
        .get(crucible_ext::ENTITY_KIND, GANGWAY)
        .is_none()
        .then_some(GANGWAY)
}

pub(super) fn reject_recall(world: &mut World, actor: EntityUid, hub: EntityUid) -> bool {
    if !recall_is_unavailable(world, hub) {
        return false;
    }
    if let Some(user) = world
        .resource::<Players>()
        .and_then(|players| players.user_of(actor))
        .cloned()
    {
        send_network_event(
            world,
            EventTarget::Player(user),
            INTERACTION_FEEDBACK,
            NeutralValue::str("The evacuation shuttle is committed."),
        );
    }
    true
}

pub(super) fn install(
    world: &mut World,
    hub: EntityUid,
    station: EntityUid,
    round: u32,
    source: &str,
) -> Result<(), String> {
    let parsed =
        ParsedMap::parse_with_source(SHUTTLE_MAP, source).map_err(|error| error.to_string())?;
    let body_gate = crucible_rounds::active_preset(world)
        .is_some_and(station_grand_zombie::supports_preset)
        .then_some(station_grand_zombie::survivor as fn(&World, EntityUid) -> bool);
    install_with_map(world, hub, station, round, &parsed, body_gate)
}
