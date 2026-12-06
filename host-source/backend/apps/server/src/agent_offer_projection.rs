//! Background projection for live model offers. The worker owns its inputs and never reads World.

use std::collections::VecDeque;
use std::io;
use std::sync::mpsc::{Receiver, SyncSender, TryRecvError, sync_channel};
use std::thread;

use crucible_agent_gateway::local_bridge::BridgePeer;
use crucible_agent_gateway::observation::{
    Observation, ObservationBase, ObservationSnapshot, ObservationTransfer,
};
use crucible_agent_gateway::service_protocol::{
    MAX_LLM_SEATS, OBSERVATION_MESSAGE_LIMIT, ObservationDto,
};
use crucible_comms::CommsEvent;
use crucible_ecs::{NetEntity, Tick};
use crucible_interaction::INTERACTION_FEEDBACK;
use crucible_replication::{NeutralValue, OutgoingEvent};

use super::AgentBinding;

const CAPACITY: usize = MAX_LLM_SEATS as usize;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ProjectionStamp {
    pub seat: u8,
    pub binding: AgentBinding,
    pub peer: BridgePeer,
    pub tick: Tick,
}

impl ProjectionStamp {
    fn seat_index(&self) -> usize {
        // SeatLayout admits only 1..=MAX_LLM_SEATS for this live model path.
        usize::from(self.seat) - 1
    }

    fn same_assignment(&self, other: &Self) -> bool {
        self.seat == other.seat && self.peer == other.peer && self.binding == other.binding
    }

    pub(super) fn is_fresh(&self, tick: Tick, ticks_per_second: u32) -> bool {
        tick.0
            .checked_sub(self.tick.0)
            .is_some_and(|age| age <= ticks_per_second)
    }
}

pub(super) enum ProjectionSource {
    Captured(ObservationSnapshot),
    Current(Observation),
}

struct Request {
    stamp: ProjectionStamp,
    input: ProjectionInput,
    overflowed: bool,
}

enum ProjectionInput {
    Captured(Box<ObservationTransfer>),
    Current(Box<Observation>),
}

pub(super) enum ProjectionResult {
    Ready(Box<ProjectedOffer>),
    NeedsFull(ProjectionStamp),
}

pub(super) struct ProjectedOffer {
    pub stamp: ProjectionStamp,
    pub view: Observation,
    pub dto: ObservationDto,
}

impl ProjectedOffer {
    pub(super) fn view_matches(&self, actor: Option<NetEntity>) -> bool {
        let binding = &self.stamp.binding;
        self.view.tick == self.stamp.tick
            && self.view.user == binding.user
            && self.view.round == binding.round
            && self.view.connection == binding.connection
            && self.view.generation == binding.generation
            && Some(self.view.controlled) == actor
    }
}

#[derive(Default)]
struct Bases {
    by_seat: [Option<(ProjectionStamp, ObservationBase)>; CAPACITY],
}

impl Bases {
    fn matching(&self, stamp: &ProjectionStamp) -> Option<&ObservationBase> {
        let (previous, base) = self.by_seat[stamp.seat_index()].as_ref()?;
        previous.same_assignment(stamp).then_some(base)
    }

    fn store(&mut self, stamp: ProjectionStamp, base: ObservationBase) {
        let slot = &mut self.by_seat[stamp.seat_index()];
        *slot = Some((stamp, base));
    }

    fn discard_version(&mut self, stamp: &ProjectionStamp) {
        self.by_seat[stamp.seat_index()].take_if(|(cached, _)| cached == stamp);
    }

    fn project(&mut self, request: Request) -> ProjectionResult {
        let Request {
            stamp,
            input,
            overflowed,
        } = request;
        let view = match input {
            ProjectionInput::Captured(transfer) => {
                let Some((view, base)) = (*transfer).resolve(self.matching(&stamp)) else {
                    return ProjectionResult::NeedsFull(stamp);
                };
                self.store(stamp.clone(), base);
                view
            }
            ProjectionInput::Current(view) => *view,
        };
        let mut dto = ObservationDto::project(&view);
        dto.truncated |= overflowed;
        ProjectionResult::Ready(Box::new(ProjectedOffer { stamp, view, dto }))
    }
}

