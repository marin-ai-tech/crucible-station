//! `station.round` 1.0 for CWP peers of the own Station client (`add-station-round-results`).
//!
//! A peer that accepted the extension gets `RoundState` when it is accepted and whenever the
//! round, the phase, the alert level or the evacuation changes; the counting seconds are relative
//! to the moment of sending. Once the round has ended it gets the round results once: the header
//! `RoundResult` and its rows in the schema order, with its own `you` row and, for a participant,
//! its own `RoundPersonal`. Everything comes from the authoritative world: the round summary
//! (`RoundSummary`), the evacuation, the round chronicle (`crucible_rounds::chronicle`), vital
//! states and the LLM seat badge. Before the end nothing names a private role or objective
//! (rule 9): the results are built only from the summary of an ended round.

use crucible_core_states::detained_status;
use crucible_cwp_state::station_round::{
    EvacuationStage, RoundDepartment, RoundEvent, RoundObjective, RoundPersonal, RoundPlayer,
    RoundResult, RoundResults, RoundStage, RoundState, fate, valid_key,
};
use crucible_ecs::{EntityUid, Tick, World};
use crucible_loop::{ObjectiveOutcome, RoundFlow, RoundPhase, RoundSummary, SimTime};
use crucible_players::{NetUserId, Players, SessionStatus};
use crucible_rounds::chronicle::{self, RoundChronicle};
use crucible_rounds::{evacuation_countdown, evacuation_snapshot};
use crucible_status::ActiveStatuses;
use crucible_vitals::{VitalState, Vitals};

/// Metric keys of `RoundDepartment.metric`.
pub(crate) mod metric {
    pub(crate) const OUTAGES_RESOLVED: &str = "outages-resolved";
    pub(crate) const CREW_ALIVE: &str = "crew-alive";
}

/// Outcome keys of `RoundResult.outcome`.
pub(crate) mod outcome {
    pub(crate) const CREW_EVACUATED: &str = "crew-evacuated";
    pub(crate) const CREW_STRANDED: &str = "crew-stranded";
    pub(crate) const STATION_LOST: &str = "station-lost";
    pub(crate) const SHIFT_ENDED: &str = "shift-ended";
    pub(crate) const NO_CREW: &str = "no-crew";
}

/// Per-peer state of a session that accepted `station.round`.
#[derive(Default)]
pub(crate) struct RoundPeer {
    /// The last state queued for this peer.
    sent_state: Option<StateKey>,
    /// The round whose complete results were queued for this peer.
    results_sent: Option<u32>,
    /// The round and tick when this session first controlled a character in it.
    joined: Option<(u32, Tick)>,
}

impl RoundPeer {
    /// Remembers that the state of `board` was queued.
    pub(crate) fn state_sent(&mut self, board: &StateBoard) {
        self.sent_state = Some(board.key.clone());
    }

    /// Remembers that every message of the results of `round` was queued. A repeated end of the
    /// same round then sends nothing (idempotent by the round number).
    pub(crate) fn results_sent(&mut self, round: u32) {
        self.results_sent = Some(round);
    }

    /// Notes the first tick the session controls a character in the running round.
    pub(crate) fn note_control(&mut self, world: &World, rounds: &RoundFlow, user: &NetUserId) {
        if rounds.phase() != RoundPhase::InRound
            || self
                .joined
                .is_some_and(|(round, _)| round == rounds.round())
        {
            return;
        }
        let controls = world
            .resource::<Players>()
            .and_then(|players| players.session(user))
            .and_then(|session| session.entity())
            .is_some_and(|body| world.exists(body));
        if controls {
            self.joined = Some((rounds.round(), world.current_tick()));
        }
    }
}

/// The state content without the counting seconds, which change every second: the target ticks
/// stand for them.
#[derive(Clone, Debug, PartialEq, Eq)]
struct StateKey {
    round: u32,
    phase: RoundStage,
    started_at: Option<u32>,
    lobby_at: Option<u32>,
    alert_level: String,
    evac_phase: EvacuationStage,
    evac_at: Option<u32>,
}

