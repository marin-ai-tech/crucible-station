//! Opt-in placement of the canonical Grand B-10 fixtures on the authored map.
use crucible_access::AccessDoor;
use crucible_ecs::{EntityUid, World};
use crucible_ext::SpawnExt;
use crucible_map::{Transform, Vec2, place};
use crucible_power_grid::door_wiring::{attach_wiring_panel, has_wiring_panel};

const GRAND_FIXTURE_PANEL: &str = "DoorWiringLivePulseDoor";
const GRAND_FIXTURE_DOOR: Vec2 = Vec2::new(21.5, 43.5);
const GRAND_FIXTURE_TOOLS: [(&str, Vec2); 3] = [
    ("Screwdriver", Vec2::new(22.5, 42.5)),
    ("DoorWiringTestCutter", Vec2::new(22.5, 43.5)),
    ("DoorWiringTestPulser", Vec2::new(22.5, 44.5)),
];

struct GrandWireFixture;

/// Enables the authored Grand wiring fixture in this world.
pub fn enable_grand_wire_fixture(world: &mut World) {
    world.insert_resource(GrandWireFixture);
}

pub(crate) fn install_grand_fixture(
    world: &mut World,
    grid: EntityUid,
    mapped: impl IntoIterator<Item = EntityUid>,
) -> Result<(), String> {
    if world.resource::<GrandWireFixture>().is_none() {
        return Ok(());
    }
    let mut doors = mapped.into_iter().filter(|&uid| {
        world.has::<AccessDoor>(uid)
            && world.get::<Transform>(uid).is_some_and(|pose| {
                pose.anchored()
                    && pose.parent() == Some(grid)
                    && pose.local_position() == GRAND_FIXTURE_DOOR
            })
    });
    let door = doors
        .next()
        .ok_or("Grand wiring fixture could not find its mapped airlock")?;
    if doors.next().is_some() || has_wiring_panel(world, door) {
        return Err("Grand wiring fixture needs one unconfigured mapped airlock".into());
    }
    let mut tools = Vec::with_capacity(GRAND_FIXTURE_TOOLS.len());
    let result = (|| {
        for (prototype, position) in GRAND_FIXTURE_TOOLS {
            let uid = world
                .spawn_prototype(prototype)
                .map_err(|error| error.to_string())?;
            tools.push(uid);
            place(world, uid, Some(grid), position, 0.0).map_err(|error| error.to_string())?;
        }
        attach_wiring_panel(world, door, GRAND_FIXTURE_PANEL)
    })();
    if result.is_err() {
        for tool in tools {
            world.delete(tool);
        }
    }
    result
}
