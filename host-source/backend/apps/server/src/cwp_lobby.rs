//! `station.lobby` 1.0 for CWP peers of the own Station client (`add-station-job-choice`).
//!
//! A peer that accepted the extension gets the job board (`JobList`) when it is accepted and
//! whenever the board changes, may send a `JobRequest` and gets a `JobResult`. In the lobby the
//! request becomes the player's ordinary role preference, so the round start decides the job and
//! the peer is told the outcome once the round runs. During a running round such a peer is admitted
//! without a character and joins through the ordinary late join when it requests a job. Peers
//! without the extension keep the previous behaviour. The board comes from the Station extension
//! (`ext_station::job_choice`); other extensions offer no jobs, so only "any job" can be requested.

use crucible_cwp_state::station_lobby::{
    JobList, JobOutcome, JobResult, JobSlot, LobbyPhase, reason,
};
use crucible_ecs::World;
use crucible_loop::{RoundFlow, RoundPhase, SimTime};
use crucible_players::{NetUserId, Players};

/// Per-peer state of a session that accepted `station.lobby`.
#[derive(Default)]
pub(crate) struct LobbyPeer {
    /// The last board queued for this peer.
    sent: Option<BoardKey>,
    /// Job requested in the lobby whose round-start assignment is not reported yet.
    pending: Option<String>,
}

impl LobbyPeer {
    /// Keeps a round-start report whose message could not be queued, to try again next tick.
    pub(crate) fn retry_report(&mut self, requested: String) {
        self.pending.get_or_insert(requested);
    }
}

/// Board content without the countdown seconds, which change every second; the lobby start tick
/// stands for them.
#[derive(Clone, PartialEq, Eq)]
struct BoardKey {
    list: JobList,
    start_tick: Option<u32>,
}

/// The board of one tick, shared by every peer.
pub(crate) struct JobBoard {
    key: BoardKey,
    jobs: Vec<Offer>,
}

impl JobBoard {
    /// The list with `starts_in` filled for the current tick.
    fn list(&self, world: &World) -> JobList {
        let mut list = self.key.list.clone();
        if let (Some(start), Some(time)) = (self.key.start_tick, world.resource::<SimTime>()) {
            let left = start.saturating_sub(time.tick().0);
            list.starts_in = left.div_ceil(time.tick_rate().max(1));
        }
        list
    }
}

/// One job of the board, as the Station extension reports it.
#[derive(Clone)]
struct Offer {
    role: String,
    department: String,
    free: Option<u32>,
    total: Option<u32>,
}

/// Why a requested job cannot be granted now.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Unavailable {
    Taken,
    NotOffered,
}

impl Unavailable {
    fn key(self) -> &'static str {
        match self {
            Self::Taken => reason::TAKEN,
            Self::NotOffered => reason::UNAVAILABLE,
        }
    }
}

/// Job choice of the running extension.
pub(crate) struct JobChoice {
    #[cfg(feature = "builtin-station")]
    station: bool,
}

impl JobChoice {
    /// The Station extension offers its jobs; others offer none.
    pub(crate) fn new(extension: &str) -> Self {
        let _ = extension;
        Self {
            #[cfg(feature = "builtin-station")]
            station: extension == ext_station::ID,
        }
    }

    /// The board of the current tick: phase, round, lobby start tick and jobs.
    pub(crate) fn board(&self, world: &World, rounds: &RoundFlow) -> JobBoard {
        let phase = match rounds.phase() {
            RoundPhase::Lobby => LobbyPhase::Lobby,
            RoundPhase::InRound => LobbyPhase::Round,
            RoundPhase::PreRound | RoundPhase::PostRound => LobbyPhase::Closed,
        };
        let jobs = if phase == LobbyPhase::Closed {
            Vec::new()
        } else {
            self.offers(world)
        };
        let start_tick = rounds
            .lobby_countdown(world)
            .filter(|countdown| !countdown.paused)
            .map(|countdown| countdown.start_tick.0);
        JobBoard {
            key: BoardKey {
                list: JobList {
                    phase,
                    round: rounds.round(),
                    starts_in: 0,
                    jobs: jobs
                        .iter()
                        .map(|offer| JobSlot {
                            role: offer.role.clone(),
                            department: offer.department.clone(),
                            free: offer.free,
                            total: offer.total,
                        })
                        .collect(),
                },
                start_tick,
            },
            jobs,
        }
    }

