//! Shared Grand medbay and cryogenic apparatus for both Station hosts.

use std::collections::{BTreeMap, BTreeSet};

use super::cryo_freezer::{StationCryogenicFreezer, install_cryogenic_freezer};
use crucible_access::AccessReader;
use crucible_damage::{DamageAmount, DamageOutcome, DamageSpecifier, Damageable, apply_damage};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_environment::{
    CellHeatTransfer, CellKey, CellSeed, GasMixture, GasSample, QUANTA_PER_UNIT, last_balance,
    last_error, sample, set_cell,
};
use crucible_items::equipped_item;
use crucible_loop::RoundPhase;
use crucible_map::{
    Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, place, spawn_at,
};
use crucible_physics::ecs::{MOVE_LEFT, MOVE_UP};
use crucible_players::{RolePriority, SessionStatus};
use crucible_power_grid::{FixedPowerSource, PowerCable, PowerLoad, Side, VoltageLayer};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::{RoleDocument, set_preferences};
use crucible_substances::{Mixture, Quantity, Solution};
use crucible_testkit::TestServer;
use crucible_vitals::body_handling::{dragged_by, stored_patient};
use crucible_vitals::patient_storage::{PatientStorageKind, install_patient_storage};
use crucible_vitals::{VitalState, Vitals};

pub(crate) const CRYO_ACCESS: &str = "Cryogenics";
pub(crate) const BLUNT_TO_CRITICAL: i32 = 12_000;

pub(crate) struct Medbay<'a> {
    pub(crate) server: &'a mut TestServer,
    pub(crate) sequence: u32,
    pub(crate) seats: [usize; 2],
    pub(crate) operator: EntityUid,
    pub(crate) patient: EntityUid,
    pub(crate) chamber: EntityUid,
}

impl<'a> Medbay<'a> {
    pub(crate) fn start(server: &'a mut TestServer, kind: PatientStorageKind) -> Self {
        let seats = ["e30-doctor", "e30-patient"].map(|name| server.join_lobby(name).unwrap());
        let roles = ["ChiefMedicalOfficer", "MedicalIntern"];
        for (seat, role) in seats.into_iter().zip(roles) {
            let user = server.user(seat).clone();
            set_preferences(
                server.runtime_mut().world_mut(),
                &user,
                BTreeMap::from([(role.to_owned(), RolePriority::High)]),
            );
            server.set_ready(seat, true);
        }
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        assert_eq!(server.runtime().rounds().phase(), RoundPhase::InRound);
        let [operator, patient] = seats.map(|seat| {
            let session = server.session(seat).unwrap();
            assert_eq!(session.status(), SessionStatus::InGame);
            session.entity().unwrap()
        });
        let world = server.runtime_mut().world_mut();
        for (body, role) in [operator, patient].into_iter().zip(roles) {
            let card = equipped_item(world, body, "id").unwrap();
            assert_eq!(world.get::<RoleDocument>(card).unwrap().role, role);
        }

        // Scope the apparatus to this fixture and reuse the verified empty medbay tile.
        let grid = world.get::<Transform>(patient).unwrap().parent().unwrap();
        let cell = Vector2i::new(13, 44);
        assert!(get_tile(world, grid, cell).is_some_and(|tile| !tile.is_empty()));
        assert!(entities_on_tile(world, grid, cell).is_empty());
        let chamber = world.spawn();
        place(world, chamber, Some(grid), Vec2::new(13.5, 44.5), 0.0).unwrap();
        anchor(world, chamber).unwrap();
        assert!(!install_patient_storage(world, chamber, kind));
        world
            .add_component(
                chamber,
                AccessReader::new(
                    vec![BTreeSet::from([CRYO_ACCESS.to_owned()])],
                    vec!["id".to_owned()],
                ),
            )
            .unwrap();
        assert!(install_patient_storage(world, chamber, kind));

        let mut scenario = Self {
            server,
            sequence: 0,
            seats,
            operator,
            patient,
            chamber,
        };
        scenario.walk(1, MOVE_LEFT, |point| point.x <= 13.65);
        scenario.walk(0, MOVE_UP, |point| point.y >= 43.65);
        scenario
    }

    pub(crate) fn world(&self) -> &World {
        self.server.runtime().world()
    }

