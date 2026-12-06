//! The round chronicle (`RoundChronicle`): what happened during the round, with timing, for the round results.
//!
//! The chronicle only observes: it changes no rule and decides nothing. It is reset
//! when each round starts and accepts lines while that round runs; at the end of the round a
//! `round-ended` line is added, after which the chronicle is closed until the next round. At most
//! [`MAX_EVENTS`] lines are kept: the oldest are dropped and the chronicle is marked as truncated.
//!
//! The rounds module itself records the call, recall and departure of the evacuation, station alert level changes,
//! deaths and returns of player bodies, and the end of the round. Extensions write their own events (the start and
//! resolution of incidents) through [`record`], and the participant's completed repairs through
//! [`record_repair`].

use std::collections::{BTreeMap, VecDeque};

use crucible_ecs::{EntityUid, System, SystemInit, Tick, World};
use crucible_loop::{
    CurrentRoundPhase, RoundEndSource, RoundEnded, RoundPhase, RoundStarted, RoundSummary, SimTime,
};
use crucible_players::{NetUserId, Players};
use crucible_replication::PresentationName;
use crucible_vitals::{VitalState, VitalStateChanged, Vitals};

use crate::evacuation::{EvacuationRecalled, evacuation_countdown, evacuation_snapshot};

/// The largest number of chronicle lines for one round.
pub const MAX_EVENTS: usize = 128;

/// Keys of the chronicle line kind (`RoundEvent.kind` of the `station.round` extension).
pub mod kind {
    pub const INCIDENT_STARTED: &str = "incident-started";
    pub const INCIDENT_RESOLVED: &str = "incident-resolved";
    pub const EVACUATION_CALLED: &str = "evacuation-called";
    pub const EVACUATION_RECALLED: &str = "evacuation-recalled";
    pub const EVACUATION_ARRIVED: &str = "evacuation-arrived";
    pub const EVACUATION_DEPARTED: &str = "evacuation-departed";
    pub const DEATH: &str = "death";
    pub const REVIVAL: &str = "revival";
    pub const ALERT_CHANGED: &str = "alert-changed";
    pub const ROLE_REVEALED: &str = "role-revealed";
    pub const ROUND_ENDED: &str = "round-ended";
}

/// Keys of the round end reason (`RoundResult.end_reason`).
pub mod end_reason {
    pub const TIMER: &str = "timer";
    pub const EVACUATION: &str = "evacuation";
    pub const RULE: &str = "rule";
    pub const ADMIN: &str = "admin";
    pub const EMPTY: &str = "empty";
}

/// One chronicle line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChronicleEntry {
    /// The tick of the event.
    pub tick: Tick,
    /// A key from [`kind`].
    pub kind: &'static str,
    /// The name of the character the line is about; empty if there is none.
    pub subject: String,
    /// An identifier or a short value: the incident target, the alert level, the reason.
    pub detail: String,
    /// The server's English text.
    pub text: String,
}

/// The chronicle of the current or last round.
#[derive(Default)]
pub struct RoundChronicle {
    round: u32,
    started_at: Option<Tick>,
    closed: bool,
    entries: VecDeque<ChronicleEntry>,
    truncated: bool,
    repairs: BTreeMap<NetUserId, u32>,
    /// An accepted evacuation call that the chronicle has already recorded: the acceptance tick and the deadline.
    seen_call: Option<(Tick, Tick)>,
    seen_departure: bool,
    seen_alert: Option<Option<&'static str>>,
}

impl RoundChronicle {
    /// The chronicle's round number; 0 before the first round.
    pub fn round(&self) -> u32 {
        self.round
    }

    /// The start tick of the chronicle's round.
    pub fn started_at(&self) -> Option<Tick> {
        self.started_at
    }

    /// Lines from oldest to newest.
    pub fn entries(&self) -> impl ExactSizeIterator<Item = &ChronicleEntry> {
        self.entries.iter()
    }

    /// The oldest lines were dropped beyond [`MAX_EVENTS`].
    pub fn truncated(&self) -> bool {
        self.truncated
    }

    /// The chronicle is closed by the round-end line.
    pub fn closed(&self) -> bool {
        self.closed
    }

    /// Completed repairs of the participant during the round.
    pub fn repairs(&self, user: &NetUserId) -> u32 {
        self.repairs.get(user).copied().unwrap_or_default()
    }

    /// Seconds from the round start to the line, rounded down.
    pub fn seconds(&self, entry: &ChronicleEntry, tick_rate: u32) -> u32 {
        let start = self.started_at.map_or(0, |tick| tick.0);
        entry.tick.0.saturating_sub(start) / tick_rate.max(1)
    }

    fn push(&mut self, entry: ChronicleEntry) {
        // Lines go in time order; a record about a past tick goes after the lines of the same tick.
        let at = self
            .entries
            .iter()
            .rposition(|line| line.tick <= entry.tick)
            .map_or(0, |index| index + 1);
        self.entries.insert(at, entry);
        while self.entries.len() > MAX_EVENTS {
            self.entries.pop_front();
            self.truncated = true;
        }
    }
}