/// The round state of one tick, shared by every peer.
pub(crate) struct StateBoard {
    key: StateKey,
    duration: u32,
}

impl StateBoard {
    /// The state with the counting seconds of the current tick.
    pub(crate) fn state(&self, world: &World) -> RoundState {
        let now = world.current_tick().0;
        let rate = tick_rate(world);
        let until = |at: Option<u32>| at.map_or(0, |at| at.saturating_sub(now).div_ceil(rate));
        let elapsed = match self.key.phase {
            RoundStage::Lobby => 0,
            RoundStage::Running => self
                .key
                .started_at
                .map_or(0, |start| now.saturating_sub(start) / rate),
            RoundStage::Ended => self.duration,
        };
        RoundState {
            round: self.key.round,
            phase: self.key.phase,
            elapsed,
            lobby_in: until(self.key.lobby_at),
            alert_level: self.key.alert_level.clone(),
            evac_phase: self.key.evac_phase,
            evac_in: until(self.key.evac_at),
        }
    }

    /// The state to queue for `peer`, when it differs from the one queued last.
    pub(crate) fn changed(&self, world: &World, peer: &RoundPeer) -> Option<RoundState> {
        (peer.sent_state.as_ref() != Some(&self.key)).then(|| self.state(world))
    }
}

/// The round state of the current tick.
pub(crate) fn board(world: &World, rounds: &RoundFlow) -> StateBoard {
    let round = rounds.round();
    let rate = tick_rate(world);
    let summary = ended_summary(rounds);
    let (phase, started_at, lobby_at, duration) = match rounds.phase() {
        RoundPhase::Lobby | RoundPhase::PreRound => (RoundStage::Lobby, None, None, 0),
        RoundPhase::InRound => (
            RoundStage::Running,
            rounds.round_started_at().map(|tick| tick.0),
            None,
            0,
        ),
        RoundPhase::PostRound => {
            let end = end_tick(rounds, summary);
            let lobby = time(world).map_or(0, |time| {
                time.duration_to_ticks(rounds.config().post_round_duration)
            });
            (
                RoundStage::Ended,
                rounds.round_started_at().map(|tick| tick.0),
                end.map(|end| end.saturating_add(lobby)),
                summary.map_or(0, |summary| summary.duration_ticks / rate),
            )
        }
    };
    let running_round = (phase != RoundStage::Lobby).then_some(round);
    let alert_level = running_round
        .and_then(|round| crucible_rounds::console::station_alert_level(world, round))
        .unwrap_or_default()
        .to_owned();
    let departed = running_round.and_then(|round| {
        evacuation_snapshot(world)
            .filter(|snapshot| snapshot.round == round)
            .map(|_| ())
    });
    let called = running_round
        .and_then(|round| evacuation_countdown(world).filter(|countdown| countdown.round == round));
    let (evac_phase, evac_at) = match (departed, called) {
        (Some(()), _) => (EvacuationStage::Departed, None),
        (None, Some(countdown)) if phase == RoundStage::Running => {
            (EvacuationStage::Called, Some(countdown.deadline.0))
        }
        _ => (EvacuationStage::None, None),
    };
    StateBoard {
        key: StateKey {
            round,
            phase,
            started_at,
            lobby_at,
            alert_level,
            evac_phase,
            evac_at,
        },
        duration,
    }
}

/// The complete results of the ended round for `user`, unless they were already queued for
/// `peer`. `None` before the end of the round: nothing of the results exists before it.
pub(crate) fn pending_results(
    world: &World,
    rounds: &RoundFlow,
    user: &NetUserId,
    peer: &RoundPeer,
) -> Option<RoundResults> {
    let summary = ended_summary(rounds)?;
    if peer.results_sent == Some(summary.round) {
        return None;
    }
    Some(results(world, rounds, summary, user, peer))
}

/// The summary of the round that has just ended, during its results.
fn ended_summary(rounds: &RoundFlow) -> Option<&RoundSummary> {
    rounds.last_summary().filter(|summary| {
        rounds.phase() == RoundPhase::PostRound && summary.round == rounds.round()
    })
}

