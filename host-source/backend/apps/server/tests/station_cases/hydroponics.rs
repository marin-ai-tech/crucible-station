//! Canonical Grand growing and seed extraction shared by both Station hosts.

use super::map_witness::MapWitness;
use super::station_grand_hydroponics::{
    CropVariant, FEED, FRUIT, GROWTH_TICKS, Garden, GardenItem, OUTPUT, PRISM_CHARGE,
    PRISM_CHARGE_CELL, Plot, SEED, STARTER_SEED_CELL, Tray, WATER, is_loose_grid_item,
    output_position,
};
use crucible_access::AccessCredential;
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::active_hand_item;
use crucible_items::{Item, Stack, equipped_item};
use crucible_loop::{RoundPhase, SimRng, SimTime};
use crucible_map::{Transform, Vec2, Vector2i, entities_on_tile};
use crucible_physics::ecs::{MOVE_DOWN, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_substances::Solution;
use crucible_testkit::TestServer;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path, sync::Arc};

#[path = "hydroponics_prism.rs"]
mod crop_variant;
#[path = "hydroponics_evidence.rs"]
mod evidence;

pub(crate) use crop_variant::run_prism;

const CASE: &str = "F-35";
pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const ROUND_SEED: u64 = 4035;

struct GardenRun {
    case: &'static str,
    round: String,
    actor: String,
    role: String,
    seed: u64,
    tick_rate: u32,
    map: MapWitness,
    actions: Vec<Value>,
    observations: Vec<Value>,
}

struct BotanistRound<'a> {
    server: &'a mut TestServer,
    seat: usize,
    actor: EntityUid,
    sequence: u32,
    evidence: GardenRun,
}

impl<'a> BotanistRound<'a> {
    fn new(
        server: &'a mut TestServer,
        case: &'static str,
        verify_map: &mut impl FnMut(&World) -> MapWitness,
    ) -> Self {
        let seat = server.join_lobby("f35-botanist").unwrap();
        let user = server.user(seat).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([("Botanist".to_owned(), RolePriority::High)]),
        );
        let requested_tick = server.tick().0;
        server.set_ready(seat, true);
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        let actor = server.session(seat).unwrap().entity().unwrap();
        let runtime = server.runtime();
        assert_eq!(runtime.rounds().phase(), RoundPhase::InRound);
        let participant = &runtime.rounds().participants()[0];
        assert_eq!(participant.role, "Botanist");
        assert_eq!(participant.player, *server.user(seat));
        assert_eq!(participant.entity, Some(actor));
        let world = runtime.world();
        let round = runtime.rounds().round().to_string();
        let actor_net = world.net_entity(actor).unwrap().to_string();
        let map = verify_map(world);
        assert!(map.entities > 0);
        let ready = json!({
            "case": case, "round": round, "tick": requested_tick, "operation": "ready_and_start",
            "parameters": {"actor": actor_net, "role": participant.role}
        });
        let evidence = GardenRun {
            case,
            round,
            actor: actor_net,
            role: participant.role.clone(),
            seed: world.resource::<SimRng>().unwrap().seed(),
            tick_rate: world.resource::<SimTime>().unwrap().tick_rate(),
            map,
            actions: vec![ready],
            observations: Vec::new(),
        };
        let result = Self {
            server,
            seat,
            actor,
            sequence: 0,
            evidence,
        };
        assert_eq!(result.position(), Vec2::new(92.5, 55.5));
        result
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn verify_reloaded_map(&self, verify_map: &mut impl FnMut(&World) -> MapWitness) {
        let reloaded = verify_map(self.world());
        assert_eq!(reloaded.sha256, self.evidence.map.sha256);
        assert_eq!(reloaded.version, self.evidence.map.version);
        assert_eq!(reloaded.entities, self.evidence.map.entities);
    }

    fn garden(&self) -> Garden {
        *self.world().resource::<Garden>().unwrap()
    }

    fn position(&self) -> Vec2 {
        self.world()
            .get::<Transform>(self.actor)
            .unwrap()
            .local_position()
    }

