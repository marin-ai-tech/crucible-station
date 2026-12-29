use std::collections::BTreeMap;

use crucible_ecs::{EntityUid, World};
use crucible_ext::{Prototypes, RegisterContext};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype, PrototypeSet};

use crate::ingress::eligible_recipients;
use crate::radio::RadioRouteView;
use crate::{CommsAddress, CommsReject};

/// Kind of a channel prototype with separate send and receive rules.
pub const CHANNEL_KIND: &str = "commsChannel";
const MAX_CHANNEL_ID_BYTES: usize = 128;

pub(crate) fn valid_channel_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= MAX_CHANNEL_ID_BYTES
}

/// Rule keys belong to the extension data. The module applies them through a provider.
pub struct ChannelDefinition {
    id: String,
    transmit: String,
    receive: String,
}

impl ChannelDefinition {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn transmit_policy(&self) -> &str {
        &self.transmit
    }

    pub fn receive_policy(&self) -> &str {
        &self.receive
    }
}

/// Permissions and reachability are read from the world when each line is processed.
///
/// Confirmation of at least one route returns `true`. Recipient selection stays
/// with Comms, so several matching routes produce a single delivery to a session.
pub trait ChannelProvider: Send + Sync + 'static {
    fn can_transmit(&self, world: &World, channel: &ChannelDefinition, sender: EntityUid) -> bool;

    fn can_receive(&self, world: &World, channel: &ChannelDefinition, recipient: EntityUid)
    -> bool;

    fn route_available(
        &self,
        world: &World,
        channel: &ChannelDefinition,
        sender: EntityUid,
        recipient: EntityUid,
    ) -> bool;

    /// The department radio route this provider applies, for readers ([`radio_route`]); `None`
    /// for a provider that is not such a route.
    fn radio_route(&self, world: &World) -> Option<RadioRouteView> {
        let _ = world;
        None
    }
}

struct ChannelRoutes(Box<dyn ChannelProvider>);

/// Installs an extension provider. Reconfiguring replaces the previous provider.
pub fn set_channel_provider(world: &mut World, provider: impl ChannelProvider) {
    world.insert_resource(ChannelRoutes(Box::new(provider)));
}

/// Reader: the IDs of every channel of the catalogue, in ID order; empty without communication
/// data.
pub fn channel_ids(world: &World) -> Vec<String> {
    world
        .resource::<ChannelCatalog>()
        .map(|catalog| catalog.0.keys().cloned().collect())
        .unwrap_or_default()
}

/// Reader: the department radio route of the active provider ([`ChannelProvider::radio_route`]),
/// with the current state of its relay requirement; `None` without one.
pub fn radio_route(world: &World) -> Option<RadioRouteView> {
    world.resource::<ChannelRoutes>()?.0.radio_route(world)
}

/// Reader: whether the active provider lets `body` transmit and receive on `channel` (the same
/// checks as a radio line, without the route between two bodies); `None` for an unknown channel or
/// without a provider.
pub fn channel_permits(world: &World, channel: &str, body: EntityUid) -> Option<(bool, bool)> {
    let channel = world.resource::<ChannelCatalog>()?.0.get(channel)?;
    let provider = &world.resource::<ChannelRoutes>()?.0;
    Some((
        provider.can_transmit(world, channel, body),
        provider.can_receive(world, channel, body),
    ))
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.prototype_kind(channel_kind());
}

fn channel_kind() -> KindDef {
    KindDef::plain(
        CHANNEL_KIND,
        vec![
            FieldDef::new("transmit", FieldType::String),
            FieldDef::new("receive", FieldType::String),
        ],
    )
}

pub(crate) fn validate(set: &PrototypeSet) -> Vec<String> {
    ChannelCatalog::read(set).err().into_iter().collect()
}

pub(crate) fn ready(world: &mut World) -> Result<(), String> {
    let catalog = ChannelCatalog::read(
        &world
            .resource::<Prototypes>()
            .ok_or("no communication prototype set")?
            .set,
    )?;
    world.insert_resource(catalog);
    Ok(())
}

struct ChannelCatalog(BTreeMap<String, ChannelDefinition>);

impl ChannelCatalog {
    fn read(set: &PrototypeSet) -> Result<Self, String> {
        let channels = set
            .iter_kind(CHANNEL_KIND)
            .filter(|prototype| !prototype.is_abstract)
            .map(|prototype| {
                let id = prototype.id.to_string();
                if !valid_channel_id(&id) {
                    return Err(format!(
                        "{}: {CHANNEL_KIND} «{id}»: the identifier must take 1..={MAX_CHANNEL_ID_BYTES} bytes",
                        prototype.file
                    ));
                }
                let transmit = read_policy(prototype, "transmit")?;
                let receive = read_policy(prototype, "receive")?;
                Ok((
                    id.clone(),
                    ChannelDefinition {
                        id,
                        transmit,
                        receive,
                    },
                ))
            })
            .collect::<Result<_, String>>()?;
        Ok(Self(channels))
    }
}

fn read_policy(prototype: &Prototype, field: &str) -> Result<String, String> {
    prototype
        .field(field)
        .and_then(Node::as_str)
        .filter(|policy| !policy.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            format!(
                "{}: {} «{}»: {field} must define a rule",
                prototype.file, CHANNEL_KIND, prototype.id
            )
        })
}

