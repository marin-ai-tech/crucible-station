//! Optional player-input bridge for opt-in construction context actions.
use crucible_ecs::{System, SystemInit, World};
use crucible_ext::{CoreModule, RegisterContext};
use crucible_interaction::{
    ContextRequest, Hands, LocalizedMessage, SELECT_CONTEXT_ACTION,
    perform_any_unique_context_action_by_label,
};
use crucible_loc::{FluentArgs, Localization};
use crucible_replication::{ClientEventReceived, NeutralValue};

use crate::ConstructionActionMenu;

/// Input bridge enabled explicitly by an extension.
pub struct ConstructionContextInputModule;
impl CoreModule for ConstructionContextInputModule {
    fn id(&self) -> &'static str {
        "construction-context-input"
    }
    fn dependencies(&self) -> &'static [&'static str] {
        &["crafting", "replication"]
    }
    fn register(&self, ctx: &mut RegisterContext<'_>) {
        ctx.system(InputSystem);
    }
}

struct InputSystem;
impl System for InputSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<Hands, ClientEventReceived, _>(|world, actor, input| {
            if input.context_handled || input.event.name.as_ref() != SELECT_CONTEXT_ACTION {
                return;
            }
            let (Some(NeutralValue::Entity(net)), Some(NeutralValue::Str(text))) = (
                input.event.value.field("target"),
                input.event.value.field("text"),
            ) else {
                return;
            };
            let Some(target) = world.entity_by_net(*net) else {
                return;
            };
            if !world.has::<ConstructionActionMenu>(target) {
                return;
            }
            input.context_handled = true;
            let request = ContextRequest {
                actor,
                target,
                range: 2.0,
            };
            let _ = perform_any_unique_context_action_by_label(world, request, text, display);
        });
    }
}

// Match the protocol-neutral label rendering contract including argument and fallback behavior.
fn display(world: &World, message: &LocalizedMessage) -> String {
    let mut args = FluentArgs::new();
    for (key, value) in &message.arguments {
        args.set(key.as_str(), value.as_str());
    }
    world
        .resource::<Localization>()
        .and_then(|loc| loc.format(&loc.default_lang().to_string(), &message.key, Some(&args)))
        .unwrap_or_else(|| message.key.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn label_format_uses_default_language_arguments_and_fallback() {
        let mut loc = Localization::new("en-US").unwrap();
        loc.add_resource("en-US", "test.ftl", "build-label = Build { $material }\n")
            .unwrap();
        let mut builder = World::builder();
        builder.insert_resource(loc);
        let (world, _) = builder.build().unwrap();
        let mut label = LocalizedMessage::new("build-label");
        label.arguments.insert("material".into(), "steel".into());
        assert_eq!(display(&world, &label), "Build steel");
        assert_eq!(
            display(&world, &LocalizedMessage::new("missing-key")),
            "missing-key"
        );
    }
}