    /// The board to queue for `peer`, when it differs from the one queued last.
    pub(crate) fn changed_list(
        &self,
        world: &World,
        board: &JobBoard,
        peer: &LobbyPeer,
    ) -> Option<JobList> {
        (peer.sent.as_ref() != Some(&board.key)).then(|| board.list(world))
    }

    /// Remembers that the board was queued for `peer`.
    pub(crate) fn mark_sent(&self, board: &JobBoard, peer: &mut LobbyPeer) {
        peer.sent = Some(board.key.clone());
    }

    /// Handles a `JobRequest` of `user`: records the preference in the lobby, joins the running
    /// round, or refuses.
    pub(crate) fn request(
        &self,
        world: &mut World,
        rounds: &mut RoundFlow,
        user: &NetUserId,
        role: &str,
        peer: &mut LobbyPeer,
    ) -> JobResult {
        let offers = self.offers(world);
        let availability = (!role.is_empty()).then(|| status(&offers, role));
        match rounds.phase() {
            RoundPhase::Lobby => match availability {
                None => {
                    self.prefer(world, user, &offers, None);
                    peer.pending = None;
                    result(role, "", JobOutcome::Accepted, "")
                }
                Some(Ok(())) => {
                    self.prefer(world, user, &offers, Some(role));
                    peer.pending = Some(role.to_owned());
                    result(role, role, JobOutcome::Accepted, "")
                }
                // The normal assignment applies at the round start.
                Some(Err(unavailable)) => {
                    self.prefer(world, user, &offers, None);
                    peer.pending = None;
                    result(role, "", JobOutcome::FellBack, unavailable.key())
                }
            },
            RoundPhase::InRound => {
                if has_character(world, user) {
                    return result(role, "", JobOutcome::Refused, reason::JOINED);
                }
                let granted = matches!(availability, Some(Ok(())));
                self.prefer(world, user, &offers, granted.then_some(role));
                peer.pending = None;
                match rounds.late_join(world, user) {
                    Ok(_) => {
                        let assigned = assigned_job(world, rounds, user).unwrap_or_default();
                        match availability {
                            Some(Err(unavailable)) => {
                                result(role, &assigned, JobOutcome::FellBack, unavailable.key())
                            }
                            Some(Ok(())) if assigned != role => {
                                result(role, &assigned, JobOutcome::FellBack, reason::UNAVAILABLE)
                            }
                            _ => result(role, &assigned, JobOutcome::Accepted, ""),
                        }
                    }
                    Err(error) => {
                        tracing::info!(%user, %error, "CWP job request could not join the round");
                        result(role, "", JobOutcome::Refused, reason::SPAWN_FAILED)
                    }
                }
            }
            RoundPhase::PreRound | RoundPhase::PostRound => {
                result(role, "", JobOutcome::Refused, reason::CLOSED)
            }
        }
    }

    /// The round-start assignment of a job requested in the lobby, once the round runs: accepted,
    /// fell back to another job, or refused when the round start gave no character (the player can
    /// then join with another job).
    pub(crate) fn round_start_result(
        &self,
        world: &World,
        board: &JobBoard,
        rounds: &RoundFlow,
        user: &NetUserId,
        peer: &mut LobbyPeer,
    ) -> Option<JobResult> {
        if rounds.phase() != RoundPhase::InRound {
            return None;
        }
        let requested = peer.pending.take()?;
        let why = || match status(&board.jobs, &requested) {
            Err(unavailable) => unavailable.key(),
            Ok(()) => reason::UNAVAILABLE,
        };
        Some(match assigned_job(world, rounds, user) {
            Some(role) if role == requested => result(&requested, &role, JobOutcome::Accepted, ""),
            Some(role) => result(&requested, &role, JobOutcome::FellBack, why()),
            None => result(&requested, "", JobOutcome::Refused, why()),
        })
    }

