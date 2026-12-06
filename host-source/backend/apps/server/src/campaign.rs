//! SQLite adapter for the extension campaign and the local console commands.

use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, MutexGuard};

use crucible_campaign::{
    CampaignData, CampaignKey, CampaignMigration, CampaignOperation, CampaignOperationKind,
    CampaignSchema, CampaignStoreError, SqliteCampaignStore,
};
use crucible_ext::ServerRuntime;
use crucible_loop::{
    CampaignPersistence, CampaignPersistenceError, CampaignRevision, CampaignRound, CampaignState,
    RoundPhase,
};

use crate::Args;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ConsoleAccess {
    Disabled,
    Read,
    Write,
}

impl FromStr for ConsoleAccess {
    type Err = ();

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        match value {
            "read" => Ok(Self::Read),
            "write" => Ok(Self::Write),
            _ => Err(()),
        }
    }
}

#[derive(Clone)]
pub(super) struct CampaignRuntime(Arc<Mutex<CampaignDatabase>>);

struct CampaignDatabase {
    store: SqliteCampaignStore,
    key: CampaignKey,
    schema: CampaignSchema,
}

pub(super) fn attach(
    args: &Args,
    runtime: &mut ServerRuntime,
) -> Result<Option<CampaignRuntime>, String> {
    let Some(definition) = runtime.campaign_definition() else {
        return Ok(None);
    };
    let path = args
        .campaign_db
        .as_deref()
        .ok_or("--campaign-db is required for an extension with a campaign")?;
    if path.as_os_str().is_empty() || path == Path::new(":memory:") {
        return Err("--campaign-db must point to a separate SQLite file".into());
    }
    if args.profiles != ":memory:"
        && same_file(path, Path::new(&args.profiles)).map_err(|error| error.to_string())?
    {
        return Err("the campaign and the profiles must be stored in different files".into());
    }

    let key = CampaignKey::new(&args.extension, &definition.name);
    let schema = CampaignSchema {
        initial: CampaignData {
            format_version: definition.format_version,
            values: definition.initial_values.clone(),
        },
        migrations: definition
            .migrations
            .iter()
            .map(|step| CampaignMigration {
                from_version: step.from_version,
                apply: step.apply,
            })
            .collect(),
        validate: definition.validate,
    };
    let store = SqliteCampaignStore::open(path)
        .map_err(|error| format!("opening campaign {}: {error}", path.display()))?;
    store
        .load_compatible(&key, &schema)
        .map_err(|error| format!("loading campaign {}: {error}", path.display()))?;
    let campaign = CampaignRuntime(Arc::new(Mutex::new(CampaignDatabase {
        store,
        key,
        schema,
    })));
    runtime
        .rounds_mut()
        .set_campaign_persistence(Box::new(campaign.clone()))
        .map_err(|error| error.to_string())?;
    Ok(Some(campaign))
}

fn absolute_file(path: &Path) -> std::io::Result<PathBuf> {
    match fs::canonicalize(path) {
        Err(error) if error.kind() == ErrorKind::NotFound => {
            if fs::read_link(path).is_ok() {
                // Do not open a link without an existing target: two paths could create one file.
                return Err(std::io::Error::new(
                    ErrorKind::InvalidInput,
                    format!("link {} does not point to an existing file", path.display()),
                ));
            }
            let parent = path
                .parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            let Some(name) = path.file_name() else {
                return Err(error);
            };
            Ok(fs::canonicalize(parent)?.join(name))
        }
        result => result,
    }
}

fn same_file(left: &Path, right: &Path) -> std::io::Result<bool> {
    if absolute_file(left)? == absolute_file(right)? {
        return Ok(true);
    }
    #[cfg(unix)]
    if let (Ok(left), Ok(right)) = (fs::metadata(left), fs::metadata(right)) {
        use std::os::unix::fs::MetadataExt;
        return Ok(left.dev() == right.dev() && left.ino() == right.ino());
    }
    Ok(false)
}

impl CampaignRuntime {
    fn database(&self) -> Result<MutexGuard<'_, CampaignDatabase>, CampaignPersistenceError> {
        self.0
            .lock()
            .map_err(|_| CampaignPersistenceError::Rejected("campaign unavailable".into()))
    }
}

fn persistence_error(error: CampaignStoreError) -> CampaignPersistenceError {
    if error.is_retryable() {
        CampaignPersistenceError::Retryable(error.to_string())
    } else {
        CampaignPersistenceError::Rejected(error.to_string())
    }
}

fn loop_revision(revision: crucible_campaign::CampaignRevision) -> CampaignRevision {
    CampaignRevision {
        revision: revision.revision,
        state: CampaignState {
            values: revision.data.values,
        },
    }
}