    pub(crate) fn body_pose(&self) -> &Transform {
        self.world().get::<Transform>(self.patient).unwrap()
    }

    pub(crate) fn command(
        &mut self,
        seat: usize,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sequence: self.sequence,
            sub_tick: 0,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                coordinates: None,
                target: target.map(|entity| self.world().net_entity(entity).unwrap()),
            }),
        };
        let receipt = if bound {
            self.server.send_bound_input(self.seats[seat], input)
        } else {
            self.server.send_input(self.seats[seat], input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        self.server.step(1);
    }

    fn walk(&mut self, seat: usize, direction: &str, at: impl Fn(Vec2) -> bool) {
        let body = [self.operator, self.patient][seat];
        let position = |world: &World| world.get::<Transform>(body).unwrap().world_position();
        self.command(seat, direction, ButtonState::Down, None, true);
        for _ in 0..30 {
            if at(position(self.world())) {
                break;
            }
            self.server.step(1);
        }
        self.command(seat, direction, ButtonState::Up, None, true);
        assert!(
            at(position(self.world())),
            "{direction} stopped at {:?}",
            position(self.world())
        );
    }

    pub(crate) fn change_injury(&mut self, raw: i32, expected: VitalState) {
        let world = self.server.runtime_mut().world_mut();
        let mut change = DamageSpecifier::default();
        change.set("Blunt", DamageAmount::from_raw(raw));
        assert!(matches!(
            apply_damage(world, self.patient, change),
            Ok(DamageOutcome::Changed(_))
        ));
        assert_eq!(world.get::<Vitals>(self.patient).unwrap().state(), expected);
    }

    pub(crate) fn tow(&mut self) {
        self.command(
            0,
            "TryPullObject",
            ButtonState::Down,
            Some(self.patient),
            true,
        );
        assert_eq!(dragged_by(self.world(), self.patient), Some(self.operator));
    }

    pub(crate) fn use_chamber(&mut self, seat: usize, bound: bool) {
        self.command(seat, "Use", ButtonState::Down, Some(self.chamber), bound);
    }

    pub(crate) fn occupant(&self) -> Option<EntityUid> {
        stored_patient(self.world(), self.chamber)
    }
}

// The station's 100-mole air mixture has a heat capacity of 2,900 J/K.
pub(crate) const RATE: u64 = 87_000 * QUANTA_PER_UNIT;
const COLD: Vector2i = Vector2i::new(13, 44);
const REJECT: Vector2i = Vector2i::new(13, 43);
const FEED: Vector2i = Vector2i::new(13, 42);

pub(crate) struct Circuit {
    pub(crate) transfer: CellHeatTransfer,
    pub(crate) cable: EntityUid,
    pub(crate) feeder: EntityUid,
}

pub(crate) fn air() -> GasMixture {
    GasMixture::try_from_moles([("Oxygen", 21.0), ("Nitrogen", 79.0)]).unwrap()
}

impl Circuit {
    pub(crate) fn install(medbay: &mut Medbay) -> Self {
        let world = medbay.server.runtime_mut().world_mut();
        let grid = world
            .get::<Transform>(medbay.chamber)
            .unwrap()
            .parent()
            .unwrap();
        let [cold, reject] = [COLD, REJECT].map(|point| CellKey::new(grid, point));
        for tile in [REJECT, FEED] {
            assert!(get_tile(world, grid, tile).is_some_and(|tile| !tile.is_empty()));
            assert!(
                entities_on_tile(world, grid, tile)
                    .into_iter()
                    .all(|entity| {
                        !world.has::<FixedPowerSource>(entity)
                            && world
                                .get::<PowerCable>(entity)
                                .is_none_or(|cable| cable.layer != VoltageLayer::High)
                    })
            );
        }
        for key in [cold, reject] {
            assert!(sample(world, key).cell.is_none());
            set_cell(world, key, CellSeed::new(2500.0, 300.0, air())).unwrap();
        }
        let radiator = spawn_at(world, grid, Vec2::new(13.5, 43.5)).unwrap();
        anchor(world, radiator).unwrap();
        world
            .add_component(
                radiator,
                AccessReader::new(
                    vec![BTreeSet::from([CRYO_ACCESS.to_owned()])],
                    vec!["id".to_owned()],
                ),
            )
            .unwrap();
        let transfer = CellHeatTransfer {
            cooler: medbay.chamber,
            radiator,
            cold,
            reject,
            heat_limit: RATE,
            minimum_millikelvin: 240_000,
        };
        assert!(!install_cryogenic_freezer(world, transfer));
        world
            .add_component(
                radiator,
                PowerLoad {
                    layer: VoltageLayer::High,
                    requested: 3,
                    minimum: 3,
                    priority: 0,
                },
            )
            .unwrap();
        assert!(install_cryogenic_freezer(world, transfer));
        let feeder = spawn_at(world, grid, Vec2::new(13.5, 42.5)).unwrap();
        anchor(world, feeder).unwrap();
        world
            .add_component(
                feeder,
                FixedPowerSource {
                    layer: VoltageLayer::High,
                    available: 3,
                },
            )
            .unwrap();
        let [cable, _] = [(43.5, Side::South), (42.5, Side::North)].map(|(y, side)| {
            let wire = spawn_at(world, grid, Vec2::new(13.5, y)).unwrap();
            anchor(world, wire).unwrap();
            world
                .add_component(
                    wire,
                    PowerCable {
                        layer: VoltageLayer::High,
                        connections: [side].into_iter().collect(),
                        intact: true,
                    },
                )
                .unwrap();
            wire
        });
        Self {
            transfer,
            cable,
            feeder,
        }
    }

