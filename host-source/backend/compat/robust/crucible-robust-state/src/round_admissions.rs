//! Recording and replay of accepted session and lobby operations.

use std::collections::BTreeMap;

use crucible_ecs::{Tick, World};
use crucible_ext::ServerRuntime;
use crucible_loop::{RoundFlow, RoundPhase, SimTime};
use crucible_players::{
    ConnectionId, DisconnectReason, NetUserId, PlayerManager, Players, RolePriority, SessionStatus,
};
use crucible_replication::OutgoingUpdates;
use serde::{Deserialize, Serialize};

const MAX_ADMISSIONS: usize = 65_536;

/// A tick-ordered record of accepted operations on sessions, lobby and role preferences.
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RoundAdmissions {
    entries: Vec<Entry>,
    overflowed: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    after_tick: u32,
    user: String,
    operation: Admission,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Admission {
    Connect {
        connection: u64,
        name: String,
    },
    Connected,
    Disconnect {
        connection: u64,
    },
    AddToLobby,
    SetRolePreferences {
        roles: BTreeMap<String, RolePriority>,
    },
    Ready {
        ready: bool,
    },
}

impl RoundAdmissions {
    /// Start recording before the adapter takes its first connection.
    pub fn start(world: &mut World) -> Result<(), &'static str> {
        if world.current_tick() != Tick::ZERO || world.resource::<Self>().is_some() {
            return Err("admission recording must start once, before the first tick");
        }
        world.insert_resource(Self::default());
        Ok(())
    }

    /// Read the recorded operations at a completed tick.
    pub fn recorded(world: &World) -> Result<&Self, &'static str> {
        let journal = world
            .resource::<Self>()
            .ok_or("admission recording was not enabled")?;
        if journal.overflowed {
            return Err("the admission journal exceeded its limit");
        }
        Ok(journal)
    }

    /// Reconstruct the admission and lobby part of the round on a fresh runtime.
    pub fn replay(&self, runtime: &mut ServerRuntime, through: Tick) -> Result<(), String> {
        if runtime.game().current_tick() != Tick::ZERO {
            return Err("admission replay requires a fresh runtime".into());
        }
        if self.overflowed
            || self.entries.len() > MAX_ADMISSIONS
            || self
                .entries
                .windows(2)
                .any(|pair| pair[0].after_tick > pair[1].after_tick)
            || self
                .entries
                .last()
                .is_some_and(|entry| entry.after_tick > through.0)
        {
            return Err("invalid admission timeline".into());
        }
        crate::core_states::ensure_core_states(runtime.world_mut());
        let mut previous = 0;
        for entry in &self.entries {
            advance(runtime, entry.after_tick - previous);
            let (world, rounds) = runtime.world_and_rounds();
            entry.apply(world, rounds)?;
            previous = entry.after_tick;
        }
        advance(runtime, through.0 - previous);
        Ok(())
    }

    /// Retire the recorded connections so newly authenticated users can regain their bodies.
    pub fn detach_replayed_connections(world: &mut World) -> Result<(), &'static str> {
        let now = world
            .resource::<SimTime>()
            .ok_or("missing simulation clock")?
            .elapsed();
        let connections: BTreeMap<_, _> = world
            .resource::<Players>()
            .ok_or("missing player sessions")?
            .sessions()
            .filter(|session| session.status() != SessionStatus::Disconnected)
            .map(|session| (session.user().clone(), session.connection()))
            .collect();
        for (user, connection) in connections {
            if PlayerManager::disconnect(
                world,
                &user,
                connection,
                DisconnectReason::ConnectionLost,
                now,
            ) {
                record(world, &user, || Admission::Disconnect {
                    connection: connection.0,
                });
            }
        }
        Ok(())
    }
}

fn advance(runtime: &mut ServerRuntime, ticks: u32) {
    for _ in 0..ticks {
        runtime.tick();
        if let Some(updates) = runtime.world_mut().resource_mut::<OutgoingUpdates>() {
            updates.drain();
        }
    }
}

impl Entry {
    fn apply(&self, world: &mut World, rounds: &mut RoundFlow) -> Result<(), String> {
        let user = NetUserId::new(self.user.as_str());
        match &self.operation {
            Admission::Connect { connection, name } => {
                let now = world
                    .resource::<SimTime>()
                    .ok_or("missing simulation clock")?
                    .elapsed();
                PlayerManager::begin_connect(world, &user, name, ConnectionId(*connection), now);
            }
            Admission::Connected => {
                PlayerManager::finish_connect(world, &user).map_err(|err| err.to_string())?;
            }
            Admission::Disconnect { connection } => {
                let now = world
                    .resource::<SimTime>()
                    .ok_or("missing simulation clock")?
                    .elapsed();
                if !PlayerManager::disconnect(
                    world,
                    &user,
                    ConnectionId(*connection),
                    DisconnectReason::ConnectionLost,
                    now,
                ) {
                    return Err(format!("recorded disconnect does not match session {user}"));
                }
            }
            Admission::AddToLobby => rounds.add_player(user),
            Admission::SetRolePreferences { roles } => {
                crucible_roles::set_preferences(world, &user, roles.clone());
            }
            Admission::Ready { ready } => {
                if rounds.phase() != RoundPhase::Lobby {
                    return Err(format!(
                        "recorded ready operation for {user} is outside the lobby"
                    ));
                }
                rounds.set_manual_ready(user, *ready);
            }
        }
        Ok(())
    }
}

pub(crate) fn record(world: &mut World, user: &NetUserId, operation: impl FnOnce() -> Admission) {
    let tick = world.current_tick();
    if let Some(journal) = world.resource_mut::<RoundAdmissions>() {
        if journal.entries.len() == MAX_ADMISSIONS {
            journal.overflowed = true;
        } else {
            journal.entries.push(Entry {
                after_tick: tick.0,
                user: user.as_str().to_owned(),
                operation: operation(),
            });
        }
    }
}