impl CampaignPersistence for CampaignRuntime {
    fn begin_round(&mut self) -> Result<CampaignRound, CampaignPersistenceError> {
        let db = self.database()?;
        let base = db
            .store
            .load_compatible(&db.key, &db.schema)
            .map_err(persistence_error)?;
        let result_id = db
            .store
            .reserve_round_id(&db.key)
            .map_err(persistence_error)?;
        Ok(CampaignRound {
            result_id,
            base: loop_revision(base),
        })
    }

    fn commit_round(
        &mut self,
        round: &CampaignRound,
        staged: &CampaignState,
    ) -> Result<CampaignRevision, CampaignPersistenceError> {
        let db = self.database()?;
        let data = db
            .schema
            .compatible_data(&CampaignData {
                format_version: db.schema.initial.format_version,
                values: staged.values.clone(),
            })
            .map_err(persistence_error)?;
        let operation = CampaignOperation {
            id: round.result_id.clone(),
            kind: CampaignOperationKind::Round,
        };
        let confirmed = db
            .store
            .commit(&db.key, round.base.revision, &operation, &data)
            .map_err(persistence_error)?;
        tracing::info!(result_id = %operation.id, revision = confirmed.revision, "campaign round committed");
        Ok(loop_revision(confirmed))
    }
}

pub(super) fn run_command(
    campaign: Option<&CampaignRuntime>,
    access: ConsoleAccess,
    phase: RoundPhase,
    line: &str,
) -> Result<String, String> {
    if access == ConsoleAccess::Disabled {
        return Err("campaign access is disabled".into());
    }
    let campaign = campaign.ok_or("the extension has no campaign")?;
    let db = campaign.database().map_err(|error| error.to_string())?;
    let command = line
        .strip_prefix("campaign")
        .unwrap_or_default()
        .trim_start();
    if command == "show" {
        let current = db
            .store
            .load(&db.key)
            .map_err(|error| error.to_string())?
            .ok_or("campaign not found")?;
        let history = db
            .store
            .history(&db.key)
            .map_err(|error| error.to_string())?;
        return Ok(format!(
            "campaign show revision={} format_version={} values={:?} history={}",
            current.revision,
            current.data.format_version,
            current.data.values,
            history.len()
        ));
    }
    if access != ConsoleAccess::Write {
        return Err("writing the campaign requires write access".into());
    }
    if let Some(path) = command
        .strip_prefix("backup ")
        .map(str::trim)
        .filter(|path| !path.is_empty())
    {
        db.store
            .backup_to(path)
            .map_err(|error| error.to_string())?;
        return Ok("campaign backup ok".into());
    }
    let words: Vec<_> = command.split_whitespace().collect();
    let (verb, id, kind) = match words.as_slice() {
        ["rollback", revision, id] => {
            let target_revision = revision
                .parse()
                .map_err(|_| "the revision number must be an integer")?;
            (
                "rollback",
                *id,
                CampaignOperationKind::Rollback { target_revision },
            )
        }
        ["reset", id] => ("reset", *id, CampaignOperationKind::Reset),
        _ => return Err("commands: show, backup PATH, rollback REV OP_ID, reset OP_ID".into()),
    };
    if phase != RoundPhase::Lobby {
        return Err("rollback and reset are available only in Lobby".into());
    }
    let operation = CampaignOperation {
        id: id.to_owned(),
        kind,
    };
    let confirmed = apply_admin(&db, &operation).map_err(|error| error.to_string())?;
    Ok(format!("campaign {verb} ok revision={confirmed}"))
}

fn apply_admin(
    db: &CampaignDatabase,
    operation: &CampaignOperation,
) -> Result<u64, CampaignStoreError> {
    if let Some(previous) = db.store.find_operation(&db.key, operation)? {
        return Ok(previous.revision);
    }
    let data = match operation.kind {
        CampaignOperationKind::Rollback { target_revision } => {
            let previous = db.store.load_revision(&db.key, target_revision)?.ok_or(
                CampaignStoreError::RevisionNotFound {
                    revision: target_revision,
                },
            )?;
            db.schema.compatible_data(&previous.data)?
        }
        CampaignOperationKind::Reset => db.schema.compatible_data(&db.schema.initial)?,
        _ => return Err(CampaignStoreError::InvalidOperation),
    };
    let current = db
        .store
        .load(&db.key)?
        .ok_or(CampaignStoreError::CampaignNotFound)?;
    let confirmed = db
        .store
        .commit(&db.key, current.revision, operation, &data)?;
    Ok(confirmed.revision)
}
