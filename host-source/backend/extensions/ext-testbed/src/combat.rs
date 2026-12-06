//! Observation of authoritative combat outcomes on the Testbed.

use crucible_combat::{CombatResolved, GuardChanged, ProjectileResolved};
use crucible_damage::BeforeDamageChanged;
use crucible_ecs::{Cancellable, Component, ComponentStartup, System, SystemInit};
use crucible_ext::{ComponentSpec, RegisterContext};

#[derive(Default)]
pub struct CombatObservations {
    pub requests: Vec<CombatResolved>,
    pub projectiles: Vec<ProjectileResolved>,
    pub guards: Vec<GuardChanged>,
}

#[derive(Default)]
pub struct CancelCombatDamage;
impl Component for CancelCombatDamage {}

#[derive(Default)]
struct RejectProjectileStartup;
impl Component for RejectProjectileStartup {}

struct ObserveCombat;

impl System for ObserveCombat {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<CombatResolved, _>(|world, ev| {
            world
                .resource_mut::<CombatObservations>()
                .unwrap()
                .requests
                .push(ev.clone());
        });
        init.subscribe_broadcast::<ProjectileResolved, _>(|world, ev| {
            world
                .resource_mut::<CombatObservations>()
                .unwrap()
                .projectiles
                .push(ev.clone());
        });
        init.subscribe_broadcast::<GuardChanged, _>(|world, ev| {
            world
                .resource_mut::<CombatObservations>()
                .unwrap()
                .guards
                .push(*ev);
        });
        init.subscribe::<CancelCombatDamage, BeforeDamageChanged, _>(|_, _, event| event.cancel());
        init.subscribe::<RejectProjectileStartup, ComponentStartup, _>(|world, entity, _| {
            world.queue_delete(entity);
        });
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.resource(CombatObservations::default())
        .component(
            ComponentSpec::<CancelCombatDamage>::new("TestCancelCombatDamage").from_default(),
        )
        .component(
            ComponentSpec::<RejectProjectileStartup>::new("TestRejectProjectileStartup")
                .from_default(),
        )
        .system(ObserveCombat);
}