fn end_tick(rounds: &RoundFlow, summary: Option<&RoundSummary>) -> Option<u32> {
    let start = rounds.round_started_at()?.0;
    Some(start.saturating_add(summary?.duration_ticks))
}

/// One participant row before it is numbered.
struct Row {
    user: NetUserId,
    player: RoundPlayer,
    alive: bool,
}

fn results(
    world: &World,
    rounds: &RoundFlow,
    summary: &RoundSummary,
    user: &NetUserId,
    peer: &RoundPeer,
) -> RoundResults {
    let round = summary.round;
    let rate = tick_rate(world);
    let now = world.current_tick().0;
    let rows = rows(world, summary, user);
    let index = |owner: &NetUserId| rows.iter().position(|row| &row.user == owner);

    let objectives: Vec<RoundObjective> = summary
        .objectives
        .iter()
        .filter_map(|objective| {
            let player = index(objective.player.as_ref()?)?;
            valid_key(&objective.objective).then(|| objective_row(round, player, objective))
        })
        .collect();

    let chronicle = chronicle::chronicle(world).filter(|chronicle| chronicle.round() == round);
    let events: Vec<RoundEvent> = chronicle
        .map(|chronicle| events(chronicle, round, rate))
        .unwrap_or_default();

    let departments = departments(summary, &rows);
    let (outcome, outcome_text) = outcome(world, summary, &rows);
    let end = end_tick(rounds, Some(summary));
    let lobby_in = end.map_or(0, |end| {
        let lobby = time(world).map_or(0, |time| {
            time.duration_to_ticks(rounds.config().post_round_duration)
        });
        end.saturating_add(lobby).saturating_sub(now).div_ceil(rate)
    });
    let personal = rows.iter().position(|row| &row.user == user).map(|own| {
        let own = own as u32;
        let mine = objectives
            .iter()
            .filter(|objective| objective.player == own);
        let start = rounds.round_started_at().map_or(0, |tick| tick.0);
        let joined = peer
            .joined
            .filter(|(joined, _)| *joined == round)
            .map_or(start, |(_, tick)| tick.0.max(start));
        RoundPersonal {
            round,
            objectives_done: mine.clone().filter(|objective| objective.completed).count() as u32,
            objectives_total: mine.count() as u32,
            repairs: chronicle.map_or(0, |chronicle| chronicle.repairs(user)),
            // The Station has no telecrystal uplink: nothing is spent.
            uplink_spent: 0,
            played: end.map_or(0, |end| end.saturating_sub(joined) / rate),
        }
    });
    RoundResults {
        header: RoundResult {
            round,
            preset: crucible_rounds::active_preset(world)
                .unwrap_or(&summary.rule)
                .to_owned(),
            map: map_id(world),
            duration: summary.duration_ticks / rate,
            end_reason: chronicle::end_reason_key(world, summary).to_owned(),
            outcome: outcome.to_owned(),
            outcome_text,
            lobby_in,
            truncated: chronicle.is_some_and(RoundChronicle::truncated),
            ..RoundResult::default()
        },
        players: rows.into_iter().map(|row| row.player).collect(),
        objectives,
        events,
        departments,
        personal,
    }
}

