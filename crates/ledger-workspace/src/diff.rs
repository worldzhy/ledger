//! Control-plane orchestration of record-level diff (ADR-013).
//!
//! The control plane resolves immutable inputs and records the result; the
//! query worker compares rows (ADR-012).

use std::path::Path;

use ledger_tabular_protocol::WorkerDiffRequest;
use ledger_types::{
    normalize_key_columns, DiffRecord, DiffStatus, ExtractionRecord, Initiator, RecordRef, TableRef,
};

use super::failure::AttemptFailure;
use crate::dataset;
use crate::error::{DataError, ErrorCode};
use crate::store;

pub struct DiffParams {
    pub left: TableRef,
    pub right: TableRef,
    pub key_columns: Option<Vec<String>>,
    pub initiator: Initiator,
    pub retry_of: Option<RecordRef>,
}

/// Diff needs to keep the key columns it resolved even when the attempt fails;
/// everything else is the shared attempt failure.
struct DiffAttemptError {
    failure: AttemptFailure,
    key_columns: Option<Vec<String>>,
}

impl DiffAttemptError {
    fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            failure: AttemptFailure::new(code, message),
            key_columns: None,
        }
    }

    fn from_error(error: DataError) -> Self {
        Self {
            failure: AttemptFailure::from_error(error),
            key_columns: None,
        }
    }

    fn from_worker(error: ledger_tabular_protocol::WorkerError, key_columns: Vec<String>) -> Self {
        Self {
            failure: AttemptFailure::from_worker(error),
            key_columns: Some(key_columns),
        }
    }

    fn with_keys(mut self, key_columns: Vec<String>) -> Self {
        self.key_columns = Some(key_columns);
        self
    }
}

impl From<ledger_parquet_catalog::CatalogError> for DiffAttemptError {
    fn from(error: ledger_parquet_catalog::CatalogError) -> Self {
        Self::from_error(DataError::from(error))
    }
}

/// One diff attempt: the record is authoritative, the message is for the
/// caller and is never persisted.
pub struct DiffOutcome {
    pub record: DiffRecord,
    pub message: Option<String>,
}

/// Runs one diff and always leaves a `DiffRecord`, succeeded or failed.
pub fn diff(project_dir: &Path, params: DiffParams) -> Result<DiffOutcome, DataError> {
    let diff_id = dataset::new_record_id();
    let started_at = store::now();
    let staging = dataset::diff_staging_dir(project_dir, &diff_id)?;
    store::ensure_dir(&staging)?;

    match attempt(project_dir, &params, &diff_id, &staging, &started_at) {
        Ok(record) => Ok(DiffOutcome {
            record,
            message: None,
        }),
        Err(error) => {
            let DiffAttemptError {
                failure,
                key_columns,
            } = error;
            let AttemptFailure { code, message } = failure;
            let _ = std::fs::remove_file(staging.join(dataset::RESULT_FILE));
            let record = DiffRecord {
                diff_id: diff_id.clone(),
                left: params.left.clone(),
                right: params.right.clone(),
                key_columns,
                schema_delta: None,
                counts: None,
                result_ref: None,
                result_hash: None,
                output_hash: None,
                status: DiffStatus::Failed,
                error_code: Some(code),
                initiated_by: params.initiator.clone(),
                retry_of: params.retry_of.clone(),
                started_at,
                finished_at: store::now(),
            };
            // ADR-029: no manifest.json — the record lives in ledger.db.
            // Failed branch: no result.parquet, so pass an empty dir; the
            // mirror skips touch_index when result_hash is None.
            mirror_to_db(project_dir, &record, &staging)?;
            let target = dataset::diff_dir(project_dir, &diff_id)?;
            let _ = dataset::commit_staging(&staging, &target);
            Ok(DiffOutcome {
                record,
                message: Some(message),
            })
        }
    }
}

