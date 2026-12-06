//! `grid.chunks` 2.0 for CWP peers (`add-cwp-mapgrid-deltas`): the visible grids of a peer's
//! snapshot are streamed as keyed chunk batches over the reliable ordered channel, and the
//! snapshot gets a manifest per streamed grid. Also the opt-in CWP load statistics
//! (`CRUCIBLE_CWP_STATS_SECONDS`) used to measure tick time and bytes per tick.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crucible_cwp_state::map_grid::GridTile;
use crucible_cwp_state::map_grid::stream::{GridSource, GridStreamSender};
use crucible_ecs::{NetEntity, World};
use crucible_map::MapGrid;

/// Grids among `visible` network entities, with the chunks `sender` still needs: every nonempty
/// chunk for a grid it does not hold, otherwise those modified since its last complete sync.
pub(crate) fn grid_sources(
    world: &World,
    visible: &[u32],
    sender: &GridStreamSender,
) -> Vec<GridSource> {
    visible
        .iter()
        .filter_map(|&id| {
            let uid = world.entity_by_net(NetEntity::from_raw(id))?;
            let grid = world.get::<MapGrid>(uid)?;
            let lifetime = (u64::from(uid.index()) << 32) | u64::from(uid.generation());
            let since = sender.since(id, lifetime, grid.chunk_size());
            let mut source = GridSource {
                entity: id,
                lifetime,
                chunk_size: grid.chunk_size(),
                ..GridSource::default()
            };
            for (index, chunk) in grid.chunks().filter(|(_, chunk)| chunk.filled() > 0) {
                let key = (index.x, index.y);
                source.keys.insert(key);
                if since.is_none_or(|since| chunk.last_modified().0 >= since) {
                    let tiles = chunk
                        .tiles()
                        .iter()
                        .map(|tile| GridTile {
                            // A negative type cannot be in the catalogue and fails the batch.
                            type_id: u32::try_from(tile.type_id).unwrap_or(u32::MAX),
                            flags: tile.flags,
                            variant: tile.variant,
                            rotation_mirroring: tile.rotation_mirroring,
                        })
                        .collect();
                    source.changed.insert(key, tiles);
                }
            }
            Some(source)
        })
        .collect()
}

/// Bytes queued for one category in the current statistics window.
#[derive(Clone, Copy, Default)]
pub(crate) enum Traffic {
    #[default]
    Snapshot,
    Grid,
}

/// Opt-in load statistics of the CWP listener: per tick the simulation work (tick observer), the
/// CWP work of the listener between two ticks, and the queued snapshot and grid payload bytes.
/// Transport headers, retransmissions and acknowledgements are not counted.
pub(crate) struct CwpStats {
    window: Duration,
    started: Instant,
    observed: Arc<Mutex<Vec<Duration>>>,
    cwp_work: Duration,
    cwp_samples: Vec<Duration>,
    total_samples: Vec<Duration>,
    snapshot_bytes: u64,
    grid_bytes: u64,
    ticks: u64,
    max_peers: usize,
}

impl CwpStats {
    /// Enabled by `CRUCIBLE_CWP_STATS_SECONDS=<seconds>`; installs a tick observer.
    pub(crate) fn from_env(runtime: &mut crucible_ext::ServerRuntime) -> Option<Self> {
        let seconds: u64 = std::env::var("CRUCIBLE_CWP_STATS_SECONDS")
            .ok()?
            .parse()
            .ok()
            .filter(|seconds| *seconds > 0)?;
        let observed = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&observed);
        runtime.game_mut().set_tick_observer(move |_tick, work| {
            if let Ok(mut samples) = sink.lock() {
                samples.push(work);
            }
        });
        tracing::info!(seconds, "CWP stats enabled");
        Some(Self {
            window: Duration::from_secs(seconds),
            started: Instant::now(),
            observed,
            cwp_work: Duration::ZERO,
            cwp_samples: Vec::new(),
            total_samples: Vec::new(),
            snapshot_bytes: 0,
            grid_bytes: 0,
            ticks: 0,
            max_peers: 0,
        })
    }

    pub(crate) fn bytes(&mut self, traffic: Traffic, bytes: usize) {
        match traffic {
            Traffic::Snapshot => self.snapshot_bytes += bytes as u64,
            Traffic::Grid => self.grid_bytes += bytes as u64,
        }
    }

    /// One listener pass; `ticked` when it handled the updates of a new tick.
    pub(crate) fn pass(&mut self, work: Duration, ticked: bool, peers: usize) {
        self.cwp_work += work;
        self.max_peers = self.max_peers.max(peers);
        if ticked {
            let simulation = self
                .observed
                .lock()
                .ok()
                .and_then(|samples| samples.last().copied())
                .unwrap_or_default();
            self.cwp_samples.push(self.cwp_work);
            self.total_samples.push(simulation + self.cwp_work);
            self.cwp_work = Duration::ZERO;
            self.ticks += 1;
        }
        if self.started.elapsed() >= self.window {
            self.report();
        }
    }

    fn report(&mut self) {
        let mut simulation = self
            .observed
            .lock()
            .map(|mut samples| std::mem::take(&mut *samples))
            .unwrap_or_default();
        let ticks = self.ticks.max(1);
        tracing::info!(
            seconds = self.started.elapsed().as_secs_f64(),
            peers = self.max_peers,
            ticks = self.ticks,
            sim_p50_us = percentile_us(&mut simulation, 50),
            sim_p95_us = percentile_us(&mut simulation, 95),
            sim_max_us = percentile_us(&mut simulation, 100),
            cwp_p50_us = percentile_us(&mut self.cwp_samples, 50),
            cwp_p95_us = percentile_us(&mut self.cwp_samples, 95),
            cwp_max_us = percentile_us(&mut self.cwp_samples, 100),
            tick_p50_us = percentile_us(&mut self.total_samples, 50),
            tick_p95_us = percentile_us(&mut self.total_samples, 95),
            tick_max_us = percentile_us(&mut self.total_samples, 100),
            snapshot_bytes_per_tick = self.snapshot_bytes / ticks,
            grid_bytes_per_tick = self.grid_bytes / ticks,
            grid_bytes = self.grid_bytes,
            "CWP stats"
        );
        self.started = Instant::now();
        self.cwp_samples.clear();
        self.total_samples.clear();
        self.snapshot_bytes = 0;
        self.grid_bytes = 0;
        self.ticks = 0;
        self.max_peers = 0;
    }
}

fn percentile_us(samples: &mut [Duration], percent: usize) -> u128 {
    if samples.is_empty() {
        return 0;
    }
    samples.sort_unstable();
    let index = (samples.len() * percent).div_ceil(100).saturating_sub(1);
    samples[index.min(samples.len() - 1)].as_micros()
}

/// Ready time of a 2.0 peer until its stream first held every visible grid.
pub(crate) struct GridJoin {
    pub(crate) ready: Instant,
    pub(crate) reported: bool,
    pub(crate) batches: usize,
    pub(crate) bytes: usize,
}

impl GridJoin {
    pub(crate) fn new() -> Self {
        Self {
            ready: Instant::now(),
            reported: false,
            batches: 0,
            bytes: 0,
        }
    }
}

/// Network IDs of the snapshot's entities, captured by the overlay for the following sync.
pub(crate) type Visible = BTreeSet<u32>;
