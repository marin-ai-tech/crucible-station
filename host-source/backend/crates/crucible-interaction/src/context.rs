use std::collections::{BTreeMap, btree_map::Entry};

use crucible_ecs::{EntityUid, World};

use crate::{
    ACTION_CONTEXT, ActionStage, InteractionKind, InteractionReject, InteractionRequest,
    check_actor_action, check_reach,
};

/// A choice of an item from the client action menu.
pub const SELECT_CONTEXT_ACTION: &str = "SelectContextAction";
/// An addressed network feedback event about an interaction.
pub const INTERACTION_FEEDBACK: &str = "InteractionFeedback";

/// A context or inspection query with a range set by the server.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ContextRequest {
    pub actor: EntityUid,
    pub target: EntityUid,
    pub range: f32,
}

impl ContextRequest {
    fn check_reach(self, world: &World) -> Result<(), InteractionReject> {
        check_reach(
            world,
            InteractionRequest {
                actor: self.actor,
                target: self.target,
                kind: InteractionKind::Hand,
                range: self.range,
            },
        )
    }
}

/// A message key and parameters. The recipient may resolve them in its own locale.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalizedMessage {
    pub key: String,
    pub arguments: BTreeMap<String, String>,
}

impl LocalizedMessage {
    pub fn new(key: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            arguments: BTreeMap::new(),
        }
    }
}

/// A query for inspection lines, directed at the target's components.
pub struct ExamineRequested {
    request: ContextRequest,
    lines: Vec<LocalizedMessage>,
}

impl ExamineRequested {
    pub fn request(&self) -> ContextRequest {
        self.request
    }

    pub fn add_line(&mut self, line: LocalizedMessage) {
        self.lines.push(line);
    }
}

/// Collects inspection lines for the actor and checks reachability after the target is queried.
pub fn examine(
    world: &mut World,
    request: ContextRequest,
) -> Result<Vec<LocalizedMessage>, InteractionReject> {
    request.check_reach(world)?;
    let mut event = ExamineRequested {
        request,
        lines: Vec::new(),
    };
    world.raise(request.target, &mut event);
    request.check_reach(world)?;
    Ok(event.lines)
}

/// A menu item. The mechanic sets the identifier and keeps it when the label is translated.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextAction {
    pub id: String,
    pub label: LocalizedMessage,
}

struct OfferedAction {
    action: ContextAction,
    available: fn(&World, ContextRequest) -> bool,
    perform: fn(&mut World, ContextRequest),
}

/// An action query directed at the target's components.
pub struct ContextActionsRequested {
    request: ContextRequest,
    offers: BTreeMap<String, Option<OfferedAction>>,
}

impl ContextActionsRequested {
    pub fn request(&self) -> ContextRequest {
        self.request
    }

    /// Offers an action. The availability check is read after all synchronous subscribers.
    /// If identifiers conflict, both registrations are excluded from this query.
    pub fn offer(
        &mut self,
        action: ContextAction,
        available: fn(&World, ContextRequest) -> bool,
        perform: fn(&mut World, ContextRequest),
    ) {
        if action.id.trim().is_empty() {
            return;
        }
        match self.offers.entry(action.id.clone()) {
            Entry::Vacant(entry) => {
                entry.insert(Some(OfferedAction {
                    action,
                    available,
                    perform,
                }));
            }
            Entry::Occupied(mut entry) => {
                entry.insert(None);
            }
        }
    }
}