    #[cfg(feature = "builtin-station")]
    fn offers(&self, world: &World) -> Vec<Offer> {
        if !self.station {
            return Vec::new();
        }
        ext_station::job_choice::job_offers(world)
            .into_iter()
            .map(|offer| Offer {
                role: offer.role,
                department: offer.department,
                free: offer.free,
                total: offer.total,
            })
            .collect()
    }

    #[cfg(not(feature = "builtin-station"))]
    fn offers(&self, world: &World) -> Vec<Offer> {
        let _ = world;
        Vec::new()
    }

    /// Records `role` as the player's preference, or clears it.
    fn prefer(&self, world: &mut World, user: &NetUserId, offers: &[Offer], role: Option<&str>) {
        #[cfg(feature = "builtin-station")]
        if self.station {
            let offers: Vec<_> = offers
                .iter()
                .map(|offer| ext_station::job_choice::JobOffer {
                    role: offer.role.clone(),
                    department: offer.department.clone(),
                    free: offer.free,
                    total: offer.total,
                })
                .collect();
            ext_station::job_choice::set_job_preference(world, user, &offers, role);
            return;
        }
        let _ = (offers, role);
        crucible_roles::set_preferences(world, user, Default::default());
    }
}

fn status(offers: &[Offer], role: &str) -> Result<(), Unavailable> {
    match offers.iter().find(|offer| offer.role == role) {
        None => Err(Unavailable::NotOffered),
        Some(offer) if offer.free == Some(0) => Err(Unavailable::Taken),
        Some(_) => Ok(()),
    }
}

fn result(requested: &str, role: &str, outcome: JobOutcome, why: &str) -> JobResult {
    JobResult {
        requested: requested.to_owned(),
        role: role.to_owned(),
        outcome,
        reason: why.to_owned(),
    }
}

/// The job of the user's character this round: the public role of its role mind, else the role the
/// round flow recorded (a late joiner is recorded with the rule's generic role).
fn assigned_job(world: &World, rounds: &RoundFlow, user: &NetUserId) -> Option<String> {
    let participant = rounds
        .participants()
        .iter()
        .find(|participant| &participant.player == user && participant.entity.is_some())?;
    participant
        .entity
        .and_then(|body| crucible_roles::round_role(world, body))
        .or_else(|| Some(participant.role.clone()))
}

fn has_character(world: &World, user: &NetUserId) -> bool {
    world
        .resource::<Players>()
        .and_then(|players| players.session(user))
        .and_then(|session| session.entity())
        .is_some_and(|entity| world.exists(entity))
}

#[cfg(all(test, feature = "builtin-station"))]
mod tests {
    use std::time::Duration;

    use crucible_players::{ConnectionId, PlayerManager};

    use super::*;
    use crate::station_agents::tests::{EXPANDED, Stand};

