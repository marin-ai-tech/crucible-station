//! Bound player route and evidence used by Station procurement scenarios.

use std::{
    borrow::BorrowMut,
    collections::BTreeMap,
    fs::File,
    io::{BufWriter, Write},
    path::Path,
};

use crucible_ecs::{EntityUid, Tick, World};
use crucible_items::{ItemLocation, item_location};
use crucible_map::Transform;
use crucible_physics::ecs::{MOVE_DOWN, MOVE_LEFT, MOVE_RIGHT, MOVE_UP};
use crucible_players::RolePriority;
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_testkit::TestServer;
use crucible_transport::supply::{CargoOffice, Pad, Shipment, at_cell};
use serde_json::{Value, json};

pub(super) struct Scenario<S = TestServer> {
    pub(super) server: S,
    pub(super) engineer: usize,
    pub(super) quartermaster: usize,
    pub(super) passenger: usize,
    map: EntityUid,
    case: &'static str,
    sequence: u32,
    pub(super) input_trace: Option<Vec<Value>>,
}

impl<S: BorrowMut<TestServer>> Scenario<S> {
    pub(super) fn from_server(mut server: S, case: &'static str) -> Self {
        let stand = server.borrow_mut();
        let engineer = stand.join_lobby("engineering-requester").unwrap();
        let quartermaster = stand.join_lobby("cargo-approver").unwrap();
        let passenger = stand.join_lobby("cargo-visitor").unwrap();
        for (seat, role) in [
            (engineer, "StationEngineer"),
            (quartermaster, "Quartermaster"),
            (passenger, "Passenger"),
        ] {
            let user = stand.user(seat).clone();
            crucible_roles::set_preferences(
                stand.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.to_owned(), RolePriority::High)]),
            );
            stand.set_ready(seat, true);
        }
        stand.runtime_mut().rounds_mut().request_start();
        stand.step(2);
        let world = stand.runtime().world();
        let map = world.query::<CargoOffice>().into_snapshot()[0];
        let scenario = Self {
            server,
            engineer,
            quartermaster,
            passenger,
            map,
            case,
            sequence: 0,
            input_trace: None,
        };
        for (seat, role) in [
            (engineer, "StationEngineer"),
            (quartermaster, "Quartermaster"),
            (passenger, "Passenger"),
        ] {
            assert_eq!(
                crucible_roles::round_role(scenario.world(), scenario.actor(seat)).as_deref(),
                Some(role)
            );
        }
        scenario
    }

    pub(super) fn world(&self) -> &World {
        self.server.borrow().runtime().world()
    }

    pub(super) fn actor(&self, seat: usize) -> EntityUid {
        self.server
            .borrow()
            .session(seat)
            .unwrap()
            .entity()
            .unwrap()
    }

    pub(super) fn office(&self) -> &CargoOffice {
        self.world().get::<CargoOffice>(self.map).unwrap()
    }

    pub(super) fn use_at(&mut self, seat: usize, target: EntityUid) {
        self.input(seat, "Use", ButtonState::Down, Some(target));
    }

    pub(super) fn input(
        &mut self,
        seat: usize,
        function: &'static str,
        state: ButtonState,
        target: Option<EntityUid>,
    ) {
        self.sequence += 1;
        let target = target.and_then(|target| self.world().net_entity(target));
        let command = PlayerInput {
            client_tick: Tick(self.server.borrow().tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target,
            }),
        };
        if self.input_trace.is_some() {
            let actor = self.world().net_entity(self.actor(seat)).unwrap();
            let row = json!({
                "case": self.case,
                "round": self.office().round.to_string(),
                "tick": command.client_tick.0,
                "operation": "bound_player_input",
                "parameters": {
                    "actor": actor.to_string(),
                    "function": function,
                    "state": match state { ButtonState::Down => "down", ButtonState::Up => "up" },
                    "sequence": command.sequence,
                    "target": target.map(|net| net.to_string()),
                }
            });
            if let Some(trace) = &mut self.input_trace {
                trace.push(row);
            }
        }
        assert_eq!(
            self.server.borrow_mut().send_bound_input(seat, command),
            InputReceipt::Queued
        );
        self.server.borrow_mut().step(1);
    }

    pub(super) fn walk_axis(&mut self, seat: usize, goal: f32, along_x: bool) {
        let actor = self.actor(seat);
        let position = |s: &Self| {
            let position = s.world().get::<Transform>(actor).unwrap().local_position();
            if along_x { position.x } else { position.y }
        };
        let start = position(self);
        if (start - goal).abs() <= 0.18 {
            return;
        }
        let positive = start < goal;
        let direction = match (along_x, positive) {
            (true, true) => MOVE_RIGHT,
            (true, false) => MOVE_LEFT,
            (false, true) => MOVE_UP,
            (false, false) => MOVE_DOWN,
        };
        self.input(seat, direction, ButtonState::Down, None);
        for _ in 0..120 {
            let reached = if positive {
                position(self) >= goal
            } else {
                position(self) <= goal
            };
            if reached {
                break;
            }
            self.server.borrow_mut().step(1);
        }
        self.input(seat, direction, ButtonState::Up, None);
        assert!(
            (position(self) - goal).abs() <= 0.45,
            "cargo walk stalled at {}",
            position(self)
        );
    }

    pub(super) fn check_sealed(&self, shipment: Shipment, pad: Pad) {
        assert!(at_cell(
            self.world(),
            shipment.crate_entity,
            self.office().grid,
            pad.cell
        ));
        assert!(matches!(item_location(self.world(), shipment.item),
            Some(ItemLocation::Storage(location)) if location.owner == shipment.crate_entity));
        assert_eq!(
            self.world()
                .get::<Transform>(shipment.item)
                .unwrap()
                .parent(),
            Some(shipment.crate_entity)
        );
    }
}

pub(super) fn write_rows(root: &Path, name: &str, rows: &[Value]) {
    let mut output = BufWriter::new(File::create_new(root.join(name)).unwrap());
    for row in rows {
        writeln!(output, "{row}").unwrap();
    }
    output.flush().unwrap();
}

pub(super) fn net(s: &Scenario<impl BorrowMut<TestServer>>, entity: EntityUid) -> String {
    s.world().net_entity(entity).unwrap().to_string()
}

pub(super) fn point(s: &Scenario<impl BorrowMut<TestServer>>, entity: EntityUid) -> [f32; 2] {
    let point = s.world().get::<Transform>(entity).unwrap().local_position();
    [point.x, point.y]
}
