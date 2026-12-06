use std::collections::BTreeMap;

use crucible_ecs::{EntityUid, World};
use crucible_ext::{Prototypes, RegisterContext};
use crucible_proto::{FieldDef, FieldType, KindDef, Node, Prototype, PrototypeSet};

use crate::ingress::eligible_recipients;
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
}

struct ChannelRoutes(Box<dyn ChannelProvider>);

/// Installs an extension provider. Reconfiguring replaces the previous provider.
pub fn set_channel_provider(world: &mut World, provider: impl ChannelProvider) {
    world.insert_resource(ChannelRoutes(Box::new(provider)));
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
