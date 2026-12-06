//! The same D-24 path through the built-in Station and the signed package.

use std::{collections::BTreeMap, path::Path};

use crucible_ecs::{EntityUid, Tick, World};
use crucible_environment::{
    CellKey, GasMixture, GasSample, last_balance, last_error, sample, sample_gas_vessel,
};
use crucible_interaction::active_hand_item;
use crucible_items::Item;
use crucible_loop::RoundPhase;
use crucible_map::{MapGrid, Transform, Vector2i};
use crucible_physics::ecs::{MOVE_LEFT, MOVE_RIGHT};
use crucible_players::RolePriority;
use crucible_power_grid::{
    PowerCable, PowerGridState, gas_mixer_control::GasMixer, gas_pump_control::GasPump,
    scrubber_control::GasScrubber, vent_control::ReturnVent,
};
use crucible_replication::{ButtonState, InputCommand, InputPayload, InputReceipt, PlayerInput};
use crucible_roles::drop_receipt::{GroundDropInput, GroundDropReceipt};
use crucible_testkit::TestServer;
use serde_json::json;

use super::{map_witness::MapWitness, station_pipeline};
use station_pipeline::{FILL_BATCH, PORTION, TRACER, VESSEL_LIMIT, center};

#[path = "d24/evidence.rs"]
mod evidence;

use evidence::{Journal, cell, inventory, net};

pub(crate) const PRESET: &str = "StationGrand";
pub(crate) const SEED: u64 = 4122;
const ROLE: &str = "ChiefEngineer";
type Route = station_pipeline::Site;

pub(super) struct Engineer<'a> {
    pub(super) server: &'a mut TestServer,
    pub(super) seat: usize,
    pub(super) actor: EntityUid,
    sequence: u32,
}

fn world(server: &TestServer) -> &World {
    server.runtime().world()
}

impl<'a> Engineer<'a> {
    pub(super) fn admit(server: &'a mut TestServer) -> Self {
        let seat = server.join_lobby("d22-scrubber-engineer").unwrap();
        let user = server.user(seat).clone();
        crucible_roles::set_preferences(
            server.runtime_mut().world_mut(),
            &user,
            BTreeMap::from([(ROLE.to_owned(), RolePriority::High)]),
        );
        server.set_ready(seat, true);
        server.runtime_mut().rounds_mut().request_start();
        server.step(2);
        let actor = server.session(seat).unwrap().entity().unwrap();
        let round = server.runtime().rounds();
        assert_eq!(round.phase(), RoundPhase::InRound);
        assert!(round.participants().iter().any(|entry| {
            entry.player == user && entry.entity == Some(actor) && entry.role == ROLE
        }));

        Self {
            server,
            seat,
            actor,
            sequence: 0,
        }
    }

    pub(super) fn command(
        &mut self,
        function: &str,
        state: ButtonState,
        target: Option<EntityUid>,
        bound: bool,
    ) {
        self.sequence += 1;
        let input = PlayerInput {
            client_tick: Tick(self.server.tick().0 + 1),
            sub_tick: 0,
            sequence: self.sequence,
            payload: InputPayload::Command(InputCommand {
                function: function.into(),
                state,
                target: target.map(|entity| world(self.server).net_entity(entity).unwrap()),
                coordinates: None,
            }),
        };
        let receipt = if bound {
            self.server.send_bound_input(self.seat, input)
        } else {
            self.server.send_input(self.seat, input)
        };
        assert_eq!(receipt, InputReceipt::Queued);
        self.server.step(1);
    }

    pub(super) fn position(&self) -> &Transform {
        world(self.server).get::<Transform>(self.actor).unwrap()
    }
}

impl station_pipeline::Filter {
    fn readings(&self, server: &TestServer) -> [GasSample; 3] {
        [self.inlet, self.outlet, self.witness].map(|cell| sample(world(server), cell))
    }

    fn enabled(&self, server: &TestServer) -> bool {
        world(server)
            .get::<GasScrubber>(self.device)
            .unwrap()
            .enabled()
    }

