//! Optional stock-client presentation and passive trace for the authored mail scene.

use crucible_ecs::{EntityUid, World};
use crucible_interaction::{Hands, active_hand_item};
use crucible_items::equipped_item;
use crucible_map::{Transform, Vector2i, entities_on_tile};
use crucible_players::{Players, SessionStatus};
use crucible_replication::{
    ButtonState, InputCommandReceived, PresentationName, PrototypeOverride,
};
use crucible_roles::{AdmissionContext, character_info};

use super::super::{Site, bound_owner, on_grid, worn_card};
use super::GrandParcelReceipt;

const ENV: &str = "CRUCIBLE_STATION_GRAND_MAIL_NATIVE_FIXTURE";

pub(in super::super) fn enabled() -> bool {
    std::env::var(ENV).as_deref() == Ok("1")
}

pub(super) fn present(
    world: &mut World,
    teleporter: EntityUid,
    parcel: EntityUid,
    payload: EntityUid,
) -> Result<(), String> {
    for (entity, prototype, name) in [
        (
            teleporter,
            "CargoMailTeleporter",
            "Grand inbound mail teleporter",
        ),
        (parcel, "WrappedParcel", "ID-locked Grand mail parcel"),
        (payload, "Paper", "Grand dispatch packet"),
    ] {
        world
            .add_component(entity, PrototypeOverride(Some(prototype.into())))
            .map_err(|error| error.to_string())?;
        world
            .add_component(entity, PresentationName(name.into()))
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

fn network_id(world: &World, entity: Option<EntityUid>) -> String {
    entity
        .and_then(|entity| world.net_entity(entity))
        .map_or_else(|| "-".into(), |id| id.to_string())
}

pub(super) fn observe_receipt(world: &World, site: Site, receipt: GrandParcelReceipt, phase: &str) {
    if !site.native_witness {
        return;
    }
    tracing::info!(
        target: "ext_station", phase, round=site.round, tick=world.current_tick().0,
        teleporter=%network_id(world, Some(site.teleporter)), map=%network_id(world, Some(site.map)),
        grid=%network_id(world, Some(site.grid)), due=receipt.expected_arrival.map_or(0, |tick| tick.0),
        parcel=%network_id(world, Some(receipt.parcel)), parcel_identity=receipt.parcel_identity,
        payload=%network_id(world, Some(receipt.payload)), payload_identity=receipt.payload_identity,
        recipient=%network_id(world, receipt.recipient), issued_id=%network_id(world, receipt.id_card),
        "G44_PARCEL"
    );
    if phase == "arrival" {
        for cell in [Vector2i::new(11, 56), Vector2i::new(16, 56)] {
            for entity in entities_on_tile(world, site.grid, cell) {
                if world.entity_meta(entity).and_then(|meta| meta.prototype())
                    == Some("Poweredlight")
                {
                    tracing::info!(target: "ext_station", round=site.round, tick=world.current_tick().0,
                        grid=%network_id(world, Some(site.grid)), lamp=%network_id(world, Some(entity)),
                        x=cell.x, y=cell.y, "G44_CARGO_LAMP");
                }
            }
        }
    }
}

pub(in super::super) fn observe_input(
    world: &World,
    site: Site,
    actor: EntityUid,
    input: &InputCommandReceived,
) {
    if !site.native_witness
        || input.state != ButtonState::Down
        || !matches!(
            input.function.as_ref(),
            "Use" | "Drop" | "ActivateItemInHand"
        )
        || !on_grid(world, actor, site)
    {
        return;
    }
    let Some(user) = input
        .origin
        .and_then(|origin| bound_owner(world, actor, origin))
    else {
        return;
    };
    tracing::info!(
        target: "ext_station", round=site.round, tick=world.current_tick().0, %user,
        actor=%network_id(world, Some(actor)), function=%input.function,
        target_entity=%input.target.map_or_else(|| "-".into(), |target| target.to_string()),
        held=%network_id(world, active_hand_item(world, actor).ok().flatten()),
        worn_id=%network_id(world, worn_card(world, actor).map(|(card, _)| card)),
        "G44_BOUND_INPUT"
    );
}

pub(super) fn observe_actors(world: &World, site: Site, receipt: GrandParcelReceipt) {
    if !site.native_witness || !world.current_tick().0.is_multiple_of(15) {
        return;
    }
    let Some(players) = world.resource::<Players>() else {
        return;
    };
    for session in players.sessions() {
        let Some(actor) = session
            .entity()
            .filter(|actor| on_grid(world, *actor, site))
        else {
            continue;
        };
        if session.status() != SessionStatus::InGame {
            continue;
        }
        let context = AdmissionContext {
            user: session.user().clone(),
            connection: session.connection(),
            round: site.round,
        };
        let Ok(info) = character_info(world, &context, actor) else {
            continue;
        };
        let Some(role @ ("CargoTechnician" | "Quartermaster")) = info.job.as_deref() else {
            continue;
        };
        let Some(pose) = world.get::<Transform>(actor) else {
            continue;
        };
        let position = pose.local_position();
        let has_packet = world.get::<Hands>(actor).is_some_and(|hands| {
            hands
                .slots()
                .iter()
                .any(|slot| equipped_item(world, actor, slot) == Some(receipt.payload))
        });
        tracing::info!(
            target: "ext_station", round=site.round, tick=world.current_tick().0,
            user=%session.user(), name=session.name(), role,
            actor=%network_id(world, Some(actor)), grid=%network_id(world, Some(site.grid)),
            x=position.x, y=position.y, teleports=pose.teleport_count(),
            held=%network_id(world, active_hand_item(world, actor).ok().flatten()),
            worn_id=%network_id(world, worn_card(world, actor).map(|(card, _)| card)),
            has_packet, "G44_CREW"
        );
    }
}
