//! Control-plane orchestration of record-level diff (ADR-013).
//!
//! The control plane resolves immutable inputs and records the result; the
//! query worker compares rows (ADR-012).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use ledger_core::{
    normalize_key_columns, DiffRecord, DiffStatus, ExtractionRecord, Initiator, RecordRef,
    TableRef, WorkerDiffRequest, WorkerDiffResponse, WorkerEnvelope, WorkerError, WorkerRequest,
};

use crate::dataset;
use crate::error::{ErrorCode, ToolError};
use crate::store;

pub struct DiffParams {
    pub left: TableRef,
    pub right: TableRef,
    pub key_columns: Option<Vec<String>>,
    pub initiator: Initiator,
    pub retry_of: Option<RecordRef>,
}

struct AttemptError {
    code: String,
    message: String,
    key_columns: Option<Vec<String>>,
}

impl AttemptError {
    fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            key_columns: None,
        }
    }

    fn from_tool(error: ToolError) -> Self {
        Self {
            code: error.code().to_string(),
            message: error.to_string(),
            key_columns: None,
        }
    }
}

/// One diff attempt: the record is authoritative, the message is for the
/// caller and is never persisted.
pub struct DiffOutcome {
    pub record: DiffRecord,
    pub message: Option<String>,
}

/// Runs one diff and always leaves a `DiffRecord`, succeeded or failed.
pub fn diff(workspace: &Path, params: DiffParams) -> Result<DiffOutcome, ToolError> {
    let diff_id = dataset::new_record_id();
    let started_at = store::now();
    let staging = dataset::diff_staging_dir(workspace, &diff_id)?;
    store::ensure_dir(&staging)?;

    match attempt(workspace, &params, &diff_id, &staging, &started_at) {
        Ok(record) => Ok(DiffOutcome {
            record,
            message: None,
        }),
        Err(error) => {
            let AttemptError {
                code,
                message,
                key_columns,
            } = error;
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
                logical_hash: None,
                status: DiffStatus::Failed,
                error_code: Some(code),
                initiated_by: params.initiator.clone(),
                retry_of: params.retry_of.clone(),
                started_at,
                finished_at: store::now(),
            };
            dataset::write_diff_manifest(&staging, &record)?;
            let target = dataset::diff_dir(workspace, &diff_id)?;
            let _ = dataset::commit_staging(&staging, &target);
            Ok(DiffOutcome {
                record,
                message: Some(message),
            })
        }
    }
}

fn attempt(
    workspace: &Path,
    params: &DiffParams,
    diff_id: &str,
    staging: &Path,
    started_at: &str,
) -> Result<DiffRecord, AttemptError> {
    let left_manifest = batch_manifest(workspace, &params.left).map_err(AttemptError::from_tool)?;
    let right_manifest =
        batch_manifest(workspace, &params.right).map_err(AttemptError::from_tool)?;

    let keys = resolve_keys(params, left_manifest.as_ref(), right_manifest.as_ref())?;

    if let (Some(left), Some(right)) = (&left_manifest, &right_manifest) {
        if left.write_mode != right.write_mode {
            return Err(AttemptError {
                code: ErrorCode::WriteModeMismatch.to_string(),
                message: String::from("both batches must use the same write mode"),
                key_columns: Some(keys),
            });
        }
    }

    let left_path = dataset::resolve_table_ref(workspace, &params.left)
        .map_err(AttemptError::from_tool)?;
    let right_path = dataset::resolve_table_ref(workspace, &params.right)
        .map_err(AttemptError::from_tool)?;
    let result_path = staging.join(dataset::RESULT_FILE);

    let request = WorkerDiffRequest {
        left_path: left_path.display().to_string(),
        right_path: right_path.display().to_string(),
        key_columns: keys.clone(),
        result_path: result_path.display().to_string(),
    };
    let response = run_worker(&request).map_err(|error| AttemptError {
        code: error.code,
        message: error.message,
        key_columns: Some(keys.clone()),
    })?;

    let record = DiffRecord {
        diff_id: diff_id.to_string(),
        left: params.left.clone(),
        right: params.right.clone(),
        key_columns: Some(response.key_columns),
        schema_delta: Some(response.schema_delta),
        counts: Some(response.counts),
        result_ref: Some(dataset::RESULT_FILE.to_string()),
        result_hash: Some(response.result_hash),
        logical_hash: Some(response.logical_hash),
        status: DiffStatus::Succeeded,
        error_code: None,
        initiated_by: params.initiator.clone(),
        retry_of: params.retry_of.clone(),
        started_at: started_at.to_string(),
        finished_at: store::now(),
    };
    dataset::write_diff_manifest(staging, &record).map_err(AttemptError::from_tool)?;
    let target = dataset::diff_dir(workspace, diff_id).map_err(AttemptError::from_tool)?;
    dataset::commit_staging(staging, &target).map_err(AttemptError::from_tool)?;
    Ok(record)
}