    fn plot(&self) -> Option<Plot> {
        self.world().get::<Tray>(self.garden().tray).unwrap().plot
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn action(&mut self, operation: &str, parameters: Value) {
        self.evidence.actions.push(json!({
            "case": self.evidence.case, "round": self.evidence.round, "tick": self.server.tick().0,
            "operation": operation, "parameters": parameters
        }));
    }

    fn observe(&mut self, id: &str, outcome: &str, target: EntityUid, details: Value) {
        let target = self.net(target);
        self.evidence.observations.push(json!({
            "case": self.evidence.case, "round": self.evidence.round, "tick": self.server.tick().0,
            "id": id, "actor": self.evidence.actor, "target": target,
            "expected": outcome, "actual": outcome, "details": details
        }));
    }

    fn advance_ticks(&mut self, ticks: u32) {
        self.action("advance_game_ticks", json!({"ticks": ticks}));
        self.server.step(ticks);
    }

    fn hand(&self) -> Option<EntityUid> {
        active_hand_item(self.world(), self.actor).unwrap()
    }

    fn ground_item(&self, prototype: &str, cell: Vector2i) -> EntityUid {
        let grid = self.garden().grid;
        entities_on_tile(self.world(), grid, cell)
            .into_iter()
            .find(|&uid| {
                is_loose_grid_item(self.world(), grid, uid)
                    && self
                        .world()
                        .entity_meta(uid)
                        .and_then(|meta| meta.prototype())
                        == Some(prototype)
            })
            .unwrap()
    }

    fn output_count(&self) -> usize {
        let grid = self.garden().grid;
        entities_on_tile(self.world(), grid, OUTPUT)
            .into_iter()
            .filter(|&uid| is_loose_grid_item(self.world(), grid, uid))
            .count()
    }

    fn command(&mut self, name: &str, state: ButtonState, target: Option<EntityUid>, bound: bool) {
        self.sequence += 1;
        self.action(
            "player_input",
            json!({
                "actor": self.evidence.actor, "function": name, "state": format!("{state:?}"),
                "bound": bound, "sequence": self.sequence, "target": target.map(|uid| self.net(uid)),
                "client_tick": self.server.tick().0 + 1
            }),
        );
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: Arc::from(name),
                state,
                coordinates: None,
                target: target.map(|uid| self.world().net_entity(uid).unwrap()),
            }),
        };
        let queued = if bound {
            self.server.send_bound_input(self.seat, input)
        } else {
            self.server.send_input(self.seat, input)
        };
        assert_eq!(queued, InputReceipt::Queued);
        self.server.step(1);
    }

    fn use_target(&mut self, target: EntityUid) {
        self.command("Use", ButtonState::Down, Some(target), true);
    }

    fn drop(&mut self) {
        self.command("Drop", ButtonState::Down, None, true);
        assert!(self.hand().is_none());
    }

    fn walk_to(&mut self, direction: &str, reached: impl Fn(Vec2) -> bool) {
        self.command(direction, ButtonState::Down, None, true);
        for _ in 0..120 {
            if reached(self.position()) {
                self.command(direction, ButtonState::Up, None, true);
                return;
            }
            self.server.step(1);
        }
        panic!("Botanist did not reach the hydroponics workspace");
    }
}

