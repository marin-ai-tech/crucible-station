use crucible_ecs::{Component, EntityUid, World};
use crucible_ext::{ComponentSpec, RegisterContext};
use crucible_items::{equipped_item, inventory_slots};
use crucible_loop::{CurrentRoundPhase, RoundPhase};
use crucible_map::Transform;
use crucible_proto::FieldType;

use crate::{ChannelDefinition, ChannelProvider};

pub struct RadioHeadset {
    pub channel: String,
    pub transmit: bool,
    pub receive: bool,
}

impl Component for RadioHeadset {}

pub struct RadioKey(pub Vec<String>);

impl Component for RadioKey {}

pub struct RadioRelay {
    pub channel: String,
    pub control: Option<EntityUid>,
}

impl Component for RadioRelay {}

/// Channels supplied by the keys in a worn headset, with transmit and receive flags.
pub fn equipped_radio_channels(
    world: &World,
    body: EntityUid,
    headset_slot: &str,
) -> Vec<(String, bool, bool)> {
    let Some(item) = equipped_item(world, body, headset_slot) else {
        return Vec::new();
    };
    let Some(headset) = world.get::<RadioHeadset>(item) else {
        return Vec::new();
    };
    let mut channels: Vec<String> = inventory_slots(world, item)
        .filter_map(|slot| equipped_item(world, item, slot))
        .filter(|key| !world.terminating_or_deleted(*key))
        .filter_map(|key| world.get::<RadioKey>(key))
        .flat_map(|key| key.0.iter().cloned())
        .collect();
    channels.sort();
    channels.dedup();
    channels
        .into_iter()
        .map(|channel| (channel, headset.transmit, headset.receive))
        .collect()
}

/// Registers the radio components using the names declared in the extension's data.
pub fn register_radio_components(
    ctx: &mut RegisterContext<'_>,
    headset: &'static str,
    key: &'static str,
    relay: &'static str,
) {
    ctx.component(
        ComponentSpec::<RadioHeadset>::new(headset)
            .field("channel", FieldType::String)
            .field("transmit", FieldType::Bool)
            .field("receive", FieldType::Bool)
            .from_prototype(|data| {
                Ok(RadioHeadset {
                    channel: data.string("channel")?.unwrap_or_default(),
                    transmit: data.bool("transmit")?.unwrap_or(false),
                    receive: data.bool("receive")?.unwrap_or(false),
                })
            }),
    )
    .component(
        ComponentSpec::<RadioKey>::new(key)
            .field("channel", FieldType::String)
            .field("channels", FieldType::List(Box::new(FieldType::String)))
            .from_prototype(|data| {
                let mut channels = data.string_list("channels")?.unwrap_or_default();
                channels.extend(data.string("channel")?);
                Ok(RadioKey(channels))
            }),
    )
    .component(
        ComponentSpec::<RadioRelay>::new(relay)
            .field("channel", FieldType::String)
            .from_prototype(|data| {
                Ok(RadioRelay {
                    channel: data.string("channel")?.unwrap_or_default(),
                    control: None,
                })
            }),
    );
}

/// Requires one powered relay on the transmitting grid for a specific channel.
pub struct PoweredRadioRelay {
    pub channel: &'static str,
    pub is_powered: fn(&World, EntityUid) -> bool,
}

/// Routes a round's radio channels through equipped headsets and keys on one grid.
pub struct GridRadio {
    pub round: u32,
    pub grid: EntityUid,
    pub headset_slot: &'static str,
    pub transmit_policies: &'static [&'static str],
    pub receive_policies: &'static [&'static str],
    pub relay: Option<PoweredRadioRelay>,
}

impl GridRadio {
    fn headset_allows(
        &self,
        world: &World,
        body: EntityUid,
        channel: &str,
        transmit: bool,
    ) -> bool {
        let Some(item) = equipped_item(world, body, self.headset_slot) else {
            return false;
        };
        let Some(headset) = world.get::<RadioHeadset>(item) else {
            return false;
        };
        let allowed = if transmit {
            headset.transmit
        } else {
            headset.receive
        };
        allowed
            && !world.terminating_or_deleted(item)
            && inventory_slots(world, item).any(|slot| {
                equipped_item(world, item, slot).is_some_and(|key| {
                    !world.terminating_or_deleted(key)
                        && world
                            .get::<RadioKey>(key)
                            .is_some_and(|key| key.0.iter().any(|id| id == channel))
                })
            })
    }
}

