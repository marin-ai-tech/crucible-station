use std::sync::Arc;

use crucible_ecs::{EntityUid, World};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::{Map, Transform};

use crate::ingress::{eligible_recipients, queue_deliveries, validated_text};
use crate::{CommsDelivery, CommsReject, ConsoleAnnouncementAuthor, MessageAuthor, MessageKind};

/// An explicit scope of a server-side publication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AnnouncementScope {
    Hub(EntityUid),
    Map(EntityUid),
    Round,
}

/// The policy, source and scope of a publication, verified by the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AnnouncementOrigin {
    provider: Arc<str>,
    source: Arc<str>,
    scope: AnnouncementScope,
}

impl AnnouncementOrigin {
    pub fn is_from(&self, provider: &str, source: &str, scope: AnnouncementScope) -> bool {
        self.provider.as_ref() == provider && self.source.as_ref() == source && self.scope == scope
    }

    pub(crate) fn map_scope_is_current(&self, world: &World, body: Option<EntityUid>) -> bool {
        match self.scope {
            AnnouncementScope::Map(map) => on_map(world, body, map),
            _ => true,
        }
    }
}

/// The policy of a trusted source and of actual membership in the hub.
///
/// A binding made at role selection may persist after the body leaves the hub.
pub trait AnnouncementProvider: Send + Sync + 'static {
    /// Checks the source's right to this scope and returns the server-side signature.
    fn authorize(&self, world: &World, source: &str, scope: AnnouncementScope) -> Option<Arc<str>>;

    fn contains_hub(&self, world: &World, hub: EntityUid, body: EntityUid) -> bool;
}

#[derive(Default)]
struct AnnouncementRules(Vec<(String, Box<dyn AnnouncementProvider>)>);

/// Installs the announcement and actual-membership policy for an extension.
pub fn set_announcement_provider(world: &mut World, provider: impl AnnouncementProvider) {
    world.insert_resource(AnnouncementRules(vec![(String::new(), Box::new(provider))]));
}

/// Adds or replaces a named policy, keeping the other sources.
pub fn register_announcement_provider(
    world: &mut World,
    id: impl Into<String>,
    provider: impl AnnouncementProvider,
) {
    let id = id.into();
    if world.resource::<AnnouncementRules>().is_none() {
        world.insert_resource(AnnouncementRules::default());
    }
    let rules = world
        .resource_mut::<AnnouncementRules>()
        .expect("announcement rules");
    if let Some((_, registered)) = rules.0.iter_mut().find(|(name, _)| *name == id) {
        *registered = Box::new(provider);
    } else {
        rules.0.push((id, Box::new(provider)));
    }
}

/// Issues an announcement from a trusted server-side path on the processing tick.
///
/// A deferred call carries the round in which it was created and goes through the authority
/// check again. A player session does not reach this path through a game speech request.
pub fn publish_announcement(
    world: &mut World,
    expected_round: u32,
    source: &str,
    scope: AnnouncementScope,
    text: &str,
) -> Result<(), CommsReject> {
    publish(world, expected_round, source, scope, text, None)
}

/// Publishes through the registered policy with attribution supplied by the console's server action.
pub fn publish_console_announcement(
    world: &mut World,
    expected_round: u32,
    source: &str,
    author: ConsoleAnnouncementAuthor,
    text: &str,
) -> Result<(), CommsReject> {
    let map = world
        .entity_by_net(author.console)
        .filter(|&console| !world.terminating_or_deleted(console))
        .and_then(|console| world.get::<Transform>(console))
        .and_then(Transform::map_uid)
        .ok_or(CommsReject::NoRoute)?;
    publish(
        world,
        expected_round,
        source,
        AnnouncementScope::Map(map),
        text,
        Some(author),
    )
}

fn publish(
    world: &mut World,
    expected_round: u32,
    source: &str,
    scope: AnnouncementScope,
    text: &str,
    console_author: Option<ConsoleAnnouncementAuthor>,
) -> Result<(), CommsReject> {
    let phase = world
        .resource::<CurrentRoundPhase>()
        .ok_or(CommsReject::Unavailable)?;
    if phase.round != expected_round {
        return Err(CommsReject::Stale);
    }
    if phase.phase != RoundPhase::InRound {
        return Err(CommsReject::NotInRound);
    }

    let rules = &world
        .resource::<AnnouncementRules>()
        .ok_or(CommsReject::Forbidden)?
        .0;
    let (id, provider, label) = rules
        .iter()
        .find_map(|(id, provider)| {
            provider
                .authorize(world, source, scope)
                .filter(|label| !label.trim().is_empty())
                .map(|label| (id, provider, label))
        })
        .ok_or(CommsReject::Forbidden)?;

    match scope {
        AnnouncementScope::Hub(hub) if world.terminating_or_deleted(hub) => {
            return Err(CommsReject::Unavailable);
        }
        AnnouncementScope::Map(map)
            if world.terminating_or_deleted(map) || !world.has::<Map>(map) =>
        {
            return Err(CommsReject::Unavailable);
        }
        _ => (),
    }

    let text = validated_text(world, text)?;
    let origin = AnnouncementOrigin {
        provider: Arc::from(id.as_str()),
        source: Arc::from(source),
        scope,
    };
    let author = console_author.map_or(
        MessageAuthor::Server { label },
        MessageAuthor::ConsoleAnnouncement,
    );
    let deliveries = eligible_recipients(world)
        .into_iter()
        .filter(|recipient| match scope {
            AnnouncementScope::Round => true,
            AnnouncementScope::Hub(hub) => recipient.body.is_some_and(|body| {
                !world.terminating_or_deleted(body) && provider.contains_hub(world, hub, body)
            }),
            AnnouncementScope::Map(map) => on_map(world, recipient.body, map),
        })
        .map(|recipient| CommsDelivery {
            recipient,
            kind: MessageKind::Announcement,
            author: author.clone(),
            text: Arc::clone(&text),
        })
        .collect();

    queue_deliveries(world, deliveries, Some(origin))
}

fn on_map(world: &World, body: Option<EntityUid>, map: EntityUid) -> bool {
    !world.terminating_or_deleted(map)
        && world.has::<Map>(map)
        && body.is_some_and(|body| {
            !world.terminating_or_deleted(body)
                && world.get::<Transform>(body).and_then(Transform::map_uid) == Some(map)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Source(&'static str);

    impl AnnouncementProvider for Source {
        fn authorize(&self, _: &World, source: &str, _: AnnouncementScope) -> Option<Arc<str>> {
            (source == self.0).then(|| Arc::from(self.0))
        }

        fn contains_hub(&self, _: &World, _: EntityUid, _: EntityUid) -> bool {
            false
        }
    }

    #[test]
    fn named_policy_preserves_existing_provider_and_replaces_its_own_entry() {
        let (mut world, _) = World::builder().build().unwrap();
        set_announcement_provider(&mut world, Source("existing"));
        register_announcement_provider(&mut world, "incident", Source("old"));
        register_announcement_provider(&mut world, "incident", Source("new"));
        let rules = &world.resource::<AnnouncementRules>().unwrap().0;
        assert_eq!(rules.len(), 2);
        assert!(
            rules[0]
                .1
                .authorize(&world, "existing", AnnouncementScope::Round)
                .is_some()
        );
        assert!(
            rules[1]
                .1
                .authorize(&world, "old", AnnouncementScope::Round)
                .is_none()
        );
        assert!(
            rules[1]
                .1
                .authorize(&world, "new", AnnouncementScope::Round)
                .is_some()
        );
    }
}