/// Collects the actions available to the actor in identifier order.
pub fn context_actions(
    world: &mut World,
    request: ContextRequest,
) -> Result<Vec<ContextAction>, InteractionReject> {
    Ok(collect_offers(world, request)?
        .map(|offer| offer.action)
        .collect())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ContextActionError {
    Unreachable(InteractionReject),
    Unavailable,
}

/// Collects the actions again and runs the selected one if it is currently available.
pub fn perform_context_action(
    world: &mut World,
    request: ContextRequest,
    id: &str,
) -> Result<(), ContextActionError> {
    let action = collect_offers(world, request)
        .map_err(ContextActionError::Unreachable)
        .and_then(|mut offers| {
            offers
                .find(|offer| offer.action.id == id)
                .ok_or(ContextActionError::Unavailable)
        })
        .and_then(|offer| {
            check_actor_action(world, request.actor, ACTION_CONTEXT, ActionStage::Start)
                .and_then(|()| request.check_reach(world))
                .map_err(ContextActionError::Unreachable)?;
            (offer.available)(world, request)
                .then_some(offer)
                .ok_or(ContextActionError::Unavailable)
        });
    match action {
        Ok(offer) => {
            (offer.perform)(world, request);
            Ok(())
        }
        Err(error) => {
            send_feedback(
                world,
                request.actor,
                LocalizedMessage::new("interaction-action-unavailable"),
            );
            Err(error)
        }
    }
}

/// Executes a trusted selection only when its rendered label uniquely identifies the expected ID.
/// The formatter must match the server's outgoing context-label formatting. The action itself
/// remains responsible for checking its mutable domain state before applying any effects.
pub fn perform_unique_context_action_by_label(
    world: &mut World,
    request: ContextRequest,
    expected_id: &str,
    selected_text: &str,
    format_label: impl Fn(&World, &LocalizedMessage) -> String,
) -> Result<(), ContextActionError> {
    perform_unique_context_action_inner(
        world,
        request,
        Some(expected_id),
        selected_text,
        format_label,
    )
}

/// Execute the single currently available action matching a rendered label.
pub fn perform_any_unique_context_action_by_label(
    world: &mut World,
    request: ContextRequest,
    selected_text: &str,
    format_label: impl Fn(&World, &LocalizedMessage) -> String,
) -> Result<(), ContextActionError> {
    perform_unique_context_action_inner(world, request, None, selected_text, format_label)
}

fn perform_unique_context_action_inner(
    world: &mut World,
    request: ContextRequest,
    expected_id: Option<&str>,
    selected_text: &str,
    format_label: impl Fn(&World, &LocalizedMessage) -> String,
) -> Result<(), ContextActionError> {
    let result = (|| {
        check_actor_action(world, request.actor, ACTION_CONTEXT, ActionStage::Start)
            .and_then(|()| request.check_reach(world))
            .map_err(ContextActionError::Unreachable)?;
        // Query callbacks may change world state. Select from the final collected offers,
        // not from a stale menu or a separate earlier query.
        let offers: Vec<_> = collect_offers(world, request)
            .map_err(ContextActionError::Unreachable)?
            .collect();
        let mut matches = offers
            .into_iter()
            .filter(|offer| format_label(world, &offer.action.label) == selected_text);
        let offer = matches.next().ok_or(ContextActionError::Unavailable)?;
        if matches.next().is_some() || expected_id.is_some_and(|id| offer.action.id != id) {
            return Err(ContextActionError::Unavailable);
        }
        drop(matches);
        check_actor_action(world, request.actor, ACTION_CONTEXT, ActionStage::Start)
            .and_then(|()| request.check_reach(world))
            .map_err(ContextActionError::Unreachable)?;
        if !(offer.available)(world, request) {
            return Err(ContextActionError::Unavailable);
        }
        (offer.perform)(world, request);
        Ok(())
    })();
    if result.is_err() {
        send_feedback(
            world,
            request.actor,
            LocalizedMessage::new("interaction-action-unavailable"),
        );
    }
    result
}

fn collect_offers(
    world: &mut World,
    request: ContextRequest,
) -> Result<impl Iterator<Item = OfferedAction>, InteractionReject> {
    request.check_reach(world)?;
    let mut event = ContextActionsRequested {
        request,
        offers: BTreeMap::new(),
    };
    world.raise(request.target, &mut event);
    request.check_reach(world)?;

    // Evaluation happens before the iterator is returned, while the world state is unchanged.
    event.offers.retain(|_, offer| {
        offer
            .as_ref()
            .is_some_and(|offer| (offer.available)(world, request))
    });
    Ok(event.offers.into_values().flatten())
}

/// A local feedback event on the recipient entity.
pub struct AddressedFeedback {
    recipient: EntityUid,
    message: LocalizedMessage,
}

impl AddressedFeedback {
    pub fn recipient(&self) -> EntityUid {
        self.recipient
    }

    pub fn message(&self) -> &LocalizedMessage {
        &self.message
    }
}

/// Sends a message to a live entity. The result shows whether the recipient is available.
pub fn send_feedback(world: &mut World, recipient: EntityUid, message: LocalizedMessage) -> bool {
    if world.terminating_or_deleted(recipient) {
        return false;
    }
    world.raise(recipient, &mut AddressedFeedback { recipient, message });
    true
}

#[cfg(test)]
mod tests {
    use crucible_ecs::{Component, ComponentRegistration, System, SystemInit};
    use crucible_map::{Vec2, create_map, register, set_world_position, spawn_at};

    use super::*;

    struct Subject {
        reader: EntityUid,
        enabled: bool,
        disable_during_query: bool,
        move_during_query: bool,
        duplicate_id: bool,
    }

    impl Component for Subject {}

    struct Receiver;
    impl Component for Receiver {}

    #[derive(Default)]
    struct Log {
        messages: Vec<(EntityUid, LocalizedMessage)>,
        executed: Vec<ContextRequest>,
    }

    struct Respond;

    impl System for Respond {
        fn initialize(&mut self, init: &mut SystemInit<'_>) {
            init.insert_resource(Log::default());
            init.subscribe::<Subject, ExamineRequested, _>(|world, target, event| {
                let subject = world.get::<Subject>(target).unwrap();
                event.add_line(LocalizedMessage::new("visible-description"));
                if subject.reader == event.request().actor {
                    event.add_line(LocalizedMessage::new("private-description"));
                }
            });
            init.subscribe::<Subject, ContextActionsRequested, _>(|world, target, event| {
                let subject = world.get::<Subject>(target).unwrap();
                add_action(event, "inspect");
                add_action(event, "access");
                if subject.duplicate_id {
                    add_action(event, "access");
                }
                if subject.move_during_query {
                    set_world_position(world, target, Vec2::new(5.0, 0.0)).unwrap();
                } else if subject.disable_during_query {
                    world.get_mut::<Subject>(target).unwrap().enabled = false;
                }
            });
            init.subscribe::<Receiver, AddressedFeedback, _>(|world, entity, event| {
                assert_eq!(entity, event.recipient());
                world
                    .resource_mut::<Log>()
                    .unwrap()
                    .messages
                    .push((entity, event.message().clone()));
            });
        }
    }

    fn add_action(event: &mut ContextActionsRequested, id: &str) {
        event.offer(
            ContextAction {
                id: id.to_owned(),
                label: LocalizedMessage::new(format!("action-{id}")),
            },
            |world, request| {
                world
                    .get::<Subject>(request.target)
                    .is_some_and(|subject| subject.reader == request.actor && subject.enabled)
            },
            |world, request| world.resource_mut::<Log>().unwrap().executed.push(request),
        );
    }

    fn fixture() -> (World, ContextRequest, EntityUid) {
        let mut builder = World::builder();
        register(&mut builder).unwrap();
        builder
            .register_component(ComponentRegistration::new::<Subject>("Subject", "test"))
            .unwrap()
            .register_component(ComponentRegistration::new::<Receiver>("Receiver", "test"))
            .unwrap()
            .add_system(Respond);
        let (mut world, _) = builder.build().unwrap();
        let (map, _) = create_map(&mut world);
        let actor = spawn_at(&mut world, map, Vec2::ZERO).unwrap();
        let target = spawn_at(&mut world, map, Vec2::new(1.0, 0.0)).unwrap();
        let observer = spawn_at(&mut world, map, Vec2::new(0.0, 1.0)).unwrap();
        world.add_component(actor, Receiver).unwrap();
        world.add_component(observer, Receiver).unwrap();
        world
            .add_component(
                target,
                Subject {
                    reader: actor,
                    enabled: true,
                    disable_during_query: false,
                    move_during_query: false,
                    duplicate_id: false,
                },
            )
            .unwrap();
        let request = ContextRequest {
            actor,
            target,
            range: 2.0,
        };
        (world, request, observer)
    }

    #[test]
    fn examine_and_actions_depend_on_the_requesting_actor() {
        let (mut world, request, observer) = fixture();
        assert_eq!(examine(&mut world, request).unwrap().len(), 2);
        let actions = context_actions(&mut world, request).unwrap();
        assert_eq!(
            actions
                .iter()
                .map(|action| action.id.as_str())
                .collect::<Vec<_>>(),
            ["access", "inspect"]
        );
        let other_request = ContextRequest {
            actor: observer,
            ..request
        };
        assert_eq!(
            examine(&mut world, other_request).unwrap(),
            [LocalizedMessage::new("visible-description")]
        );
        assert!(
            context_actions(&mut world, other_request)
                .unwrap()
                .is_empty()
        );
        perform_context_action(&mut world, request, "access").unwrap();
        assert_eq!(world.resource::<Log>().unwrap().executed, [request]);
    }

    /// Scenario "An unavailable action from an old menu".
    #[test]
    fn stale_action_notifies_only_its_requester() {
        let (mut world, request, _) = fixture();
        assert!(!context_actions(&mut world, request).unwrap().is_empty());
        world.get_mut::<Subject>(request.target).unwrap().enabled = false;

        assert_eq!(
            perform_context_action(&mut world, request, "access"),
            Err(ContextActionError::Unavailable)
        );
        let log = world.resource::<Log>().unwrap();
        assert!(log.executed.is_empty());
        assert_eq!(
            log.messages,
            [(
                request.actor,
                LocalizedMessage::new("interaction-action-unavailable")
            )]
        );
    }

    #[test]
    fn actions_recheck_state_and_reach_after_synchronous_query() {
        let (mut world, request, _) = fixture();
        world
            .get_mut::<Subject>(request.target)
            .unwrap()
            .disable_during_query = true;
        assert_eq!(
            perform_context_action(&mut world, request, "access"),
            Err(ContextActionError::Unavailable)
        );

        let subject = world.get_mut::<Subject>(request.target).unwrap();
        subject.enabled = true;
        subject.disable_during_query = false;
        subject.move_during_query = true;
        assert_eq!(
            perform_context_action(&mut world, request, "access"),
            Err(ContextActionError::Unreachable(
                InteractionReject::OutOfRange
            ))
        );
        assert!(world.resource::<Log>().unwrap().executed.is_empty());
    }

    #[test]
    fn unique_rendered_label_rejects_collisions_and_stale_actions() {
        let (mut world, request, _) = fixture();
        let same = |_: &World, _: &LocalizedMessage| "same".to_owned();
        assert_eq!(
            perform_unique_context_action_by_label(&mut world, request, "access", "same", same),
            Err(ContextActionError::Unavailable)
        );
        assert!(world.resource::<Log>().unwrap().executed.is_empty());
        let label = |_: &World, message: &LocalizedMessage| message.key.clone();
        assert_eq!(
            perform_unique_context_action_by_label(
                &mut world,
                request,
                "access",
                "action-inspect",
                label
            ),
            Err(ContextActionError::Unavailable)
        );
        world
            .get_mut::<Subject>(request.target)
            .unwrap()
            .disable_during_query = true;
        assert_eq!(
            perform_unique_context_action_by_label(
                &mut world,
                request,
                "access",
                "action-access",
                label
            ),
            Err(ContextActionError::Unavailable)
        );
        assert!(world.resource::<Log>().unwrap().executed.is_empty());
        let subject = world.get_mut::<Subject>(request.target).unwrap();
        subject.enabled = true;
        subject.disable_during_query = false;
        perform_unique_context_action_by_label(
            &mut world,
            request,
            "access",
            "action-access",
            label,
        )
        .unwrap();
        assert_eq!(world.resource::<Log>().unwrap().executed, [request]);
    }

    #[test]
    fn duplicate_action_ids_do_not_route_to_an_arbitrary_handler() {
        let (mut world, request, _) = fixture();
        world
            .get_mut::<Subject>(request.target)
            .unwrap()
            .duplicate_id = true;
        let menu = context_actions(&mut world, request).unwrap();
        assert_eq!(menu.len(), 1);
        assert_eq!(menu[0].id, "inspect");
        assert_eq!(
            perform_context_action(&mut world, request, "access"),
            Err(ContextActionError::Unavailable)
        );
        assert!(world.resource::<Log>().unwrap().executed.is_empty());
    }

    #[test]
    fn feedback_preserves_parameters_and_skips_a_removed_recipient() {
        let (mut world, request, observer) = fixture();
        let mut message = LocalizedMessage::new("remaining-time");
        message
            .arguments
            .insert("seconds".to_owned(), "3".to_owned());
        assert!(send_feedback(&mut world, observer, message.clone()));
        world.queue_delete(request.actor);
        assert!(!send_feedback(&mut world, request.actor, message.clone()));
        assert_eq!(
            world.resource::<Log>().unwrap().messages,
            [(observer, message)]
        );
    }
}
