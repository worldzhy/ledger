//! Control-plane orchestration of ad-hoc read-only local SQL.
//!
//! An ad-hoc SQL pass is the T stage without a declared DAG node, so its
//! authority record is a [`TransformRecord`] of kind
//! [`TransformKind::Adhoc`]. Inputs are resolved and verified before the query
//! worker starts; the result is staged, read back and registered together with
//! its authoritative record.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use ledger_parquet_io::read_table;
use ledger_tabular_protocol::{WorkerQueryInput, WorkerQueryRequest, WorkerQueryResponse};
use ledger_types::{
    schema_hash, Initiator, TransformInput, TransformKind, TransformRecord, TransformStatus,
    ADHOC_TRANSFORM_NAME,
};

use super::failure::AttemptFailure as AttemptError;
use crate::dataset;
use crate::error::{workspace_error, ErrorCode, WorkspaceError};
use crate::store;

pub(crate) const DEFAULT_MAX_ROWS: u64 = 10_000;
const HARD_MAX_ROWS: u64 = 50_000;

pub struct QueryParams {
    pub sql: String,
    pub inputs: Vec<TransformInput>,
    pub max_rows: u64,
    pub initiator: Initiator,
}

/// One ad-hoc transform attempt: the record is authoritative, the message is
/// for the caller and is never persisted.
pub struct QueryOutcome {
    pub record: TransformRecord,
    pub message: Option<String>,
}

/// Runs one ad-hoc SQL transform and always leaves a record, succeeded or
/// failed.
pub fn query(project_dir: &Path, params: QueryParams) -> Result<QueryOutcome, WorkspaceError> {
    let transform_id = dataset::new_record_id();
    let started_at = store::now();
    let max_rows = params.max_rows.clamp(1, HARD_MAX_ROWS);
    let staging = dataset::query_staging_dir(project_dir, &transform_id)?;
    store::ensure_dir(&staging)?;

    let (record, result_source) = match attempt(
        project_dir,
        &params,
        &transform_id,
        &staging,
        &started_at,
        max_rows,
    ) {
        Ok(record) => {
            let result_path = staging.join(dataset::RESULT_FILE);
            (record, Some(result_path))
        }
        Err(error) => {
            // A failed attempt never exposes a result or any worker scratch
            // files.
            if staging.exists() {
                fs::remove_dir_all(&staging)?;
            }
            store::ensure_dir(&staging)?;
            let record = TransformRecord {
                transform_id: transform_id.clone(),
                kind: TransformKind::Adhoc,
                node_id: None,
                parent_run_id: None,
                name: ADHOC_TRANSFORM_NAME.to_string(),
                implementation: params.sql.clone(),
                script_hash: store::sha256_hex(params.sql.as_bytes()),
                requires_review: false,
                inputs: params.inputs.clone(),
                schema: None,
                row_count: None,
                bytes: None,
                result_ref: None,
                result_hash: None,
                semantic_hash: None,
                evidence_ref: None,
                review_counts: None,
                status: TransformStatus::Failed,
                error_code: Some(error.code),
                initiated_by: params.initiator.clone(),
                retry_of: None,
                max_rows: Some(max_rows),
                started_at,
                finished_at: store::now(),
            };
            let message = error.message;
            let attempt = crate::transform::register_adhoc(project_dir, record, None)?;
            return Ok(QueryOutcome {
                record: attempt.record,
                message: Some(message),
            });
        }
    };

    let attempt = crate::transform::register_adhoc(project_dir, record, result_source.as_deref())?;
    // The worker's scratch directory is no longer needed once the result lives
    // in the transform directory.
    let _ = fs::remove_dir_all(&staging);
    Ok(QueryOutcome {
        record: attempt.record,
        message: attempt.message,
    })
}

fn attempt(
    project_dir: &Path,
    params: &QueryParams,
    transform_id: &str,
    staging: &Path,
    started_at: &str,
    max_rows: u64,
) -> Result<TransformRecord, AttemptError> {
    let inputs = resolve_inputs(project_dir, &params.inputs)?;
    let result_path = staging.join(dataset::RESULT_FILE);
    let request = WorkerQueryRequest {
        sql: params.sql.clone(),
        inputs,
        result_path: result_path.display().to_string(),
        max_rows,
    };
    let response = ledger_tabular_client::query(&request).map_err(AttemptError::from_worker)?;
    verify_result(staging, &result_path, &response).map_err(AttemptError::from_error)?;

    Ok(TransformRecord {
        transform_id: transform_id.to_string(),
        kind: TransformKind::Adhoc,
        node_id: None,
        parent_run_id: None,
        name: ADHOC_TRANSFORM_NAME.to_string(),
        implementation: params.sql.clone(),
        script_hash: store::sha256_hex(params.sql.as_bytes()),
        requires_review: false,
        inputs: params.inputs.clone(),
        schema: Some(response.schema),
        row_count: Some(response.row_count),
        bytes: Some(response.bytes),
        result_ref: None,
        result_hash: Some(response.result_hash),
        semantic_hash: None,
        evidence_ref: None,
        review_counts: None,
        status: TransformStatus::Succeeded,
        error_code: None,
        initiated_by: params.initiator.clone(),
        retry_of: None,
        max_rows: Some(max_rows),
        started_at: started_at.to_string(),
        finished_at: store::now(),
    })
}