fn attempt(
    project_dir: &Path,
    params: &DiffParams,
    diff_id: &str,
    staging: &Path,
    started_at: &str,
) -> Result<DiffRecord, DiffAttemptError> {
    let left_manifest =
        batch_manifest(project_dir, &params.left).map_err(DiffAttemptError::from_error)?;
    let right_manifest =
        batch_manifest(project_dir, &params.right).map_err(DiffAttemptError::from_error)?;

    let keys = resolve_keys(params, left_manifest.as_ref(), right_manifest.as_ref())?;

    if let (Some(left), Some(right)) = (&left_manifest, &right_manifest) {
        if left.write_mode != right.write_mode {
            return Err(DiffAttemptError::new(
                ErrorCode::WriteModeMismatch,
                "both batches must use the same write mode",
            )
            .with_keys(keys));
        }
    }

    let left_path = dataset::resolve_table_ref(project_dir, &params.left)?;
    let right_path = dataset::resolve_table_ref(project_dir, &params.right)?;
    let result_path = staging.join(dataset::RESULT_FILE);

    let request = WorkerDiffRequest {
        left_path: left_path.display().to_string(),
        right_path: right_path.display().to_string(),
        key_columns: keys.clone(),
        result_path: result_path.display().to_string(),
    };
    let response = ledger_tabular_client::diff(&request)
        .map_err(|error| DiffAttemptError::from_worker(error, keys.clone()))?;

    let record = DiffRecord {
        diff_id: diff_id.to_string(),
        left: params.left.clone(),
        right: params.right.clone(),
        key_columns: Some(response.key_columns),
        schema_delta: Some(response.schema_delta),
        counts: Some(response.counts),
        result_ref: Some(dataset::RESULT_FILE.to_string()),
        result_hash: Some(response.result_hash),
        output_hash: Some(response.output_hash),
        status: DiffStatus::Succeeded,
        error_code: None,
        initiated_by: params.initiator.clone(),
        retry_of: params.retry_of.clone(),
        started_at: started_at.to_string(),
        finished_at: store::now(),
    };
    // ADR-029: no manifest.json — the record lives in ledger.db.
    // Touch parquet index using the staging path (result.parquet is still
    // there before commit_staging moves it to target).
    mirror_to_db(project_dir, &record, staging).map_err(DiffAttemptError::from_error)?;
    let target = dataset::diff_dir(project_dir, diff_id)?;
    dataset::commit_staging(staging, &target)?;
    Ok(record)
}

fn batch_manifest(
    project_dir: &Path,
    table: &TableRef,
) -> Result<Option<ExtractionRecord>, DataError> {
    match table {
        TableRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => {
            let directory =
                dataset::extraction_dir(project_dir, connection_id, resource, extraction_id)?;
            // ADR-029: read source-of-truth record from ledger.db.
            let _ = directory; // keep for existence check below
            Ok(Some(crate::extraction::load_blocking(
                project_dir,
                extraction_id,
            )?))
        }
        _ => Ok(None),
    }
}

