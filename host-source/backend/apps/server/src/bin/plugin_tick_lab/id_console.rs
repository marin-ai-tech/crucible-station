use crucible_access::{AccessCredential, access_admin::AccessAudit};
use crucible_ecs::{EntityUid, World};
use crucible_ext::ServerRuntime;
use crucible_interaction::active_hand_item;
use crucible_items::equipped_item;
use crucible_players::{NetUserId, Players};
use crucible_replication::{ClientEvent, InputPayload, NeutralValue as N, OutgoingUpdates};

use super::{queue_bound_payload, queue_bound_use};

pub(crate) fn verify_fixture(runtime: &mut ServerRuntime) -> bool {
    let world = runtime.world();
    if find(world, "LabIdConsoleProbe").is_none() {
        return true;
    }
    verify_credential_administration(runtime).is_some()
}

fn verify_credential_administration(runtime: &mut ServerRuntime) -> Option<()> {
    let operator = NetUserId::new("signed-map-player-1");
    let visitor = NetUserId::new("signed-map-player-2");
    let world = runtime.world();
    let console = find(world, "ComputerId")?;
    let players = world.resource::<Players>()?;
    let actor = players.session(&operator)?.entity()?;
    let card = active_hand_item(world, actor).ok()??;
    has_tags(world, card, &["Common"]).then_some(())?;

    queue_bound_use(runtime, &operator, console, 1)?;
    runtime.run_ticks(2);
    (equipped_item(runtime.world(), console, "credential") == Some(card)
        && active_hand_item(runtime.world(), actor) == Ok(None))
    .then_some(())?;

    queue_bound_use(runtime, &visitor, console, 1)?;
    runtime.run_ticks(2);
    let updates = runtime
        .world_mut()
        .resource_mut::<OutgoingUpdates>()?
        .drain();
    updates
        .iter()
        .any(|update| {
            update.user == visitor
                && update
                    .events
                    .iter()
                    .any(|outgoing| outgoing.event.name.as_ref() == "station-access-admin-rejected")
        })
        .then_some(())?;

    let form = open(runtime, &operator, console, 2)?;
    edit(runtime, &operator, 3, &form, &["Common", "Command"])?;
    has_tags(runtime.world(), card, &["Common"]).then_some(())?;
    edit(runtime, &operator, 4, &form, &["Common", "Medical"])?;
    has_tags(runtime.world(), card, &["Common", "Medical"]).then_some(())?;

    edit(runtime, &operator, 5, &form, &["Common"])?;
    has_tags(runtime.world(), card, &["Common", "Medical"]).then_some(())?;
    let form = open(runtime, &operator, console, 6)?;
    edit(runtime, &operator, 7, &form, &["Common"])?;
    has_tags(runtime.world(), card, &["Common"]).then_some(())?;

    let net = runtime.world().net_entity(console)?;
    send(
        runtime,
        &operator,
        8,
        "station-access-admin-eject",
        N::Struct(vec![("console".into(), N::Entity(net))]),
    )?;
    runtime.run_ticks(2);
    let world = runtime.world();
    let audit = &world.resource::<AccessAudit>()?.0;
    (active_hand_item(world, actor) == Ok(Some(card))
        && equipped_item(world, console, "credential").is_none()
        && audit.len() == 2
        && audit.iter().all(|entry| {
            entry.operator == operator && entry.console == console && entry.card == card
        })
        && audit[0].added.iter().map(String::as_str).eq(["Medical"])
        && audit[0].removed.is_empty()
        && audit[1].added.is_empty()
        && audit[1].removed.iter().map(String::as_str).eq(["Medical"]))
    .then_some(())
}

fn open(runtime: &mut ServerRuntime, user: &NetUserId, console: EntityUid, seq: u32) -> Option<N> {
    queue_bound_use(runtime, user, console, seq)?;
    runtime.run_ticks(2);
    runtime
        .world_mut()
        .resource_mut::<OutgoingUpdates>()?
        .drain()
        .into_iter()
        .filter(|update| &update.user == user)
        .flat_map(|update| update.events)
        .find(|event| event.event.name.as_ref() == "station-access-admin-opened")
        .map(|event| event.event.value.clone())
}

fn edit(
    runtime: &mut ServerRuntime,
    user: &NetUserId,
    seq: u32,
    form: &N,
    tags: &[&str],
) -> Option<()> {
    send(
        runtime,
        user,
        seq,
        "station-access-admin-commit",
        N::Struct(vec![
            ("console".into(), form.field("console")?.clone()),
            ("token".into(), form.field("token")?.clone()),
            ("revision".into(), form.field("revision")?.clone()),
            (
                "tags".into(),
                N::List(tags.iter().map(|tag| N::str(*tag)).collect()),
            ),
        ]),
    )?;
    runtime.run_ticks(2);
    Some(())
}

fn send(
    runtime: &ServerRuntime,
    user: &NetUserId,
    seq: u32,
    name: &'static str,
    value: N,
) -> Option<()> {
    queue_bound_payload(
        runtime,
        user,
        seq,
        InputPayload::Event(ClientEvent {
            name: name.into(),
            value,
        }),
    )
}

fn find(world: &World, prototype: &str) -> Option<EntityUid> {
    world
        .entities()
        .into_iter()
        .find(|&uid| world.entity_meta(uid).and_then(|meta| meta.prototype()) == Some(prototype))
}

fn has_tags(world: &World, card: EntityUid, tags: &[&str]) -> bool {
    world
        .get::<AccessCredential>(card)
        .is_some_and(|credential| {
            credential.tags().len() == tags.len()
                && tags.iter().all(|tag| credential.tags().contains(*tag))
        })
}
