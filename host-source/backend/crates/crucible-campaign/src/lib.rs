//! Versioned campaign state and a journal of transitions between rounds.

mod sqlite;

use std::collections::BTreeMap;
use std::{fmt, io};

pub use sqlite::SqliteCampaignStore;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CampaignKey {
    pub extension: String,
    pub campaign: String,
}

impl CampaignKey {
    pub fn new(extension: impl Into<String>, campaign: impl Into<String>) -> Self {
        Self {
            extension: extension.into(),
            campaign: campaign.into(),
        }
    }
}

/// The data belongs to the extension. Its schema validates numbers and other types.
pub type CampaignValues = BTreeMap<String, String>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CampaignData {
    pub format_version: u32,
    pub values: CampaignValues,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CampaignRevision {
    pub revision: u64,
    pub data: CampaignData,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CampaignOperationKind {
    Round,
    Migration,
    Rollback { target_revision: u64 },
    Reset,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CampaignOperation {
    pub id: String,
    pub kind: CampaignOperationKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CampaignJournalEntry {
    pub operation: CampaignOperation,
    pub old_revision: u64,
    pub new_revision: u64,
}

/// One declared data schema step from version `from_version` to the next.
pub struct CampaignMigration {
    pub from_version: u32,
    pub apply: fn(&mut CampaignValues) -> Result<(), String>,
}

pub struct CampaignSchema {
    pub initial: CampaignData,
    pub migrations: Vec<CampaignMigration>,
    pub validate: fn(&CampaignValues) -> Result<(), String>,
}

impl CampaignSchema {
    /// Applies the whole chain to a copy. An error does not change the supplied data.
    pub fn compatible_data(&self, data: &CampaignData) -> Result<CampaignData, CampaignStoreError> {
        let supported = self.initial.format_version;
        if data.format_version == 0 || data.format_version > supported {
            return Err(CampaignStoreError::UnsupportedDataFormat {
                found: data.format_version,
                supported,
            });
        }
        let mut values = data.values.clone();
        for version in data.format_version..supported {
            let migration = self
                .migrations
                .iter()
                .find(|step| step.from_version == version)
                .ok_or(CampaignStoreError::MissingDataMigration { from: version })?;
            (migration.apply)(&mut values).map_err(|reason| CampaignStoreError::DataMigration {
                from: version,
                reason,
            })?;
        }
        (self.validate)(&values).map_err(CampaignStoreError::InvalidData)?;
        Ok(CampaignData {
            format_version: supported,
            values,
        })
    }
}

#[derive(Debug)]
pub enum CampaignStoreError {
    Sqlite(rusqlite::Error),
    Json(serde_json::Error),
    Io(io::Error),
    ForeignDatabase,
    SchemaTooNew { found: u32, supported: u32 },
    Integrity(String),
    InvalidKey,
    InvalidOperation,
    CampaignNotFound,
    RevisionNotFound { revision: u64 },
    RevisionConflict { expected: u64, actual: u64 },
    OperationConflict { id: String },
    IdExhausted,
    UnsupportedDataFormat { found: u32, supported: u32 },
    MissingDataMigration { from: u32 },
    DataMigration { from: u32, reason: String },
    InvalidData(String),
}

impl CampaignStoreError {
    /// When the write loses availability, the same operation may be retried with the same identifier.
    pub fn is_retryable(&self) -> bool {
        use rusqlite::ErrorCode;
        matches!(
            self,
            Self::Sqlite(rusqlite::Error::SqliteFailure(error, _))
                if matches!(
                    error.code,
                    ErrorCode::DatabaseBusy
                        | ErrorCode::DatabaseLocked
                        | ErrorCode::SystemIoFailure
                        | ErrorCode::DiskFull
                        | ErrorCode::FileLockingProtocolFailed
                        | ErrorCode::OperationInterrupted
                )
        )
    }
}

impl fmt::Display for CampaignStoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Sqlite(error) => write!(f, "campaign SQLite error: {error}"),
            Self::Json(error) => write!(f, "campaign JSON error: {error}"),
            Self::Io(error) => write!(f, "campaign file error: {error}"),
            Self::ForeignDatabase => write!(f, "the file belongs to a different store"),
            Self::SchemaTooNew { found, supported } => {
                write!(
                    f,
                    "database schema {found} is newer than the supported {supported}"
                )
            }
            Self::Integrity(reason) => write!(f, "campaign database integrity violated: {reason}"),
            Self::InvalidKey => write!(f, "extension and campaign identifiers are required"),
            Self::InvalidOperation => write!(f, "invalid campaign operation"),
            Self::CampaignNotFound => write!(f, "campaign not found"),
            Self::RevisionNotFound { revision } => write!(f, "revision {revision} not found"),
            Self::RevisionConflict { expected, actual } => {
                write!(
                    f,
                    "expected revision {expected}, current revision is {actual}"
                )
            }
            Self::OperationConflict { id } => {
                write!(
                    f,
                    "parameters of operation {id} differ from the stored ones"
                )
            }
            Self::IdExhausted => write!(f, "campaign identifier range exhausted"),
            Self::UnsupportedDataFormat { found, supported } => {
                write!(
                    f,
                    "data format {found} is incompatible with format {supported}"
                )
            }
            Self::MissingDataMigration { from } => write!(f, "no migration for format {from}"),
            Self::DataMigration { from, reason } => {
                write!(f, "migration of format {from} failed: {reason}")
            }
            Self::InvalidData(reason) => write!(f, "invalid campaign data: {reason}"),
        }
    }
}

impl std::error::Error for CampaignStoreError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Sqlite(error) => Some(error),
            Self::Json(error) => Some(error),
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<rusqlite::Error> for CampaignStoreError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Sqlite(error)
    }
}

impl From<serde_json::Error> for CampaignStoreError {
    fn from(error: serde_json::Error) -> Self {
        Self::Json(error)
    }
}

impl From<io::Error> for CampaignStoreError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