fn resolve_keys(
    params: &DiffParams,
    left: Option<&ExtractionRecord>,
    right: Option<&ExtractionRecord>,
) -> Result<Vec<String>, DiffAttemptError> {
    let explicit = params
        .key_columns
        .clone()
        .map(|columns| {
            normalize_key_columns(&columns)
                .map_err(|_| DiffAttemptError::new(ErrorCode::DuplicateKey, "duplicate key column"))
        })
        .transpose()?;

    let declared = match (left, right) {
        (Some(left), Some(right)) => {
            let left_keys = normalize_key_columns(&left.primary_key).map_err(|_| {
                DiffAttemptError::new(ErrorCode::DuplicateKey, "duplicate key column")
            })?;
            let right_keys = normalize_key_columns(&right.primary_key).map_err(|_| {
                DiffAttemptError::new(ErrorCode::DuplicateKey, "duplicate key column")
            })?;
            if left_keys != right_keys {
                return Err(DiffAttemptError::new(
                    ErrorCode::KeyMismatch,
                    "the two batches declare different primary keys",
                ));
            }
            if let Some(explicit) = &explicit {
                if explicit != &left_keys {
                    return Err(DiffAttemptError::new(
                        ErrorCode::KeyMismatch,
                        "keyColumns must equal the declared primary key",
                    )
                    .with_keys(left_keys));
                }
            }
            Some(left_keys)
        }
        (Some(batch), None) | (None, Some(batch)) => {
            let batch_keys = normalize_key_columns(&batch.primary_key).map_err(|_| {
                DiffAttemptError::new(ErrorCode::DuplicateKey, "duplicate key column")
            })?;
            match &explicit {
                Some(explicit) if explicit == &batch_keys => Some(batch_keys),
                Some(_) => {
                    return Err(DiffAttemptError::new(
                        ErrorCode::KeyMismatch,
                        "keyColumns must equal the declared primary key",
                    )
                    .with_keys(batch_keys))
                }
                None => return Err(DiffAttemptError::new(
                    ErrorCode::InvalidRequest,
                    "keyColumns is required when a project_dir file or query result is compared",
                )),
            }
        }
        (None, None) => match explicit {
            Some(explicit) => Some(explicit),
            None => {
                return Err(DiffAttemptError::new(
                    ErrorCode::InvalidRequest,
                    "keyColumns is required for project_dir files and query results",
                ))
            }
        },
    };

    declared
        .ok_or_else(|| DiffAttemptError::new(ErrorCode::KeyMismatch, "key columns are unresolved"))
}

/// ADR-029: mirrors the diff record into ledger.db. Source of truth.
/// Failure here is fatal — the registration does not commit without it.
/// `result_dir` is the directory containing `result.parquet` (staging pre-commit).
fn mirror_to_db(project_dir: &Path, record: &DiffRecord, result_dir: &Path) -> Result<(), DataError> {
    use crate::error::{data_error, ErrorCode};
    let record = record.clone();
    let result_dir = result_dir.to_path_buf();
    let project_dir_owned = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir_owned.clone(), move |pool| {
        let record = record.clone();
        let project_dir_owned = project_dir_owned.clone();
        let result_dir = result_dir.clone();
        Box::pin(async move {
            // Touch result.parquet index row before inserting (FK on result_hash).
            if let (Some(hash), Some(result_ref)) = (&record.result_hash, &record.result_ref) {
                let size = std::fs::metadata(result_dir.join(result_ref))
                    .map(|m| m.len() as i64)
                    .unwrap_or(0);
                let store = ledger_db::ParquetStore::new(&project_dir_owned, pool.clone())
                    .await
                    .map_err(|e| ledger_db::DbError::Other(format!("parquet store: {e}")))?;
                let row_count = ledger_parquet_io::num_rows(&result_dir.join(result_ref))
                    .ok()
                    .map(|n| n as i64);
                store
                    .touch_index(hash, size, row_count)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(format!("touch result: {e}")))?;
            }
            let row = ledger_db::DiffRunRow {
                diff_id: record.diff_id.clone(),
                left: serde_json::to_value(&record.left)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                right: serde_json::to_value(&record.right)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                key_columns: record
                    .key_columns
                    .as_ref()
                    .and_then(|v| serde_json::to_value(v).ok()),
                schema_delta: record
                    .schema_delta
                    .as_ref()
                    .and_then(|v| serde_json::to_value(v).ok()),
                counts: record
                    .counts
                    .as_ref()
                    .and_then(|v| serde_json::to_value(v).ok()),
                result_ref: record.result_ref.clone(),
                result_hash: record.result_hash.clone(),
                output_hash: record.output_hash.clone(),
                status: format!("{:?}", record.status).to_lowercase(),
                error_code: record
                    .error_code
                    .map(|c| c.as_str().to_string()),
                initiated_by: serde_json::to_value(&record.initiated_by)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                retry_of: record
                    .retry_of
                    .as_ref()
                    .and_then(|v| serde_json::to_value(v).ok()),
                started_at: record.started_at.clone(),
                finished_at: record.finished_at.clone(),
            };
            ledger_db::insert_diff_run(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            Ok(())
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}