fn batch_manifest(
    workspace: &Path,
    table: &TableRef,
) -> Result<Option<ExtractionRecord>, ToolError> {
    match table {
        TableRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => {
            let directory = dataset::extraction_dir(workspace, connection_id, resource, extraction_id)?;
            Ok(Some(dataset::read_extraction_manifest(&directory)?))
        }
        _ => Ok(None),
    }
}

fn resolve_keys(
    params: &DiffParams,
    left: Option<&ExtractionRecord>,
    right: Option<&ExtractionRecord>,
) -> Result<Vec<String>, AttemptError> {
    let explicit = params
        .key_columns
        .clone()
        .map(|columns| {
            normalize_key_columns(&columns)
                .map_err(|_| AttemptError::new(ErrorCode::DuplicateKey, "duplicate key column"))
        })
        .transpose()?;

    let declared = match (left, right) {
        (Some(left), Some(right)) => {
            let left_keys = normalize_key_columns(&left.primary_key)
                .map_err(|_| AttemptError::new(ErrorCode::DuplicateKey, "duplicate key column"))?;
            let right_keys = normalize_key_columns(&right.primary_key)
                .map_err(|_| AttemptError::new(ErrorCode::DuplicateKey, "duplicate key column"))?;
            if left_keys != right_keys {
                return Err(AttemptError {
                    code: ErrorCode::KeyMismatch.to_string(),
                    message: String::from("the two batches declare different primary keys"),
                    key_columns: None,
                });
            }
            if let Some(explicit) = &explicit {
                if explicit != &left_keys {
                    return Err(AttemptError {
                        code: ErrorCode::KeyMismatch.to_string(),
                        message: String::from("keyColumns must equal the declared primary key"),
                        key_columns: Some(left_keys),
                    });
                }
            }
            Some(left_keys)
        }
        (Some(batch), None) | (None, Some(batch)) => {
            let batch_keys = normalize_key_columns(&batch.primary_key)
                .map_err(|_| AttemptError::new(ErrorCode::DuplicateKey, "duplicate key column"))?;
            match &explicit {
                Some(explicit) if explicit == &batch_keys => Some(batch_keys),
                Some(_) => {
                    return Err(AttemptError {
                        code: ErrorCode::KeyMismatch.to_string(),
                        message: String::from("keyColumns must equal the declared primary key"),
                        key_columns: Some(batch_keys),
                    })
                }
                None => {
                    return Err(AttemptError {
                        code: ErrorCode::InvalidRequest.to_string(),
                        message: String::from(
                            "keyColumns is required when a workspace file or query result is compared",
                        ),
                        key_columns: None,
                    })
                }
            }
        }
        (None, None) => match explicit {
            Some(explicit) => Some(explicit),
            None => {
                return Err(AttemptError::new(
                    ErrorCode::InvalidRequest,
                    "keyColumns is required for workspace files and query results",
                ))
            }
        },
    };

    declared.ok_or_else(|| AttemptError::new(ErrorCode::KeyMismatch, "key columns are unresolved"))
}

fn run_worker(request: &WorkerDiffRequest) -> Result<WorkerDiffResponse, WorkerError> {
    let binary = worker_binary().ok_or_else(|| WorkerError {
        code: ErrorCode::Internal.to_string(),
        message: String::from("query worker binary not found; set LEDGER_QUERY_BIN"),
    })?;
    let mut child = Command::new(binary)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| WorkerError {
            code: ErrorCode::Internal.to_string(),
            message: format!("failed to start query worker: {error}"),
        })?;

    let payload = serde_json::to_vec(&WorkerRequest::Diff(request.clone())).map_err(|error| {
        WorkerError {
            code: ErrorCode::Internal.to_string(),
            message: error.to_string(),
        }
    })?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(&payload).map_err(|error| WorkerError {
            code: ErrorCode::Internal.to_string(),
            message: error.to_string(),
        })?;
    }
    let output = child.wait_with_output().map_err(|error| WorkerError {
        code: ErrorCode::Internal.to_string(),
        message: error.to_string(),
    })?;
    let envelope: WorkerEnvelope =
        serde_json::from_slice(&output.stdout).map_err(|error| WorkerError {
            code: ErrorCode::Internal.to_string(),
            message: format!("invalid query worker response: {error}"),
        })?;
    match envelope {
        WorkerEnvelope::Succeeded(response) => Ok(response),
        WorkerEnvelope::Failed(error) => Err(error),
    }
}

fn worker_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("LEDGER_QUERY_BIN") {
        return Some(PathBuf::from(path));
    }
    let name = format!("ledger-query{}", std::env::consts::EXE_SUFFIX);
    let current = std::env::current_exe().ok()?;
    let directory = current.parent()?;
    for candidate in [directory.join(&name), directory.parent()?.join(&name)] {
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}