/// The chronicle of the current or last round.
pub fn chronicle(world: &World) -> Option<&RoundChronicle> {
    world
        .resource::<RoundChronicle>()
        .filter(|chronicle| chronicle.started_at.is_some())
}

/// The chronicle that currently accepts lines: the round is running and the chronicle is not closed.
fn open(world: &mut World) -> Option<&mut RoundChronicle> {
    let phase = world.resource::<CurrentRoundPhase>().copied()?;
    world.resource_mut::<RoundChronicle>().filter(|chronicle| {
        phase.phase == RoundPhase::InRound
            && chronicle.round == phase.round
            && chronicle.started_at.is_some()
            && !chronicle.closed
    })
}

/// Records a line `kind` at tick `tick` in the chronicle of the running round. Outside a round and after the end
/// of the round the line is not recorded; returns whether it was recorded.
pub fn record(
    world: &mut World,
    tick: Tick,
    kind: &'static str,
    subject: impl Into<String>,
    detail: impl Into<String>,
    text: impl Into<String>,
) -> bool {
    let Some(chronicle) = open(world) else {
        return false;
    };
    chronicle.push(ChronicleEntry {
        tick,
        kind,
        subject: subject.into(),
        detail: detail.into(),
        text: text.into(),
    });
    true
}

/// Credits a completed repair to the participant who controls the body `actor`.
pub fn record_repair(world: &mut World, actor: EntityUid) {
    let Some(user) = world
        .resource::<Players>()
        .and_then(|players| players.user_of(actor))
        .cloned()
    else {
        return;
    };
    if let Some(chronicle) = open(world) {
        *chronicle.repairs.entry(user).or_default() += 1;
    }
}

/// The character name of a body for players: the session name, otherwise the presentation label; empty without them.
pub fn character_name(world: &World, body: EntityUid) -> String {
    world
        .resource::<Players>()
        .and_then(|players| players.session(players.user_of(body)?))
        .map(|session| session.name().to_owned())
        .or_else(|| {
            world
                .get::<PresentationName>(body)
                .map(|name| name.0.to_string())
        })
        .unwrap_or_default()
}

/// The round end reason key ([`end_reason`]): by the source and by the evacuation departure of this round.
pub fn end_reason_key(world: &World, summary: &RoundSummary) -> &'static str {
    let evacuated =
        evacuation_snapshot(world).is_some_and(|snapshot| snapshot.round == summary.round);
    match summary.end_reason.source {
        RoundEndSource::Admin => end_reason::ADMIN,
        _ if summary.participants.is_empty() => end_reason::EMPTY,
        RoundEndSource::Rule if evacuated => end_reason::EVACUATION,
        RoundEndSource::Rule => end_reason::RULE,
        RoundEndSource::Policy => end_reason::TIMER,
    }
}

fn tick_rate(world: &World) -> u32 {
    world.resource::<SimTime>().map_or(30, SimTime::tick_rate)
}

/// Reconciles the evacuation and alert state of the running round with what the chronicle has already recorded.
pub(crate) fn observe(world: &mut World, _: f32) {
    if let Some(round) = open(world).map(|chronicle| chronicle.round) {
        observe_round(world, round);
    }
}

/// [`observe`] for round `round` while its chronicle is not closed: including the last tick of the round, when
/// the phase is already "Results".
fn observe_round(world: &mut World, round: u32) {
    let call = evacuation_countdown(world).filter(|countdown| countdown.round == round);
    let departure = evacuation_snapshot(world)
        .filter(|snapshot| snapshot.round == round)
        .map(|snapshot| {
            let aboard = snapshot
                .outcomes
                .iter()
                .filter(|outcome| outcome.evacuated)
                .count();
            (snapshot.tick, aboard, snapshot.outcomes.len())
        });
    let alert = crate::console::station_alert_level(world, round);
    let rate = tick_rate(world);
    let now = world.current_tick();
    let Some(chronicle) = world
        .resource_mut::<RoundChronicle>()
        .filter(|chronicle| chronicle.round == round && !chronicle.closed)
    else {
        return;
    };
    if let Some(call) = call
        && chronicle.seen_call != Some((call.requested_at, call.deadline))
    {
        chronicle.seen_call = Some((call.requested_at, call.deadline));
        let seconds = call.deadline.0.saturating_sub(call.requested_at.0) / rate.max(1);
        chronicle.push(ChronicleEntry {
            tick: call.requested_at,
            kind: kind::EVACUATION_CALLED,
            subject: String::new(),
            detail: String::new(),
            text: format!(
                "An emergency evacuation was called; the shuttle departs in {seconds} seconds."
            ),
        });
    }
    if let Some((tick, aboard, total)) = departure
        && !chronicle.seen_departure
    {
        chronicle.seen_departure = true;
        chronicle.push(ChronicleEntry {
            tick,
            kind: kind::EVACUATION_DEPARTED,
            subject: String::new(),
            detail: String::new(),
            text: format!("The evacuation shuttle departed with {aboard} of {total} crew aboard."),
        });
    }
    match chronicle.seen_alert {
        // The first observation of the round is the starting level, not a change.
        None => chronicle.seen_alert = Some(alert),
        Some(seen) if seen != alert => {
            chronicle.seen_alert = Some(alert);
            if let Some(level) = alert {
                chronicle.push(ChronicleEntry {
                    tick: now,
                    kind: kind::ALERT_CHANGED,
                    subject: String::new(),
                    detail: level.to_owned(),
                    text: format!("The station alert level is now {level}."),
                });
            }
        }
        Some(_) => {}
    }
}