/// Participants of the summary, then evacuation outcomes of players the summary does not list,
/// as the server log of the results does (`crucible_rounds::results`).
fn rows(world: &World, summary: &RoundSummary, user: &NetUserId) -> Vec<Row> {
    let snapshot = evacuation_snapshot(world).filter(|snapshot| snapshot.round == summary.round);
    let mut people: Vec<(NetUserId, Option<EntityUid>, String)> = summary
        .participants
        .iter()
        .map(|participant| {
            (
                participant.player.clone(),
                participant.entity,
                participant.role.clone(),
            )
        })
        .collect();
    for outcome in snapshot
        .iter()
        .flat_map(|snapshot| snapshot.outcomes.iter())
    {
        if !people.iter().any(|(user, _, _)| user == &outcome.user) {
            people.push((
                outcome.user.clone(),
                Some(outcome.body),
                outcome.public_role.clone(),
            ));
        }
    }
    let players = world.resource::<Players>();
    people
        .into_iter()
        .enumerate()
        .map(|(index, (owner, body, recorded_role))| {
            let evacuation = snapshot.and_then(|snapshot| {
                snapshot
                    .outcomes
                    .iter()
                    .find(|outcome| outcome.user == owner)
            });
            let body = evacuation.map(|outcome| outcome.body).or(body);
            let live_body = body.filter(|&body| !world.terminating_or_deleted(body));
            // A deleted body counts as dead; a participant the spawn gave no body is not.
            let dead = match live_body {
                Some(body) => world
                    .get::<Vitals>(body)
                    .is_some_and(|vitals| vitals.state() == VitalState::Dead),
                None => body.is_some(),
            };
            let session = players.and_then(|players| players.session(&owner));
            let name = session
                .map(|session| session.name().to_owned())
                .filter(|name| !name.trim().is_empty())
                .or_else(|| {
                    live_body
                        .map(|body| chronicle::character_name(world, body))
                        .filter(|name| !name.trim().is_empty())
                })
                .unwrap_or_else(|| "Unknown crew member".to_owned());
            let job = live_body
                .and_then(|body| crucible_roles::round_role(world, body))
                .or_else(|| evacuation.map(|outcome| outcome.public_role.clone()))
                .unwrap_or(recorded_role);
            let private_role = summary
                .objectives
                .iter()
                .filter(|objective| objective.player.as_ref() == Some(&owner))
                .find_map(|objective| objective.private_role_name.as_deref());
            let detained = live_body
                .and_then(|body| world.get::<ActiveStatuses>(body))
                .is_some_and(|statuses| detained_status(world, statuses).is_some());
            let present = session.is_some_and(|session| {
                matches!(
                    session.status(),
                    SessionStatus::Connected | SessionStatus::InGame
                )
            });
            let fate = if dead {
                fate::DEAD
            } else if evacuation.is_some_and(|outcome| outcome.evacuated) {
                fate::EVACUATED
            } else if detained {
                fate::ARRESTED
            } else if !present {
                fate::LEFT
            } else {
                fate::STAYED
            };
            Row {
                player: RoundPlayer {
                    round: summary.round,
                    index: index as u32,
                    name,
                    job: if valid_key(&job) { job } else { String::new() },
                    role: private_role.map_or_else(|| "Crew".to_owned(), capitalized),
                    antagonist: private_role.is_some(),
                    llm: session.is_some_and(|session| {
                        session.presentation_badge() == Some(crate::cwp_hud::LLM_BADGE)
                    }),
                    you: &owner == user,
                    fate: fate.to_owned(),
                },
                user: owner,
                alive: live_body.is_some() && !dead,
            }
        })
        .collect()
}

