//! Control-plane orchestration of read-only local SQL queries.
//!
//! Inputs are resolved and verified before the query worker starts. Results are
//! staged, read back and committed together with their authoritative manifest.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use ledger_batch::read_table;
use ledger_core::{schema_hash, Initiator, QueryInput, QueryRecord, QueryStatus};
use ledger_query_protocol::{WorkerQueryInput, WorkerQueryRequest, WorkerQueryResponse};

use super::query_worker;
use crate::dataset;
use crate::error::{data_error, ErrorCode, ToolError};
use crate::store;

pub(crate) const DEFAULT_MAX_ROWS: u64 = 10_000;
const HARD_MAX_ROWS: u64 = 50_000;

pub struct QueryParams {
    pub sql: String,
    pub inputs: Vec<QueryInput>,
    pub max_rows: u64,
    pub initiator: Initiator,
}

struct AttemptError {
    code: String,
    message: String,
}

impl AttemptError {
    fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }

    fn from_tool(error: ToolError) -> Self {
        Self {
            code: error.error_code().to_string(),
            message: error.to_string(),
        }
    }

    fn from_worker(error: ledger_query_protocol::WorkerError) -> Self {
        Self {
            code: error.code.to_string(),
            message: error.message,
        }
    }
}

/// One query attempt: the record is authoritative, the message is for the
/// caller and is never persisted.
pub struct QueryOutcome {
    pub record: QueryRecord,
    pub message: Option<String>,
}

/// Runs one local query and always leaves a `QueryRecord`, succeeded or failed.
pub fn query(workspace: &Path, params: QueryParams) -> Result<QueryOutcome, ToolError> {
    let query_id = dataset::new_record_id();
    let started_at = store::now();
    let max_rows = params.max_rows.clamp(1, HARD_MAX_ROWS);
    let staging = dataset::query_staging_dir(workspace, &query_id)?;
    store::ensure_dir(&staging)?;

    match attempt(
        workspace,
        &params,
        &query_id,
        &staging,
        &started_at,
        max_rows,
    ) {
        Ok(record) => Ok(QueryOutcome {
            record,
            message: None,
        }),
        Err(error) => {
            // A failed attempt never exposes a result or any worker scratch
            // files. Recreate staging so its committed manifest stands alone.
            if staging.exists() {
                fs::remove_dir_all(&staging)?;
            }
            store::ensure_dir(&staging)?;
            let record = QueryRecord {
                query_id: query_id.clone(),
                sql: params.sql.clone(),
                inputs: params.inputs.clone(),
                max_rows,
                status: QueryStatus::Failed,
                schema: None,
                row_count: None,
                bytes: None,
                result_ref: None,
                result_hash: None,
                error_code: Some(error.code),
                initiated_by: params.initiator.clone(),
                started_at,
                finished_at: store::now(),
            };
            dataset::write_query_manifest(&staging, &record)?;
            let target = dataset::query_dir(workspace, &query_id)?;
            dataset::commit_staging(&staging, &target)?;
            Ok(QueryOutcome {
                record,
                message: Some(error.message),
            })
        }
    }
}

fn attempt(
    workspace: &Path,
    params: &QueryParams,
    query_id: &str,
    staging: &Path,
    started_at: &str,
    max_rows: u64,
) -> Result<QueryRecord, AttemptError> {
    let inputs = resolve_inputs(workspace, &params.inputs)?;
    let result_path = staging.join(dataset::RESULT_FILE);
    let request = WorkerQueryRequest {
        sql: params.sql.clone(),
        inputs,
        result_path: result_path.display().to_string(),
        max_rows,
    };
    let response = query_worker::query(&request).map_err(AttemptError::from_worker)?;
    verify_result(staging, &result_path, &response).map_err(AttemptError::from_tool)?;

    let record = QueryRecord {
        query_id: query_id.to_string(),
        sql: params.sql.clone(),
        inputs: params.inputs.clone(),
        max_rows,
        status: QueryStatus::Succeeded,
        schema: Some(response.schema),
        row_count: Some(response.row_count),
        bytes: Some(response.bytes),
        result_ref: Some(dataset::RESULT_FILE.to_string()),
        result_hash: Some(response.result_hash),
        error_code: None,
        initiated_by: params.initiator.clone(),
        started_at: started_at.to_string(),
        finished_at: store::now(),
    };
    dataset::write_query_manifest(staging, &record).map_err(AttemptError::from_tool)?;
    let target = dataset::query_dir(workspace, query_id).map_err(AttemptError::from_tool)?;
    dataset::commit_staging(staging, &target).map_err(AttemptError::from_tool)?;
    // Retention is best effort and must not fail a query that already
    // committed.
    let _ = dataset::prune_queries(workspace);
    Ok(record)
}

