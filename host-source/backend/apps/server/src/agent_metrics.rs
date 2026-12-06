//! Bounded collection of tick durations for the acceptance windows of the LLM service.

use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crucible_ecs::Tick;
use crucible_loop::{LoopConfig, LoopMetrics};

const SAMPLE_CAPACITY: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TickWindow {
    Baseline,
    Delay10s,
    Offline,
}

impl TickWindow {
    const fn label(self) -> &'static str {
        match self {
            Self::Baseline => "baseline",
            Self::Delay10s => "delay_10s",
            Self::Offline => "offline",
        }
    }
}

/// Per-seat counts from the gateway phase. Recorded only inside a metrics window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ModelObservationCounts {
    pub(crate) waiting_skipped: u64,
    pub(crate) decision_projected: u64,
    pub(crate) decision_missing: u64,
}

impl ModelObservationCounts {
    fn include(&mut self, counts: Self) {
        self.waiting_skipped += counts.waiting_skipped;
        self.decision_projected += counts.decision_projected;
        self.decision_missing += counts.decision_missing;
    }
}

struct ActiveWindow {
    window: TickWindow,
    started: Instant,
    counters: LoopMetrics,
    samples: Vec<Duration>,
    first: Option<Tick>,
    last: Option<Tick>,
    ordered: bool,
    maximum: Option<Duration>,
    over_budget: u64,
    overflow: u64,
    gateway_samples: Vec<Duration>,
    gateway_first: Option<Tick>,
    gateway_last: Option<Tick>,
    gateway_ordered: bool,
    gateway_overflow: u64,
    model_observations: ModelObservationCounts,
}

#[derive(Clone)]
pub(crate) struct AgentTickMetrics {
    tick_rate: u32,
    budget: Duration,
    active: Arc<Mutex<Option<ActiveWindow>>>,
}

impl AgentTickMetrics {
    pub(crate) fn new(tick_rate: u32) -> Self {
        Self {
            tick_rate,
            budget: LoopConfig::with_tick_rate(tick_rate).tick_duration(),
            active: Arc::new(Mutex::new(None)),
        }
    }

    /// Opens a window between loop iterations. An unfinished window is kept.
    pub(crate) fn begin(
        &self,
        window: TickWindow,
        now: Instant,
        loop_metrics: LoopMetrics,
    ) -> bool {
        let mut active = self
            .active
            .lock()
            .expect("access to the measurement window");
        if active.is_some() {
            return false;
        }
        *active = Some(ActiveWindow {
            window,
            started: now,
            counters: loop_metrics,
            samples: Vec::with_capacity(SAMPLE_CAPACITY),
            first: None,
            last: None,
            ordered: true,
            maximum: None,
            over_budget: 0,
            overflow: 0,
            gateway_samples: Vec::with_capacity(SAMPLE_CAPACITY),
            gateway_first: None,
            gateway_last: None,
            gateway_ordered: true,
            gateway_overflow: 0,
            model_observations: ModelObservationCounts::default(),
        });
        true
    }

    pub(crate) fn observe(&self, tick: Tick, work: Duration) {
        let mut active = self
            .active
            .lock()
            .expect("access to the measurement window");
        let Some(active) = active.as_mut() else {
            return;
        };
        active.first.get_or_insert(tick);
        if let Some(previous) = active.last {
            active.ordered &= previous.0.checked_add(1) == Some(tick.0);
        }
        active.last = Some(tick);
        active.maximum = active.maximum.max(Some(work));
        active.over_budget += u64::from(work > self.budget);
        if active.samples.len() == SAMPLE_CAPACITY {
            active.overflow += 1;
        } else {
            active.samples.push(work);
        }
    }

