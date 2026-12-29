//! Single atmospheric release owned by an authored round rule.

use crucible_ecs::{EntityUid, System, SystemInit, World};
use crucible_environment::{
    CellKey, CellSeed, GasCellObserver, GasMixture, install_gas_cell_observer,
    queue_next_gas_release, remove_cell, sample, set_cell,
};
use crucible_ext::{RegisterContext, SpawnExt};
use crucible_loop::{RoundRestartCleanup, RoundStarted};
use crucible_map::{
    TileDefinitions, Transform, Vec2, Vector2i, anchor, entities_on_tile, get_tile, set_parent_with,
};
use crucible_physics::ecs::Physics;
use crucible_rounds::{RoundRuleInvoked, active_preset};

const CELL_VOLUME: f64 = 2500.0;
const CELL_TEMPERATURE: f64 = 293.15;

#[derive(Clone, Copy)]
pub struct ReleasePolicy {
    pub preset: &'static str,
    pub event: &'static str,
    pub rule: &'static str,
    pub emitter: &'static str,
    pub floor: &'static str,
    pub deck: Vector2i,
    pub substance: &'static str,
}

impl ReleasePolicy {
    fn position(self) -> Vec2 {
        Vec2::new(self.deck.x as f32 + 0.5, self.deck.y as f32 + 0.5)
    }
}

#[derive(Clone, Copy)]
struct Site {
    policy: ReleasePolicy,
    round: u32,
    map: EntityUid,
    emitter: EntityUid,
    cell: CellKey,
    attempted: bool,
}

impl Site {
    fn live(self, world: &World, round: u32) -> bool {
        self.round == round
            && active_preset(world) == Some(self.policy.preset)
            && !world.terminating_or_deleted(self.emitter)
            && !world.terminating_or_deleted(self.map)
            && world
                .entity_meta(self.emitter)
                .and_then(|meta| meta.prototype())
                == Some(self.policy.emitter)
            && world.get::<Transform>(self.emitter).is_some_and(|t| {
                t.map_uid() == Some(self.map)
                    && t.parent() == Some(self.cell.grid)
                    && t.anchored()
                    && t.local_position() == self.policy.position()
            })
    }
}

pub fn install(
    world: &mut World,
    map: EntityUid,
    grid: EntityUid,
    round: u32,
    policy: ReleasePolicy,
) -> Result<EntityUid, String> {
    let steel = world
        .resource::<TileDefinitions>()
        .and_then(|tiles| tiles.id(policy.floor))
        .ok_or("Atmosphere release requires an authored floor")?;
    let cell = CellKey::new(grid, policy.deck);
    if active_preset(world) != Some(policy.preset)
        || world.resource::<Site>().is_some()
        || get_tile(world, grid, policy.deck).is_none_or(|tile| tile.type_id != steel)
        || sample(world, cell).cell.is_some()
        || entities_on_tile(world, grid, policy.deck)
            .into_iter()
            .any(|entity| {
                world
                    .get::<Physics>(entity)
                    .is_some_and(|physics| physics.can_collide)
            })
    {
        return Err("Atmosphere release site is unavailable or occupied".into());
    }
    let air = GasMixture::try_from_moles([("Oxygen", 22.0), ("Nitrogen", 82.0)])
        .map_err(|error| error.to_string())?;
    let emitter = world
        .spawn_prototype(policy.emitter)
        .map_err(|error| error.to_string())?;
    let result = (|| {
        set_parent_with(world, emitter, grid, policy.position(), 0.0)
            .map_err(|error| error.to_string())?;
        anchor(world, emitter).map_err(|error| error.to_string())?;
        if sample(world, cell).cell.is_some() || world.resource::<Site>().is_some() {
            return Err("Atmosphere release site was claimed during preparation".into());
        }
        set_cell(
            world,
            cell,
            CellSeed::new(CELL_VOLUME, CELL_TEMPERATURE, air),
        )
        .map_err(|error| error.to_string())?;
        world.insert_resource(Site {
            policy,
            round,
            map,
            emitter,
            cell,
            attempted: false,
        });
        Ok(emitter)
    })();
    if result.is_err() {
        world.delete(emitter);
    }
    result
}

fn start(world: &mut World, round: u32) {
    let Some(site) = world.resource::<Site>().copied() else {
        return;
    };
    if site.live(world, round)
        && !world.has::<GasCellObserver>(site.emitter)
        && let Err(error) =
            install_gas_cell_observer(world, site.emitter, site.cell, site.policy.substance)
    {
        tracing::warn!(round, %error, "Atmosphere release observer unavailable");
    }
}

