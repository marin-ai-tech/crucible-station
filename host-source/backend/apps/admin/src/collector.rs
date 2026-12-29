//! Collects core timings in memory and writes completed windows off the simulation thread.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crucible_loop::{LoopMetrics, TickPhase};
use serde::Serialize;
use serde_json::{Value, json};

use crate::metric_history::{DirectorCommand, History, Sample, Sampler, unix_time_ms};

#[derive(Serialize)]
pub struct EngineMetadata {
    pub core_version: String,
    pub tick_rate: u32,
    pub extension: ExtensionInfo,
    pub modules: Vec<String>,
}

#[derive(Serialize)]
pub struct ExtensionInfo {
    pub id: String,
    pub version: String,
}

#[derive(Default)]
struct Work {
    calls: u64,
    total_ns: u64,
    max_ns: u64,
}

#[derive(Serialize)]
struct Mechanic {
    name: &'static str,
    phase: &'static str,
    calls: u64,
    total_ns: u64,
    max_ns: u64,
}

#[derive(Serialize)]
struct EngineState<'a> {
    #[serde(flatten)]
    metadata: &'a EngineMetadata,
    ended_at_ms: Option<i64>,
    mechanics: &'a [Mechanic],
}

struct Window {
    sample: Sample,
    mechanics: Vec<Mechanic>,
}

enum Record {
    Window(Window),
    Director(String),
    DirectorResult {
        id: String,
        result: Result<(), String>,
        tick: u32,
    },
}

struct DirectorPublication {
    state: Option<Value>,
    at: Option<Instant>,
}

struct Measurements {
    sampler: Sampler,
    work: BTreeMap<(Option<TickPhase>, &'static str), Work>,
}

#[derive(Clone)]
pub struct Observations(Arc<Mutex<Measurements>>);

impl Observations {
    pub fn tick(&self, duration: Duration) {
        self.0
            .lock()
            .expect("telemetry samples")
            .sampler
            .observe(duration);
    }

    pub fn work(&self, phase: Option<TickPhase>, name: &'static str, duration: Duration) {
        let mut measurements = self.0.lock().expect("telemetry samples");
        let timing = measurements.work.entry((phase, name)).or_default();
        let nanos = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        timing.calls = timing.calls.saturating_add(1);
        timing.total_ns = timing.total_ns.saturating_add(nanos);
        timing.max_ns = timing.max_ns.max(nanos);
    }

    fn take_window(&self, metrics: LoopMetrics, force: bool) -> Option<Window> {
        let mut measurements = self.0.lock().expect("telemetry samples");
        let sample = measurements
            .sampler
            .flush(Instant::now(), unix_time_ms(), metrics, force)?;
        let mechanics = std::mem::take(&mut measurements.work)
            .into_iter()
            .map(|((phase, name), timing)| Mechanic {
                name,
                phase: match phase {
                    None => "ECS",
                    Some(TickPhase::Input) => "Input",
                    Some(TickPhase::Physics) => "Physics",
                    Some(TickPhase::PostPhysics) => "PostPhysics",
                    Some(TickPhase::Replication) => "Replication",
                },
                calls: timing.calls,
                total_ns: timing.total_ns,
                max_ns: timing.max_ns,
            })
            .collect();
        Some(Window { sample, mechanics })
    }
}

pub struct Collector {
    observations: Observations,
    sender: SyncSender<Record>,
    director: Mutex<DirectorPublication>,
    commands: Receiver<DirectorCommand>,
    writer: JoinHandle<()>,
}

impl Collector {
    /// Opens persistent history and starts a bounded asynchronous writer.
    pub fn start(
        path: &Path,
        metadata: EngineMetadata,
        metrics: LoopMetrics,
    ) -> Result<Self, String> {
        let mut history =
            History::open(path).map_err(|e| format!("metrics database {}: {e}", path.display()))?;
        history
            .reject_pending_director_commands()
            .map_err(|e| format!("reject abandoned director commands: {e}"))?;
        let initial_state = encode_state(&metadata, None, &[])?;
        history
            .replace_runtime_state(&initial_state)
            .map_err(|e| format!("save metrics state: {e}"))?;
        history
            .replace_director_state(
                &json!({ "active": false, "updated_at_ms": unix_time_ms() }).to_string(),
            )
            .map_err(|e| format!("save director state: {e}"))?;
        let observations = Observations(Arc::new(Mutex::new(Measurements {
            sampler: Sampler::new(Instant::now(), metrics),
            work: BTreeMap::new(),
        })));
        let (sender, receiver) = sync_channel::<Record>(16);
        let (command_sender, commands) = sync_channel(16);
        let writer = thread::Builder::new()
            .name("metrics-writer".into())
            .spawn(move || {
                let mut dispatched = HashSet::new();
                loop {
                    if let Ok(pending) = history.pending_director_commands() {
                        for command in pending {
                            if !dispatched.contains(&command.id)
                                && command_sender.try_send(command.clone()).is_ok()
                            {
                                dispatched.insert(command.id);
                            }
                        }
                    }
                    let record = match receiver.recv_timeout(Duration::from_millis(100)) {
                        Ok(record) => record,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => break,
                    };
                    let result = match record {
                        Record::Window(Window { sample, mechanics }) => {
                            let state =
                                encode_state(&metadata, Some(sample.ended_at_ms), &mechanics);
                            state.and_then(|json| {
                                history
                                    .record_window(sample, Some(&json))
                                    .map_err(|e| e.to_string())
                            })
                        }
                        Record::Director(json) => history
                            .replace_director_state(&json)
                            .map_err(|e| e.to_string()),
                        Record::DirectorResult { id, result, tick } => history
                            .complete_director_command(&id, &result, tick)
                            .map_err(|e| e.to_string()),
                    };
                    if let Err(error) = result {
                        tracing::warn!(%error, "could not save telemetry record");
                    }
                }
            })
            .map_err(|e| format!("start metrics writer: {e}"))?;
        Ok(Self {
            observations,
            sender,
            commands,
            director: Mutex::new(DirectorPublication {
                state: Some(json!({ "active": false })),
                at: Some(Instant::now()),
            }),
            writer,
        })
    }

