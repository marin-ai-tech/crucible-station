use std::path::Path;
use std::time::Duration;

use rusqlite::{
    Connection, OpenFlags, OptionalExtension, Params, Transaction, TransactionBehavior, params,
};

use crate::{
    CampaignData, CampaignJournalEntry, CampaignKey, CampaignOperation, CampaignOperationKind,
    CampaignRevision, CampaignSchema, CampaignStoreError,
};

const APPLICATION_ID: i64 = 0x4352_434d;
const MAX_ID: i64 = i64::MAX;

// After the initial one, each snapshot stores the state and the transition in one record.
// Applied migrations are immutable. The next step is appended at the end.
const MIGRATIONS: &[&str] = &[r#"
    CREATE TABLE campaigns (
        extension TEXT NOT NULL,
        campaign TEXT NOT NULL,
        last_round_id INTEGER NOT NULL DEFAULT 0 CHECK (last_round_id >= 0),
        PRIMARY KEY (extension, campaign)
    ) STRICT;
    CREATE TABLE campaign_revisions (
        extension TEXT NOT NULL,
        campaign TEXT NOT NULL,
        revision INTEGER NOT NULL CHECK (revision >= 0),
        format_version INTEGER NOT NULL CHECK (format_version > 0),
        data TEXT NOT NULL,
        old_revision INTEGER,
        operation_kind TEXT,
        operation_id TEXT,
        restored_revision INTEGER CHECK (restored_revision >= 0 AND restored_revision < revision),
        PRIMARY KEY (extension, campaign, revision),
        UNIQUE (extension, campaign, operation_kind, operation_id),
        FOREIGN KEY (extension, campaign) REFERENCES campaigns (extension, campaign),
        FOREIGN KEY (extension, campaign, old_revision)
            REFERENCES campaign_revisions (extension, campaign, revision),
        FOREIGN KEY (extension, campaign, restored_revision)
            REFERENCES campaign_revisions (extension, campaign, revision),
        CHECK (
            (revision = 0 AND old_revision IS NULL AND operation_kind IS NULL
                AND operation_id IS NULL AND restored_revision IS NULL)
            OR (revision > 0 AND old_revision IS NOT NULL AND old_revision = revision - 1
                AND operation_kind IS NOT NULL
                AND operation_kind IN ('round', 'migration', 'rollback', 'reset')
                AND operation_id IS NOT NULL AND length(operation_id) > 0
                AND (operation_kind = 'rollback') = (restored_revision IS NOT NULL))
        )
    ) STRICT;
"#];

/// A separate campaign database. Records are grouped by extension and campaign name.
pub struct SqliteCampaignStore {
    conn: Connection,
}

impl SqliteCampaignStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CampaignStoreError> {
        Self::from_connection(Connection::open(path)?)
    }

    pub fn open_in_memory() -> Result<Self, CampaignStoreError> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(mut conn: Connection) -> Result<Self, CampaignStoreError> {
        conn.busy_timeout(Duration::from_secs(3))?;
        conn.pragma_update(None, "foreign_keys", true)?;
        migrate_schema(&mut conn)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        Ok(Self { conn })
    }

    pub fn schema_version(&self) -> Result<u32, CampaignStoreError> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))?)
    }

    /// Creates the initial revision the first time a campaign starts.
    pub fn ensure_campaign(
        &self,
        key: &CampaignKey,
        initial: &CampaignData,
    ) -> Result<CampaignRevision, CampaignStoreError> {
        validate_key(key)?;
        let tx = self.write_transaction()?;
        let state = ensure_campaign(&tx, key, initial)?;
        tx.commit()?;
        Ok(state)
    }

    /// Returns the revision in the current format after validating and migrating the whole chain.
    /// The history receives one new record regardless of the number of migration steps.
    pub fn load_compatible(
        &self,
        key: &CampaignKey,
        schema: &CampaignSchema,
    ) -> Result<CampaignRevision, CampaignStoreError> {
        validate_key(key)?;
        let tx = self.write_transaction()?;
        let initial = schema.compatible_data(&schema.initial)?;
        let current = ensure_campaign(&tx, key, &initial)?;
        let compatible = schema.compatible_data(&current.data)?;
        let revision = if compatible.format_version == current.data.format_version {
            current
        } else {
            let operation = CampaignOperation {
                id: format!("format/{}", compatible.format_version),
                kind: CampaignOperationKind::Migration,
            };
            append(&tx, key, current.revision, &operation, &compatible)?
        };
        tx.commit()?;
        Ok(revision)
    }

    pub fn load(&self, key: &CampaignKey) -> Result<Option<CampaignRevision>, CampaignStoreError> {
        head(&self.conn, key)
    }

    pub fn load_revision(
        &self,
        key: &CampaignKey,
        revision: u64,
    ) -> Result<Option<CampaignRevision>, CampaignStoreError> {
        revision_at(&self.conn, key, revision)
    }

    pub fn find_operation(
        &self,
        key: &CampaignKey,
        operation: &CampaignOperation,
    ) -> Result<Option<CampaignRevision>, CampaignStoreError> {
        operation_revision(&self.conn, key, operation)
    }

    /// Allocates a durable source of the outcome before the round starts. The revision and journal are kept.
    pub fn reserve_round_id(&self, key: &CampaignKey) -> Result<String, CampaignStoreError> {
        validate_key(key)?;
        let tx = self.write_transaction()?;
        let id: Option<i64> = tx
            .query_row(
                "UPDATE campaigns SET last_round_id = last_round_id + 1
                 WHERE extension = ?1 AND campaign = ?2 AND last_round_id < ?3
                 RETURNING last_round_id",
                params![key.extension, key.campaign, MAX_ID],
                |row| row.get(0),
            )
            .optional()?;
        let id = match id {
            Some(id) => id,
            None if head(&tx, key)?.is_some() => return Err(CampaignStoreError::IdExhausted),
            None => return Err(CampaignStoreError::CampaignNotFound),
        };
        tx.commit()?;
        Ok(format!("round/{id}"))
    }

    /// Writes data already validated by the extension. Repeating a source returns the earlier snapshot
    /// before the expected revision is checked. Other writes check that the source snapshot is current.
    pub fn commit(
        &self,
        key: &CampaignKey,
        expected_revision: u64,
        operation: &CampaignOperation,
        data: &CampaignData,
    ) -> Result<CampaignRevision, CampaignStoreError> {
        validate_key(key)?;
        if operation.id.trim().is_empty() || operation.kind == CampaignOperationKind::Migration {
            return Err(CampaignStoreError::InvalidOperation);
        }
        let tx = self.write_transaction()?;
        if let Some(previous) = operation_revision(&tx, key, operation)? {
            tx.commit()?;
            return Ok(previous);
        }
        let current = head(&tx, key)?.ok_or(CampaignStoreError::CampaignNotFound)?;
        if current.revision != expected_revision {
            return Err(CampaignStoreError::RevisionConflict {
                expected: expected_revision,
                actual: current.revision,
            });
        }
        if data.format_version != current.data.format_version {
            return Err(CampaignStoreError::UnsupportedDataFormat {
                found: data.format_version,
                supported: current.data.format_version,
            });
        }
        if let CampaignOperationKind::Rollback { target_revision } = operation.kind
            && revision_at(&tx, key, target_revision)?.is_none()
        {
            return Err(CampaignStoreError::RevisionNotFound {
                revision: target_revision,
            });
        }
        let revision = append(&tx, key, current.revision, operation, data)?;
        tx.commit()?;
        Ok(revision)
    }

    pub fn history(
        &self,
        key: &CampaignKey,
    ) -> Result<Vec<CampaignJournalEntry>, CampaignStoreError> {
        let mut statement = self.conn.prepare(
            "SELECT old_revision, revision, operation_kind, operation_id, restored_revision
             FROM campaign_revisions WHERE extension = ?1 AND campaign = ?2 AND revision > 0
             ORDER BY revision",
        )?;
        let mut rows = statement.query(params![key.extension, key.campaign])?;
        let mut history = Vec::new();
        while let Some(row) = rows.next()? {
            let name: String = row.get(2)?;
            let target: Option<i64> = row.get(4)?;
            let kind = read_kind(&name, target.map(stored_id).transpose()?)?;
            history.push(CampaignJournalEntry {
                operation: CampaignOperation {
                    id: row.get(3)?,
                    kind,
                },
                old_revision: stored_id(row.get(0)?)?,
                new_revision: stored_id(row.get(1)?)?,
            });
        }
        Ok(history)
    }

    /// Checks the physical integrity of SQLite and the references between campaign records.
    pub fn verify_integrity(&self) -> Result<(), CampaignStoreError> {
        verify_integrity(&self.conn)
    }

    /// Saves a consistent snapshot. The file appears after the integrity check.
    /// An occupied path returns an error and keeps the previous file.
    pub fn backup_to(&self, path: impl AsRef<Path>) -> Result<(), CampaignStoreError> {
        let path = path.as_ref();
        let parent = path
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let file = tempfile::NamedTempFile::new_in(parent)?;
        self.conn.backup(
            rusqlite::MAIN_DB,
            file.path(),
            rusqlite::backup::NO_PROGRESS,
        )?;
        let saved = Connection::open_with_flags(file.path(), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        verify_integrity(&saved)?;
        saved.close().map_err(|(_, error)| error)?;
        file.as_file().sync_all()?;
        file.persist_noclobber(path).map_err(|error| error.error)?;
        Ok(())
    }

    fn write_transaction(&self) -> Result<Transaction<'_>, CampaignStoreError> {
        // Methods own the transaction until they return. The connection is not shared between threads.
        Ok(Transaction::new_unchecked(
            &self.conn,
            TransactionBehavior::Immediate,
        )?)
    }
}

