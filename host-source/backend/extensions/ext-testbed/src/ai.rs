//! Original AI scenario operations and evidence on the Testbed.

use crucible_ai::{AiContactApplied, AiController};
use crucible_damage::{DamageAmount, DamageSpecifier, apply_damage};
use crucible_ecs::{Cancellable, Component, EntityUid, System, SystemInit, World};
use crucible_effects::{Effect, EffectRegistry};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_interaction::InteractionAttempt;
use crucible_proto::{FieldDef, FieldType};

#[derive(Default)]
pub struct TestAiProbe {
    pub contacts: Vec<AiContactApplied>,
}

impl Component for TestAiProbe {}

#[derive(Default)]
pub struct TestRejectAi;

impl Component for TestRejectAi {}

struct ObserveAi;

impl System for ObserveAi {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<TestAiProbe, AiContactApplied, _>(|world, actor, event| {
            world
                .get_mut::<TestAiProbe>(actor)
                .unwrap()
                .contacts
                .push(*event);
        });
        init.subscribe::<TestRejectAi, InteractionAttempt, _>(|world, _, event| {
            if world.has::<AiController>(event.request().actor) {
                event.cancel();
            }
        });
    }
}

struct Impact(DamageAmount);

impl Effect for Impact {
    fn apply(&self, world: &mut World, target: EntityUid) {
        let mut damage = DamageSpecifier::default();
        damage.set("TestImpact", self.0);
        apply_damage(world, target, damage)
            .expect("contact is checked by the regular damage pipeline");
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<TestAiProbe>::new("TestAiProbe").from_default())
        .component(ComponentSpec::<TestRejectAi>::new("TestRejectAi").from_default())
        .system(ObserveAi);
    EffectRegistry::register_effect(
        ctx,
        "TestAiImpact",
        vec![FieldDef::new("amount", FieldType::Int)],
        |node| {
            let amount = node
                .get("amount")
                .and_then(|field| field.as_str())
                .and_then(|text| text.parse::<i32>().ok())
                .filter(|&amount| amount > 0)
                .ok_or("a positive damage amount in hundredths is required")?;
            Ok(Box::new(Impact(DamageAmount::from_raw(amount))))
        },
    );
}