fn resolve_inputs(
    workspace: &Path,
    inputs: &[QueryInput],
) -> Result<Vec<WorkerQueryInput>, AttemptError> {
    let mut aliases = HashSet::new();
    inputs
        .iter()
        .map(|input| {
            validate_alias(&input.alias)?;
            if !aliases.insert(input.alias.to_ascii_lowercase()) {
                return Err(AttemptError::new(
                    ErrorCode::InvalidRequest,
                    format!("duplicate input alias `{}`", input.alias),
                ));
            }
            let path = dataset::resolve_table_ref(workspace, &input.table)
                .map_err(AttemptError::from_tool)?;
            Ok(WorkerQueryInput {
                alias: input.alias.clone(),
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
) -> Result<(), ToolError> {
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        if entry.file_name() != dataset::RESULT_FILE {
            return Err(data_error(
                ErrorCode::Internal,
                format!(
                    "query worker left an unexpected staging entry `{}`",
                    entry.file_name().to_string_lossy()
                ),
            ));
        }
    }
    if !result_path.is_file() {
        return Err(data_error(
            ErrorCode::Internal,
            "query worker reported success without a result file",
        ));
    }

    let (schema, rows) = read_table(result_path)?;
    schema_hash(&schema).map_err(|error| {
        data_error(
            ErrorCode::SchemaMismatch,
            format!("query result schema is invalid: {error}"),
        )
    })?;
    if schema != response.schema {
        return Err(data_error(
            ErrorCode::SchemaMismatch,
            "query result schema does not match the worker response",
        ));
    }
    if rows.len() as u64 != response.row_count {
        return Err(data_error(
            ErrorCode::Internal,
            "query result row count does not match the worker response",
        ));
    }
    if fs::metadata(result_path)?.len() != response.bytes {
        return Err(data_error(
            ErrorCode::Internal,
            "query result size does not match the worker response",
        ));
    }
    if store::hash_file(result_path)? != response.result_hash {
        return Err(data_error(
            ErrorCode::Internal,
            "query result hash does not match the worker response",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_core::TableRef;

    #[test]
    fn an_invalid_input_commits_a_failed_record_without_a_result() {
        let directory = tempfile::tempdir().expect("temp");
        let outcome = query(
            directory.path(),
            QueryParams {
                sql: String::from("SELECT * FROM input"),
                inputs: vec![QueryInput {
                    alias: String::from("not valid"),
                    table: TableRef::WorkspaceFile {
                        path: String::from("missing.csv"),
                        sha256: String::from("00"),
                    },
                }],
                max_rows: 0,
                initiator: Initiator::Manual,
            },
        )
        .expect("failed attempt");

        assert_eq!(outcome.record.status, QueryStatus::Failed);
        assert_eq!(outcome.record.max_rows, 1);
        assert_eq!(
            outcome.record.error_code.as_deref(),
            Some(ErrorCode::InvalidRequest.as_str())
        );
        assert!(outcome.message.is_some());
        assert!(outcome.record.result_hash.is_none());
        let target = dataset::query_dir(directory.path(), &outcome.record.query_id).expect("dir");
        assert!(target.join(dataset::MANIFEST_FILE).is_file());
        assert!(!target.join(dataset::RESULT_FILE).exists());
        assert_eq!(fs::read_dir(&target).expect("entries").count(), 1);

        let stored = dataset::read_query_manifest(&target).expect("manifest");
        assert_eq!(stored.status, QueryStatus::Failed);
        let json = serde_json::to_value(stored).expect("json");
        let object = json.as_object().expect("object");
        assert!(!object.contains_key("schema"));
        assert!(!object.contains_key("resultRef"));
        assert!(!object.contains_key("resultHash"));
    }
}
