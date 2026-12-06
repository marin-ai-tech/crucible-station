use std::{collections::BTreeMap, path::Path};

use crucible_crafting::{CraftingMachine, QUEUE_RECIPE_EVENT};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_interaction::active_hand_item;
use crucible_items::{equipment_location, equipped_item, move_to_slot, unequip};
use crucible_loop::RoundPhase;
use crucible_map::{Transform, entities_on_tile};
use crucible_players::RolePriority;
use crucible_power_grid::{FixedPowerSource, is_load_powered_with_fixed_feeder};
use crucible_replication::{
    ButtonState, ClientEvent, InputCommand, InputPayload, InputReceipt, NeutralValue as N,
    PlayerInput,
};
use crucible_roles::{RoleDocument, set_preferences};
use crucible_testkit::TestServer;
use serde_json::{Value, json};

use super::map_witness::MapWitness;
#[cfg(test)]
use super::station_grand_research::debit;
use super::station_grand_research::{
    COST, Lab, RECIPE, RESEARCH_BUDGET, STEEL_CELL, TECHNOLOGY, current, unlocked,
};

#[path = "i53_evidence.rs"]
mod evidence;
pub(crate) use evidence::SEED;
use evidence::{CASE, Trace};

#[cfg(test)]
pub(crate) fn check_debit(server: &mut TestServer) {
    let mut researcher = Scientist::new(server);
    let lab = *researcher.world().resource::<Lab>().unwrap();
    let wrong_target = researcher.actor();
    assert!(!debit(researcher.world_mut(), wrong_target, 1));
    assert!(!debit(researcher.world_mut(), lab.console, 0));
    assert!(!debit(researcher.world_mut(), lab.console, lab.points + 1));
    assert_eq!(
        researcher.world().resource::<Lab>().unwrap().points,
        lab.points
    );
    assert!(debit(researcher.world_mut(), lab.console, lab.points));
    assert!(!debit(researcher.world_mut(), lab.console, 1));
    assert_eq!(researcher.world().resource::<Lab>().unwrap().points, 0);
}

pub(crate) const PRESET: &str = "StationGrand";
const ROLE: &str = "ResearchDirector";

struct Scientist<'server> {
    server: &'server mut TestServer,
    seat: usize,
    sequence: u32,
    actions: Vec<Value>,
}

impl<'server> Scientist<'server> {
    fn new(server: &'server mut TestServer) -> Self {
        let seat = server.join_lobby("i53-research").unwrap();
        let user = server.user(seat).clone();
        let world = server.runtime_mut().world_mut();
        set_preferences(
            world,
            &user,
            BTreeMap::from([(ROLE.into(), RolePriority::High)]),
        );
        let mut researcher = Self {
            server,
            seat,
            sequence: 0,
            actions: Vec::new(),
        };
        researcher.start_round();
        researcher
    }

    fn start_round(&mut self) {
        self.server.set_ready(self.seat, true);
        self.server.runtime_mut().rounds_mut().request_start();
        self.server.step(2);
        assert_eq!(self.server.runtime().rounds().phase(), RoundPhase::InRound);
        assert_eq!(
            self.world().get::<RoleDocument>(self.card()).unwrap().role,
            ROLE
        );
    }

    fn world(&self) -> &World {
        self.server.runtime().world()
    }

    fn world_mut(&mut self) -> &mut World {
        self.server.runtime_mut().world_mut()
    }

    fn actor(&self) -> EntityUid {
        self.server.session(self.seat).unwrap().entity().unwrap()
    }

    fn card(&self) -> EntityUid {
        equipped_item(self.world(), self.actor(), "id").unwrap()
    }

    fn net(&self, entity: EntityUid) -> String {
        self.world().net_entity(entity).unwrap().to_string()
    }

    fn action(&mut self, operation: &str, details: Value) {
        self.actions.push(json!({
            "case": CASE,
            "round": self.server.runtime().rounds().round().to_string(),
            "tick": self.server.tick().0,
            "operation": operation,
            "details": details,
        }));
    }

