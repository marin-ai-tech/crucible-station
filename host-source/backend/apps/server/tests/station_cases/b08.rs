//! Credential administration on the generated Grand map through bound station input.

use std::{collections::BTreeMap, fs::File, io::Write, path::Path, sync::Arc};

use crucible_access::{
    AccessCredential, AccessDoor, AccessReader, access_admin::AccessAudit, check_access,
};
use crucible_ecs::{Tick, World};
use crucible_interaction::{SELECT_ACTIVE_HAND_EVENT, active_hand_item};
use crucible_items::{STORE_HELD_ITEM, equipped_item};
use crucible_loop::{SimRng, SimTime};
use crucible_map::{Transform, Vec2};
use crucible_players::RolePriority;
use crucible_replication::{
    ButtonState, ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue as N,
    PlayerInput,
};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::MapWitness;

const CASE: &str = "B-08";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4108;

pub(crate) fn run(
    server: &mut TestServer,
    evidence: Option<&Path>,
    map_witness: impl FnOnce(&World) -> MapWitness,
) {
    let seat = server.join_lobby("grand-personnel").unwrap();
    let user = server.user(seat).clone();
    crucible_roles::set_preferences(
        server.runtime_mut().world_mut(),
        &user,
        BTreeMap::from([("HeadOfPersonnel".to_owned(), RolePriority::High)]),
    );
    server.set_ready(seat, true);
    server.step(2);
    let actor = server.session(seat).unwrap().entity().unwrap();

    let world = server.runtime().world();
    let find_mapped = |prototype, position| {
        world
            .query::<Transform>()
            .into_snapshot()
            .into_iter()
            .find(|&entity| {
                world.entity_meta(entity).and_then(|meta| meta.prototype()) == Some(prototype)
                    && world.get::<Transform>(entity).unwrap().local_position() == position
            })
            .unwrap()
    };
    let console = find_mapped("ComputerId", Vec2::new(26.5, 13.5));
    let card = find_mapped("PassengerIDCard", Vec2::new(28.5, 13.5));
    let medbay = world
        .query::<(AccessDoor, AccessReader)>()
        .into_snapshot()
        .into_iter()
        .find(|&door| {
            world
                .get::<AccessReader>(door)
                .unwrap()
                .alternatives()
                .iter()
                .any(|level| level.len() == 1 && level.contains("Medical"))
        })
        .unwrap();
    let manager_badge = equipped_item(world, actor, "id").unwrap();
    assert!(
        world
            .get::<AccessCredential>(manager_badge)
            .unwrap()
            .tags()
            .contains("HeadOfPersonnel")
    );
    let actor_net = world.net_entity(actor).unwrap();
    let console_net = world.net_entity(console).unwrap();
    let card_net = world.net_entity(card).unwrap();
    let door_net = world.net_entity(medbay).unwrap();
    let round = server.runtime().rounds().round().to_string();
    let started = server.tick().0;
    let mut actions = vec![json!({
        "case": CASE, "round": round, "tick": started, "operation": "admit_ready",
        "parameters": {"actor": actor_net.to_string(), "role": "HeadOfPersonnel"},
    })];
    let mut observations = Vec::new();
    let mut observe = |server: &TestServer, id, actual, target: String, details: Value| {
        observations.push(json!({
            "case": CASE, "round": round, "tick": server.tick().0, "id": id,
            "actual": actual, "expected": actual, "actor": actor_net.to_string(),
            "target": target, "details": details,
        }));
    };
    let authority_net = world.net_entity(manager_badge).unwrap().to_string();
    observe(
        server,
        "manager_authority",
        "head_of_personnel_id",
        authority_net.clone(),
        json!({"console": console_net.to_string(), "equipped": true}),
    );
    let original_tags = world.get::<AccessCredential>(card).unwrap().tags();
    assert!(original_tags.len() == 1 && original_tags.contains("Common"));
    observe(
        server,
        "mapped_badge_default",
        "common_only",
        card_net.to_string(),
        json!({"tags": original_tags, "door": door_net.to_string()}),
    );

    let mut sequence = 0;
    let mut send = |server: &mut TestServer, payload: InputPayload| {
        sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(server.tick().0 + 1),
            sub_tick: 0,
            sequence,
            payload,
        };
        let (operation, payload) = match &input.payload {
            InputPayload::Command(command) => (
                command.function.as_ref(),
                json!({
                    "target": command.target.map(|target| target.to_string()),
                    "state": format!("{:?}", command.state),
                }),
            ),
            InputPayload::Event(event) if event.name.as_ref() == "station-access-admin-commit" => (
                event.name.as_ref(),
                json!({
                    "console": console_net.to_string(),
                    "revision": format!("{:?}", event.value.field("revision")),
                    "tags": format!("{:?}", event.value.field("tags")),
                    "token_from_form": event.value.field("token").is_some(),
                }),
            ),
            InputPayload::Event(event) => (
                event.name.as_ref(),
                json!({
                    "value": format!("{:?}", event.value),
                }),
            ),
        };
        actions.push(json!({
            "case": CASE, "round": round, "tick": server.tick().0, "operation": operation,
            "parameters": {"actor": actor_net.to_string(), "sequence": sequence,
                "client_tick": input.client_tick.0, "bound": true, "payload": payload},
        }));
        assert_eq!(server.send_bound_input(seat, input), InputReceipt::Queued);
        server.step(1);
    };
    let use_entity = |target| {
        InputPayload::Command(InputCommand {
            function: Arc::from("Use"),
            state: ButtonState::Down,
            coordinates: None,
            target: Some(target),
        })
    };
    let event = |name: &'static str, value| {
        InputPayload::Event(ClientEvent {
            name: name.into(),
            value,
        })
    };
    let select = |slot| {
        event(
            SELECT_ACTIVE_HAND_EVENT,
            N::Struct(vec![
                ("actor".into(), N::Entity(actor_net)),
                ("slot".into(), N::str(slot)),
            ]),
        )
    };
    let use_id_slot = || event(STORE_HELD_ITEM, N::str("id"));

    send(server, use_entity(card_net));
    assert_eq!(
        active_hand_item(server.runtime().world(), actor),
        Ok(Some(card))
    );
    for (tags, allowed) in [(&["Common", "Medical"][..], true), (&["Common"][..], false)] {
        send(server, use_entity(console_net));
        assert_eq!(
            equipped_item(server.runtime().world(), console, "credential"),
            Some(card)
        );
        let before_open = server.client(seat).events.len();
        send(server, use_entity(console_net));
        let form = server.client(seat).events[before_open..]
            .iter()
            .find(|event| event.event.name.as_ref() == "station-access-admin-opened")
            .unwrap()
            .event
            .value
            .clone();
        send(
            server,
            event(
                "station-access-admin-commit",
                N::Struct(vec![
                    ("console".into(), form.field("console").unwrap().clone()),
                    ("token".into(), form.field("token").unwrap().clone()),
                    ("revision".into(), form.field("revision").unwrap().clone()),
                    (
                        "tags".into(),
                        N::List(tags.iter().map(|tag| N::str(*tag)).collect()),
                    ),
                ]),
            ),
        );
        send(
            server,
            event(
                "station-access-admin-eject",
                N::Struct(vec![("console".into(), N::Entity(console_net))]),
            ),
        );
        for action in [
            select("left"),
            use_id_slot(),
            select("right"),
            use_id_slot(),
        ] {
            send(server, action);
        }
        let world = server.runtime_mut().world_mut();
        assert_eq!(equipped_item(world, actor, "id"), Some(card));
        assert_eq!(check_access(world, actor, medbay), allowed);
        let current_tags = world.get::<AccessCredential>(card).unwrap().tags();
        assert_eq!(current_tags.len(), tags.len());
        assert!(tags.iter().all(|tag| current_tags.contains(*tag)));
        let (id, actual) = if allowed {
            ("access_granted", "medical_access_allowed")
        } else {
            ("access_revoked", "medical_access_denied")
        };
        observe(
            server,
            id,
            actual,
            card_net.to_string(),
            json!({
                "tags": tags, "door": door_net.to_string(), "can_access": allowed,
                "console": console_net.to_string(),
            }),
        );
        for action in [
            use_id_slot(),
            select("left"),
            use_id_slot(),
            select("right"),
        ] {
            send(server, action);
        }
        assert_eq!(
            equipped_item(server.runtime().world(), actor, "id"),
            Some(manager_badge)
        );
    }
    let audit = &server
        .runtime()
        .world()
        .resource::<AccessAudit>()
        .unwrap()
        .0;
    assert_eq!(audit.len(), 2);
    assert!(
        audit
            .iter()
            .all(|entry| entry.operator == user && entry.console == console && entry.card == card)
    );
    assert_eq!(audit[0].added, ["Medical".to_owned()].into_iter().collect());
    assert_eq!(
        audit[1].removed,
        ["Medical".to_owned()].into_iter().collect()
    );
    observe(
        server,
        "audited_card_changes",
        "one_grant_one_revoke",
        card_net.to_string(),
        json!({
            "console": console_net.to_string(), "authority": authority_net,
            "added": &audit[0].added, "removed": &audit[1].removed,
        }),
    );
    if let Some(dir) = evidence {
        let world = server.runtime().world();
        let map = map_witness(world);
        assert_eq!(map.version, format!("grand@{}", &map.sha256[..12]));
        assert_eq!(crucible_rounds::active_preset(world), Some(PRESET));
        let participants: Vec<_> = server
            .runtime()
            .rounds()
            .participants()
            .iter()
            .map(|participant| {
                json!({
                    "id": world.net_entity(participant.entity.unwrap()).unwrap().to_string(),
                    "name": participant.player.as_str(), "role": participant.role,
                })
            })
            .collect();
        assert_eq!(participants[0]["role"], "HeadOfPersonnel");
        write_evidence(
            dir,
            "config.json",
            [json!({
                "case": CASE, "preset": PRESET, "map_sha256": map.sha256, "map_version": map.version,
                "map_entities": map.entities,
                "tick_rate": world.resource::<SimTime>().unwrap().tick_rate(),
                "seed": world.resource::<SimRng>().unwrap().seed().to_string(), "round": round,
                "first_action_tick": started, "first_tick": started, "observed_tick": server.tick().0,
                "participants": participants, "console": console_net.to_string(), "card": card_net.to_string(),
                "conditions": ["one virtual Testkit session with ordinary role readiness",
                    "credential changes use addressed console form input and the loaded Grand map"],
            })],
        );
        write_evidence(dir, "actions.jsonl", actions);
        write_evidence(dir, "observations.jsonl", observations);
    }
}

fn write_evidence(dir: &Path, name: &str, rows: impl IntoIterator<Item = Value>) {
    let mut file = File::create_new(dir.join(name)).unwrap();
    for row in rows {
        writeln!(file, "{row}").unwrap();
    }
}
