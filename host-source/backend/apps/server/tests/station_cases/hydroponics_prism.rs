use super::*;

const VARIANT_CASE: &str = "F-39";

fn pick_up(round: &mut BotanistRound<'_>, item: EntityUid) {
    round.use_target(item);
    assert_eq!(round.hand(), Some(item));
}

fn plant(round: &mut BotanistRound<'_>, packet: EntityUid, variant: CropVariant) -> u64 {
    let seed = round.world().get::<Item>(packet).unwrap().identity();
    pick_up(round, packet);
    round.use_target(round.garden().tray);
    round.server.step(1);
    assert_eq!(
        round.plot(),
        Some(Plot {
            seed,
            variant,
            watered: false,
            fed: false,
            ready_at: None,
        })
    );
    assert!(round.hand().is_none());
    seed
}

fn tend(round: &mut BotanistRound<'_>, water: EntityUid, feed: EntityUid) -> Tick {
    for cartridge in [water, feed] {
        pick_up(round, cartridge);
        round.use_target(round.garden().tray);
        round.drop();
    }
    round.plot().unwrap().ready_at.unwrap()
}

fn assert_origin(
    round: &BotanistRound<'_>,
    item: EntityUid,
    variant: CropVariant,
    lineage: Option<u64>,
) {
    assert_eq!(
        round.world().get::<GardenItem>(item),
        Some(&GardenItem {
            round: round.garden().round,
            lineage,
            variant,
        })
    );
}

fn harvest(round: &mut BotanistRound<'_>, variant: CropVariant, seed: u64) -> EntityUid {
    round.use_target(round.garden().tray);
    let fruit = round.ground_item(variant.fruit_prototype(), OUTPUT);
    assert!(round.plot().is_none());
    assert_origin(round, fruit, variant, Some(seed));
    fruit
}

fn extract(
    round: &mut BotanistRound<'_>,
    fruit: EntityUid,
    variant: CropVariant,
    seed: u64,
) -> EntityUid {
    pick_up(round, fruit);
    round.use_target(round.garden().extractor);
    round.server.step(1);
    assert!(round.hand().is_none());
    assert!(round.world().terminating_or_deleted(fruit));
    let packet = round.ground_item(variant.seed_prototype(), OUTPUT);
    assert_origin(round, packet, variant, Some(seed));
    assert_ne!(round.world().get::<Item>(packet).unwrap().identity(), seed);
    packet
}

fn remaining_charges(round: &BotanistRound<'_>, reagent: EntityUid) -> u32 {
    round.world().get::<Stack>(reagent).unwrap().count()
}