    fn slot<'a>(list: &'a JobList, role: &str) -> &'a JobSlot {
        list.jobs
            .iter()
            .find(|job| job.role == role)
            .unwrap_or_else(|| panic!("no {role} on the board"))
    }

    fn outcome(answer: &JobResult) -> (&str, &str, JobOutcome, &str) {
        (
            answer.requested.as_str(),
            answer.role.as_str(),
            answer.outcome,
            answer.reason.as_str(),
        )
    }

    /// A CWP peer with `station.lobby` that connects during the round: connected and ready, but
    /// without a character until it requests a job.
    fn connect_waiting(stand: &mut Stand, name: &str, connection: u64) -> NetUserId {
        let user = NetUserId::new(name);
        let (world, rounds) = stand.runtime.world_and_rounds();
        PlayerManager::begin_connect(world, &user, name, ConnectionId(connection), Duration::ZERO);
        PlayerManager::finish_connect(world, &user).unwrap();
        rounds.set_ready(user.clone(), true);
        assert!(!has_character(world, &user));
        user
    }

    /// Lobby requests become preferences of the ordinary round start: the engineer and the passenger
    /// get their jobs, the second captain falls back to the passenger with `taken`, an unknown job
    /// falls back to the normal assignment at once.
    #[test]
    fn lobby_requests_reach_the_round_start_and_report_fallbacks() {
        let mut stand = Stand::new(EXPANDED);
        let engineer = stand.join("lobby-engineer", None);
        let passenger = stand.join("lobby-passenger", None);
        let first = stand.join("lobby-captain-a", None);
        let second = stand.join("lobby-captain-b", None);
        let jobs = JobChoice::new(ext_station::ID);
        let mut peers: Vec<_> = (0..4).map(|_| LobbyPeer::default()).collect();

        let (world, rounds) = stand.runtime.world_and_rounds();
        let board = jobs.board(world, rounds);
        let list = board.list(world);
        assert_eq!(list.phase, LobbyPhase::Lobby);
        let engineers = slot(&list, "StationEngineer");
        assert_eq!(
            (
                engineers.department.as_str(),
                engineers.free,
                engineers.total
            ),
            ("Engineering", Some(2), Some(2))
        );
        assert_eq!(slot(&list, "Captain").total, Some(1));
        // The passenger has no own limit; the slot set's overall limit of 16 places caps it.
        assert_eq!(
            (
                slot(&list, "Passenger").free,
                slot(&list, "Passenger").total
            ),
            (Some(16), Some(16))
        );
        assert!(jobs.changed_list(world, &board, &peers[0]).is_some());
        jobs.mark_sent(&board, &mut peers[0]);
        assert!(jobs.changed_list(world, &board, &peers[0]).is_none());

        let requests = [
            (&engineer, "StationEngineer"),
            (&passenger, "Passenger"),
            (&first, "Captain"),
            (&second, "Captain"),
        ];
        for ((user, role), peer) in requests.iter().zip(peers.iter_mut()) {
            let answer = jobs.request(world, rounds, user, role, peer);
            assert_eq!(outcome(&answer), (*role, *role, JobOutcome::Accepted, ""));
        }
        let mut stray = LobbyPeer::default();
        let answer = jobs.request(world, rounds, &passenger, "Clown", &mut stray);
        assert_eq!(
            outcome(&answer),
            ("Clown", "", JobOutcome::FellBack, reason::UNAVAILABLE)
        );
        // The unknown job cleared the passenger's preference; the next request records it again.
        let answer = jobs.request(world, rounds, &passenger, "Passenger", &mut peers[1]);
        assert_eq!(answer.outcome, JobOutcome::Accepted);

        stand.start();
        let (world, rounds) = stand.runtime.world_and_rounds();
        let board = jobs.board(world, rounds);
        let mut answers = Vec::new();
        for ((user, _), peer) in requests.iter().zip(peers.iter_mut()) {
            answers.push(
                jobs.round_start_result(world, &board, rounds, user, peer)
                    .unwrap(),
            );
            assert!(
                jobs.round_start_result(world, &board, rounds, user, peer)
                    .is_none()
            );
        }
        assert_eq!(
            outcome(&answers[0]),
            (
                "StationEngineer",
                "StationEngineer",
                JobOutcome::Accepted,
                ""
            )
        );
        assert_eq!(
            outcome(&answers[1]),
            ("Passenger", "Passenger", JobOutcome::Accepted, "")
        );
        let mut captains = [outcome(&answers[2]), outcome(&answers[3])];
        captains.sort_by_key(|answer| answer.2 as u8);
        assert_eq!(
            captains,
            [
                ("Captain", "Captain", JobOutcome::Accepted, ""),
                ("Captain", "Passenger", JobOutcome::FellBack, reason::TAKEN)
            ]
        );
        let list = board.list(world);
        assert_eq!(list.phase, LobbyPhase::Round);
        assert_eq!(slot(&list, "Captain").free, Some(0));
        assert_eq!(slot(&list, "StationEngineer").free, Some(1));
        assert!(jobs.changed_list(world, &board, &peers[0]).is_some());
    }

    /// StationGrand's lobby lists the Grand slot set before the map loads, and the round board
    /// after the start offers the same jobs from the live hub.
    #[test]
    fn grand_lobby_lists_the_jobs_of_its_slot_set() {
        let mut stand = Stand::new("StationGrand");
        let engineer = stand.join("grand-engineer", None);
        let jobs = JobChoice::new(ext_station::ID);
        let mut peer = LobbyPeer::default();
        let (world, rounds) = stand.runtime.world_and_rounds();
        let lobby = jobs.board(world, rounds).list(world);
        assert_eq!(lobby.phase, LobbyPhase::Lobby);
        assert!(lobby.jobs.len() > 5, "{:?}", lobby.jobs);
        assert!(
            slot(&lobby, "StationEngineer")
                .total
                .is_some_and(|total| total > 0)
        );
        let answer = jobs.request(world, rounds, &engineer, "StationEngineer", &mut peer);
        assert_eq!(
            outcome(&answer),
            (
                "StationEngineer",
                "StationEngineer",
                JobOutcome::Accepted,
                ""
            )
        );

        stand.start();
        let (world, rounds) = stand.runtime.world_and_rounds();
        let board = jobs.board(world, rounds);
        let round = board.list(world);
        assert_eq!(round.phase, LobbyPhase::Round);
        let roles = |list: &JobList| {
            list.jobs
                .iter()
                .map(|job| job.role.clone())
                .collect::<Vec<_>>()
        };
        assert_eq!(roles(&round), roles(&lobby));
        let started = jobs
            .round_start_result(world, &board, rounds, &engineer, &mut peer)
            .unwrap();
        assert_eq!(
            outcome(&started),
            (
                "StationEngineer",
                "StationEngineer",
                JobOutcome::Accepted,
                ""
            )
        );
    }

    /// During the round a waiting peer joins only on request, with the chosen job while a place is
    /// free; a taken or unknown job falls back to the normal late join with the reason, a second
    /// request is refused.
    #[test]
    fn round_requests_join_with_the_chosen_job_or_fall_back() {
        let mut stand = Stand::new(EXPANDED);
        stand.join("crew-engineer", Some("StationEngineer"));
        stand.start();
        let jobs = JobChoice::new(ext_station::ID);
        let late = connect_waiting(&mut stand, "late-engineer", 70);
        let third = connect_waiting(&mut stand, "late-third-engineer", 71);
        let stranger = connect_waiting(&mut stand, "late-clown", 72);
        let anyone = connect_waiting(&mut stand, "late-anyone", 73);
        let mut peer = LobbyPeer::default();

        let (world, rounds) = stand.runtime.world_and_rounds();
        let answer = jobs.request(world, rounds, &late, "StationEngineer", &mut peer);
        assert_eq!(
            outcome(&answer),
            (
                "StationEngineer",
                "StationEngineer",
                JobOutcome::Accepted,
                ""
            )
        );
        assert!(has_character(world, &late));
        let again = jobs.request(world, rounds, &late, "Captain", &mut peer);
        assert_eq!(
            outcome(&again),
            ("Captain", "", JobOutcome::Refused, reason::JOINED)
        );

        let answer = jobs.request(world, rounds, &third, "StationEngineer", &mut peer);
        assert_eq!(
            outcome(&answer),
            (
                "StationEngineer",
                "Passenger",
                JobOutcome::FellBack,
                reason::TAKEN
            )
        );
        let answer = jobs.request(world, rounds, &stranger, "Clown", &mut peer);
        assert_eq!(
            outcome(&answer),
            (
                "Clown",
                "Passenger",
                JobOutcome::FellBack,
                reason::UNAVAILABLE
            )
        );
        let answer = jobs.request(world, rounds, &anyone, "", &mut peer);
        assert_eq!(
            outcome(&answer),
            ("", "Passenger", JobOutcome::Accepted, "")
        );
        let board = jobs.board(world, rounds).list(world);
        assert_eq!(slot(&board, "StationEngineer").free, Some(0));
    }
}
