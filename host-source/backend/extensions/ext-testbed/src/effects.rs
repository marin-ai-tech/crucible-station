//! Test effect and condition types, and invoking a block from the current set of prototypes.

use crucible_ecs::{Component, EntityUid, World};
use crucible_effects::{ApplyOutcome, Condition, Effect, EffectRegistry};
use crucible_ext::{ComponentSpec, Prototypes, RegisterContext};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, parse_bool};

const KIND: &str = "testEffects";

/// The number that the test handlers check and change.
#[derive(Default)]
pub struct TestEffectValue(pub i64);

impl Component for TestEffectValue {}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.component(ComponentSpec::<TestEffectValue>::new("TestEffectValue").from_default())
        .prototype_kind(KindDef::plain(
            KIND,
            vec![FieldDef::new("block", EffectRegistry::field_type())],
        ));
    EffectRegistry::register_condition(
        ctx,
        "TestValueAtLeast",
        vec![FieldDef::new("value", FieldType::Int)],
        |node| Ok(Box::new(ValueAtLeast(integer(node, 0)?))),
    );
    EffectRegistry::register_condition(ctx, "TestUnexpectedCondition", Vec::new(), |_| {
        Ok(Box::new(UnexpectedCondition))
    });
    EffectRegistry::register_effect(
        ctx,
        "TestAddValue",
        vec![FieldDef::new("value", FieldType::Int)],
        |node| Ok(Box::new(ChangeValue::Add(integer(node, 0)?))),
    );
    EffectRegistry::register_effect(
        ctx,
        "TestMultiplyValue",
        vec![FieldDef::new("value", FieldType::Int)],
        |node| Ok(Box::new(ChangeValue::Multiply(integer(node, 1)?))),
    );
    EffectRegistry::register_effect(
        ctx,
        "TestDeleteTarget",
        vec![FieldDef::new("queued", FieldType::Bool)],
        |node| {
            let queued = node.get("queued").map_or(Ok(false), |value| {
                value
                    .as_str()
                    .and_then(parse_bool)
                    .ok_or_else(|| "field queued must be a boolean".to_owned())
            })?;
            Ok(Box::new(DeleteTarget { queued }))
        },
    );
}

fn integer(node: &Node, default: i64) -> Result<i64, String> {
    node.get("value").map_or(Ok(default), |value| {
        value
            .as_str()
            .and_then(|text| text.parse().ok())
            .ok_or_else(|| "field value must be an integer".to_owned())
    })
}

struct ValueAtLeast(i64);

impl Condition for ValueAtLeast {
    fn evaluate(&self, world: &World, target: EntityUid) -> bool {
        world
            .get::<TestEffectValue>(target)
            .is_some_and(|value| value.0 >= self.0)
    }
}

struct UnexpectedCondition;

impl Condition for UnexpectedCondition {
    fn evaluate(&self, _: &World, _: EntityUid) -> bool {
        panic!("this condition must be skipped");
    }
}

enum ChangeValue {
    Add(i64),
    Multiply(i64),
}

impl Effect for ChangeValue {
    fn apply(&self, world: &mut World, target: EntityUid) {
        let value = world
            .get_mut::<TestEffectValue>(target)
            .expect("the test effect must receive a target with TestEffectValue");
        value.0 = match *self {
            Self::Add(delta) => value.0.saturating_add(delta),
            Self::Multiply(factor) => value.0.saturating_mul(factor),
        };
    }
}

struct DeleteTarget {
    queued: bool,
}

impl Effect for DeleteTarget {
    fn apply(&self, world: &mut World, target: EntityUid) {
        if self.queued {
            assert!(world.queue_delete(target));
        } else {
            assert!(world.delete(target));
        }
    }
}

/// Reads a test block by identifier from the active set of prototypes and applies it.
pub fn apply_effects(
    world: &mut World,
    prototype: &str,
    target: EntityUid,
) -> Result<ApplyOutcome, String> {
    let node = world
        .resource::<Prototypes>()
        .and_then(|prototypes| prototypes.set.get(KIND, prototype))
        .and_then(|entry| entry.field("block"))
        .ok_or_else(|| format!("prototype block `{prototype}` not found"))?;
    let registry = world
        .resource::<EffectRegistry>()
        .ok_or_else(|| "effects module is not registered".to_owned())?;
    let block = registry.decode(node)?;
    Ok(block.apply(world, target))
}