    fn send(&mut self, payload: InputPayload) {
        self.sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence,
            payload,
        };
        assert_eq!(
            self.server.send_bound_input(self.seat, input),
            InputReceipt::Queued
        );
        self.server.step(1);
    }

    fn use_on(&mut self, target: EntityUid) {
        let net = self.world().net_entity(target).unwrap();
        self.action(
            "bound_use",
            json!({
                "actor": self.net(self.actor()), "target": net.to_string(),
                "sequence": self.sequence + 1, "client_tick": self.server.tick().0 + 1,
            }),
        );
        self.send(InputPayload::Command(InputCommand {
            function: "Use".into(),
            state: ButtonState::Down,
            coordinates: None,
            target: Some(net),
        }));
    }

    fn queue(&mut self, machine: EntityUid) {
        let actor = self.world().net_entity(self.actor()).unwrap();
        let machine = self.world().net_entity(machine).unwrap();
        let connection = self.server.session(self.seat).unwrap().connection().0;
        let source_tick = u64::from(self.server.tick().0 + 1);
        self.action(
            "bound_queue",
            json!({
                "actor": actor.to_string(), "target": machine.to_string(), "recipe": RECIPE,
                "quantity": 1, "sequence": self.sequence + 1, "client_tick": source_tick,
            }),
        );
        self.send(InputPayload::Event(ClientEvent {
            name: QUEUE_RECIPE_EVENT.into(),
            value: N::Struct(vec![
                ("actor".into(), N::Entity(actor)),
                ("machine".into(), N::Entity(machine)),
                ("connection".into(), N::UInt(connection)),
                ("source_tick".into(), N::UInt(source_tick)),
                ("recipe".into(), N::str(RECIPE)),
                ("quantity".into(), N::UInt(1)),
            ]),
        }));
    }

    fn lab(&self) -> Lab {
        current(self.world()).unwrap()
    }

    fn fabricator(&self) -> &CraftingMachine {
        self.world()
            .get::<CraftingMachine>(self.lab().fabricator)
            .unwrap()
    }

    fn set_feeder(&mut self, available: u64) {
        let feeder = self.lab().feeder;
        self.action(
            "operator_feeder_control",
            json!({"feeder": self.net(feeder), "available": available}),
        );
        self.world_mut()
            .get_mut::<FixedPowerSource>(feeder)
            .unwrap()
            .available = available;
        self.server.step(2);
    }

    fn assert_locked(&self, steel: u32) {
        let machine = self.fabricator();
        assert!(machine.active().is_none());
        assert!(machine.reserved().is_empty());
        assert_eq!(
            machine.available().get("Steel").copied().unwrap_or(0),
            steel
        );
        assert_eq!(self.lab().points, RESEARCH_BUDGET);
        assert!(!unlocked(self.world(), self.lab().fabricator));
    }

    fn locked_state(&self) -> Value {
        let lab = self.lab();
        let machine = self.fabricator();
        json!({
            "points": lab.points,
            "unlocked": unlocked(self.world(), lab.fabricator),
            "available_steel": machine.available().get("Steel").copied().unwrap_or(0),
            "reserved_steel": machine.reserved().get("Steel").copied().unwrap_or(0),
            "active_recipe": machine.active().map(|order| order.recipe()),
        })
    }

    #[cfg(test)]
    fn mail_teleporter(&self) -> EntityUid {
        let world = self.world();
        let matches: Vec<_> = world
            .entities()
            .into_iter()
            .filter(|&uid| {
                world.entity_meta(uid).and_then(|meta| meta.prototype())
                    == Some("CrucibleGrandMailTeleporter")
            })
            .collect();
        let [mail] = matches.as_slice() else {
            panic!("exactly one Grand mail teleporter");
        };
        *mail
    }
}

