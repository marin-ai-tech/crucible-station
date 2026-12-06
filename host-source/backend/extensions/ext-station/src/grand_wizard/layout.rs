//! Original Grand Wizard decks and stable gangway destinations.

use crucible_ecs::{EntityUid, World};
use crucible_ext::SpawnExt;
use crucible_light::LightEmitter;
use crucible_map::{
    Map, MapGrid, MapId, Tile, TileDefinitions, Transform, Vec2, Vector2i, anchor, create_grid,
    get_tile, place, set_tile,
};
use crucible_replication::{PresentationName, PrototypeOverride};
use crucible_transport::{
    TransportHandle, bind_checked_transport, transport_translation_is_clear, unbind_transport,
};

use super::shop::Spell;

const LAIR_POSITION: Vec2 = Vec2::new(152.5, 71.0);
const SHUTTLE_POSITION: Vec2 = Vec2::new(147.5, 71.0);
const STATION_BERTH: Vec2 = Vec2::new(113.25, 71.0);
pub(super) const LAIR_SPAWN: Vec2 = Vec2::new(3.5, 2.5);
const LAIR_CONTROL: Vec2 = Vec2::new(0.5, 2.5);
const LAIR_LANDING: Vec2 = Vec2::new(1.5, 2.5);
const STATION_CONTROL: Vec2 = Vec2::new(111.5, 73.5);
const STATION_LANDING: Vec2 = Vec2::new(110.5, 73.5);
const SHUTTLE_EAST_CONTROL: Vec2 = Vec2::new(3.5, 2.5);
const SHUTTLE_WEST_CONTROL: Vec2 = Vec2::new(0.5, 2.5);
const SHUTTLE_LANDING: Vec2 = Vec2::new(2.0, 2.5);
const PILOT: Vec2 = Vec2::new(2.5, 3.5);
const OFFERS: [Vec2; 2] = [Vec2::new(4.5, 2.5), Vec2::new(3.5, 3.5)];

#[derive(Clone, Copy)]
pub(super) struct Endpoint {
    pub(super) control: EntityUid,
    pub(super) grid: EntityUid,
    at: Vec2,
    pub(super) landing: Vec2,
}

impl Endpoint {
    pub(super) fn live(self, world: &World) -> bool {
        !world.terminating_or_deleted(self.control)
            && has_floor(world, self.grid, self.landing)
            && world.get::<Transform>(self.control).is_some_and(|pose| {
                pose.anchored()
                    && pose.parent() == Some(self.grid)
                    && pose.local_position() == self.at
            })
    }
}

pub(super) struct Scene {
    pub(super) endpoints: [[Endpoint; 2]; 2],
    pub(super) lair: EntityUid,
    pub(super) station: EntityUid,
    pub(super) transport: TransportHandle,
    pub(super) arrival: EntityUid,
    pub(super) pilot: EntityUid,
    pub(super) offers: [EntityUid; 2],
    owned: Vec<EntityUid>,
}

impl Scene {
    pub(super) fn offer_at(&self, world: &World, target: EntityUid) -> Option<usize> {
        let index = self.offers.iter().position(|&offer| offer == target)?;
        control_is_mounted(world, target, self.lair, OFFERS[index]).then_some(index)
    }

    pub(super) fn pilot_available(&self, world: &World) -> bool {
        control_is_mounted(world, self.pilot, self.transport.grid(), PILOT)
    }

    pub(super) fn clean_up(&self, world: &mut World) {
        unbind_transport(world, self.transport);
        for &entity in self.owned.iter().rev() {
            world.delete(entity);
        }
    }
}

fn control_is_mounted(world: &World, control: EntityUid, grid: EntityUid, at: Vec2) -> bool {
    !world.terminating_or_deleted(control)
        && world.get::<Transform>(control).is_some_and(|pose| {
            pose.anchored() && pose.parent() == Some(grid) && pose.local_position() == at
        })
}

fn has_floor(world: &World, grid: EntityUid, point: Vec2) -> bool {
    get_tile(world, grid, MapGrid::tile_indices(point)).is_some_and(|tile| !tile.is_empty())
}

fn deck(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    map: MapId,
    position: Vec2,
    name: &str,
    dimensions: Vector2i,
    tile: Tile,
) -> Result<EntityUid, String> {
    let grid = create_grid(world, map, position).ok_or("Wizard deck has no live map")?;
    created.push(grid);
    world
        .add_component(grid, PresentationName(name.into()))
        .map_err(|error| error.to_string())?;
    for y in 0..dimensions.y {
        for x in 0..dimensions.x {
            set_tile(world, grid, Vector2i::new(x, y), tile)
                .ok_or("Wizard deck could not lay its floor")?;
        }
    }
    Ok(grid)
}

