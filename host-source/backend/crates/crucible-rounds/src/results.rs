//! Server log of individual participant and objective outcomes when a round ends.

use crucible_ecs::{EntityUid, World};
use crucible_loop::RoundSummary;
use crucible_players::{NetUserId, Players};

use crate::evacuation::evacuation_snapshot;

const TARGET: &str = "crucible_rounds::results";

/// One participant's outcome as written to the server log.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ParticipantResult {
    user: NetUserId,
    login: Option<String>,
    public_role: String,
    body: bool,
    /// `None` when the round ended without an evacuation snapshot.
    evacuated: Option<bool>,
}

fn participant_results(world: &World, summary: &RoundSummary) -> Vec<ParticipantResult> {
    let snapshot = evacuation_snapshot(world).filter(|snapshot| snapshot.round == summary.round);
    let players = world.resource::<Players>();
    let login = |user: &NetUserId| {
        players
            .and_then(|players| players.session(user))
            .map(|session| session.name().to_owned())
    };
    let alive = |entity: EntityUid| !world.terminating_or_deleted(entity);
    let mut results: Vec<_> = summary
        .participants
        .iter()
        .map(|participant| {
            let evacuation = snapshot.and_then(|snapshot| {
                snapshot
                    .outcomes
                    .iter()
                    .find(|outcome| outcome.user == participant.player)
            });
            ParticipantResult {
                user: participant.player.clone(),
                login: login(&participant.player),
                public_role: evacuation
                    .map_or(&participant.role, |outcome| &outcome.public_role)
                    .clone(),
                body: evacuation
                    .map(|outcome| outcome.body)
                    .or(participant.entity)
                    .is_some_and(alive),
                evacuated: snapshot.map(|_| evacuation.is_some_and(|outcome| outcome.evacuated)),
            }
        })
        .collect();
    for outcome in snapshot
        .into_iter()
        .flat_map(|snapshot| snapshot.outcomes.iter())
    {
        if !results.iter().any(|result| result.user == outcome.user) {
            results.push(ParticipantResult {
                user: outcome.user.clone(),
                login: login(&outcome.user),
                public_role: outcome.public_role.clone(),
                body: alive(outcome.body),
                evacuated: Some(outcome.evacuated),
            });
        }
    }
    results
}

/// Writes one INFO line per participant and one per objective of the finished round.
pub(crate) fn log_round_results(world: &World, summary: &RoundSummary) {
    let round = summary.round;
    for result in participant_results(world, summary) {
        tracing::info!(
            target: TARGET,
            round,
            user = %result.user,
            login = result.login.as_deref().unwrap_or("-"),
            public_role = %result.public_role,
            body = result.body,
            evacuation = match result.evacuated {
                Some(true) => "evacuated",
                Some(false) => "stayed behind",
                None => "no snapshot",
            },
            "participant outcome"
        );
    }
    let players = world.resource::<Players>();
    for objective in &summary.objectives {
        let owner = objective.player.as_ref();
        let owner_label = owner.map_or("shared", NetUserId::as_str);
        let login = owner
            .and_then(|user| players.and_then(|players| players.session(user)))
            .map_or("-", |session| session.name());
        tracing::info!(
            target: TARGET,
            round,
            owner = owner_label,
            login,
            objective = %objective.objective,
            private_role = objective.private_role_name.as_deref().unwrap_or("-"),
            completed = objective.completed,
            "objective outcome"
        );
    }
}
