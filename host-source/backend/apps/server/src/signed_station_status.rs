use std::path::PathBuf;
use std::time::{Duration, Instant};

use crucible_admin::plugins::Loaded;
use crucible_ecs::World;
use crucible_loop::RoundFlow;

use crate::launcher::StatusSnapshot;

pub(crate) struct PluginStatus {
    path: PathBuf,
    identity: String,
    last_written: Option<Instant>,
}

impl PluginStatus {
    pub(crate) fn new(path: PathBuf, identity: String) -> Self {
        Self {
            path,
            identity,
            last_written: None,
        }
    }

    pub(crate) fn update(&mut self, world: &World, rounds: &RoundFlow) {
        let now = Instant::now();
        if self
            .last_written
            .is_some_and(|previous| now.duration_since(previous) < Duration::from_secs(1))
        {
            return;
        }
        self.last_written = Some(now);
        let phase = rounds.phase();
        let status = StatusSnapshot::capture(world, phase, rounds.round());
        let loaded = Loaded {
            identity: self.identity.clone(),
            round_phase: Some(phase.title().to_owned()),
            round_number: Some(u64::from(status.round_id)),
            player_count: u64::try_from(status.players).ok(),
        };
        if let Err(error) = loaded.publish(&self.path) {
            tracing::warn!(%error, "could not publish the plugin status");
        }
    }
}