fn mounted(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    grid: EntityUid,
    at: Vec2,
    prototype: &str,
    name: &str,
) -> Result<EntityUid, String> {
    if !has_floor(world, grid, at) {
        return Err(format!("{name} needs a live deck tile"));
    }
    let entity = world
        .spawn_prototype(prototype)
        .map_err(|error| error.to_string())?;
    created.push(entity);
    place(world, entity, Some(grid), at, 0.0).map_err(|error| error.to_string())?;
    anchor(world, entity).map_err(|error| error.to_string())?;
    world
        .add_component(entity, PrototypeOverride(Some("SignalButton".into())))
        .map_err(|error| error.to_string())?;
    world
        .add_component(entity, PresentationName(name.into()))
        .map_err(|error| error.to_string())?;
    Ok(entity)
}

fn gangway(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    grid: EntityUid,
    at: Vec2,
    landing: Vec2,
) -> Result<Endpoint, String> {
    if !has_floor(world, grid, landing) {
        return Err("Wizard gangway landing has no floor".into());
    }
    let control = mounted(
        world,
        created,
        grid,
        at,
        "CrucibleWizardControl",
        "Wizard shuttle gangway",
    )?;
    Ok(Endpoint {
        control,
        grid,
        at,
        landing,
    })
}

fn light(
    world: &mut World,
    created: &mut Vec<EntityUid>,
    grid: EntityUid,
    position: Vec2,
) -> Result<(), String> {
    let light = world.spawn();
    created.push(light);
    place(world, light, Some(grid), position, 0.0).map_err(|error| error.to_string())?;
    let emitter = LightEmitter::new(5.0, 170, true).ok_or("Invalid Wizard deck lamp")?;
    world
        .add_component(light, emitter)
        .map_err(|error| error.to_string())?;
    world
        .add_component(light, PrototypeOverride(None))
        .map_err(|error| error.to_string())?;
    Ok(())
}

pub(super) fn stage(
    world: &mut World,
    hub: EntityUid,
    station: EntityUid,
    round: u32,
) -> Result<Scene, String> {
    let map = world
        .get::<Map>(hub)
        .ok_or("Wizard station has no live map")?
        .map_id();
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id("FloorSteel"))
        .map(Tile::new)
        .ok_or("Wizard decks require FloorSteel")?;
    let mut created = Vec::new();
    let result = (|| {
        let lair = deck(
            world,
            &mut created,
            map,
            LAIR_POSITION,
            "Wizard lair",
            Vector2i::new(7, 5),
            steel,
        )?;
        let shuttle = deck(
            world,
            &mut created,
            map,
            SHUTTLE_POSITION,
            "Wizard shuttle",
            Vector2i::new(4, 4),
            steel,
        )?;
        // The same checked hull must fit at the station and on the route from the lair.
        if !transport_translation_is_clear(world, shuttle, STATION_BERTH) {
            return Err("Wizard shuttle has an obstructed approach".into());
        }
        let endpoints = [
            [
                gangway(world, &mut created, lair, LAIR_CONTROL, LAIR_LANDING)?,
                gangway(
                    world,
                    &mut created,
                    shuttle,
                    SHUTTLE_EAST_CONTROL,
                    SHUTTLE_LANDING,
                )?,
            ],
            [
                gangway(
                    world,
                    &mut created,
                    station,
                    STATION_CONTROL,
                    STATION_LANDING,
                )?,
                gangway(
                    world,
                    &mut created,
                    shuttle,
                    SHUTTLE_WEST_CONTROL,
                    SHUTTLE_LANDING,
                )?,
            ],
        ];
        let pilot = mounted(
            world,
            &mut created,
            shuttle,
            PILOT,
            "CrucibleWizardControl",
            "Pilot Wizard shuttle to Grand",
        )?;
        let [arc, moth] = Spell::ALL;
        let offers = [
            mounted(
                world,
                &mut created,
                lair,
                OFFERS[0],
                arc.catalogue_prototype(),
                "Learn Arc Strike (2 WizCoin)",
            )?,
            mounted(
                world,
                &mut created,
                lair,
                OFFERS[1],
                moth.catalogue_prototype(),
                "Learn Moth Form (3 WizCoin)",
            )?,
        ];
        light(world, &mut created, lair, LAIR_SPAWN)?;
        light(world, &mut created, shuttle, SHUTTLE_LANDING)?;
        let arrival = world.spawn();
        created.push(arrival);
        place(world, arrival, Some(hub), STATION_BERTH, 0.0).map_err(|error| error.to_string())?;
        let transport =
            bind_checked_transport(world, round, shuttle).map_err(|error| error.to_string())?;
        Ok(Scene {
            endpoints,
            lair,
            station,
            transport,
            arrival,
            pilot,
            offers,
            owned: Vec::new(),
        })
    })();
    match result {
        Ok(mut scene) => {
            scene.owned = created;
            Ok(scene)
        }
        Err(error) => {
            for entity in created.into_iter().rev() {
                world.delete(entity);
            }
            Err(error)
        }
    }
}
