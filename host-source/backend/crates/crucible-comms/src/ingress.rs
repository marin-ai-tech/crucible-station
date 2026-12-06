use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_ext::RegisterContext;
use crucible_interaction::{ActionStage, check_actor_action};
use crucible_loop::{CurrentRoundPhase, RoundPhase, RoundRestartCleanup, TickPhase};
use crucible_map::{Transform, Vec2};
use crucible_players::{
    ConnectionId, NetUserId, PlayerAttached, PlayerControlled, PlayerDetached, PlayerSession,
    Players, SessionStatus, SessionStatusChanged,
};

use crate::{
    ACTION_SPEAK, AnnouncementOrigin, CommsAddress, CommsDelivery, CommsEvent, CommsReject,
    CommsRequest, MessageAuthor, MessageKind, SpeechMode, prototypes::SpeechCatalog, routing,
};

const MAX_PENDING: usize = 256;
const MAX_PENDING_PER_SESSION: usize = 16;
const MAX_DELIVERIES: usize = 4096;

#[derive(Default)]
struct CommsState {
    pending: VecDeque<Pending>,
    deliveries: Vec<QueuedDelivery>,
    rejections: Vec<CommsEvent>,
    rate: HashMap<NetUserId, VecDeque<Tick>>,
    attachments: HashMap<NetUserId, u64>,
    attachment_serial: u64,
    processing: bool,
}

struct QueuedDelivery {
    delivery: CommsDelivery,
    origin: Option<Arc<AnnouncementOrigin>>,
}

struct Pending {
    source: CommsAddress,
    mode: SpeechMode,
    text: Result<Arc<str>, CommsReject>,
}

struct Lifecycle;

impl System for Lifecycle {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe::<PlayerControlled, PlayerAttached, _>(|world, _, event| {
            invalidate_attachment(world, &event.user);
        });
        init.subscribe::<PlayerControlled, PlayerDetached, _>(|world, _, event| {
            invalidate_attachment(world, &event.user);
        });
        init.subscribe_broadcast::<SessionStatusChanged, _>(|world, event| {
            if event.new == SessionStatus::Disconnected
                && let Some(state) = world.resource_mut::<CommsState>()
            {
                state.rate.remove(&event.user);
                state.attachments.remove(&event.user);
                state
                    .pending
                    .retain(|request| request.source.user != event.user);
                state
                    .deliveries
                    .retain(|queued| queued.delivery.recipient.user != event.user);
                state
                    .rejections
                    .retain(|reply| recipient(reply).user != event.user);
            } else if event.new == SessionStatus::Connected {
                invalidate_attachment(world, &event.user);
            }
        });
        init.subscribe_broadcast::<RoundRestartCleanup, _>(|world, _| {
            if let Some(state) = world.resource_mut::<CommsState>() {
                state.pending.clear();
                state.deliveries.clear();
                state.rejections.clear();
                state.rate.clear();
            }
        });
    }
}

fn invalidate_attachment(world: &mut World, user: &NetUserId) {
    if let Some(state) = world.resource_mut::<CommsState>() {
        state.attachment_serial = state
            .attachment_serial
            .checked_add(1)
            .expect("game control generations are exhausted");
        state
            .attachments
            .insert(user.clone(), state.attachment_serial);
    }
}

pub(crate) fn register(ctx: &mut RegisterContext<'_>) {
    ctx.resource(CommsState::default())
        .system(Lifecycle)
        .tick_phase(TickPhase::Input, "comms.input", input_phase);
}

pub fn is_configured(world: &World) -> bool {
    world.resource::<SpeechCatalog>().is_some()
}

/// Captures the address from an already certified connection. The body is taken from the world.
pub fn capture_address(
    world: &World,
    user: &NetUserId,
    connection: ConnectionId,
) -> Option<CommsAddress> {
    let players = world.resource::<Players>()?;
    let session = players.session(user)?;
    if session.connection() != connection {
        return None;
    }
    address(world, players, session)
}

