use crucible_access::{AccessDoor, AccessReader, apply_access_profile, check_worn_access};
use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{
    Hands, INTERACTION_FEEDBACK, InteractionKind, InteractionRequest, active_hand_item,
    check_hand_interaction, check_reach,
};
use crucible_items::{EquipmentLocation, Item, equipment_location, move_to_slot};
use crucible_loop::RoundRestartCleanup;
use crucible_map::{
    LoadedMap, TileDefinitions, Transform, Vec2, Vector2i, entities_on_tile, get_tile,
    set_parent_with,
};
use crucible_physics::ecs::Fixtures;
use crucible_players::NetUserId;
use crucible_replication::{
    ButtonState, EventTarget, InputCommandReceived, NeutralValue, send_network_event,
};

use crucible_roles::bound_input_owner as bound_owner;
use crucible_transport::supply::present;

use self::station_grand_chemistry::{current_round, mount};

const WEST_FILE_UID: u32 = 3430;
const WEST_ACCESS_PROFILE: &str = "CrucibleGrandArmoryAndBrig";
const WEST_CELL: Vector2i = Vector2i::new(60, 15);
const EAST_CELL: Vector2i = Vector2i::new(73, 15);
const NORTH_CELL: Vector2i = Vector2i::new(66, 22);
const RACK_CELL: Vector2i = Vector2i::new(68, 14);
const GATE_PROTOTYPE: &str = "CrucibleGrandArmoryGate";
pub(crate) const RACK_PROTOTYPE: &str = "CrucibleGrandArmoryRack";
const ISSUE_PROTOTYPE: &str = "CrucibleGrandArmoryPistol";
const RACK_SLOT: &str = "armory_issue";
const RANGE: f32 = 2.0;

#[derive(Clone, Copy, Eq, PartialEq)]
struct Installation {
    round: u32,
    grid: EntityUid,
    #[allow(dead_code)] // Only the canonical route needs to identify the individual gates.
    west: EntityUid,
    #[allow(dead_code)]
    east: EntityUid,
    #[allow(dead_code)]
    north: EntityUid,
    rack: EntityUid,
    item: EntityUid,
}

struct Armory {
    installation: Installation,
    issued_to: Option<EntityUid>,
}

fn center(cell: Vector2i) -> Vec2 {
    Vec2::new(cell.x as f32 + 0.5, cell.y as f32 + 0.5)
}

fn fixed(world: &World, grid: EntityUid, entity: EntityUid, cell: Vector2i) -> bool {
    !world.terminating_or_deleted(entity)
        && world.get::<Transform>(entity).is_some_and(|pose| {
            pose.anchored() && pose.parent() == Some(grid) && pose.local_position() == center(cell)
        })
}

pub(crate) fn install(
    world: &mut World,
    loaded: &LoadedMap,
    grid: EntityUid,
    round: u32,
) -> Result<(), String> {
    let west = loaded
        .entities
        .get(WEST_FILE_UID)
        .ok_or("Grand west armory passage is missing")?;
    let reader = world
        .get::<AccessReader>(west)
        .ok_or("Grand west armory passage has no reader")?;
    if !fixed(world, grid, west, WEST_CELL)
        || !world.has::<AccessDoor>(west)
        || !matches!(reader.alternatives(), [tags] if tags.len() == 1 && tags.contains("Brig"))
    {
        return Err("Grand west armory passage does not match its authored gate".into());
    }
    let (reader_identity, reader_revision) = (reader.identity(), reader.revision());
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .ok_or("Grand armory needs FloorSteel")?;
    for cell in [EAST_CELL, NORTH_CELL, RACK_CELL] {
        if get_tile(world, grid, cell).is_none_or(|tile| tile.type_id != steel)
            || entities_on_tile(world, grid, cell)
                .into_iter()
                .any(|entity| world.has::<Fixtures>(entity) || world.has::<Item>(entity))
        {
            return Err(format!("Grand armory needs a free deck tile at {cell:?}"));
        }
    }
    let mut created = Vec::new();
    let result = (|| {
        let east = mount(
            world,
            &mut created,
            grid,
            GATE_PROTOTYPE,
            center(EAST_CELL),
            true,
        )?;
        let north = mount(
            world,
            &mut created,
            grid,
            GATE_PROTOTYPE,
            center(NORTH_CELL),
            true,
        )?;
        let rack = mount(
            world,
            &mut created,
            grid,
            RACK_PROTOTYPE,
            center(RACK_CELL),
            true,
        )?;
        let item = mount(
            world,
            &mut created,
            grid,
            ISSUE_PROTOTYPE,
            center(RACK_CELL),
            false,
        )?;
        for gate in [east, north] {
            present(world, gate, Some("Airlock"), "armory access airlock")?;
        }
        present(world, item, Some("WeaponPistolMk58"), "armory Mk 58")?;
        move_to_slot(world, item, None, rack, RACK_SLOT).map_err(|error| error.to_string())?;
        set_parent_with(world, item, rack, Vec2::ZERO, 0.0).map_err(|error| error.to_string())?;
        if !apply_access_profile(
            world,
            west,
            WEST_ACCESS_PROFILE,
            reader_identity,
            reader_revision,
        ) {
            return Err("Could not apply the combined armory and brig rule".to_owned());
        }
        Ok(Installation {
            round,
            grid,
            rack,
            item,
            west,
            east,
            north,
        })
    })();
    match result {
        Ok(installation) => {
            world.insert_resource(Armory {
                installation,
                issued_to: None,
            });
            Ok(())
        }
        Err(error) => {
            for entity in created {
                world.delete(entity);
            }
            Err(error)
        }
    }
}