fn recalled(world: &mut World, event: &EvacuationRecalled) {
    let Some(chronicle) = open(world).filter(|chronicle| chronicle.round == event.round) else {
        return;
    };
    chronicle.seen_call = None;
    chronicle.push(ChronicleEntry {
        tick: event.tick,
        kind: kind::EVACUATION_RECALLED,
        subject: String::new(),
        detail: String::new(),
        text: "The emergency evacuation was recalled.".to_owned(),
    });
}

/// Death and return of a player's body; incident creatures and other bodies without a player are not recorded.
fn vital_changed(world: &mut World, body: EntityUid, change: &VitalStateChanged) {
    let player = world
        .resource::<Players>()
        .is_some_and(|players| players.user_of(body).is_some());
    let (line, verb) = match (change.previous, change.current) {
        (previous, VitalState::Dead) if previous != VitalState::Dead => (kind::DEATH, "died"),
        (VitalState::Dead, current) if current != VitalState::Dead => {
            (kind::REVIVAL, "was revived")
        }
        _ => return,
    };
    if !player {
        return;
    }
    let name = character_name(world, body);
    let tick = world.current_tick();
    let subject = if name.is_empty() {
        "A crew member".to_owned()
    } else {
        name.clone()
    };
    record(world, tick, line, name, "", format!("{subject} {verb}."));
}

fn round_ended(world: &mut World, event: &RoundEnded) {
    let summary = &event.summary;
    if world
        .resource::<RoundChronicle>()
        .is_none_or(|chronicle| chronicle.round != summary.round || chronicle.closed)
    {
        return;
    }
    // The last tick of the round: what changed after the last observation is written first.
    observe_round(world, summary.round);
    let reason = end_reason_key(world, summary);
    let text = match reason {
        end_reason::TIMER => "The round timer ran out.",
        end_reason::EVACUATION => "The round ended with the evacuation.",
        end_reason::ADMIN => "An administrator ended the round.",
        end_reason::EMPTY => "The round ended without participants.",
        _ => "The round ended.",
    };
    let now = world.current_tick();
    if let Some(chronicle) = world.resource_mut::<RoundChronicle>() {
        chronicle.push(ChronicleEntry {
            tick: now,
            kind: kind::ROUND_ENDED,
            subject: String::new(),
            detail: reason.to_owned(),
            text: text.to_owned(),
        });
        chronicle.closed = true;
    }
}

pub(crate) struct ChronicleSystem;

impl System for ChronicleSystem {
    fn initialize(&mut self, init: &mut SystemInit<'_>) {
        init.subscribe_broadcast::<RoundStarted, _>(|world, event| {
            let now = world.current_tick();
            if let Some(chronicle) = world.resource_mut::<RoundChronicle>() {
                *chronicle = RoundChronicle {
                    round: event.round,
                    started_at: Some(now),
                    ..RoundChronicle::default()
                };
            }
        });
        init.subscribe_broadcast::<EvacuationRecalled, _>(|world, event| recalled(world, event));
        init.subscribe::<Vitals, VitalStateChanged, _>(|world, body, change| {
            vital_changed(world, body, change);
        });
        init.subscribe_broadcast::<RoundEnded, _>(|world, event| round_ended(world, event));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(tick: u32, text: &str) -> ChronicleEntry {
        ChronicleEntry {
            tick: Tick(tick),
            kind: kind::DEATH,
            subject: String::new(),
            detail: String::new(),
            text: text.to_owned(),
        }
    }

    #[test]
    fn lines_stay_in_time_order_and_the_oldest_are_dropped_above_the_limit() {
        let mut chronicle = RoundChronicle {
            round: 1,
            started_at: Some(Tick(100)),
            ..RoundChronicle::default()
        };
        chronicle.push(line(130, "b"));
        chronicle.push(line(160, "d"));
        // A line about an earlier tick lands before the later ones and after its own tick.
        chronicle.push(line(130, "c"));
        chronicle.push(line(110, "a"));
        assert_eq!(
            chronicle
                .entries()
                .map(|entry| entry.text.as_str())
                .collect::<String>(),
            "abcd"
        );
        assert_eq!(chronicle.seconds(&line(160, ""), 30), 2);
        assert!(!chronicle.truncated());
        for tick in 0..MAX_EVENTS as u32 {
            chronicle.push(line(200 + tick, "x"));
        }
        assert_eq!(chronicle.entries().len(), MAX_EVENTS);
        assert!(chronicle.truncated());
        assert!(chronicle.entries().all(|entry| entry.text == "x"));
        assert_eq!(chronicle.entries().next().unwrap().tick, Tick(200));
    }
}