pub(crate) fn run(
    server: &mut TestServer,
    evidence_root: Option<&Path>,
    mut verify_map: impl FnMut(&World) -> MapWitness,
) {
    let mut researcher = Scientist::new(server);
    let map = verify_map(researcher.world());
    assert!(map.entities > 0);
    let lab = researcher.lab();
    let actor = researcher.actor();
    let card = researcher.card();
    let mut trace = Trace::new(&researcher);
    let console = researcher.net(lab.console);
    let fabricator = researcher.net(lab.fabricator);
    let position = equipment_location(researcher.world(), card)
        .unwrap()
        .clone();
    researcher.action(
        "operator_card_control",
        json!({"card": researcher.net(card), "worn": false}),
    );
    unequip(researcher.world_mut(), card, &position).unwrap();
    researcher.use_on(lab.console);
    researcher.assert_locked(0);
    assert!(equipped_item(researcher.world(), actor, "id").is_none());
    trace.observe(
        &researcher,
        "missing_worn_research_id",
        &console,
        json!({
            "state": researcher.locked_state(), "worn_card": null,
        }),
    );
    researcher.action(
        "operator_card_control",
        json!({"card": researcher.net(card), "worn": true}),
    );
    move_to_slot(researcher.world_mut(), card, None, actor, "id").unwrap();

    assert!(is_load_powered_with_fixed_feeder(
        researcher.world(),
        lab.console,
        lab.feeder
    ));
    researcher.set_feeder(0);
    assert!(!is_load_powered_with_fixed_feeder(
        researcher.world(),
        lab.console,
        lab.feeder
    ));
    researcher.use_on(lab.console);
    researcher.assert_locked(0);
    trace.observe(&researcher, "unpowered_terminal_refuses", &console, json!({
        "state": researcher.locked_state(), "feeder": researcher.net(lab.feeder),
        "powered": is_load_powered_with_fixed_feeder(researcher.world(), lab.console, lab.feeder),
    }));
    researcher.set_feeder(8);

    let steel = entities_on_tile(researcher.world(), lab.grid, STEEL_CELL)
        .into_iter()
        .find(|&uid| {
            researcher
                .world()
                .entity_meta(uid)
                .and_then(|meta| meta.prototype())
                == Some("SheetSteel1")
        })
        .expect("the mapped steel");
    let steel_stack = researcher.net(steel);
    researcher.use_on(steel);
    assert_eq!(active_hand_item(researcher.world(), actor), Ok(Some(steel)));
    researcher.use_on(lab.fabricator);
    assert_eq!(active_hand_item(researcher.world(), actor), Ok(None));
    researcher.use_on(lab.fabricator);
    researcher.queue(lab.fabricator);
    researcher.assert_locked(100);
    trace.observe(
        &researcher,
        "locked_recipe_preserves_steel",
        &fabricator,
        json!({
            "state": researcher.locked_state(), "steel_stack": steel_stack,
        }),
    );

    let points_before = researcher.lab().points;
    researcher.use_on(lab.console);
    assert_eq!(researcher.lab().points, RESEARCH_BUDGET - COST);
    assert!(unlocked(researcher.world(), lab.fabricator));
    assert!(!unlocked(researcher.world(), lab.console));
    trace.observe(&researcher, "research_unlocks_linked_recipe", &console, json!({
        "technology": TECHNOLOGY, "recipe": RECIPE, "machine": fabricator,
        "worn_card": researcher.net(researcher.card()), "points_before": points_before,
        "points_after": researcher.lab().points, "unlocked": unlocked(researcher.world(), lab.fabricator),
        "powered": is_load_powered_with_fixed_feeder(researcher.world(), lab.console, lab.feeder),
    }));
    researcher.use_on(lab.console);
    assert_eq!(researcher.lab().points, RESEARCH_BUDGET - COST);
    trace.observe(&researcher, "repeat_does_not_spend_again", &console, json!({
        "points": researcher.lab().points, "unlocked": unlocked(researcher.world(), lab.fabricator),
    }));

    researcher.queue(lab.fabricator);
    let machine = researcher.fabricator();
    assert_eq!(machine.active().unwrap().recipe(), RECIPE);
    assert_eq!(machine.reserved().get("Steel"), Some(&100));
    let order = machine.active().unwrap();
    let order_id = order.id().raw();
    let (started, completes) = order.timing().unwrap();
    trace.observe(
        &researcher,
        "order_reserves_steel",
        &fabricator,
        json!({
            "recipe": order.recipe(), "quantity": order.quantity(), "order": order_id,
            "start_tick": started.0, "due_tick": completes.0, "steel": machine.reserved()["Steel"],
        }),
    );
    researcher.server.step(32);
    assert!(researcher.fabricator().active().is_none());
    assert!(researcher.fabricator().reserved().is_empty());
    assert!(!researcher.fabricator().available().contains_key("Steel"));
    let products: Vec<_> = researcher
        .world()
        .entities()
        .into_iter()
        .filter(|&uid| {
            researcher
                .world()
                .entity_meta(uid)
                .and_then(|meta| meta.prototype())
                == Some(RECIPE)
        })
        .collect();
    let [product] = products.as_slice() else {
        panic!("exactly one calibration tile");
    };
    assert_eq!(
        researcher
            .world()
            .get::<Transform>(*product)
            .unwrap()
            .grid_uid(),
        Some(lab.grid)
    );
    researcher.use_on(*product);
    assert_eq!(
        active_hand_item(researcher.world(), actor),
        Ok(Some(*product))
    );
    trace.observe(&researcher, "collects_one_calibration_tile", &fabricator, json!({
        "recipe": researcher.world().entity_meta(*product).unwrap().prototype().unwrap(),
        "product": researcher.net(*product), "count": products.len(),
        "held_by": researcher.net(researcher.actor()), "order": order_id,
        "available_steel": researcher.fabricator().available().get("Steel").copied().unwrap_or(0),
        "reserved_steel": researcher.fabricator().reserved().get("Steel").copied().unwrap_or(0),
    }));
    println!(
        "I-53 round {} tick {} lab {:?}, machine {:?}, output {:?}",
        lab.round,
        researcher.server.tick().0,
        researcher.world().net_entity(lab.console),
        researcher.world().net_entity(lab.fabricator),
        researcher.world().net_entity(*product),
    );

    researcher.action("operator_restart_control", json!({"round": lab.round}));
    researcher
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("I-53 restart control");
    researcher.server.step(32);
    assert_eq!(
        researcher.server.runtime().rounds().phase(),
        RoundPhase::Lobby
    );
    assert!(researcher.world().resource::<Lab>().is_none());
    researcher.start_round();
    let restarted = verify_map(researcher.world());
    assert_eq!(map.sha256, restarted.sha256);
    assert_ne!(researcher.lab().round, lab.round);
    assert_ne!(researcher.lab().fabricator, lab.fabricator);
    researcher.assert_locked(0);
    let next = researcher.lab();
    trace.observe(&researcher, "new_round_resets_research", &fabricator, json!({
        "next_round": next.round, "next_console": researcher.net(next.console),
        "next_machine": researcher.net(next.fabricator), "next_actor": researcher.net(researcher.actor()),
        "state": researcher.locked_state(),
    }));
    researcher.use_on(researcher.lab().console);
    assert!(unlocked(researcher.world(), researcher.lab().fabricator));
    if let Some(root) = evidence_root {
        trace.write(root, &researcher.actions, map);
    }
}