fn schedule(world: &mut World, event: &RoundRuleInvoked) {
    let Some(site) = world.resource::<Site>().copied() else {
        return;
    };
    if event.event != site.policy.event
        || event.ordinal != 0
        || event.tick != world.current_tick()
        || world.terminating_or_deleted(event.entity)
        || world
            .entity_meta(event.entity)
            .and_then(|meta| meta.prototype())
            != Some(site.policy.rule)
    {
        return;
    }

    if site.round != event.round || site.attempted {
        return;
    }
    world
        .resource_mut::<Site>()
        .expect("current leak site")
        .attempted = true;
    if !site.live(world, event.round) || !world.has::<GasCellObserver>(site.emitter) {
        return;
    }
    let release =
        GasMixture::try_from_moles([(site.policy.substance, 2.0)]).expect("authored leak batch");
    if !queue_next_gas_release(world, site.emitter, site.cell, release, CELL_TEMPERATURE) {
        tracing::warn!(round = event.round, entity = ?site.emitter, "Atmosphere release request rejected");
    }
}

struct ScheduledReleaseSystem;

impl System for ScheduledReleaseSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundStarted, _>(|world, event| start(world, event.round));
        init.subscribe_broadcast::<RoundRuleInvoked, _>(|world, event| schedule(world, event));
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, event| {
            if let Some(site) = world
                .resource::<Site>()
                .filter(|site| site.round == event.round)
            {
                remove(world, site.map);
            }
        });
    }
}

/// Where and in what state the scheduled release of the current map is, for adapters that show it
/// (a station event with a place). Setting-agnostic: the substance is a plain ID.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReleaseSite {
    /// The round the release was installed for.
    pub round: u32,
    /// The substance ID the release emits.
    pub substance: &'static str,
    /// The grid of the release cell and the cell on it.
    pub grid: EntityUid,
    pub cell: Vector2i,
    /// The emitter entity.
    pub emitter: EntityUid,
    /// The round rule fired: the batch was requested (once per round).
    pub released: bool,
    /// The emitter still stands where it was installed for the active preset. The release has no
    /// end marker of its own: a released site stays live until the emitter is gone or the round
    /// cleanup removes it.
    pub live: bool,
}

impl ReleaseSite {
    /// The centre of the release cell in grid-local coordinates.
    pub fn position(&self) -> Vec2 {
        Vec2::new(self.cell.x as f32 + 0.5, self.cell.y as f32 + 0.5)
    }
}

/// The scheduled release installed on the current map, if any, before or after its rule fired.
pub fn active_release(world: &World) -> Option<ReleaseSite> {
    let site = world.resource::<Site>().copied()?;
    Some(ReleaseSite {
        round: site.round,
        substance: site.policy.substance,
        grid: site.cell.grid,
        cell: site.policy.deck,
        emitter: site.emitter,
        released: site.attempted,
        live: site.live(world, site.round),
    })
}

/// Removes a release installed on the given map, including after a failed setup.
pub fn remove(world: &mut World, map: EntityUid) {
    if world.resource::<Site>().is_some_and(|site| site.map == map) {
        let site = world.remove_resource::<Site>().expect("owned release site");
        let _ = remove_cell(world, site.cell);
        world.delete(site.emitter);
    }
}

pub fn register(ctx: &mut RegisterContext<'_>) {
    ctx.system(ScheduledReleaseSystem);
}

#[cfg(test)]
mod tests {
    use crucible_map::{create_grid, create_map};

    use super::*;

    const POLICY: ReleasePolicy = ReleasePolicy {
        preset: "TestLeak",
        event: "test-leak",
        rule: "TestLeakRule",
        emitter: "TestLeakEmitter",
        floor: "FloorSteel",
        deck: Vector2i::new(4, 7),
        substance: "TestTracer",
    };

    /// The reader reports the installed site before the rule fires and the released batch after;
    /// without a site there is nothing to show.
    #[test]
    fn active_release_reports_the_site_before_and_after_the_rule() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        let (mut world, _) = builder.build().unwrap();
        assert_eq!(active_release(&world), None);
        let (map, map_id) = create_map(&mut world);
        let grid = create_grid(&mut world, map_id, Vec2::ZERO).unwrap();
        let emitter = world.spawn();
        world.insert_resource(Site {
            policy: POLICY,
            round: 3,
            map,
            emitter,
            cell: CellKey::new(grid, POLICY.deck),
            attempted: false,
        });
        let before = active_release(&world).unwrap();
        assert_eq!(
            (before.round, before.substance, before.grid, before.cell),
            (3, "TestTracer", grid, Vector2i::new(4, 7))
        );
        assert_eq!(before.position(), Vec2::new(4.5, 7.5));
        assert!(!before.released);
        // A bare emitter of no preset and no prototype is not a live site.
        assert!(!before.live);

        world.resource_mut::<Site>().unwrap().attempted = true;
        let after = active_release(&world).unwrap();
        assert!(after.released);
        assert_eq!(after.emitter, emitter);

        remove(&mut world, map);
        assert_eq!(active_release(&world), None);
    }
}