/// What a reader (a client adapter) may know of the active department radio route: the round, the
/// station grid, the headset slot and the channel that needs a powered relay. Rules stay with
/// [`GridRadio`]; this view only reports them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RadioRouteView {
    pub round: u32,
    pub grid: EntityUid,
    pub headset_slot: &'static str,
    pub relay: Option<RelayView>,
}

/// The relay requirement of one channel on the route's grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RelayView {
    pub channel: String,
    /// An anchored relay of the channel on the grid is powered: the channel has a link.
    pub powered: bool,
    /// The first relay of the channel on the grid by entity, powered or not; `None` when the grid
    /// has no relay of the channel.
    pub relay: Option<EntityUid>,
}

impl ChannelProvider for GridRadio {
    fn can_transmit(&self, world: &World, channel: &ChannelDefinition, sender: EntityUid) -> bool {
        self.transmit_policies.contains(&channel.transmit_policy())
            && self.headset_allows(world, sender, channel.id(), true)
    }

    fn can_receive(
        &self,
        world: &World,
        channel: &ChannelDefinition,
        recipient: EntityUid,
    ) -> bool {
        self.receive_policies.contains(&channel.receive_policy())
            && self.headset_allows(world, recipient, channel.id(), false)
    }

    fn route_available(
        &self,
        world: &World,
        channel: &ChannelDefinition,
        sender: EntityUid,
        recipient: EntityUid,
    ) -> bool {
        world
            .resource::<CurrentRoundPhase>()
            .is_some_and(|phase| phase.phase == RoundPhase::InRound && phase.round == self.round)
            && !world.terminating_or_deleted(self.grid)
            && [sender, recipient].into_iter().all(|body| {
                world.get::<Transform>(body).and_then(Transform::grid_uid) == Some(self.grid)
            })
            && self.relay.as_ref().is_none_or(|relay| {
                relay.channel != channel.id() || relay.available(world, self.grid)
            })
    }

    fn radio_route(&self, world: &World) -> Option<RadioRouteView> {
        Some(RadioRouteView {
            round: self.round,
            grid: self.grid,
            headset_slot: self.headset_slot,
            relay: self.relay.as_ref().map(|relay| RelayView {
                channel: relay.channel.to_owned(),
                powered: relay.available(world, self.grid),
                relay: relay.first(world, self.grid),
            }),
        })
    }
}

impl PoweredRadioRelay {
    /// The first anchored relay of the channel on `grid` by entity, powered or not.
    fn first(&self, world: &World, grid: EntityUid) -> Option<EntityUid> {
        let mut relays = world.query::<(RadioRelay, Transform)>();
        let mut first: Option<EntityUid> = None;
        while let Some(entity) = relays.next(world) {
            let relay = world
                .get::<RadioRelay>(entity)
                .expect("query matched relay");
            let transform = world
                .get::<Transform>(entity)
                .expect("query matched transform");
            if relay.channel == self.channel
                && transform.anchored()
                && transform.parent() == Some(grid)
                && transform.grid_uid() == Some(grid)
                && !world.terminating_or_deleted(entity)
                && first.is_none_or(|first| entity < first)
            {
                first = Some(entity);
            }
        }
        first
    }

    fn available(&self, world: &World, grid: EntityUid) -> bool {
        let mut relays = world.query::<(RadioRelay, Transform)>();
        while let Some(entity) = relays.next(world) {
            let relay = world
                .get::<RadioRelay>(entity)
                .expect("query matched relay");
            let transform = world
                .get::<Transform>(entity)
                .expect("query matched transform");
            if relay.channel == self.channel
                && transform.anchored()
                && transform.parent() == Some(grid)
                && transform.grid_uid() == Some(grid)
                && !world.terminating_or_deleted(entity)
                && (self.is_powered)(world, entity)
            {
                return true;
            }
        }
        false
    }
}