#[cfg(test)]
pub(crate) fn check_coexistence(
    server: &mut TestServer,
    verify_map: impl Fn(&World) -> MapWitness,
) {
    let mut shift = Scientist::new(server);
    let mut previous = None;
    for _ in 0..2 {
        assert!(verify_map(shift.world()).entities > 0);
        let lab = shift.lab();
        let mail = shift.mail_teleporter();
        let pose = shift.world().get::<Transform>(mail).unwrap();
        assert!(pose.anchored());
        assert_eq!(pose.grid_uid(), Some(lab.grid));
        assert_ne!(mail, lab.console);
        assert_ne!(mail, lab.fabricator);
        assert!(is_load_powered_with_fixed_feeder(
            shift.world(),
            lab.console,
            lab.feeder
        ));
        shift.assert_locked(0);
        shift.use_on(lab.console);
        assert!(unlocked(shift.world(), lab.fabricator));
        assert_eq!(shift.mail_teleporter(), mail);
        println!(
            "Grand coexistence round {}: mail {:?}, research {:?}, fabricator {:?}",
            lab.round,
            shift.world().net_entity(mail),
            shift.world().net_entity(lab.console),
            shift.world().net_entity(lab.fabricator),
        );
        if let Some((old_round, old_mail, old_fabricator)) = previous {
            assert_eq!(lab.round, old_round + 1);
            assert_ne!(mail, old_mail);
            assert_ne!(lab.fabricator, old_fabricator);
            break;
        }
        previous = Some((lab.round, mail, lab.fabricator));
        shift
            .server
            .runtime_mut()
            .rounds_mut()
            .request_end("Grand fixture coexistence restart");
        shift.server.step(32);
        assert_eq!(shift.server.runtime().rounds().phase(), RoundPhase::Lobby);
        assert!(shift.world().resource::<Lab>().is_none());
        shift.start_round();
    }
}