    fn switch_power(&self, server: &mut TestServer, connected: bool) {
        server
            .runtime_mut()
            .world_mut()
            .get_mut::<PowerCable>(self.switch_cable)
            .unwrap()
            .intact = connected;
    }
}

impl Route {
    fn inventory(&self, engineer: &Engineer) -> GasSample {
        sample_gas_vessel(world(engineer.server), self.vessel).unwrap()
    }

    fn assert_power(&self, engineer: &Engineer, grant: u64) {
        let world_ref = world(engineer.server);
        let power = world_ref.resource::<PowerGridState>().unwrap();
        assert_eq!(power.tick(), engineer.server.tick());
        let allocated = power.allocation().unwrap().unwrap();
        for device in [self.room.device, self.mixer, self.coupler, self.pump] {
            assert_eq!(allocated.delivered_to(device).unwrap_or(0), grant);
        }
        assert_eq!(
            allocated.drawn_from(self.room.feeder).unwrap_or(0),
            grant * 4
        );
        assert!(allocated.drawn_from(self.room.main).unwrap_or(0) > 0);
    }

    fn assert_fill(&self, engineer: &Engineer, before: &GasSample, before_inlet: &GasSample) {
        let world_ref = world(engineer.server);
        let balance = last_balance(world_ref).unwrap();
        assert_eq!(balance.tick, engineer.server.tick());
        let receipt = &balance.vessel_fills[&self.pump];
        assert_eq!(
            (receipt.inlet, receipt.vessel),
            (self.pump_inlet, self.vessel)
        );
        let after_inlet = sample(world_ref, self.pump_inlet);
        let after = self.inventory(engineer);
        for species in [TRACER, "Nitrogen"] {
            assert_eq!(
                receipt.delivered.substance_quanta(species),
                u128::from(FILL_BATCH / 2)
            );
            assert_eq!(
                before_inlet.contents.raw_amount(species)
                    - after_inlet.contents.raw_amount(species),
                FILL_BATCH / 2
            );
            assert_eq!(
                after.contents.raw_amount(species) - before.contents.raw_amount(species),
                FILL_BATCH / 2
            );
        }
        assert_eq!(
            before_inlet.energy_quanta - after_inlet.energy_quanta,
            after.energy_quanta - before.energy_quanta
        );
        assert_eq!(
            receipt.delivered.energy_quanta(),
            u128::from(after.energy_quanta - before.energy_quanta)
        );
    }
}

fn mixture(parts: &[(&str, f64)]) -> GasMixture {
    GasMixture::try_from_moles(parts.iter().copied()).unwrap()
}

fn walk_to(journal: &mut Journal, engineer: &mut Engineer, tile: Vector2i) {
    let motion = if engineer.position().local_position().x < center(tile).x {
        MOVE_RIGHT
    } else {
        MOVE_LEFT
    };
    journal.input(engineer, motion, ButtonState::Down, None);
    for _ in 0..24 {
        if (engineer.position().local_position().x - center(tile).x).abs() < 0.25 {
            journal.input(engineer, motion, ButtonState::Up, None);
            engineer.server.step(1);
            assert_eq!(
                MapGrid::tile_indices(engineer.position().local_position()),
                tile
            );
            return;
        }
        engineer.server.step(1);
    }
    panic!("bound walk did not reach {tile:?} from the engineering corridor");
}

fn pick_up(journal: &mut Journal, engineer: &mut Engineer, vessel: EntityUid) {
    journal.input(engineer, "Use", ButtonState::Down, Some(vessel));
    let world_ref = world(engineer.server);
    assert_eq!(
        active_hand_item(world_ref, engineer.actor),
        Ok(Some(vessel))
    );
    assert_eq!(
        world_ref.get::<Transform>(vessel).unwrap().parent(),
        Some(engineer.actor)
    );
}