fn address(world: &World, players: &Players, session: &PlayerSession) -> Option<CommsAddress> {
    let state = world.resource::<CommsState>()?;
    let phase = world.resource::<CurrentRoundPhase>()?;
    if !matches!(
        session.status(),
        SessionStatus::Connected | SessionStatus::InGame
    ) {
        return None;
    }
    let user = session.user();
    let body = session.entity();
    if let Some(body) = body
        && (world.terminating_or_deleted(body)
            || players.user_of(body) != Some(user)
            || !world
                .get::<PlayerControlled>(body)
                .is_some_and(|controlled| controlled.user == *user))
    {
        return None;
    }
    Some(CommsAddress {
        user: user.clone(),
        connection: session.connection(),
        round: phase.round,
        body,
        attachment: state.attachments.get(user).copied().unwrap_or_default(),
    })
}

pub fn is_current_address(world: &World, address: &CommsAddress) -> bool {
    capture_address(world, &address.user, address.connection).as_ref() == Some(address)
}

fn playing(world: &World, address: &CommsAddress) -> bool {
    world
        .resource::<CurrentRoundPhase>()
        .is_some_and(|phase| phase.phase == RoundPhase::InRound && phase.round == address.round)
        && world
            .resource::<Players>()
            .and_then(|players| players.session(&address.user))
            .is_some_and(|session| session.status() == SessionStatus::InGame)
}

pub(crate) fn eligible_recipients(world: &World) -> Vec<CommsAddress> {
    let Some(players) = world.resource::<Players>() else {
        return Vec::new();
    };
    let Some(phase) = world.resource::<CurrentRoundPhase>() else {
        return Vec::new();
    };
    if phase.phase != RoundPhase::InRound {
        return Vec::new();
    }
    let mut recipients: Vec<_> = players
        .sessions()
        .filter(|session| session.status() == SessionStatus::InGame)
        .filter_map(|session| address(world, players, session))
        .collect();
    recipients.sort_unstable_by(|a, b| a.user.cmp(&b.user));
    recipients
}

fn recipient(event: &CommsEvent) -> &CommsAddress {
    match event {
        CommsEvent::Delivery(delivery) => &delivery.recipient,
        CommsEvent::Rejected { recipient, .. } => recipient,
    }
}

/// Checked again by the adapter right before sending.
pub fn is_current_event(world: &World, event: &CommsEvent) -> bool {
    match event {
        CommsEvent::Delivery(delivery) => is_current_delivery(world, delivery),
        CommsEvent::Rejected { recipient, .. } => is_current_address(world, recipient),
    }
}

fn is_current_delivery(world: &World, delivery: &CommsDelivery) -> bool {
    let to = &delivery.recipient;
    if !is_current_address(world, to) || !playing(world, to) {
        return false;
    }
    match &delivery.author {
        MessageAuthor::Player { body, source, .. } => {
            source.round == to.round
                && source.body == Some(*body)
                && is_current_address(world, source)
                && playing(world, source)
        }
        MessageAuthor::Server { .. } | MessageAuthor::ConsoleAnnouncement(_) => true,
    }
}

fn is_current_queued_delivery(world: &World, queued: &QueuedDelivery) -> bool {
    is_current_delivery(world, &queued.delivery)
        && queued
            .origin
            .as_ref()
            .is_none_or(|origin| origin.map_scope_is_current(world, queued.delivery.recipient.body))
}