    /// Records the complete agent gateway phase, including scripted and model seats.
    pub(crate) fn observe_gateway(
        &self,
        tick: Tick,
        work: Duration,
        observations: ModelObservationCounts,
    ) {
        let mut active = self
            .active
            .lock()
            .expect("access to the measurement window");
        let Some(active) = active.as_mut() else {
            return;
        };
        active.model_observations.include(observations);
        active.gateway_first.get_or_insert(tick);
        if let Some(previous) = active.gateway_last {
            active.gateway_ordered &= previous.0.checked_add(1) == Some(tick.0);
        }
        active.gateway_last = Some(tick);
        if active.gateway_samples.len() == SAMPLE_CAPACITY {
            active.gateway_overflow += 1;
        } else {
            active.gateway_samples.push(work);
        }
    }

    /// Closes the window between iterations and computes exact percentiles over the full set of ticks.
    pub(crate) fn finish(
        &self,
        now: Instant,
        loop_metrics: LoopMetrics,
    ) -> Option<TickWindowSummary> {
        let mut active = self
            .active
            .lock()
            .expect("access to the measurement window")
            .take()?;
        let ticks = loop_metrics.ticks.saturating_sub(active.counters.ticks);
        let recorded_ticks = active.samples.len() as u64;
        let complete =
            active.overflow == 0 && active.ordered && ticks > 0 && ticks == recorded_ticks;
        let (p50, p95, p99) = if complete {
            active.samples.sort_unstable();
            (
                percentile(&active.samples, 50),
                percentile(&active.samples, 95),
                percentile(&active.samples, 99),
            )
        } else {
            (None, None, None)
        };

        let gateway_recorded = active.gateway_samples.len() as u64;
        let gateway_complete = complete
            && active.gateway_overflow == 0
            && active.gateway_ordered
            && gateway_recorded == ticks
            && active.gateway_first == active.first
            && active.gateway_last == active.last;
        let (gateway_p50, gateway_p95, gateway_p99, gateway_max) = if gateway_complete {
            active.gateway_samples.sort_unstable();
            (
                percentile(&active.gateway_samples, 50),
                percentile(&active.gateway_samples, 95),
                percentile(&active.gateway_samples, 99),
                active.gateway_samples.last().copied(),
            )
        } else {
            (None, None, None, None)
        };

        Some(TickWindowSummary {
            window: active.window,
            tick_rate: self.tick_rate,
            budget: self.budget,
            wall: now.saturating_duration_since(active.started),
            ticks,
            skipped_ticks: loop_metrics
                .skipped_ticks
                .saturating_sub(active.counters.skipped_ticks),
            lagging_iterations: loop_metrics
                .lagging_iterations
                .saturating_sub(active.counters.lagging_iterations),
            first: active.first,
            last: active.last,
            recorded_ticks,
            overflow: active.overflow,
            complete,
            p50,
            p95,
            p99,
            maximum: active.maximum,
            over_budget: active.over_budget,
            gateway_recorded,
            gateway_overflow: active.gateway_overflow,
            gateway_complete,
            gateway_p50,
            gateway_p95,
            gateway_p99,
            gateway_max,
            model_observations: active.model_observations,
        })
    }
}