fn resolve_inputs(
    project_dir: &Path,
    inputs: &[TransformInput],
) -> Result<Vec<WorkerQueryInput>, AttemptError> {
    let mut aliases = HashSet::new();
    inputs
        .iter()
        .map(|input| {
            let (alias, table) = match input {
                TransformInput::Table {
                    table,
                    alias: Some(alias),
                } => (alias, table),
                TransformInput::Table { alias: None, .. } => {
                    return Err(AttemptError::new(
                        ErrorCode::InvalidRequest,
                        String::from("ad-hoc inputs require an alias"),
                    ));
                }
                TransformInput::TransformResult { .. } => {
                    return Err(AttemptError::new(
                        ErrorCode::InvalidRequest,
                        String::from("ad-hoc inputs must be tables"),
                    ));
                }
            };
            validate_alias(alias)?;
            if !aliases.insert(alias.to_ascii_lowercase()) {
                return Err(AttemptError::new(
                    ErrorCode::InvalidRequest,
                    format!("duplicate input alias `{alias}`"),
                ));
            }
            let path = dataset::resolve_dataset_ref(project_dir, table)?;
            Ok(WorkerQueryInput {
                alias: alias.clone(),
                path: path.display().to_string(),
            })
        })
        .collect()
}

fn validate_alias(alias: &str) -> Result<(), AttemptError> {
    let mut characters = alias.chars();
    let valid_first = characters
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic() || character == '_');
    if !valid_first
        || !characters.all(|character| character.is_ascii_alphanumeric() || character == '_')
    {
        return Err(AttemptError::new(
            ErrorCode::InvalidRequest,
            format!("invalid input alias `{alias}`"),
        ));
    }
    Ok(())
}

fn verify_result(
    staging: &Path,
    result_path: &Path,
    response: &WorkerQueryResponse,
) -> Result<(), WorkspaceError> {
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        if entry.file_name() != dataset::RESULT_FILE {
            return Err(workspace_error(
                ErrorCode::Internal,
                format!(
                    "query worker left an unexpected staging entry `{}`",
                    entry.file_name().to_string_lossy()
                ),
            ));
        }
    }
    if !result_path.is_file() {
        return Err(workspace_error(
            ErrorCode::Internal,
            "query worker reported success without a result file",
        ));
    }

    let (schema, rows) = read_table(result_path)?;
    schema_hash(&schema).map_err(|error| {
        workspace_error(
            ErrorCode::SchemaMismatch,
            format!("query result schema is invalid: {error}"),
        )
    })?;
    if schema != response.schema {
        return Err(workspace_error(
            ErrorCode::SchemaMismatch,
            "query result schema does not match the worker response",
        ));
    }
    if rows.len() as u64 != response.row_count {
        return Err(workspace_error(
            ErrorCode::Internal,
            "query result row count does not match the worker response",
        ));
    }
    if fs::metadata(result_path)?.len() != response.bytes {
        return Err(workspace_error(
            ErrorCode::Internal,
            "query result size does not match the worker response",
        ));
    }
    if store::hash_file(result_path)? != response.result_hash {
        return Err(workspace_error(
            ErrorCode::Internal,
            "query result hash does not match the worker response",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::DatasetRef;

    #[test]
    fn an_invalid_alias_commits_a_failed_record_without_a_result() {
        let directory = tempfile::tempdir().expect("temp");
        let outcome = query(
            directory.path(),
            QueryParams {
                sql: String::from("SELECT * FROM input"),
                inputs: vec![TransformInput::Table {
                    table: DatasetRef::ProjectFile {
                        path: String::from("missing.csv"),
                        sha256: String::from("00"),
                    },
                    alias: Some(String::from("not valid")),
                }],
                max_rows: 0,
                initiator: Initiator::Manual,
            },
        )
        .expect("failed attempt");

        assert_eq!(outcome.record.kind, TransformKind::Adhoc);
        assert_eq!(outcome.record.status, TransformStatus::Failed);
        assert_eq!(outcome.record.max_rows, Some(1));
        assert_eq!(outcome.record.error_code, Some(ErrorCode::InvalidRequest));
        assert!(outcome.message.is_some());
        assert!(outcome.record.result_hash.is_none());

        // The failure is still an authority record: read it back from the DB.
        let transform_id = outcome.record.transform_id.clone();
        let stored = ledger_db::run_sync(directory.path(), move |pool| {
            let transform_id = transform_id.clone();
            Box::pin(async move {
                let row = ledger_db::get_transform_run(&pool, &transform_id)
                    .await
                    .expect("get transform run")
                    .expect("transform run row exists");
                Ok(row)
            })
        })
        .expect("db query");
        assert_eq!(stored.kind, "adhoc");
        assert_eq!(stored.status, "failed");
        assert!(stored.schema.is_none());
        assert!(stored.result_ref.is_none());
        assert!(stored.result_hash.is_none());
    }
}