/// The queue stores the address captured on receipt and keeps only text of an allowed length.
pub fn enqueue(world: &mut World, request: CommsRequest) -> Result<(), CommsReject> {
    if !is_configured(world) {
        return Err(CommsReject::Unavailable);
    }
    let source = request.source;
    if capture_address(world, &source.user, source.connection)
        .is_none_or(|current| current.round != source.round)
    {
        return Err(CommsReject::Stale);
    }
    if world
        .resource::<CurrentRoundPhase>()
        .is_none_or(|phase| phase.phase != RoundPhase::InRound)
    {
        return Err(CommsReject::NotInRound);
    }
    if let SpeechMode::Channel(ref id) = request.mode
        && !routing::valid_channel_id(id)
    {
        return Err(CommsReject::UnknownChannel);
    }
    let text = validated_text(world, &request.text);
    let state = world
        .resource_mut::<CommsState>()
        .ok_or(CommsReject::Unavailable)?;
    let from_source = state
        .pending
        .iter()
        .filter(|queued| {
            queued.source.connection == source.connection && queued.source.user == source.user
        })
        .count();
    if state.pending.len() + state.rejections.len() + usize::from(state.processing) >= MAX_PENDING
        || from_source >= MAX_PENDING_PER_SESSION
    {
        return Err(CommsReject::QueueFull);
    }
    state.pending.push_back(Pending {
        source,
        mode: request.mode,
        text,
    });
    Ok(())
}

pub fn drain_events(world: &mut World) -> Vec<CommsEvent> {
    let Some(state) = world.resource_mut::<CommsState>() else {
        return Vec::new();
    };
    let deliveries = std::mem::take(&mut state.deliveries);
    let rejections = std::mem::take(&mut state.rejections);
    deliveries
        .into_iter()
        .filter(|queued| is_current_queued_delivery(world, queued))
        .map(|queued| CommsEvent::Delivery(queued.delivery))
        .chain(
            rejections
                .into_iter()
                .filter(|event| is_current_event(world, event)),
        )
        .collect()
}

/// Takes only the events addressed to one recipient.
pub fn drain_events_for(world: &mut World, user: &NetUserId) -> Vec<CommsEvent> {
    drain_events_for_filtered(world, user, |_, _| true)
}

/// Takes the recipient's events, discarding deliveries that fail the adapter filter.
/// The filter sees only current deliveries. Rejections are handled as in [`drain_events_for`].
pub fn drain_events_for_filtered(
    world: &mut World,
    user: &NetUserId,
    mut accepts: impl FnMut(&CommsDelivery, Option<&AnnouncementOrigin>) -> bool,
) -> Vec<CommsEvent> {
    let Some(state) = world.resource_mut::<CommsState>() else {
        return Vec::new();
    };
    let deliveries: Vec<_> = state
        .deliveries
        .extract_if(.., |queued| &queued.delivery.recipient.user == user)
        .collect();
    let rejections: Vec<_> = state
        .rejections
        .extract_if(.., |event| &recipient(event).user == user)
        .collect();
    deliveries
        .into_iter()
        .filter(|queued| {
            is_current_queued_delivery(world, queued)
                && accepts(&queued.delivery, queued.origin.as_deref())
        })
        .map(|queued| CommsEvent::Delivery(queued.delivery))
        .chain(
            rejections
                .into_iter()
                .filter(|event| is_current_event(world, event)),
        )
        .collect()
}

pub(crate) fn validated_text(world: &World, text: &str) -> Result<Arc<str>, CommsReject> {
    let policy = world
        .resource::<SpeechCatalog>()
        .ok_or(CommsReject::Unavailable)?;
    let text = text.trim();
    if text.is_empty() {
        return Err(CommsReject::Empty);
    }
    if text.chars().nth(policy.max_characters).is_some() {
        return Err(CommsReject::TooLong);
    }
    Ok(text.into())
}

