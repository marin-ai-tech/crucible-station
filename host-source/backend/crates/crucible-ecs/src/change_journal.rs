//! Bounded, opt-in history of entity changes, independent of structural tracking.

use std::collections::VecDeque;

use crate::{EntityUid, Tick};

/// Maximum number of records retained by an enabled change journal.
pub const CHANGE_JOURNAL_LIMIT: usize = 65_536;

/// Opaque position within one world's current change journal.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ChangeCursor {
    pub(crate) journal_id: u64,
    pub(crate) revision: u64,
}

/// Category of an observable entity change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntityChangeKind {
    Spawned,
    ComponentAdded,
    ComponentRemoved,
    Dirty,
    DeletionQueued,
    Terminating,
    Deleted,
}

/// One change. Equal ticks can have distinct, ordered cursors.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EntityChange {
    pub cursor: ChangeCursor,
    pub tick: Tick,
    pub entity: EntityUid,
    pub kind: EntityChangeKind,
}

/// A caller must fall back to a full scan when history is unavailable.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChangeHistoryError {
    Disabled,
    DifferentJournal,
    FutureCursor,
    Evicted,
    /// An operation whose effects are not represented by entity change records occurred.
    Incomplete,
}

#[derive(Clone, Copy)]
enum Record {
    Change(EntityChange),
    Barrier(ChangeCursor),
}

impl Record {
    fn cursor(self) -> ChangeCursor {
        match self {
            Self::Change(change) => change.cursor,
            Self::Barrier(cursor) => cursor,
        }
    }
}

pub(crate) struct ChangeJournal {
    id: u64,
    revision: u64,
    records: VecDeque<Record>,
}

impl ChangeJournal {
    pub(crate) fn new(id: u64) -> Self {
        Self {
            id,
            revision: 0,
            records: VecDeque::new(),
        }
    }

    pub(crate) fn cursor(&self) -> ChangeCursor {
        ChangeCursor {
            journal_id: self.id,
            revision: self.revision,
        }
    }

    pub(crate) fn append(
        &mut self,
        new_id: impl FnOnce() -> u64,
        tick: Tick,
        entity: EntityUid,
        kind: EntityChangeKind,
    ) {
        self.advance(new_id);
        self.push(Record::Change(EntityChange {
            cursor: self.cursor(),
            tick,
            entity,
            kind,
        }));
    }

    /// A conservative gap prevents using a partial history as a complete delta.
    pub(crate) fn barrier(&mut self, new_id: impl FnOnce() -> u64) {
        self.advance(new_id);
        self.push(Record::Barrier(self.cursor()));
    }

    fn advance(&mut self, new_id: impl FnOnce() -> u64) {
        if let Some(next) = self.revision.checked_add(1) {
            self.revision = next;
        } else {
            // Invalidate all prior cursors instead of silently wrapping a revision.
            self.id = new_id();
            self.revision = 1;
            self.records.clear();
        }
    }

    fn push(&mut self, record: Record) {
        self.records.push_back(record);
        if self.records.len() > CHANGE_JOURNAL_LIMIT {
            self.records.pop_front();
        }
    }

    pub(crate) fn since(
        &self,
        cursor: ChangeCursor,
    ) -> Result<Vec<EntityChange>, ChangeHistoryError> {
        if cursor.journal_id != self.id {
            return Err(ChangeHistoryError::DifferentJournal);
        }
        if cursor.revision > self.revision {
            return Err(ChangeHistoryError::FutureCursor);
        }
        if cursor.revision == self.revision {
            return Ok(Vec::new());
        }
        if self
            .records
            .front()
            .is_some_and(|first| cursor.revision < first.cursor().revision - 1)
        {
            return Err(ChangeHistoryError::Evicted);
        }
        let skip = self.records.front().map_or(0, |first| {
            cursor
                .revision
                .saturating_add(1)
                .saturating_sub(first.cursor().revision) as usize
        });
        self.records
            .iter()
            .skip(skip)
            .map(|record| match record {
                Record::Change(change) => Ok(*change),
                Record::Barrier(_) => Err(ChangeHistoryError::Incomplete),
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::World;

    #[test]
    fn future_and_wrapped_cursors_are_rejected() {
        let mut journal = ChangeJournal::new(11);
        assert_eq!(
            journal.since(ChangeCursor {
                journal_id: 11,
                revision: 1
            }),
            Err(ChangeHistoryError::FutureCursor)
        );
        journal.revision = u64::MAX;
        let old = journal.cursor();
        let uid = World::new().spawn();
        journal.append(|| 12, Tick(7), uid, EntityChangeKind::Dirty);
        assert_eq!(
            journal.since(old),
            Err(ChangeHistoryError::DifferentJournal)
        );
        assert_eq!(
            journal
                .since(ChangeCursor {
                    journal_id: 12,
                    revision: 0
                })
                .unwrap()
                .len(),
            1
        );
    }
}
