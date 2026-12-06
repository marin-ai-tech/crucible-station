use crucible_ecs::{Component, EntityUid, NetworkPolicy, SystemInit, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::{InteractUsing, InteractionKind, release_held_at};
use crucible_map::{Transform, Vec2};

use crate::{Solution, set_temperature};

#[derive(Default)]
pub struct SolutionHeater {
    heating: Option<EntityUid>,
}

impl Component for SolutionHeater {}

impl SolutionHeater {
    pub fn heating(&self) -> Option<EntityUid> {
        self.heating
    }
}

/// Registers a heater under the component name used by the extension and its client.
pub fn register_solution_heater(ctx: &mut RegisterContext<'_>, component_name: &'static str) {
    ctx.component(
        ComponentSpec::<SolutionHeater>::new(component_name)
            .from_default()
            .network(NetworkPolicy::AllViewers),
    );
}

/// Accepts containers that satisfy the extension's vessel policy.
pub fn subscribe_solution_heater(
    init: &mut SystemInit<'_>,
    accepts: fn(&World, EntityUid) -> bool,
) {
    init.subscribe::<SolutionHeater, InteractUsing, _>(move |world, heater, event| {
        if event.handled {
            return;
        }
        let InteractionKind::Using { used } = event.request.kind else {
            return;
        };
        if !world.has::<Solution>(used)
            || !accepts(world, used)
            || world
                .get::<SolutionHeater>(heater)
                .is_none_or(|device| device.heating.is_some())
            || !release_held_at(
                world,
                event.request.actor,
                used,
                heater,
                Vec2::new(0.0, 0.25),
            )
        {
            return;
        }
        if let Some(device) = world.get_mut::<SolutionHeater>(heater) {
            device.heating = Some(used);
            world.dirty::<SolutionHeater>(heater);
        }
        event.handled = true;
    });
}

/// Applies heat through the reaction engine while the vessel stays on its heater.
pub fn update_solution_heaters(
    world: &mut World,
    delta: f32,
    kelvin_per_second: f32,
    heated: impl Fn(&World, EntityUid, f32, &Solution),
) {
    let mut plates = world.query::<SolutionHeater>();
    while let Some(heater) = plates.next(world) {
        let Some(item) = world
            .get::<SolutionHeater>(heater)
            .and_then(SolutionHeater::heating)
        else {
            continue;
        };
        if world.get::<Transform>(item).and_then(Transform::parent) != Some(heater) {
            world.get_mut::<SolutionHeater>(heater).unwrap().heating = None;
            world.dirty::<SolutionHeater>(heater);
            continue;
        }
        let Some(solution) = world.get::<Solution>(item) else {
            continue;
        };
        let previous = solution.temperature();
        if set_temperature(world, item, previous + kelvin_per_second * delta).is_ok()
            && let Some(solution) = world.get::<Solution>(item)
        {
            heated(world, item, previous, solution);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use crucible_ecs::ComponentRegistration;
    use crucible_map::{create_grid, create_map, set_parent_with, spawn_at};

    use super::*;
    use crate::definitions::{Catalog, Reaction};
    use crate::{Mixture, Quantity};

    #[test]
    fn heating_applies_reactions_and_ends_when_the_vessel_leaves() {
        let mut builder = World::builder();
        crucible_map::register(&mut builder).unwrap();
        builder
            .register_component(ComponentRegistration::new::<Solution>("Solution", "test"))
            .unwrap();
        builder
            .register_component(ComponentRegistration::new::<SolutionHeater>(
                "Heater", "test",
            ))
            .unwrap();
        let (mut world, _) = builder.build().unwrap();
        let mut catalog = Catalog::default();
        catalog
            .substances
            .insert("Input".to_owned(), Default::default());
        catalog
            .substances
            .insert("Product".to_owned(), Default::default());
        let amount = Quantity::from_raw(500);
        let input = Mixture::try_from_parts([("Input", amount)]).unwrap();
        catalog.reactions.push(Reaction {
            id: "WarmReaction".to_owned(),
            priority: 0,
            minimum_temperature: 300.0,
            maximum_temperature: 400.0,
            inputs: input.clone(),
            products: Mixture::try_from_parts([("Product", amount)]).unwrap(),
        });
        world.insert_resource(Arc::new(catalog));
        let (_, map) = create_map(&mut world);
        let grid = create_grid(&mut world, map, Vec2::ZERO).unwrap();
        let heater = spawn_at(&mut world, grid, Vec2::ZERO).unwrap();
        let vessel = spawn_at(&mut world, heater, Vec2::new(0.0, 0.25)).unwrap();
        world
            .add_component(vessel, Solution::new(amount, 294.0, input).unwrap())
            .unwrap();
        world
            .add_component(
                heater,
                SolutionHeater {
                    heating: Some(vessel),
                },
            )
            .unwrap();

        update_solution_heaters(&mut world, 1.0, 8.0, |_, _, _, _| {});
        let solution = world.get::<Solution>(vessel).unwrap();
        assert_eq!(solution.temperature(), 302.0);
        assert_eq!(solution.contents().amount("Input"), Quantity::from_raw(0));
        assert_eq!(solution.contents().amount("Product"), amount);

        set_parent_with(&mut world, vessel, grid, Vec2::new(1.0, 0.0), 0.0).unwrap();
        update_solution_heaters(&mut world, 1.0, 8.0, |_, _, _, _| {});
        assert_eq!(world.get::<SolutionHeater>(heater).unwrap().heating(), None);
        assert_eq!(world.get::<Solution>(vessel).unwrap().temperature(), 302.0);
    }
}
