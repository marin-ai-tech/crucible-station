use std::collections::{BTreeMap, VecDeque};
use std::num::NonZeroUsize;

use crucible_cwp::snapshot::Snapshot;

const DEFAULT_CAPACITY: NonZeroUsize = NonZeroUsize::new(64).unwrap();

pub(crate) type MapGridEpoch = (u64, u64);
pub(crate) type MapGridEpochs = BTreeMap<u32, MapGridEpoch>;

struct RetainedSnapshot {
    snapshot: Snapshot,
    grid_epochs: MapGridEpochs,
}

/// Snapshot history of one player for per-field deltas and CWP acknowledgements.
pub struct SnapshotHistory {
    capacity: NonZeroUsize,
    snapshots: VecDeque<RetainedSnapshot>,
    last_sent: u32,
    last_acked: Option<u32>,
}

impl Default for SnapshotHistory {
    fn default() -> Self {
        Self::new(DEFAULT_CAPACITY)
    }
}

impl SnapshotHistory {
    pub fn new(capacity: NonZeroUsize) -> Self {
        Self {
            capacity,
            snapshots: VecDeque::new(),
            last_sent: 0,
            last_acked: None,
        }
    }

    /// Finds the exact base for `from_tick` of a neutral frame.
    pub fn get(&self, tick: u32) -> Option<&Snapshot> {
        self.retained(tick).map(|(snapshot, _)| snapshot)
    }

    pub(crate) fn retained(&self, tick: u32) -> Option<(&Snapshot, &MapGridEpochs)> {
        self.snapshots
            .iter()
            .find(|entry| entry.snapshot.tick == tick)
            .map(|entry| (&entry.snapshot, &entry.grid_epochs))
    }

    pub fn last_acked(&self) -> Option<u32> {
        self.last_acked
    }

    /// Stores a snapshot after it was successfully queued for sending.
    /// Returns false for a zero, repeated or earlier tick.
    pub fn record_sent(&mut self, snapshot: Snapshot) -> bool {
        self.record_projected(snapshot, MapGridEpochs::new())
    }

    pub(crate) fn record_projected(
        &mut self,
        snapshot: Snapshot,
        grid_epochs: MapGridEpochs,
    ) -> bool {
        if !self.can_record(snapshot.tick) {
            return false;
        }
        self.last_sent = snapshot.tick;
        if self.snapshots.len() == self.capacity.get() {
            self.snapshots.pop_front();
        }
        self.snapshots.push_back(RetainedSnapshot {
            snapshot,
            grid_epochs,
        });
        true
    }

    pub(crate) fn can_record(&self, tick: u32) -> bool {
        tick > self.last_sent
    }

    /// Passes the neutral replication acknowledgement on only for a stored
    /// snapshot. The history cursor moves when the core accepts a new tick.
    pub fn acknowledge(&mut self, tick: u32, accept: impl FnOnce(u32) -> bool) -> bool {
        if self.last_acked.is_some_and(|previous| previous >= tick)
            || self.get(tick).is_none()
            || !accept(tick)
        {
            return false;
        }
        self.last_acked = Some(tick);
        while self
            .snapshots
            .front()
            .is_some_and(|entry| entry.snapshot.tick < tick)
        {
            self.snapshots.pop_front();
        }
        true
    }

    /// Called together with the full-state request in the core. Ticks sent
    /// before the request can no longer become a base.
    pub fn reset_for_full_state(&mut self) {
        self.snapshots.clear();
        self.last_acked = None;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;

    fn snapshot(tick: u32) -> Snapshot {
        Snapshot {
            tick,
            last_input: 0,
            entities: BTreeMap::new(),
        }
    }

    #[test]
    fn keeps_exact_history_and_commits_ack_after_neutral_acceptance() {
        let mut history = SnapshotHistory::new(NonZeroUsize::new(2).unwrap());
        assert!(!history.record_sent(snapshot(0)));
        assert!(history.record_sent(snapshot(2)));
        assert!(history.record_sent(snapshot(4)));
        assert!(history.record_sent(snapshot(5)));
        assert!(!history.record_sent(snapshot(4)));
        assert!(!history.record_sent(snapshot(5)));
        assert!(history.get(2).is_none());
        assert!(history.get(4).is_some());
        assert!(history.get(5).is_some());

        for tick in [2, 3, 6] {
            assert!(!history.acknowledge(tick, |_| panic!("the tick is missing from the history")));
        }
        assert!(!history.acknowledge(5, |_| false));
        assert!(history.get(4).is_some());
        assert_eq!(history.last_acked(), None);

        assert!(history.acknowledge(5, |tick| tick == 5));
        assert_eq!(history.last_acked(), Some(5));
        assert!(history.get(4).is_none());
        assert!(!history.acknowledge(5, |_| panic!("tick repeat")));
    }

    #[test]
    fn resetting_rejects_old_acks_and_allows_the_next_full_state() {
        let mut history = SnapshotHistory::default();
        assert!(history.record_sent(snapshot(17)));
        assert!(history.acknowledge(17, |_| true));
        assert!(history.record_sent(snapshot(18)));
        history.reset_for_full_state();
        assert_eq!(history.last_acked(), None);
        assert!(history.get(17).is_none());
        assert!(!history.acknowledge(18, |_| panic!("acknowledgement of a previous generation")));
        assert!(!history.record_sent(snapshot(18)));
        assert!(history.record_sent(snapshot(19)));
        assert!(history.acknowledge(19, |_| true));
        assert_eq!(history.last_acked(), Some(19));
    }
}