pub(crate) fn audience(
    world: &World,
    source: &CommsAddress,
    channel: &str,
) -> Result<Vec<CommsAddress>, CommsReject> {
    let sender = source
        .body
        .filter(|body| !world.terminating_or_deleted(*body))
        .ok_or(CommsReject::NoBody)?;
    let channel = world
        .resource::<ChannelCatalog>()
        .ok_or(CommsReject::Unavailable)?
        .0
        .get(channel)
        .ok_or(CommsReject::UnknownChannel)?;
    let provider = &world
        .resource::<ChannelRoutes>()
        .ok_or(CommsReject::NoRoute)?
        .0;
    if !provider.can_transmit(world, channel, sender) {
        return Err(CommsReject::Forbidden);
    }

    let recipients: Vec<_> = eligible_recipients(world)
        .into_iter()
        .filter(|recipient| {
            recipient.body.is_some_and(|body| {
                !world.terminating_or_deleted(body)
                    && provider.can_receive(world, channel, body)
                    && provider.route_available(world, channel, sender, body)
            })
        })
        .collect();

    if recipients.is_empty() {
        return Err(CommsReject::NoRoute);
    }
    Ok(recipients)
}

#[cfg(test)]
mod tests {
    use crucible_proto::{DataRoot, PrototypeLoader, Registry};

    use super::*;

    fn load(id: &str) -> PrototypeSet {
        let mut registry = Registry::new();
        registry.register_kind(channel_kind()).unwrap();
        let mut loader = PrototypeLoader::new(&registry);
        let root = loader.add_root(DataRoot::new("test"));
        let yaml = format!("- type: {CHANNEL_KIND}\n  id: {id}\n  transmit: tx\n  receive: rx\n");
        loader.add_source(root, "channels.yml", &yaml);
        loader.finish(None).into_result().unwrap().0
    }

    struct Foreign;

    impl ChannelProvider for Foreign {
        fn can_transmit(&self, _: &World, channel: &ChannelDefinition, _: EntityUid) -> bool {
            channel.transmit_policy() == "tx"
        }

        fn can_receive(&self, _: &World, _: &ChannelDefinition, _: EntityUid) -> bool {
            false
        }

        fn route_available(
            &self,
            _: &World,
            _: &ChannelDefinition,
            _: EntityUid,
            _: EntityUid,
        ) -> bool {
            true
        }
    }

    #[test]
    fn readers_report_the_catalogue_the_permits_and_only_a_department_route() {
        let (mut world, _) = crucible_ecs::World::builder().build().unwrap();
        let body = world.spawn();
        assert!(channel_ids(&world).is_empty());
        assert_eq!(radio_route(&world), None);
        world.insert_resource(ChannelCatalog::read(&load("Engineering")).unwrap());
        assert_eq!(channel_ids(&world), ["Engineering"]);
        assert_eq!(channel_permits(&world, "Engineering", body), None);
        set_channel_provider(&mut world, Foreign);
        assert_eq!(
            channel_permits(&world, "Engineering", body),
            Some((true, false))
        );
        assert_eq!(channel_permits(&world, "Medical", body), None);
        // A provider that is not a department route reports none.
        assert_eq!(radio_route(&world), None);
        let grid = world.spawn();
        set_channel_provider(
            &mut world,
            crate::GridRadio {
                round: 3,
                grid,
                headset_slot: "ears",
                transmit_policies: &["tx"],
                receive_policies: &["rx"],
                relay: None,
            },
        );
        assert_eq!(
            radio_route(&world),
            Some(RadioRouteView {
                round: 3,
                grid,
                headset_slot: "ears",
                relay: None,
            })
        );
        // Without a worn headset the route opens nothing.
        assert_eq!(
            channel_permits(&world, "Engineering", body),
            Some((false, false))
        );
        // A channel that needs a powered relay on a grid without one has no link and no place.
        set_channel_provider(
            &mut world,
            crate::GridRadio {
                round: 3,
                grid,
                headset_slot: "ears",
                transmit_policies: &["tx"],
                receive_policies: &["rx"],
                relay: Some(crate::PoweredRadioRelay {
                    channel: "Engineering",
                    is_powered: |_, _| true,
                }),
            },
        );
        assert_eq!(
            radio_route(&world).and_then(|route| route.relay),
            Some(crate::RelayView {
                channel: "Engineering".to_owned(),
                powered: false,
                relay: None,
            })
        );
    }

    #[test]
    fn authored_channel_id_uses_same_byte_limit_as_ingress() {
        let allowed = "é".repeat(MAX_CHANNEL_ID_BYTES / 2);
        assert!(valid_channel_id(&allowed));
        let catalog = ChannelCatalog::read(&load(&allowed)).unwrap();
        assert!(catalog.0.contains_key(&allowed));

        let oversized = allowed + "x";
        assert!(!valid_channel_id(&oversized));
        let errors = validate(&load(&oversized));
        assert_eq!(errors.len(), 1);
        assert!(errors[0].contains("1..=128 bytes"));
    }
}