pub(crate) fn queue_deliveries(
    world: &mut World,
    deliveries: Vec<CommsDelivery>,
    origin: Option<AnnouncementOrigin>,
) -> Result<(), CommsReject> {
    let state = world
        .resource_mut::<CommsState>()
        .ok_or(CommsReject::Unavailable)?;
    let origin = origin.map(Arc::new);
    let deliveries = deliveries.into_iter().map(|delivery| QueuedDelivery {
        delivery,
        origin: origin.clone(),
    });
    if deliveries.len() <= MAX_DELIVERIES - state.deliveries.len() {
        state.deliveries.extend(deliveries);
        return Ok(());
    }

    // Stale addresses may occupy the queue until the adapter reads it.
    let mut current: Vec<_> = std::mem::take(&mut state.deliveries)
        .into_iter()
        .filter(|queued| is_current_queued_delivery(world, queued))
        .collect();
    let result = if deliveries.len() <= MAX_DELIVERIES - current.len() {
        current.extend(deliveries);
        Ok(())
    } else {
        Err(CommsReject::QueueFull)
    };
    world
        .resource_mut::<CommsState>()
        .ok_or(CommsReject::Unavailable)?
        .deliveries = current;
    result
}

fn input_phase(world: &mut World, _: f32) {
    let count = world
        .resource::<CommsState>()
        .map_or(0, |state| state.pending.len());
    for _ in 0..count {
        let Some(request) = world.resource_mut::<CommsState>().and_then(|state| {
            let request = state.pending.pop_front()?;
            state.processing = true;
            Some(request)
        }) else {
            break;
        };
        let source = request.source.clone();
        let rejection = process(world, request).err().and_then(|reason| {
            let recipient = capture_address(world, &source.user, source.connection)
                .filter(|current| current.round == source.round)?;
            Some(CommsEvent::Rejected { recipient, reason })
        });
        if let Some(state) = world.resource_mut::<CommsState>() {
            state.processing = false;
            state.rejections.extend(rejection);
        }
    }
}

fn process(world: &mut World, request: Pending) -> Result<(), CommsReject> {
    let source = request.source;
    let actual =
        capture_address(world, &source.user, source.connection).ok_or(CommsReject::Stale)?;
    if actual.round != source.round || actual.attachment != source.attachment {
        return Err(CommsReject::Stale);
    }
    if world
        .resource::<CurrentRoundPhase>()
        .is_none_or(|phase| phase.phase != RoundPhase::InRound)
    {
        return Err(CommsReject::NotInRound);
    }
    if actual.body != source.body {
        return Err(CommsReject::Forbidden);
    }
    let body = actual.body.ok_or(CommsReject::NoBody)?;
    if !playing(world, &actual) {
        return Err(CommsReject::NotInRound);
    }
    let text = request.text?;
    check_actor_action(world, body, ACTION_SPEAK, ActionStage::Start)
        .map_err(|_| CommsReject::Forbidden)?;
    if !is_current_address(world, &actual) || !playing(world, &actual) {
        return Err(CommsReject::Stale);
    }
    let catalog = *world
        .resource::<SpeechCatalog>()
        .ok_or(CommsReject::Unavailable)?;
    if text.chars().nth(catalog.max_characters).is_some() {
        return Err(CommsReject::TooLong);
    }
    charge_rate(world, &actual.user, catalog)?;
    let (kind, listeners) = match request.mode {
        SpeechMode::Channel(channel) => {
            let listeners = routing::audience(world, &actual, &channel)?;
            (MessageKind::Channel(channel), listeners)
        }
        mode => {
            let (kind, radius) = catalog
                .local_mode(&mode)
                .expect("one of the local speech modes");
            (kind, local_audience(world, &actual, body, radius))
        }
    };
    let name = world
        .resource::<Players>()
        .and_then(|players| players.session(&actual.user))
        .map(|session| Arc::from(session.name()))
        .ok_or(CommsReject::Stale)?;
    let author = MessageAuthor::Player {
        body,
        name,
        source: actual,
    };
    let deliveries = listeners
        .into_iter()
        .map(|recipient| CommsDelivery {
            recipient,
            kind: kind.clone(),
            author: author.clone(),
            text: text.clone(),
        })
        .collect();
    queue_deliveries(world, deliveries, None)
}