fn migrate_schema(conn: &mut Connection) -> Result<(), CampaignStoreError> {
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let application_id: i64 = tx.pragma_query_value(None, "application_id", |row| row.get(0))?;
    let current: u32 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if application_id == 0 && current == 0 {
        let objects: i64 =
            tx.query_row("SELECT count(*) FROM sqlite_schema", [], |row| row.get(0))?;
        if objects != 0 {
            return Err(CampaignStoreError::ForeignDatabase);
        }
        tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    } else if application_id != APPLICATION_ID {
        return Err(CampaignStoreError::ForeignDatabase);
    }
    let supported = MIGRATIONS.len() as u32;
    if current > supported {
        return Err(CampaignStoreError::SchemaTooNew {
            found: current,
            supported,
        });
    }
    for (index, sql) in MIGRATIONS.iter().enumerate().skip(current as usize) {
        tx.execute_batch(sql)?;
        tx.pragma_update(None, "user_version", index as u32 + 1)?;
    }
    tx.commit()?;
    Ok(())
}

fn validate_key(key: &CampaignKey) -> Result<(), CampaignStoreError> {
    if key.extension.trim().is_empty() || key.campaign.trim().is_empty() {
        return Err(CampaignStoreError::InvalidKey);
    }
    Ok(())
}