fn run_botanist_garden(
    server: &mut TestServer,
    mut verify_map: impl FnMut(&World) -> MapWitness,
) -> GardenRun {
    let mut round = BotanistRound::new(server, CASE, &mut verify_map);
    let garden = round.garden();
    let id = equipped_item(round.world(), round.actor, "id").unwrap();
    let tags = round
        .world()
        .get::<AccessCredential>(id)
        .unwrap()
        .tags()
        .clone();
    assert!(tags.contains("Hydroponics"));
    let spawn = round.position();
    round.observe(
        "authored_botanist_admission",
        "admitted_at_workspace",
        garden.tray,
        json!({
            "role": round.evidence.role, "spawn": [spawn.x, spawn.y],
            "credential": round.net(id), "extractor": round.net(garden.extractor)
        }),
    );
    let starter = round.ground_item(SEED, STARTER_SEED_CELL);
    let starter_net = round.net(starter);
    let seed = round.world().get::<Item>(starter).unwrap().identity();
    round.use_target(starter);
    assert_eq!(round.hand(), Some(starter));

    round.command("Use", ButtonState::Down, Some(garden.tray), false);
    assert!(round.plot().is_none());
    assert_eq!(round.hand(), Some(starter));
    round.observe(
        "unbound_planting",
        "unbound_input_rejected",
        garden.tray,
        json!({
            "seed": seed, "held": round.hand().map(|uid| round.net(uid)),
            "plot_present": round.plot().is_some()
        }),
    );

    round.action("revoke_hydroponics", json!({"credential": round.net(id)}));
    {
        let world = round.server.runtime_mut().world_mut();
        assert!(
            world
                .get_mut::<AccessCredential>(id)
                .unwrap()
                .revoke("Hydroponics")
        );
    }
    round.use_target(garden.tray);
    assert!(round.plot().is_none());
    assert_eq!(round.hand(), Some(starter));
    round.observe(
        "revoked_hydroponics_access",
        "missing_access_rejected",
        garden.tray,
        json!({
            "credential": round.net(id), "held": round.hand().map(|uid| round.net(uid)),
            "plot_present": round.plot().is_some()
        }),
    );
    round.action("restore_hydroponics", json!({"credential": round.net(id)}));
    round
        .server
        .runtime_mut()
        .world_mut()
        .get_mut::<AccessCredential>(id)
        .unwrap()
        .replace_tags(tags);

    round.use_target(garden.tray);
    round.server.step(1);
    assert_eq!(round.plot().unwrap().seed, seed);
    assert!(round.hand().is_none());
    assert!(round.world().terminating_or_deleted(starter));
    round.observe(
        "physical_seed_planted",
        "seed_consumed_plot_created",
        garden.tray,
        json!({"consumed_packet": starter_net, "plot_seed": round.plot().unwrap().seed}),
    );
    round.advance_ticks(GROWTH_TICKS);
    round.use_target(garden.tray);
    assert_eq!(round.output_count(), 0);

    round.walk_to(MOVE_RIGHT, |position| position.x >= 94.25);
    let water = round.ground_item(WATER, Vector2i::new(94, 54));
    round.use_target(water);
    assert_eq!(round.hand(), Some(water));
    round.use_target(garden.tray);
    assert!(round.plot().unwrap().watered);
    assert_eq!(round.world().get::<Stack>(water).unwrap().count(), 3);
    round.use_target(garden.tray);
    let water_remaining = round.world().get::<Stack>(water).unwrap().count();
    assert_eq!(water_remaining, 3);
    round.drop();
    round.advance_ticks(GROWTH_TICKS);
    round.use_target(garden.tray);
    assert_eq!(round.output_count(), 0);
    let plot = round.plot().unwrap();
    assert!(plot.watered && !plot.fed && plot.ready_at.is_none());
    round.observe(
        "watering_without_feed",
        "one_water_charge_no_growth",
        garden.tray,
        json!({
            "cartridge": round.net(water), "remaining": water_remaining,
            "watered": plot.watered, "fed": plot.fed, "ready_tick": plot.ready_at.map(|tick| tick.0)
        }),
    );

    let feed = round.ground_item(FEED, Vector2i::new(95, 54));
    round.use_target(feed);
    assert_eq!(round.hand(), Some(feed));
    round.use_target(garden.tray);
    let ready = round.plot().unwrap().ready_at.unwrap();
    assert!(round.plot().unwrap().fed);
    let feed_remaining = round.world().get::<Stack>(feed).unwrap().count();
    assert_eq!(feed_remaining, 3);
    let feed_tick = round.server.tick().0;
    round.drop();
    round.use_target(garden.tray);
    assert_eq!(round.output_count(), 0);
    assert_eq!(round.plot().unwrap().ready_at, Some(ready));
    assert!(round.server.tick() < ready);
    let remaining = ready.0 - round.server.tick().0;
    round.observe(
        "timed_growth",
        "one_feed_charge_early_harvest_refused",
        garden.tray,
        json!({
            "cartridge": round.net(feed), "remaining": feed_remaining, "feed_tick": feed_tick,
            "ready_tick": ready.0, "early_output_count": round.output_count()
        }),
    );
    round.advance_ticks(remaining);

    round.use_target(feed);
    assert_eq!(round.hand(), Some(feed));
    round.walk_to(MOVE_UP, |position| position.y >= 56.25);
    let available_while_held = output_position(round.world(), garden, None);
    assert!(available_while_held);
    assert_eq!(round.output_count(), 0);
    round.drop();
    assert_eq!(round.ground_item(FEED, OUTPUT), feed);
    let available_after_drop = output_position(round.world(), garden, None);
    assert!(!available_after_drop);
    round.use_target(garden.tray);
    assert_eq!(round.plot().unwrap().ready_at, Some(ready));
    assert_eq!(round.output_count(), 1);
    assert_eq!(round.ground_item(FEED, OUTPUT), feed);
    round.observe(
        "occupied_output",
        "loose_item_blocks_carried_item_does_not",
        garden.tray,
        json!({
            "blocker": round.net(feed), "available_while_held": available_while_held,
            "available_after_drop": available_after_drop,
            "ready_tick": round.plot().unwrap().ready_at.unwrap().0, "output_count": round.output_count()
        }),
    );
    round.use_target(feed);
    assert_eq!(round.hand(), Some(feed));
    round.walk_to(MOVE_DOWN, |position| position.y <= 55.5);
    round.drop();
    assert_eq!(round.output_count(), 0);

    round.use_target(garden.tray);
    let fruit = round.ground_item(FRUIT, OUTPUT);
    let fruit_net = round.net(fruit);
    assert!(round.plot().is_none());
    assert_eq!(round.output_count(), 1);
    assert_eq!(
        round.world().get::<GardenItem>(fruit).unwrap().lineage,
        Some(seed)
    );
    assert_eq!(
        round.world().get::<Solution>(fruit).unwrap().volume().raw(),
        200
    );
    round.use_target(garden.tray);
    assert_eq!(round.ground_item(FRUIT, OUTPUT), fruit);
    assert_eq!(round.output_count(), 1);
    round.observe(
        "ripe_fruit_harvested",
        "one_linked_fruit",
        fruit,
        json!({
            "harvest_cell": [OUTPUT.x, OUTPUT.y], "output_count": round.output_count(),
            "seed_lineage": round.world().get::<GardenItem>(fruit).unwrap().lineage,
            "food_volume": round.world().get::<Solution>(fruit).unwrap().volume().raw()
        }),
    );

    round.use_target(fruit);
    assert_eq!(round.hand(), Some(fruit));
    round.use_target(garden.extractor);
    round.server.step(1);
    assert!(round.hand().is_none());
    assert!(round.world().terminating_or_deleted(fruit));
    let packet = round.ground_item(SEED, OUTPUT);
    assert_eq!(
        round.world().get::<GardenItem>(packet).unwrap().lineage,
        Some(seed)
    );
    let next_seed = round.world().get::<Item>(packet).unwrap().identity();
    assert_ne!(seed, next_seed);
    round.use_target(garden.extractor);
    assert_eq!(round.output_count(), 1);
    assert_eq!(round.ground_item(SEED, OUTPUT), packet);
    let packet_net = round.net(packet);
    round.observe(
        "fruit_extracted_to_seed",
        "fruit_consumed_new_seed",
        packet,
        json!({
            "extractor": round.net(garden.extractor), "consumed_fruit": fruit_net,
            "seed_identity": next_seed, "output_count": round.output_count(),
            "seed_lineage": round.world().get::<GardenItem>(packet).unwrap().lineage
        }),
    );
    round.use_target(packet);
    assert_eq!(round.hand(), Some(packet));
    round.use_target(garden.tray);
    assert_eq!(round.plot().unwrap().seed, next_seed);
    assert!(!round.plot().unwrap().watered);
    assert!(!round.plot().unwrap().fed);
    let plot = round.plot().unwrap();
    round.observe(
        "extracted_seed_replanted",
        "same_packet_identity_replanted",
        garden.tray,
        json!({
            "packet": packet_net, "plot_seed": plot.seed, "watered": plot.watered, "fed": plot.fed
        }),
    );

    // End only the separate restart control, after the ordinary farming loop.
    let old_tray = round.net(garden.tray);
    round.action(
        "request_restart_control",
        json!({"previous_tray": old_tray}),
    );
    round
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("F35 restart control");
    round.server.step(32);
    assert_eq!(round.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(round.world().resource::<Garden>().is_none());
    assert!(!round.world().exists(garden.tray));
    assert!(!round.world().exists(packet));
    round.action("ready_and_restart", json!({"previous_round": garden.round}));
    round.server.set_ready(round.seat, true);
    round.server.runtime_mut().rounds_mut().request_start();
    round.server.step(2);
    round.verify_reloaded_map(&mut verify_map);
    assert_eq!(round.garden().round, garden.round + 1);
    let new_tray = round.garden().tray;
    assert_ne!(new_tray, garden.tray);
    assert!(round.plot().is_none());
    assert_eq!(round.output_count(), 0);
    let new_packet = round.ground_item(SEED, STARTER_SEED_CELL);
    assert_eq!(
        round.world().get::<GardenItem>(new_packet).unwrap().lineage,
        None
    );
    let restarted_actor = round.server.session(round.seat).unwrap().entity().unwrap();
    round.observe(
        "restart_clears_garden",
        "fresh_empty_workspace",
        new_tray,
        json!({
            "previous_tray": old_tray, "new_round": round.garden().round,
            "new_actor": round.net(restarted_actor), "new_starter": round.net(new_packet),
            "plot_present": round.plot().is_some(), "output_count": round.output_count()
        }),
    );
    round.evidence
}

pub(crate) fn run_lumen(
    server: &mut TestServer,
    root: Option<&Path>,
    verify_map: impl FnMut(&World) -> MapWitness,
) {
    let run = run_botanist_garden(server, verify_map);
    if let Some(root) = root {
        evidence::write_case(
            root,
            run,
            &[
                "One virtual player uses normal Ready, Botanist admission and the mapped Hydroponics start",
                "The authored hydroponics workspace is installed on the unchanged Grand map",
                "The ordinary crop route uses water and feed without a Prism treatment",
                "Bound player inputs move the actor and interact with the tray, cartridges and extractor",
                "An unbound input, a temporary worn credential revocation and a loose floor item are denial controls",
                "The operator advances game ticks and ends the round only for the separate restart check",
            ],
        );
    }
}