fn charge_rate(
    world: &mut World,
    user: &NetUserId,
    policy: SpeechCatalog,
) -> Result<(), CommsReject> {
    let now = world.current_tick();
    let state = world
        .resource_mut::<CommsState>()
        .ok_or(CommsReject::Unavailable)?;
    let messages = state.rate.entry(user.clone()).or_default();
    while messages
        .front()
        .is_some_and(|at| now.0.saturating_sub(at.0) >= policy.window_ticks)
    {
        messages.pop_front();
    }
    if messages.len() >= policy.max_messages {
        return Err(CommsReject::RateLimited);
    }
    messages.push_back(now);
    Ok(())
}

fn local_audience(
    world: &World,
    source: &CommsAddress,
    body: EntityUid,
    radius: f64,
) -> Vec<CommsAddress> {
    let origin = location(world, body);
    eligible_recipients(world)
        .into_iter()
        .filter(|recipient| {
            recipient == source
                || origin.is_some_and(|(map, at)| {
                    recipient
                        .body
                        .and_then(|body| location(world, body))
                        .is_some_and(|(other_map, other)| {
                            map == other_map && distance_squared(at, other) <= radius * radius
                        })
                })
        })
        .collect()
}

fn location(world: &World, body: EntityUid) -> Option<(EntityUid, Vec2)> {
    let transform = world.get::<Transform>(body)?;
    let position = transform.world_position();
    (position.x.is_finite() && position.y.is_finite()).then_some((transform.map_uid()?, position))
}

fn distance_squared(a: Vec2, b: Vec2) -> f64 {
    let x = f64::from(a.x) - f64::from(b.x);
    let y = f64::from(a.y) - f64::from(b.y);
    x * x + y * y
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crucible_players::{PlayerManager, PlayersSystem};

    use super::*;

    fn connect(world: &mut World, name: &str, connection: ConnectionId) -> CommsAddress {
        let user = NetUserId::new(name);
        PlayerManager::begin_connect(world, &user, name, connection, Duration::ZERO);
        PlayerManager::finish_connect(world, &user).unwrap();
        PlayerManager::enter_game(world, &user).unwrap();
        let body = world.spawn();
        PlayerManager::attach(world, &user, body).unwrap();
        capture_address(world, &user, connection).unwrap()
    }

    fn delivery(source: &CommsAddress, recipient: &CommsAddress, text: &str) -> CommsDelivery {
        CommsDelivery {
            recipient: recipient.clone(),
            kind: MessageKind::Say,
            author: MessageAuthor::Player {
                body: source.body.unwrap(),
                name: source.user.as_str().into(),
                source: source.clone(),
            },
            text: text.into(),
        }
    }

    #[test]
    fn obsolete_sender_cannot_hold_full_outbox_against_fresh_delivery() {
        let mut builder = World::builder();
        builder.add_system(PlayersSystem).add_system(Lifecycle);
        let (mut world, _) = builder.build().unwrap();
        world.insert_resource(CommsState::default());
        world.insert_resource(CurrentRoundPhase {
            phase: RoundPhase::InRound,
            round: 1,
        });
        let a = connect(&mut world, "A", ConnectionId(1));
        let b = connect(&mut world, "B", ConnectionId(2));
        let c = connect(&mut world, "C", ConnectionId(3));

        let retained = delivery(&a, &b, "old");
        queue_deliveries(&mut world, vec![retained; MAX_DELIVERIES], None).unwrap();
        let fresh = delivery(&c, &b, "new");
        assert_eq!(
            queue_deliveries(&mut world, vec![fresh.clone()], None),
            Err(CommsReject::QueueFull)
        );

        assert!(PlayerManager::detach(&mut world, &a.user));
        PlayerManager::attach(&mut world, &a.user, a.body.unwrap()).unwrap();
        queue_deliveries(&mut world, vec![fresh.clone()], None).unwrap();
        assert_eq!(drain_events(&mut world), [CommsEvent::Delivery(fresh)]);
    }
}