    pub fn observations(&self) -> Observations {
        self.observations.clone()
    }

    pub fn try_director_command(&self) -> Option<DirectorCommand> {
        self.commands.try_recv().ok()
    }

    pub fn complete_director_command(&self, id: String, result: Result<(), String>, tick: u32) {
        if self
            .sender
            .send(Record::DirectorResult { id, result, tick })
            .is_err()
        {
            tracing::warn!("director result writer closed");
        }
    }

    /// Queues a completed window without blocking on database work.
    pub fn poll(&self, metrics: LoopMetrics) {
        if let Some(window) = self.observations.take_window(metrics, false)
            && let Err(error) = self.sender.try_send(Record::Window(window))
        {
            tracing::warn!(%error, "metrics window was not queued");
        }
    }

    /// Publishes changes promptly, with a five-second heartbeat and a one-second ceiling.
    pub fn poll_director(&self, state: Value) {
        self.poll_director_at(state, Instant::now());
    }

    fn poll_director_at(&self, state: Value, now: Instant) {
        let mut publication = self.director.lock().expect("director publication");
        if publication
            .at
            .is_some_and(|at| now.duration_since(at) < Duration::from_secs(1))
        {
            return;
        }
        if publication.state.as_ref() == Some(&state)
            && publication
                .at
                .is_some_and(|at| now.duration_since(at) < Duration::from_secs(5))
        {
            return;
        }
        let mut recorded = state.clone();
        if let Some(object) = recorded.as_object_mut() {
            object.insert("updated_at_ms".into(), json!(unix_time_ms()));
        } else {
            return;
        }
        if self
            .sender
            .try_send(Record::Director(recorded.to_string()))
            .is_ok()
        {
            publication.state = Some(state);
            publication.at = Some(now);
        } else {
            tracing::warn!("director state was not queued");
        }
    }

    /// Writes pending windows and the final partial window on orderly shutdown.
    pub fn finish(self, metrics: LoopMetrics) {
        if let Some(window) = self.observations.take_window(metrics, true)
            && self.sender.send(Record::Window(window)).is_err()
        {
            tracing::warn!("metrics writer closed before the final window");
        }
        drop(self.sender);
        if self.writer.join().is_err() {
            tracing::warn!("metrics writer stopped unexpectedly");
        }
    }
}

fn encode_state(
    metadata: &EngineMetadata,
    ended_at_ms: Option<i64>,
    mechanics: &[Mechanic],
) -> Result<String, String> {
    serde_json::to_string(&EngineState {
        metadata,
        ended_at_ms,
        mechanics,
    })
    .map_err(|e| format!("encode metrics state: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn director_publication_is_throttled_and_heartbeats() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("metrics.sqlite");
        let collector = Collector::start(
            &path,
            EngineMetadata {
                core_version: "test".into(),
                tick_rate: 30,
                extension: ExtensionInfo {
                    id: "test".into(),
                    version: "1".into(),
                },
                modules: vec![],
            },
            LoopMetrics::default(),
        )
        .unwrap();
        let start = collector.director.lock().unwrap().at.unwrap();
        collector.poll_director_at(json!({ "active": false }), start);
        collector.poll_director_at(
            json!({ "active": true, "round": 1 }),
            start + Duration::from_millis(999),
        );
        assert_eq!(
            collector.director.lock().unwrap().state,
            Some(json!({ "active": false }))
        );
        collector.poll_director_at(
            json!({ "active": true, "round": 1 }),
            start + Duration::from_secs(1),
        );
        assert_eq!(
            collector.director.lock().unwrap().state,
            Some(json!({ "active": true, "round": 1 }))
        );
        collector.poll_director_at(
            json!({ "active": true, "round": 1 }),
            start + Duration::from_secs(5),
        );
        assert_eq!(
            collector.director.lock().unwrap().at,
            Some(start + Duration::from_secs(1))
        );
        collector.poll_director_at(
            json!({ "active": true, "round": 1 }),
            start + Duration::from_secs(6),
        );
        assert_eq!(
            collector.director.lock().unwrap().at,
            Some(start + Duration::from_secs(6))
        );
        collector.finish(LoopMetrics::default());
        let saved: Value = serde_json::from_str(
            &History::open_readonly(&path)
                .unwrap()
                .director_state()
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(saved["round"], 1);
        assert!(saved["updated_at_ms"].is_number());
    }
}
