//! Addressed in-game communication over authoritative sessions and map coordinates.

mod announcements;
mod ingress;
mod prototypes;
mod radio;
mod routing;

use std::sync::Arc;

use crucible_ecs::{EntityUid, NetEntity, World};
use crucible_ext::{CoreModule, Prototypes, RegisterContext};
use crucible_players::{ConnectionId, NetUserId};
use crucible_proto::PrototypeSet;

use prototypes::SpeechCatalog;

pub use announcements::{
    AnnouncementOrigin, AnnouncementProvider, AnnouncementScope, publish_announcement,
    publish_console_announcement, register_announcement_provider, set_announcement_provider,
};
pub use ingress::{
    capture_address, drain_events, drain_events_for, drain_events_for_filtered, enqueue,
    is_configured, is_current_address, is_current_event,
};
pub use radio::{
    GridRadio, PoweredRadioRelay, RadioHeadset, RadioKey, RadioRelay, RadioRouteView, RelayView,
    equipped_radio_channels, register_radio_components,
};

pub use routing::{
    CHANNEL_KIND, ChannelDefinition, ChannelProvider, channel_ids, channel_permits, radio_route,
    set_channel_provider,
};

pub const MODULE_ID: &str = "comms";
pub const ACTION_SPEAK: &str = "speak";

#[derive(Default)]
pub struct CommsModule {
    allow_unconfigured: bool,
}

impl CommsModule {
    /// For extensions that support data packs without in-game communication.
    /// A partially described catalogue is still an error.
    pub fn allow_unconfigured() -> Self {
        Self {
            allow_unconfigured: true,
        }
    }

    fn speech_catalog(&self, set: &PrototypeSet) -> Result<Option<SpeechCatalog>, String> {
        if self.allow_unconfigured
            && !SpeechCatalog::has_definitions(set)
            && set.iter_kind(CHANNEL_KIND).next().is_none()
        {
            return Ok(None);
        }
        SpeechCatalog::read(set).map(Some)
    }
}

impl CoreModule for CommsModule {
    fn id(&self) -> &'static str {
        MODULE_ID
    }

    fn dependencies(&self) -> &'static [&'static str] {
        &["map", "interaction"]
    }

    fn register(&self, ctx: &mut RegisterContext<'_>) {
        prototypes::register(ctx);
        ingress::register(ctx);
        routing::register(ctx);
    }

    fn validate(&self, set: &PrototypeSet) -> Vec<String> {
        self.speech_catalog(set)
            .err()
            .into_iter()
            .chain(routing::validate(set))
            .collect()
    }

    fn ready(&self, world: &mut World) -> Result<(), String> {
        let prototypes = world.resource::<Prototypes>().ok_or("no prototypes")?;
        if let Some(catalog) = self.speech_catalog(&prototypes.set)? {
            routing::ready(world)?;
            world.insert_resource(catalog);
        }
        Ok(())
    }
}

/// A certified address. The adapter obtains it through [capture_address].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommsAddress {
    pub user: NetUserId,
    pub connection: ConnectionId,
    pub round: u32,
    pub body: Option<EntityUid>,
    attachment: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SpeechMode {
    Say,
    Whisper,
    Emote,
    Channel(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommsRequest {
    pub source: CommsAddress,
    pub mode: SpeechMode,
    pub text: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageKind {
    Say,
    Whisper,
    Emote,
    Channel(String),
    Announcement,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageAuthor {
    Player {
        body: EntityUid,
        name: Arc<str>,
        source: CommsAddress,
    },
    Server {
        label: Arc<str>,
    },
    ConsoleAnnouncement(ConsoleAnnouncementAuthor),
}

/// Server-verified attribution for a message issued from a bound communications console.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsoleAnnouncementAuthor {
    pub console: NetEntity,
    pub name: Arc<str>,
    pub role: Arc<str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CommsDelivery {
    pub recipient: CommsAddress,
    pub kind: MessageKind,
    pub author: MessageAuthor,
    pub text: Arc<str>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CommsEvent {
    Delivery(CommsDelivery),
    Rejected {
        recipient: CommsAddress,
        reason: CommsReject,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommsReject {
    Unavailable,
    NotInRound,
    NoBody,
    Stale,
    Forbidden,
    Empty,
    TooLong,
    RateLimited,
    QueueFull,
    UnknownChannel,
    NoRoute,
}