pub(super) struct OfferProjector {
    requests: SyncSender<Request>,
    results: Receiver<ProjectionResult>,
    bases: Bases,
}

impl OfferProjector {
    pub(super) fn start() -> io::Result<Self> {
        let (projector, input, output) = Self::channels();
        // Dropping the handle keeps shutdown nonblocking. Dropping the channels tells it to exit.
        let _worker = thread::Builder::new()
            .name("agent-offer-projection".to_owned())
            .spawn(move || {
                let mut bases = Bases::default();
                while let Ok(request) = input.recv() {
                    if output.send(bases.project(request)).is_err() {
                        break;
                    }
                }
            })?;
        Ok(projector)
    }

    fn channels() -> (Self, Receiver<Request>, SyncSender<ProjectionResult>) {
        let (requests, input) = sync_channel(CAPACITY);
        let (output, results) = sync_channel(CAPACITY);
        (
            Self {
                requests,
                results,
                bases: Bases::default(),
            },
            input,
            output,
        )
    }

    pub(super) fn submit(
        &mut self,
        stamp: ProjectionStamp,
        source: ProjectionSource,
        overflowed: bool,
    ) -> bool {
        let (input, basis) = match source {
            ProjectionSource::Captured(snapshot) => {
                let (transfer, next) = snapshot.into_transfer(self.bases.matching(&stamp));
                (ProjectionInput::Captured(Box::new(transfer)), Some(next))
            }
            ProjectionSource::Current(view) => (ProjectionInput::Current(Box::new(view)), None),
        };
        if self
            .requests
            .try_send(Request {
                stamp: stamp.clone(),
                input,
                overflowed,
            })
            .is_err()
        {
            return false;
        }
        if let Some(basis) = basis {
            self.bases.store(stamp, basis);
        }
        true
    }

    pub(super) fn receive(&mut self) -> Result<ProjectionResult, TryRecvError> {
        let result = self.results.try_recv()?;
        if let ProjectionResult::NeedsFull(stamp) = &result {
            self.bases.discard_version(stamp);
        }
        Ok(result)
    }

    pub(super) fn clear_bases(&mut self) {
        self.bases = Bases::default();
    }
}

#[cfg(test)]
impl OfferProjector {
    pub(super) fn controlled() -> (Self, ControlledProjection) {
        let (projector, requests, results) = Self::channels();
        (
            projector,
            ControlledProjection {
                requests,
                results,
                bases: Bases::default(),
            },
        )
    }
}

#[cfg(test)]
pub(super) struct ControlledProjection {
    requests: Receiver<Request>,
    results: SyncSender<ProjectionResult>,
    bases: Bases,
}

#[cfg(test)]
impl ControlledProjection {
    pub(super) fn finish(&mut self) -> Option<ProjectionStamp> {
        let request = self.requests.try_recv().ok()?;
        let stamp = request.stamp.clone();
        self.results
            .try_send(self.bases.project(request))
            .unwrap_or_else(|_| panic!("test projection result queue is full"));
        Some(stamp)
    }

    pub(super) fn discard_basis(&mut self) {
        self.bases = Bases::default();
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct BufferedThrough {
    serial: u64,
    lost: bool,
}

struct DeliveryQueue<T> {
    entries: VecDeque<(u64, T)>,
    last: u64,
    overflow: Option<u64>,
}

impl<T> Default for DeliveryQueue<T> {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            last: 0,
            overflow: None,
        }
    }
}

impl<T: Clone> DeliveryQueue<T> {
    fn push(&mut self, event: T) {
        self.last += 1;
        if self.entries.len() == OBSERVATION_MESSAGE_LIMIT {
            self.entries.pop_front();
            self.overflow = Some(self.last);
        }
        self.entries.push_back((self.last, event));
    }