    pub(crate) fn use_switch(&self, medbay: &mut Medbay, bound: bool) {
        medbay.command(
            0,
            "Use",
            ButtonState::Down,
            Some(self.transfer.radiator),
            bound,
        );
    }

    pub(crate) fn running(&self, medbay: &Medbay) -> bool {
        medbay
            .world()
            .get::<StationCryogenicFreezer>(self.transfer.radiator)
            .unwrap()
            .running()
    }

    pub(crate) fn samples(&self, medbay: &Medbay) -> [GasSample; 2] {
        [self.transfer.cold, self.transfer.reject].map(|key| sample(medbay.world(), key))
    }

    pub(crate) fn assert_heat(
        &self,
        medbay: &Medbay,
        before: &[GasSample; 2],
        energy: u64,
        kelvin: [f64; 2],
    ) {
        let world = medbay.world();
        assert_eq!(last_error(world), None);
        let balance = last_balance(world).unwrap();
        assert_eq!(balance.tick, world.current_tick());
        let receipt = balance.heat_transfers.get(&self.transfer.radiator);
        if energy == 0 {
            assert!(receipt.is_none());
        } else {
            let receipt = receipt.expect("powered freezer did not commit on the current tick");
            assert_eq!(receipt.cold, self.transfer.cold);
            assert_eq!(receipt.reject, self.transfer.reject);
            assert_eq!(receipt.energy_quanta, energy);
        }
        let [cold, reject] = self.samples(medbay);
        assert_eq!(cold.energy_quanta, before[0].energy_quanta - energy);
        assert_eq!(reject.energy_quanta, before[1].energy_quanta + energy);
        assert_eq!(cold.contents, before[0].contents);
        assert_eq!(reject.contents, before[1].contents);
        for (actual, expected) in [cold, reject].iter().zip(kelvin) {
            assert!((actual.temperature_kelvin.unwrap() - expected).abs() < 1e-9);
        }
    }

    pub(crate) fn connect(&self, medbay: &mut Medbay, intact: bool) {
        medbay
            .server
            .runtime_mut()
            .world_mut()
            .get_mut::<PowerCable>(self.cable)
            .unwrap()
            .intact = intact;
    }
}

pub(crate) fn reservoir(parts: &[(&str, u32)]) -> Solution {
    let contents = Mixture::try_from_parts(
        parts
            .iter()
            .map(|&(kind, quantity)| (kind, Quantity::from_raw(quantity))),
    )
    .unwrap();
    Solution::new(Quantity::from_raw(400), 270.0, contents).unwrap()
}

pub(crate) fn stock(medbay: &Medbay) -> u32 {
    medbay
        .world()
        .get::<Solution>(medbay.chamber)
        .unwrap()
        .volume()
        .raw()
}

pub(crate) fn injury(medbay: &Medbay, kind: &str) -> i32 {
    medbay
        .world()
        .get::<Damageable>(medbay.patient)
        .unwrap()
        .damage()
        .amount(kind)
        .raw()
}