fn ensure_campaign(
    conn: &Connection,
    key: &CampaignKey,
    initial: &CampaignData,
) -> Result<CampaignRevision, CampaignStoreError> {
    if let Some(current) = head(conn, key)? {
        return Ok(current);
    }
    if initial.format_version == 0 {
        return Err(CampaignStoreError::InvalidData(
            "a format version of at least 1 is required".to_owned(),
        ));
    }
    conn.execute(
        "INSERT INTO campaigns (extension, campaign) VALUES (?1, ?2)",
        params![key.extension, key.campaign],
    )?;
    conn.execute(
        "INSERT INTO campaign_revisions (extension, campaign, revision, format_version, data)
         VALUES (?1, ?2, 0, ?3, ?4)",
        params![
            key.extension,
            key.campaign,
            initial.format_version,
            serde_json::to_string(&initial.values)?
        ],
    )?;
    Ok(CampaignRevision {
        revision: 0,
        data: initial.clone(),
    })
}

fn head(
    conn: &Connection,
    key: &CampaignKey,
) -> Result<Option<CampaignRevision>, CampaignStoreError> {
    query_revision(
        conn,
        "SELECT revision, format_version, data FROM campaign_revisions
         WHERE extension = ?1 AND campaign = ?2 ORDER BY revision DESC LIMIT 1",
        params![key.extension, key.campaign],
    )
}

fn revision_at(
    conn: &Connection,
    key: &CampaignKey,
    revision: u64,
) -> Result<Option<CampaignRevision>, CampaignStoreError> {
    let Ok(revision) = i64::try_from(revision) else {
        return Ok(None);
    };
    query_revision(
        conn,
        "SELECT revision, format_version, data FROM campaign_revisions
         WHERE extension = ?1 AND campaign = ?2 AND revision = ?3",
        params![key.extension, key.campaign, revision],
    )
}