    fn snapshot(&self) -> impl Iterator<Item = T> + '_ {
        self.entries.iter().map(|(_, event)| event.clone())
    }

    fn through(&self) -> BufferedThrough {
        BufferedThrough {
            serial: self.last,
            lost: self.overflow.is_some(),
        }
    }

    fn acknowledge(&mut self, through: BufferedThrough) {
        while self
            .entries
            .front()
            .is_some_and(|(serial, _)| *serial <= through.serial)
        {
            self.entries.pop_front();
        }
        if self.overflow.is_some_and(|serial| serial <= through.serial) {
            self.overflow = None;
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct EventWatermark {
    feedback: BufferedThrough,
    chat: BufferedThrough,
    speech: BufferedThrough,
}

impl EventWatermark {
    pub(super) fn overflowed(self) -> bool {
        self.feedback.lost || self.chat.lost || self.speech.lost
    }
}

/// A new offer replays the current binding's unacknowledged address-only feedback and
/// agent comms. Transient viewer events stay with the frame in which they were visible.
#[derive(Default)]
pub(super) struct OfferEvents {
    feedback: DeliveryQueue<OutgoingEvent>,
    chat: DeliveryQueue<CommsEvent>,
    speech: DeliveryQueue<CommsEvent>,
    last_feedback: Option<u64>,
}

impl OfferEvents {
    fn is_addressed_feedback(event: &OutgoingEvent) -> bool {
        event.audience_entity.is_none()
            && event.event.name.as_ref() == INTERACTION_FEEDBACK
            && matches!(event.event.value, NeutralValue::Str(_))
    }

    pub(super) fn record_feedback(&mut self, events: &[OutgoingEvent]) {
        for event in events
            .iter()
            .filter(|event| Self::is_addressed_feedback(event))
        {
            if self.last_feedback.is_none_or(|last| event.sequence > last) {
                self.last_feedback = Some(event.sequence);
                self.feedback.push(event.clone());
            }
        }
    }

    /// Receives only filtered agent comms from this binding.
    pub(super) fn record_comms(&mut self, events: impl IntoIterator<Item = CommsEvent>) {
        for event in events {
            match event {
                CommsEvent::Delivery(_) => self.chat.push(event),
                CommsEvent::Rejected { .. } => self.speech.push(event),
            }
        }
    }

    pub(super) fn frame_events(&self, events: &mut Vec<OutgoingEvent>) {
        events.retain(|event| !Self::is_addressed_feedback(event));
        events.extend(self.feedback.snapshot());
        events.sort_unstable_by_key(|event| event.sequence);
    }

    pub(super) fn comms(&self) -> Vec<CommsEvent> {
        self.chat.snapshot().chain(self.speech.snapshot()).collect()
    }

    pub(super) fn through(&self) -> EventWatermark {
        EventWatermark {
            feedback: self.feedback.through(),
            chat: self.chat.through(),
            speech: self.speech.through(),
        }
    }

    pub(super) fn acknowledge(&mut self, through: EventWatermark) {
        self.feedback.acknowledge(through.feedback);
        self.chat.acknowledge(through.chat);
        self.speech.acknowledge(through.speech);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overflow_is_visible_until_the_covering_offer_is_acknowledged() {
        let mut queue = DeliveryQueue::default();
        queue.push(0);
        let first = queue.through();
        for event in 1..=OBSERVATION_MESSAGE_LIMIT {
            queue.push(event);
        }
        let overflowed = queue.through();
        assert!(overflowed.lost);
        assert_eq!(
            queue.snapshot().collect::<Vec<_>>(),
            (1..=OBSERVATION_MESSAGE_LIMIT).collect::<Vec<_>>()
        );
        queue.acknowledge(first);
        assert_eq!(queue.through(), overflowed);
        queue.push(OBSERVATION_MESSAGE_LIMIT + 1);
        queue.acknowledge(overflowed);
        assert_eq!(
            queue.snapshot().collect::<Vec<_>>(),
            [OBSERVATION_MESSAGE_LIMIT + 1]
        );
        assert!(queue.through().lost);
        queue.acknowledge(queue.through());
        assert_eq!(queue.snapshot().count(), 0);
        assert!(!queue.through().lost);
    }
}