fn run_prism_garden(
    server: &mut TestServer,
    mut verify_map: impl FnMut(&World) -> MapWitness,
) -> GardenRun {
    let mut round = BotanistRound::new(server, VARIANT_CASE, &mut verify_map);
    let garden = round.garden();
    assert!(garden.crop_variants);
    let starter = round.ground_item(SEED, STARTER_SEED_CELL);
    let water = round.ground_item(WATER, Vector2i::new(94, 54));
    let feed = round.ground_item(FEED, Vector2i::new(95, 54));
    let reagent = round.ground_item(PRISM_CHARGE, PRISM_CHARGE_CELL);
    let spawn = round.position();
    round.observe(
        "prism_workspace_admission",
        "botanist_and_authored_charge",
        garden.tray,
        json!({
            "role": round.evidence.role, "spawn": [spawn.x, spawn.y],
            "cartridge": round.net(reagent), "charges": remaining_charges(&round, reagent)
        }),
    );
    round.walk_to(MOVE_RIGHT, |position| position.x >= 94.25);

    pick_up(&mut round, reagent);
    round.use_target(garden.tray);
    assert!(round.plot().is_none());
    assert_eq!(remaining_charges(&round, reagent), 2);
    round.observe(
        "empty_tray_rejects_charge",
        "empty_plot_and_charge_retained",
        garden.tray,
        json!({"charges": remaining_charges(&round, reagent), "plot_present": round.plot().is_some()}),
    );
    round.drop();

    let base_seed = plant(&mut round, starter, CropVariant::Lumen);
    let ready = tend(&mut round, water, feed);
    round.advance_ticks(ready.0 - round.server.tick().0);
    pick_up(&mut round, reagent);
    round.use_target(garden.tray);
    assert_eq!(round.plot().unwrap().variant, CropVariant::Lumen);
    assert_eq!(remaining_charges(&round, reagent), 2);
    round.observe(
        "mature_lumen_rejects_charge",
        "lumen_and_charge_retained",
        garden.tray,
        json!({
            "variant": format!("{:?}", round.plot().unwrap().variant),
            "ready_tick": ready.0, "charges": remaining_charges(&round, reagent)
        }),
    );
    round.drop();
    let base_fruit = harvest(&mut round, CropVariant::Lumen, base_seed);
    round.observe(
        "untreated_lumen_harvest",
        "ordinary_fruit_and_lineage",
        base_fruit,
        json!({"seed_lineage": round.world().get::<GardenItem>(base_fruit).unwrap().lineage,
            "charges": remaining_charges(&round, reagent)}),
    );
    let base_packet = extract(&mut round, base_fruit, CropVariant::Lumen, base_seed);

    let tuned_seed = plant(&mut round, base_packet, CropVariant::Lumen);
    let ready = tend(&mut round, water, feed);
    pick_up(&mut round, reagent);
    let before_tuning = round.plot().unwrap();
    assert_eq!(before_tuning.ready_at, Some(ready));
    round.command("Use", ButtonState::Down, Some(garden.tray), false);
    assert_eq!(round.plot(), Some(before_tuning));
    assert_eq!(remaining_charges(&round, reagent), 2);
    round.observe(
        "unbound_charge_request",
        "rejected_with_unchanged_plot",
        garden.tray,
        json!({
            "seed_identity": round.plot().unwrap().seed, "ready_tick": ready.0,
            "charges": remaining_charges(&round, reagent)
        }),
    );

    round.use_target(garden.tray);
    let tuned = Plot {
        variant: CropVariant::Prism,
        ..before_tuning
    };
    assert_eq!(round.plot(), Some(tuned));
    assert_eq!(remaining_charges(&round, reagent), 1);
    round.observe(
        "bound_prism_charge",
        "one_charge_and_preserved_deadline",
        garden.tray,
        json!({
            "cartridge": round.net(reagent), "charges": remaining_charges(&round, reagent),
            "variant": format!("{:?}", round.plot().unwrap().variant),
            "seed_identity": round.plot().unwrap().seed,
            "ready_before": ready.0, "ready_after": round.plot().unwrap().ready_at.unwrap().0
        }),
    );
    round.use_target(garden.tray);
    assert_eq!(round.plot(), Some(tuned));
    assert_eq!(remaining_charges(&round, reagent), 1);
    round.observe(
        "duplicate_prism_charge",
        "no_second_charge",
        garden.tray,
        json!({
            "cartridge": round.net(reagent), "charges": remaining_charges(&round, reagent),
            "ready_tick": round.plot().unwrap().ready_at.unwrap().0
        }),
    );
    round.drop();
    round.use_target(garden.tray);
    assert_eq!(round.output_count(), 0);
    assert!(round.server.tick() < ready);
    round.observe(
        "early_prism_harvest",
        "no_output_before_deadline",
        garden.tray,
        json!({"ready_tick": ready.0, "output_count": round.output_count()}),
    );
    round.advance_ticks(ready.0 - round.server.tick().0);

    let tuned_fruit = harvest(&mut round, CropVariant::Prism, tuned_seed);
    let fruit_net = round.net(tuned_fruit);
    round.observe(
        "charged_prism_harvest",
        "prism_fruit_and_lineage",
        tuned_fruit,
        json!({
            "seed_lineage": round.world().get::<GardenItem>(tuned_fruit).unwrap().lineage,
            "ready_tick": ready.0, "charges": remaining_charges(&round, reagent)
        }),
    );
    let descendant = extract(&mut round, tuned_fruit, CropVariant::Prism, tuned_seed);
    let descendant_packet = round.net(descendant);
    round.observe(
        "prism_seed_extracted",
        "consumed_fruit_and_preserved_variant",
        descendant,
        json!({
            "fruit": fruit_net, "seed_lineage": round.world().get::<GardenItem>(descendant).unwrap().lineage,
            "seed_identity": round.world().get::<Item>(descendant).unwrap().identity()
        }),
    );
    let descendant_seed = plant(&mut round, descendant, CropVariant::Prism);
    let ready = tend(&mut round, water, feed);
    round.advance_ticks(ready.0 - round.server.tick().0);
    let inherited_fruit = harvest(&mut round, CropVariant::Prism, descendant_seed);
    assert_eq!(remaining_charges(&round, reagent), 1);
    round.observe(
        "inherited_prism_harvest",
        "descendant_fruit_without_charge",
        inherited_fruit,
        json!({
            "source_packet": descendant_packet, "seed_identity": descendant_seed,
            "seed_lineage": round.world().get::<GardenItem>(inherited_fruit).unwrap().lineage,
            "charges": remaining_charges(&round, reagent)
        }),
    );

    let old_tray = round.net(garden.tray);
    let old_reagent = round.net(reagent);
    round.action(
        "request_restart_control",
        json!({"previous_tray": old_tray}),
    );
    round
        .server
        .runtime_mut()
        .rounds_mut()
        .request_end("F39 restart control");
    round.server.step(32);
    assert_eq!(round.server.runtime().rounds().phase(), RoundPhase::Lobby);
    assert!(round.world().resource::<Garden>().is_none());
    assert!(!round.world().exists(reagent));
    assert!(!round.world().exists(inherited_fruit));
    round.action("ready_and_restart", json!({"previous_round": garden.round}));
    round.server.set_ready(round.seat, true);
    round.server.runtime_mut().rounds_mut().request_start();
    round.server.step(2);
    round.verify_reloaded_map(&mut verify_map);
    assert_eq!(round.garden().round, garden.round + 1);
    assert!(round.plot().is_none());
    assert_eq!(round.output_count(), 0);
    let new_starter = round.ground_item(SEED, STARTER_SEED_CELL);
    assert_origin(&round, new_starter, CropVariant::Lumen, None);
    let new_reagent = round.ground_item(PRISM_CHARGE, PRISM_CHARGE_CELL);
    assert_eq!(remaining_charges(&round, new_reagent), 2);
    round.observe(
        "fresh_round_prism_reset",
        "fresh_cartridge_and_lumen_seed",
        round.garden().tray,
        json!({
            "previous_tray": old_tray, "old_cartridge": old_reagent,
            "new_round": round.garden().round, "new_cartridge": round.net(new_reagent),
            "charges": remaining_charges(&round, new_reagent), "new_seed": round.net(new_starter),
            "plot_present": round.plot().is_some(), "output_count": round.output_count()
        }),
    );
    round.evidence
}

pub(crate) fn run_prism(
    server: &mut TestServer,
    root: Option<&Path>,
    verify_map: impl FnMut(&World) -> MapWitness,
) {
    let run = run_prism_garden(server, verify_map);
    if let Some(root) = root {
        super::evidence::write_case(
            root,
            run,
            &[
                "One virtual player uses normal Ready, Botanist admission and the mapped Hydroponics start",
                "The author-owned Prism cartridge is installed by the variant profile on the unchanged Grand map",
                "Bound pickup, walking, Drop and targeted Use drive the physical route through three crops",
                "Empty, mature, duplicate and unbound requests and an early harvest are denial controls",
                "The operator advances game ticks and ends the round only for the separate fresh workspace check",
            ],
        );
    }
}