fn percentile(sorted: &[Duration], percent: usize) -> Option<Duration> {
    if sorted.is_empty() {
        return None;
    }
    let rank = (sorted.len() * percent).div_ceil(100);
    Some(sorted[rank - 1])
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TickWindowSummary {
    pub(crate) window: TickWindow,
    pub(crate) tick_rate: u32,
    pub(crate) budget: Duration,
    pub(crate) wall: Duration,
    pub(crate) ticks: u64,
    pub(crate) skipped_ticks: u64,
    pub(crate) lagging_iterations: u64,
    pub(crate) first: Option<Tick>,
    pub(crate) last: Option<Tick>,
    pub(crate) recorded_ticks: u64,
    pub(crate) overflow: u64,
    pub(crate) complete: bool,
    pub(crate) p50: Option<Duration>,
    pub(crate) p95: Option<Duration>,
    pub(crate) p99: Option<Duration>,
    pub(crate) maximum: Option<Duration>,
    pub(crate) over_budget: u64,
    pub(crate) gateway_recorded: u64,
    pub(crate) gateway_overflow: u64,
    pub(crate) gateway_complete: bool,
    pub(crate) gateway_p50: Option<Duration>,
    pub(crate) gateway_p95: Option<Duration>,
    pub(crate) gateway_p99: Option<Duration>,
    pub(crate) gateway_max: Option<Duration>,
    pub(crate) model_observations: ModelObservationCounts,
}

impl fmt::Display for TickWindowSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fn number(value: Option<impl fmt::Display>) -> String {
            value.map_or_else(|| "none".into(), |value| value.to_string())
        }

        let actual_hz = (!self.wall.is_zero())
            .then(|| format!("{:.3}", self.ticks as f64 / self.wall.as_secs_f64()));
        write!(
            f,
            concat!(
                "AGENT_TICK_WINDOW window={} tick_rate={} actual_hz={} budget_ns={} wall_ns={}",
                " ticks={} skipped_ticks={} lagging_iterations={} first_tick={} last_tick={}",
                " samples={} overflow={} complete={} p50_ns={} p95_ns={} p99_ns={} max_ns={}",
                " over_budget={} gateway_samples={} gateway_overflow={} gateway_complete={}",
                " gateway_p50_ns={} gateway_p95_ns={} gateway_p99_ns={} gateway_max_ns={}",
                " llm_waiting_views_skipped={} llm_decision_views_projected={} llm_decision_views_missing={}"
            ),
            self.window.label(),
            self.tick_rate,
            number(actual_hz),
            self.budget.as_nanos(),
            self.wall.as_nanos(),
            self.ticks,
            self.skipped_ticks,
            self.lagging_iterations,
            number(self.first.map(|tick| tick.0)),
            number(self.last.map(|tick| tick.0)),
            self.recorded_ticks,
            self.overflow,
            self.complete,
            number(self.p50.map(|duration| duration.as_nanos())),
            number(self.p95.map(|duration| duration.as_nanos())),
            number(self.p99.map(|duration| duration.as_nanos())),
            number(self.maximum.map(|duration| duration.as_nanos())),
            self.over_budget,
            self.gateway_recorded,
            self.gateway_overflow,
            self.gateway_complete,
            number(self.gateway_p50.map(|duration| duration.as_nanos())),
            number(self.gateway_p95.map(|duration| duration.as_nanos())),
            number(self.gateway_p99.map(|duration| duration.as_nanos())),
            number(self.gateway_max.map(|duration| duration.as_nanos())),
            self.model_observations.waiting_skipped,
            self.model_observations.decision_projected,
            self.model_observations.decision_missing,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_nearest_rank_and_counters_only_for_the_open_window() {
        let metrics = AgentTickMetrics::new(100);
        let now = Instant::now();
        let baseline = LoopMetrics {
            ticks: 200,
            skipped_ticks: 7,
            lagging_iterations: 3,
        };

        metrics.observe(Tick(200), Duration::from_secs(1));
        assert!(metrics.begin(TickWindow::Baseline, now, baseline));
        assert!(!metrics.begin(TickWindow::Delay10s, now, baseline));
        for millis in (1..=100).rev() {
            let tick = Tick(301 - millis);
            metrics.observe_gateway(
                tick,
                Duration::from_micros(u64::from(millis)),
                ModelObservationCounts {
                    waiting_skipped: 2,
                    decision_projected: u64::from(millis % 2 == 0),
                    decision_missing: u64::from(millis == 1),
                },
            );
            metrics.observe(tick, Duration::from_millis(u64::from(millis)));
        }

        let summary = metrics
            .finish(
                now + Duration::from_secs(1),
                LoopMetrics {
                    ticks: 300,
                    skipped_ticks: 9,
                    lagging_iterations: 4,
                },
            )
            .unwrap();
        assert_eq!(summary.window, TickWindow::Baseline);
        assert_eq!(summary.ticks, 100);
        assert_eq!(summary.recorded_ticks, 100);
        assert_eq!(summary.skipped_ticks, 2);
        assert_eq!(summary.lagging_iterations, 1);
        assert_eq!(summary.first, Some(Tick(201)));
        assert_eq!(summary.last, Some(Tick(300)));
        assert_eq!(summary.wall, Duration::from_secs(1));
        assert_eq!(summary.budget, Duration::from_millis(10));
        assert_eq!(summary.over_budget, 90);
        assert_eq!(summary.p50, Some(Duration::from_millis(50)));
        assert_eq!(summary.p95, Some(Duration::from_millis(95)));
        assert_eq!(summary.p99, Some(Duration::from_millis(99)));
        assert_eq!(summary.maximum, Some(Duration::from_millis(100)));
        assert!(summary.complete);
        assert!(summary.gateway_complete);
        assert_eq!(summary.gateway_p50, Some(Duration::from_micros(50)));
        assert_eq!(summary.gateway_p95, Some(Duration::from_micros(95)));
        assert_eq!(summary.gateway_p99, Some(Duration::from_micros(99)));
        assert_eq!(summary.gateway_max, Some(Duration::from_micros(100)));
        assert_eq!(
            summary.model_observations,
            ModelObservationCounts {
                waiting_skipped: 200,
                decision_projected: 50,
                decision_missing: 1
            },
        );
        assert!(summary.to_string().contains(
            "llm_waiting_views_skipped=200 llm_decision_views_projected=50 llm_decision_views_missing=1"
        ));
        assert!(
            summary
                .to_string()
                .contains("p50_ns=50000000 p95_ns=95000000")
        );
        assert_eq!(metrics.finish(now, baseline), None);
        assert!(metrics.begin(TickWindow::Delay10s, now, baseline));
    }

    #[test]
    fn incomplete_capture_reports_overflow_and_omits_percentiles() {
        let metrics = AgentTickMetrics::new(60);
        let now = Instant::now();
        assert!(metrics.begin(TickWindow::Offline, now, LoopMetrics::default()));
        let limit = u32::try_from(SAMPLE_CAPACITY).unwrap();
        for tick in 1..=limit {
            metrics.observe(Tick(tick), Duration::from_millis(1));
        }
        metrics.observe(Tick(limit + 1), Duration::from_millis(20));

        let summary = metrics
            .finish(
                now + Duration::from_secs(65),
                LoopMetrics {
                    ticks: u64::from(limit + 1),
                    ..LoopMetrics::default()
                },
            )
            .unwrap();
        assert_eq!(summary.recorded_ticks, u64::from(limit));
        assert_eq!(summary.overflow, 1);
        assert_eq!(summary.maximum, Some(Duration::from_millis(20)));
        assert_eq!(summary.over_budget, 1);
        assert!(!summary.complete);
        assert_eq!(summary.p50, None);
        assert_eq!(summary.p95, None);
        assert_eq!(summary.p99, None);
    }

    #[test]
    fn missing_or_duplicate_total_ticks_do_not_produce_percentiles() {
        for ticks in [[1, 1, 3], [1, 3, 2], [u32::MAX - 1, u32::MAX, 0]] {
            let metrics = AgentTickMetrics::new(30);
            let now = Instant::now();
            assert!(metrics.begin(TickWindow::Baseline, now, LoopMetrics::default()));
            for tick in ticks {
                metrics.observe(Tick(tick), Duration::from_millis(1));
            }
            let summary = metrics
                .finish(
                    now,
                    LoopMetrics {
                        ticks: 3,
                        ..LoopMetrics::default()
                    },
                )
                .unwrap();
            assert!(!summary.complete);
            assert_eq!(summary.p50, None);
            assert_eq!(summary.p95, None);
            assert_eq!(summary.p99, None);
        }
    }

    #[test]
    fn new_window_does_not_inherit_invalid_samples() {
        let metrics = AgentTickMetrics::new(30);
        let observer = metrics.clone();
        let now = Instant::now();
        observer.observe(Tick(99), Duration::from_secs(1));
        assert!(metrics.begin(TickWindow::Baseline, now, LoopMetrics::default()));
        observer.observe(Tick(1), Duration::from_millis(1));
        observer.observe(Tick(1), Duration::from_millis(2));
        let invalid = metrics
            .finish(
                now,
                LoopMetrics {
                    ticks: 2,
                    ..LoopMetrics::default()
                },
            )
            .unwrap();
        assert!(!invalid.complete);
        observer.observe(Tick(2), Duration::from_secs(1));
        assert!(metrics.begin(
            TickWindow::Offline,
            now,
            LoopMetrics {
                ticks: 2,
                ..LoopMetrics::default()
            }
        ));
        observer.observe(Tick(3), Duration::from_millis(5));
        let valid = metrics
            .finish(
                now,
                LoopMetrics {
                    ticks: 3,
                    ..LoopMetrics::default()
                },
            )
            .unwrap();
        assert!(valid.complete);
        assert_eq!(valid.recorded_ticks, 1);
        assert_eq!(valid.p95, Some(Duration::from_millis(5)));
    }

    #[test]
    fn matching_gateway_endpoints_do_not_hide_duplicate_tick() {
        let metrics = AgentTickMetrics::new(30);
        let now = Instant::now();
        assert!(metrics.begin(TickWindow::Baseline, now, LoopMetrics::default()));
        for tick in 1..=4 {
            metrics.observe(Tick(tick), Duration::from_millis(2));
        }
        for tick in [1, 2, 2, 4] {
            metrics.observe_gateway(
                Tick(tick),
                Duration::from_millis(1),
                ModelObservationCounts::default(),
            );
        }
        let summary = metrics
            .finish(
                now,
                LoopMetrics {
                    ticks: 4,
                    ..LoopMetrics::default()
                },
            )
            .unwrap();
        assert!(summary.complete);
        assert!(!summary.gateway_complete);
        assert_eq!(summary.gateway_p99, None);
    }

    #[test]
    fn gateway_overflow_does_not_invalidate_complete_tick_distribution() {
        let metrics = AgentTickMetrics::new(30);
        let now = Instant::now();
        assert!(metrics.begin(TickWindow::Baseline, now, LoopMetrics::default()));
        let limit = u32::try_from(SAMPLE_CAPACITY).unwrap();
        for tick in 1..=limit {
            metrics.observe(Tick(tick), Duration::from_millis(2));
            metrics.observe_gateway(
                Tick(tick),
                Duration::from_millis(1),
                ModelObservationCounts::default(),
            );
        }
        metrics.observe_gateway(
            Tick(limit + 1),
            Duration::from_millis(1),
            ModelObservationCounts::default(),
        );
        let summary = metrics
            .finish(
                now,
                LoopMetrics {
                    ticks: u64::from(limit),
                    ..LoopMetrics::default()
                },
            )
            .unwrap();
        assert!(summary.complete);
        assert!(!summary.gateway_complete);
        assert_eq!(summary.gateway_overflow, 1);
        assert_eq!(summary.p99, Some(Duration::from_millis(2)));
        assert_eq!(summary.gateway_p99, None);
    }

    #[test]
    fn missing_or_out_of_order_gateway_ticks_do_not_produce_percentiles() {
        let metrics = AgentTickMetrics::new(30);
        let now = Instant::now();
        assert!(metrics.begin(TickWindow::Baseline, now, LoopMetrics::default()));
        for tick in 1..=3 {
            metrics.observe(Tick(tick), Duration::from_millis(2));
        }
        for tick in [1, 3, 2] {
            metrics.observe_gateway(
                Tick(tick),
                Duration::from_millis(1),
                ModelObservationCounts::default(),
            );
        }
        let summary = metrics
            .finish(
                now,
                LoopMetrics {
                    ticks: 3,
                    ..LoopMetrics::default()
                },
            )
            .unwrap();
        assert!(summary.complete);
        assert!(!summary.gateway_complete);
        assert_eq!(summary.gateway_p95, None);
        assert_eq!(summary.gateway_max, None);
    }
}