fn query_revision(
    conn: &Connection,
    sql: &str,
    params: impl Params,
) -> Result<Option<CampaignRevision>, CampaignStoreError> {
    let row = conn
        .query_row(sql, params, |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, u32>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .optional()?;
    row.map(|(revision, format_version, data)| {
        Ok(CampaignRevision {
            revision: stored_id(revision)?,
            data: CampaignData {
                format_version,
                values: serde_json::from_str(&data)?,
            },
        })
    })
    .transpose()
}

fn operation_revision(
    conn: &Connection,
    key: &CampaignKey,
    operation: &CampaignOperation,
) -> Result<Option<CampaignRevision>, CampaignStoreError> {
    let (kind, target) = kind_columns(operation.kind);
    let row = conn
        .query_row(
            "SELECT revision, restored_revision FROM campaign_revisions
         WHERE extension = ?1 AND campaign = ?2 AND operation_kind = ?3 AND operation_id = ?4",
            params![key.extension, key.campaign, kind, operation.id],
            |row| Ok((row.get::<_, i64>(0)?, row.get::<_, Option<i64>>(1)?)),
        )
        .optional()?;
    let Some((revision, recorded_target)) = row else {
        return Ok(None);
    };
    if recorded_target.map(stored_id).transpose()? != target {
        return Err(CampaignStoreError::OperationConflict {
            id: operation.id.clone(),
        });
    }
    revision_at(conn, key, stored_id(revision)?)
}

fn append(
    conn: &Connection,
    key: &CampaignKey,
    old_revision: u64,
    operation: &CampaignOperation,
    data: &CampaignData,
) -> Result<CampaignRevision, CampaignStoreError> {
    let old_revision = sqlite_id(old_revision)?;
    let revision = old_revision
        .checked_add(1)
        .ok_or(CampaignStoreError::IdExhausted)?;
    let (kind, restored) = kind_columns(operation.kind);
    let restored = restored.map(sqlite_id).transpose()?;
    conn.execute(
        "INSERT INTO campaign_revisions
            (extension, campaign, revision, format_version, data, old_revision,
             operation_kind, operation_id, restored_revision)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        params![
            key.extension,
            key.campaign,
            revision,
            data.format_version,
            serde_json::to_string(&data.values)?,
            old_revision,
            kind,
            operation.id,
            restored,
        ],
    )?;
    Ok(CampaignRevision {
        revision: stored_id(revision)?,
        data: data.clone(),
    })
}

fn sqlite_id(revision: u64) -> Result<i64, CampaignStoreError> {
    i64::try_from(revision).map_err(|_| CampaignStoreError::IdExhausted)
}

fn stored_id(revision: i64) -> Result<u64, CampaignStoreError> {
    u64::try_from(revision)
        .map_err(|_| CampaignStoreError::Integrity("negative revision".to_owned()))
}

fn kind_columns(kind: CampaignOperationKind) -> (&'static str, Option<u64>) {
    match kind {
        CampaignOperationKind::Round => ("round", None),
        CampaignOperationKind::Migration => ("migration", None),
        CampaignOperationKind::Rollback { target_revision } => ("rollback", Some(target_revision)),
        CampaignOperationKind::Reset => ("reset", None),
    }
}

fn read_kind(name: &str, target: Option<u64>) -> Result<CampaignOperationKind, CampaignStoreError> {
    match (name, target) {
        ("round", None) => Ok(CampaignOperationKind::Round),
        ("migration", None) => Ok(CampaignOperationKind::Migration),
        ("rollback", Some(target_revision)) => {
            Ok(CampaignOperationKind::Rollback { target_revision })
        }
        ("reset", None) => Ok(CampaignOperationKind::Reset),
        _ => Err(CampaignStoreError::Integrity(format!(
            "unknown journal record {name}"
        ))),
    }
}

fn verify_integrity(conn: &Connection) -> Result<(), CampaignStoreError> {
    let mut statement = conn.prepare("PRAGMA integrity_check")?;
    let messages = statement
        .query_map([], |row| row.get::<_, String>(0))?
        .collect::<Result<Vec<_>, _>>()?;
    if messages != ["ok"] {
        return Err(CampaignStoreError::Integrity(messages.join(", ")));
    }
    let broken: Option<String> = conn
        .query_row("PRAGMA foreign_key_check", [], |row| row.get(0))
        .optional()?;
    if let Some(table) = broken {
        return Err(CampaignStoreError::Integrity(format!(
            "broken reference in table {table}"
        )));
    }
    Ok(())
}