fn current(world: &World) -> Option<Installation> {
    let installation = world.resource::<Armory>()?.installation;
    (current_round(world) == Some(installation.round)
        && !world.terminating_or_deleted(installation.grid))
    .then_some(installation)
}

fn use_rack(world: &mut World, actor: EntityUid, input: &InputCommandReceived) -> Option<()> {
    if input.function.as_ref() != "Use" || input.state != ButtonState::Down {
        return None;
    }
    let origin = input.origin?;
    let user = bound_owner(world, actor, origin)?.clone();
    let armory = current(world)?;
    let rack = world.entity_by_net(input.target?)?;
    if rack != armory.rack || active_hand_item(world, actor).ok()?.is_some() {
        return None;
    }
    let request = InteractionRequest {
        actor,
        target: rack,
        kind: InteractionKind::Hand,
        range: RANGE,
    };
    check_hand_interaction(world, request).ok()?;
    if current(world) != Some(armory)
        || bound_owner(world, actor, origin) != Some(&user)
        || active_hand_item(world, actor).ok()?.is_some()
        || !fixed(world, armory.grid, rack, RACK_CELL)
        || check_reach(world, request).is_err()
    {
        return None;
    }
    if !check_worn_access(world, actor, rack) {
        tell(world, user, "The rack needs a worn Armory credential.");
        return None;
    }
    if world.resource::<Armory>()?.issued_to.is_some() {
        tell(world, user, "The armory rack is empty.");
        return None;
    }
    let location = equipment_location(world, armory.item)?.clone();
    if location.owner != rack || location.slot != RACK_SLOT {
        return None;
    }
    let hand = EquipmentLocation {
        owner: actor,
        slot: world.get::<Hands>(actor)?.active_slot().to_owned(),
    };
    equip_from_rack(world, armory.item, &location, &hand)?;
    world.dirty::<Hands>(actor);
    world.resource_mut::<Armory>()?.issued_to = Some(actor);
    tell(world, user, "You take the armory's unloaded Mk 58.");
    Some(())
}

fn equip_from_rack(
    world: &mut World,
    item: EntityUid,
    rack: &EquipmentLocation,
    hand: &EquipmentLocation,
) -> Option<()> {
    move_to_slot(world, item, Some(rack), hand.owner, &hand.slot).ok()?;
    if let Err(error) = set_parent_with(world, item, hand.owner, Vec2::ZERO, 0.0) {
        if let Err(rollback) = move_to_slot(world, item, Some(hand), rack.owner, &rack.slot) {
            tracing::error!(%error, %rollback, ?item, "armory issue rollback failed");
        }
        return None;
    }
    Some(())
}

fn tell(world: &mut World, user: NetUserId, message: &str) {
    send_network_event(
        world,
        EventTarget::Player(user),
        INTERACTION_FEEDBACK,
        NeutralValue::str(message),
    );
}

struct GrandArmory;

impl System for GrandArmory {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, InputCommandReceived, _>(|world, actor, input| {
            let _ = use_rack(world, actor, input);
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if world
                .resource::<Armory>()
                .is_some_and(|armory| armory.installation.round == event.round)
            {
                world.remove_resource::<Armory>();
            }
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(GrandArmory);
}