fn capitalized(role: &str) -> String {
    let mut chars = role.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

fn objective_row(round: u32, player: usize, objective: &ObjectiveOutcome) -> RoundObjective {
    let evacuation = objective.objective == "evacuated";
    let text = objective.description.clone().unwrap_or_else(|| {
        if evacuation {
            "Leave the station on the evacuation shuttle.".to_owned()
        } else {
            "Complete the objective.".to_owned()
        }
    });
    let status = match (evacuation, objective.completed) {
        (true, true) => "On board",
        (true, false) => "Stayed behind",
        (false, true) => "Completed",
        (false, false) => "Failed",
    };
    RoundObjective {
        round,
        player: player as u32,
        key: objective.objective.clone(),
        text,
        completed: objective.completed,
        status: status.to_owned(),
    }
}

fn events(chronicle: &RoundChronicle, round: u32, rate: u32) -> Vec<RoundEvent> {
    chronicle
        .entries()
        .enumerate()
        .map(|(index, entry)| RoundEvent {
            round,
            index: index as u32,
            at: chronicle.seconds(entry, rate),
            kind: entry.kind.to_owned(),
            subject: entry.subject.clone(),
            detail: entry.detail.clone(),
            text: entry.text.clone(),
        })
        .collect()
}

/// Department lines the server can count honestly: resolved power outages (Engineering) and the
/// crew alive at the end (Medical). Others are not sent.
fn departments(summary: &RoundSummary, rows: &[Row]) -> Vec<RoundDepartment> {
    let mut lines = Vec::new();
    if let Some(key) = outage_objective_key() {
        let outages: Vec<_> = summary
            .objectives
            .iter()
            .filter(|objective| objective.player.is_none() && objective.objective == key)
            .collect();
        if !outages.is_empty() {
            let total = outages.len() as u32;
            let value = outages.iter().filter(|outage| outage.completed).count() as u32;
            lines.push(RoundDepartment {
                round: summary.round,
                department: "Engineering".to_owned(),
                metric: metric::OUTAGES_RESOLVED.to_owned(),
                value,
                total,
                text: format!("Engineering resolved {value} of {total} power outages."),
            });
        }
    }
    if !rows.is_empty() {
        let total = rows.len() as u32;
        let value = rows.iter().filter(|row| row.alive).count() as u32;
        lines.push(RoundDepartment {
            round: summary.round,
            department: "Medical".to_owned(),
            metric: metric::CREW_ALIVE.to_owned(),
            value,
            total,
            text: format!("{value} of {total} crew were alive at the end."),
        });
    }
    lines
}

#[cfg(feature = "builtin-station")]
fn outage_objective_key() -> Option<String> {
    Some(ext_station::expanded_incidents::IncidentKind::Outage.objective_key())
}

#[cfg(not(feature = "builtin-station"))]
fn outage_objective_key() -> Option<String> {
    None
}

#[cfg(feature = "builtin-station")]
fn map_id(world: &World) -> String {
    ext_station::loaded_station_map(world)
        .and_then(|map| map.file.strip_suffix(".yml").or(Some(&map.file)))
        .filter(|id| valid_key(id))
        .unwrap_or_default()
        .to_owned()
}

#[cfg(not(feature = "builtin-station"))]
fn map_id(_: &World) -> String {
    String::new()
}

/// The crew's outcome key and the server's English sentence.
fn outcome(world: &World, summary: &RoundSummary, rows: &[Row]) -> (&'static str, String) {
    let total = rows.len();
    let alive = rows.iter().filter(|row| row.alive).count();
    let snapshot = evacuation_snapshot(world).filter(|snapshot| snapshot.round == summary.round);
    let (key, mut text) = if total == 0 {
        (outcome::NO_CREW, "The round ended without crew.".to_owned())
    } else if alive == 0 {
        (
            outcome::STATION_LOST,
            "No one survived the shift.".to_owned(),
        )
    } else if snapshot.is_some() {
        let aboard = rows
            .iter()
            .filter(|row| row.player.fate == fate::EVACUATED)
            .count();
        if aboard > 0 {
            (
                outcome::CREW_EVACUATED,
                format!("{aboard} of {total} crew evacuated."),
            )
        } else {
            (
                outcome::CREW_STRANDED,
                "The evacuation shuttle departed without the crew.".to_owned(),
            )
        }
    } else {
        (
            outcome::SHIFT_ENDED,
            format!("The shift ended without an evacuation; {alive} of {total} crew alive."),
        )
    };
    let hidden: Vec<_> = summary
        .objectives
        .iter()
        .filter(|objective| objective.private_role_name.is_some())
        .collect();
    if !hidden.is_empty() {
        let done = hidden
            .iter()
            .filter(|objective| objective.completed)
            .count();
        text.push_str(&format!(
            " Hidden objectives: {done} of {} completed.",
            hidden.len()
        ));
    }
    (key, text)
}

fn time(world: &World) -> Option<&SimTime> {
    world.resource::<SimTime>()
}

fn tick_rate(world: &World) -> u32 {
    time(world).map_or(30, SimTime::tick_rate).max(1)
}

#[cfg(all(test, feature = "builtin-station"))]
mod tests;