fn drop_at_feet(journal: &mut Journal, engineer: &mut Engineer, vessel: EntityUid) {
    let session = engineer.server.session(engineer.seat).unwrap();
    let input = GroundDropInput {
        connection: session.connection(),
        generation: session.control_generation(),
        round: engineer.server.runtime().rounds().round(),
        sequence: engineer.sequence + 1,
    };
    let tile = MapGrid::tile_indices(engineer.position().local_position());
    journal.input(engineer, "Drop", ButtonState::Down, None);
    let world_ref = world(engineer.server);
    assert_eq!(active_hand_item(world_ref, engineer.actor), Ok(None));
    let receipt = GroundDropReceipt::capture(world_ref, engineer.actor, vessel, input).unwrap();
    assert!(receipt.committed(world_ref, engineer.actor));
    let (grid, position) = receipt.location();
    assert_eq!(Some(grid), engineer.position().grid_uid());
    assert_eq!(MapGrid::tile_indices(position), tile);
}

pub(crate) fn run(
    server: &mut TestServer,
    evidence: Option<&Path>,
    map: impl FnOnce(&World) -> MapWitness,
) {
    let mut engineer = Engineer::admit(server);
    let map = map(world(engineer.server));
    let mut journal = Journal::default();
    let teleports = engineer.position().teleport_count();
    let grid = engineer.position().grid_uid().unwrap();
    let route = station_pipeline::install(
        engineer.server.runtime_mut().world_mut(),
        grid,
        engineer.actor,
    )
    .expect("the active Station package prepares its authored gas pipeline");
    let socket = route.pump_inlet.indices;
    let mixer_tile = route.mixing.indices;
    let vessel = route.vessel;
    let item_identity = world(engineer.server)
        .get::<Item>(vessel)
        .unwrap()
        .identity();
    journal.action(&engineer, "install_opt_in_pipeline", json!({
        "filter": net(&engineer, route.room.device), "filter_inlet": cell(&engineer, route.room.inlet),
        "selected_receiver": net(&engineer, route.room.waste), "mixer": net(&engineer, route.mixer),
        "mixing_cell": cell(&engineer, route.mixing), "coupler": net(&engineer, route.coupler),
        "pump": net(&engineer, route.pump), "socket": cell(&engineer, route.pump_inlet),
        "canister": net(&engineer, vessel), "item_identity": item_identity,
        "feeder": net(&engineer, route.room.feeder), "pump_rate_quanta": FILL_BATCH,
        "vessel_pressure_limit_milli_kpa": VESSEL_LIMIT,
        "starting_filter_inlet": inventory(&sample(world(engineer.server), route.room.inlet)),
        "starting_second_feed": inventory(&sample(world(engineer.server), route.room.witness)),
        "starting_canister": inventory(&route.inventory(&engineer)),
    }));
    engineer.server.step(2);
    route.assert_power(&engineer, 2);
    pick_up(&mut journal, &mut engineer, vessel);
    walk_to(&mut journal, &mut engineer, socket);
    drop_at_feet(&mut journal, &mut engineer, vessel);
    let docked_tick = engineer.server.tick();
    journal.observe(
        &engineer,
        vessel,
        "ordinary_operator_docks_exact_canister",
        "bound_pickup_walk_and_committed_drop",
        json!({
            "item_identity": item_identity, "socket": cell(&engineer, route.pump_inlet),
            "drop_sequence": engineer.sequence, "inventory": inventory(&route.inventory(&engineer)),
        }),
    );
    walk_to(&mut journal, &mut engineer, mixer_tile);

    let [source, empty_receiver, other_feed] = route.room.readings(engineer.server);
    journal.power(&mut engineer, &route, false);
    journal.input(
        &mut engineer,
        "Use",
        ButtonState::Down,
        Some(route.room.device),
    );
    assert!(route.room.enabled(engineer.server));
    route.assert_power(&engineer, 0);
    assert_eq!(
        route.room.readings(engineer.server),
        [source.clone(), empty_receiver, other_feed.clone()]
    );
    journal.observe(&engineer, route.room.device, "unpowered_filter_retains_feed", "no_grant_no_separation", json!({
        "inlet": inventory(&source), "receiver": inventory(&route.room.readings(engineer.server)[1]), "grant": 0,
    }));
    journal.power(&mut engineer, &route, true);
    engineer.server.step(1);
    route.assert_power(&engineer, 2);
    let [retained, selected, untouched_feed] = route.room.readings(engineer.server);
    let filter_tick = engineer.server.tick();
    assert_eq!(retained.contents, mixture(&[("Oxygen", 3.0)]));
    assert_eq!(selected.contents, mixture(&[(TRACER, 1.0)]));
    assert_eq!(
        source.energy_quanta - retained.energy_quanta,
        selected.energy_quanta
    );
    assert_eq!(untouched_feed, other_feed);
    journal.observe(
        &engineer,
        route.room.waste,
        "filter_conserves_selected_batch",
        "selected_tracer_only_with_energy",
        json!({
            "inlet_before": inventory(&source), "inlet_after": inventory(&retained),
            "receiver": inventory(&selected), "receiver_cell": cell(&engineer, route.room.outlet),
        }),
    );
    journal.input(
        &mut engineer,
        "Use",
        ButtonState::Down,
        Some(route.room.device),
    );
    assert!(!route.room.enabled(engineer.server));

    journal.input(&mut engineer, "Use", ButtonState::Down, Some(route.mixer));
    let world_ref = world(engineer.server);
    assert!(world_ref.get::<GasMixer>(route.mixer).unwrap().enabled());
    let balance = last_balance(world_ref).unwrap();
    assert_eq!(balance.tick, engineer.server.tick());
    let mixed_tick = balance.tick;
    let mix = &balance.gas_mixes[&route.mixer];
    assert_eq!(
        (mix.inlets, mix.outlet),
        ([route.room.outlet, route.room.witness], route.mixing)
    );
    assert_eq!(mix.feeds[0].substance_quanta(TRACER), u128::from(PORTION));
    assert_eq!(
        mix.feeds[0].energy_quanta(),
        u128::from(selected.energy_quanta)
    );
    assert_eq!(
        mix.feeds[1].substance_quanta("Nitrogen"),
        u128::from(PORTION)
    );
    assert_eq!(
        mix.feeds[1].energy_quanta(),
        u128::from(other_feed.energy_quanta)
    );
    let mixed = sample(world_ref, route.mixing);
    assert_eq!(mixed.contents, mixture(&[(TRACER, 1.0), ("Nitrogen", 1.0)]));
    assert_eq!(
        mixed.energy_quanta,
        selected.energy_quanta + other_feed.energy_quanta
    );
    for cell in [route.room.outlet, route.room.witness, route.pump_inlet] {
        assert_eq!(sample(world_ref, cell).contents, GasMixture::default());
    }
    journal.observe(&engineer, route.mixer, "mixer_consumes_exact_filter_receiver", "two_feeds_and_energy_committed", json!({
        "selected_receiver": net(&engineer, route.room.waste),
        "feed_cells": mix.inlets.map(|key| cell(&engineer, key)),
        "mixing_cell": cell(&engineer, mix.outlet), "contents": inventory(&mixed),
        "selected_feed_energy_quanta": selected.energy_quanta, "second_feed_energy_quanta": other_feed.energy_quanta,
    }));
    journal.input(&mut engineer, "Use", ButtonState::Down, Some(route.mixer));
    assert!(
        !world(engineer.server)
            .get::<GasMixer>(route.mixer)
            .unwrap()
            .enabled()
    );

    journal.input(&mut engineer, "Use", ButtonState::Down, Some(route.coupler));
    // Installed Grand delivers power before input. The coupler can consume
    // that allocation on the following tick after a successful bound Use.
    if sample(world(engineer.server), route.mixing) == mixed {
        engineer.server.step(1);
    }
    let world_ref = world(engineer.server);
    assert!(
        world_ref
            .get::<ReturnVent>(route.coupler)
            .unwrap()
            .enabled()
    );
    assert_eq!(
        sample(world_ref, route.mixing).contents,
        GasMixture::default()
    );
    let plumbed = sample(world_ref, route.pump_inlet);
    assert_eq!(plumbed.contents, mixed.contents);
    assert_eq!(plumbed.energy_quanta, mixed.energy_quanta);
    let coupled_tick = engineer.server.tick();
    assert!(docked_tick < filter_tick && filter_tick < mixed_tick && mixed_tick < coupled_tick);
    journal.observe(&engineer, route.coupler, "coupler_feeds_distinct_pump_inlet", "whole_mixer_batch_conserved", json!({
        "batch": inventory(&plumbed), "mixer": net(&engineer, route.mixer), "pump": net(&engineer, route.pump),
        "from": cell(&engineer, route.mixing), "to": cell(&engineer, route.pump_inlet),
    }));

    let empty_vessel = route.inventory(&engineer);
    journal.input(&mut engineer, "Use", ButtonState::Down, Some(route.pump));
    route.assert_fill(&engineer, &empty_vessel, &plumbed);
    let first_fill_tick = engineer.server.tick();
    assert!(coupled_tick < first_fill_tick);
    let first_fill = route.inventory(&engineer);
    let remaining = sample(world(engineer.server), route.pump_inlet);
    journal.observe(&engineer, vessel, "pump_fills_exact_docked_canister", "committed_species_and_energy_on_item", json!({
        "item_identity": item_identity, "pump": net(&engineer, route.pump),
        "vessel": inventory(&first_fill), "inlet_before": inventory(&plumbed), "inlet_after": inventory(&remaining),
    }));
    journal.power(&mut engineer, &route, false);
    engineer.server.step(1);
    route.assert_power(&engineer, 0);
    assert_eq!(route.inventory(&engineer), first_fill);
    assert_eq!(sample(world(engineer.server), route.pump_inlet), remaining);
    let loss_tick = engineer.server.tick();
    journal.observe(&engineer, route.pump, "power_loss_stops_fill", "no_grant_both_inventories_unchanged", json!({
        "grant": 0, "canister": net(&engineer, vessel), "vessel": inventory(&first_fill), "inlet": inventory(&remaining),
    }));

    journal.power(&mut engineer, &route, true);
    pick_up(&mut journal, &mut engineer, vessel);
    route.assert_power(&engineer, 2);
    let world_ref = world(engineer.server);
    assert!(!world_ref.get::<GasPump>(route.pump).unwrap().enabled());
    assert!(last_balance(world_ref).unwrap().vessel_fills.is_empty());
    assert_eq!(route.inventory(&engineer), first_fill);
    assert_eq!(sample(world_ref, route.pump_inlet), remaining);
    let detach_tick = engineer.server.tick();
    journal.observe(&engineer, vessel, "powered_pickup_disconnects_canister", "current_grant_no_fill_after_pickup", json!({
        "pump": net(&engineer, route.pump), "grant": 2, "pickup_sequence": engineer.sequence,
        "vessel": inventory(&first_fill), "inlet": inventory(&remaining), "item_identity": item_identity,
    }));
    drop_at_feet(&mut journal, &mut engineer, vessel);
    journal.input(&mut engineer, "Use", ButtonState::Down, Some(route.pump));
    assert!(
        !world(engineer.server)
            .get::<GasPump>(route.pump)
            .unwrap()
            .enabled()
    );
    assert_eq!(route.inventory(&engineer), first_fill);
    let world_ref = world(engineer.server);
    let floor = world_ref.get::<Transform>(vessel).unwrap();
    let wrong_tile = MapGrid::tile_indices(floor.local_position());
    assert_ne!(wrong_tile, socket);
    assert_eq!(sample(world_ref, route.pump_inlet), remaining);
    journal.observe(
        &engineer,
        route.pump,
        "off_socket_start_is_refused",
        "grounded_elsewhere_no_fill",
        json!({
            "canister": net(&engineer, vessel), "canister_tile": [wrong_tile.x, wrong_tile.y],
            "socket": cell(&engineer, route.pump_inlet), "vessel": inventory(&first_fill),
        }),
    );

    pick_up(&mut journal, &mut engineer, vessel);
    walk_to(&mut journal, &mut engineer, socket);
    assert_eq!(route.inventory(&engineer), first_fill);
    drop_at_feet(&mut journal, &mut engineer, vessel);
    let redock_tick = engineer.server.tick();
    walk_to(&mut journal, &mut engineer, mixer_tile);
    assert_eq!(route.inventory(&engineer), first_fill);
    assert!(
        !world(engineer.server)
            .get::<GasPump>(route.pump)
            .unwrap()
            .enabled()
    );
    journal.input(&mut engineer, "Use", ButtonState::Down, Some(route.pump));
    route.assert_fill(&engineer, &first_fill, &remaining);
    let second_fill = route.inventory(&engineer);
    journal.observe(&engineer, vessel, "redocked_canister_requires_fresh_start", "same_item_resumes_after_bound_use", json!({
        "item_identity": item_identity, "dock_tick": redock_tick.0, "restart_sequence": engineer.sequence,
        "vessel_before": inventory(&first_fill), "vessel_after": inventory(&second_fill),
    }));
    let remaining = sample(world(engineer.server), route.pump_inlet);
    engineer.server.step(1);
    route.assert_fill(&engineer, &second_fill, &remaining);
    let fill_tick = engineer.server.tick();

    let full = route.inventory(&engineer);
    let remaining = sample(world(engineer.server), route.pump_inlet);
    assert_eq!(
        full.contents,
        mixture(&[(TRACER, 0.75), ("Nitrogen", 0.75)])
    );
    assert_eq!(
        remaining.contents,
        mixture(&[(TRACER, 0.25), ("Nitrogen", 0.25)])
    );
    assert_eq!(
        full.energy_quanta + remaining.energy_quanta,
        mixed.energy_quanta
    );
    let pressure_limit = f64::from(VESSEL_LIMIT) / 1000.0;
    assert!(full.pressure_kpa < pressure_limit);
    assert!(full.pressure_kpa + remaining.pressure_kpa > pressure_limit);
    engineer.server.step(1);
    let world_ref = world(engineer.server);
    assert_eq!(last_error(world_ref), None);
    assert!(last_balance(world_ref).unwrap().vessel_fills.is_empty());
    assert_eq!(route.inventory(&engineer), full);
    assert_eq!(sample(world_ref, route.pump_inlet), remaining);
    let cap_tick = engineer.server.tick();
    journal.observe(&engineer, vessel, "pressure_limit_refuses_whole_batch", "no_mass_or_energy_change_at_cap", json!({
        "item_identity": item_identity, "pressure_limit_milli_kpa": VESSEL_LIMIT,
        "vessel": inventory(&full), "inlet": inventory(&remaining), "last_fill_tick": fill_tick.0,
    }));

    journal.input(&mut engineer, "Use", ButtonState::Down, Some(route.pump));
    pick_up(&mut journal, &mut engineer, vessel);
    drop_at_feet(&mut journal, &mut engineer, vessel);
    let world_ref = world(engineer.server);
    assert_eq!(route.inventory(&engineer), full);
    assert_eq!(
        world_ref.get::<Item>(vessel).unwrap().identity(),
        item_identity
    );
    assert_eq!(engineer.position().teleport_count(), teleports);
    assert_eq!(route.room.readings(engineer.server)[0], retained);
    journal.observe(
        &engineer,
        vessel,
        "same_filled_canister_survives_removal",
        "bound_pickup_and_drop_preserve_contents_and_heat",
        json!({
            "item_identity": item_identity, "vessel": inventory(&full),
            "inlet_remainder": inventory(&remaining), "drop_sequence": engineer.sequence,
        }),
    );
    if let Some(root) = evidence {
        journal.write(root, &engineer, &route, &map);
    }
    println!(
        "D24 route filter={:?} receiver={:?} mixer={:?} coupler={:?} pump={:?} selected_energy={} mixed_energy={} coupled_energy={} first_fill_energy={}",
        route.room.device,
        route.room.waste,
        route.mixer,
        route.coupler,
        route.pump,
        selected.energy_quanta,
        mixed.energy_quanta,
        plumbed.energy_quanta,
        first_fill.energy_quanta
    );
    println!(
        "D24 Grand ChiefEngineer vessel={vessel:?} item={item_identity} dock={} filter={} mix={} couple={} loss={} detach={} redock={} fill={} cap={} last={} vessel_energy={} retained_inlet_energy={}",
        docked_tick.0,
        filter_tick.0,
        mixed_tick.0,
        coupled_tick.0,
        loss_tick.0,
        detach_tick.0,
        redock_tick.0,
        fill_tick.0,
        cap_tick.0,
        engineer.server.tick().0,
        full.energy_quanta,
        remaining.energy_quanta
    );
}
