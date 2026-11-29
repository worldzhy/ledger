//! Control-plane orchestration of read-only local SQL queries.
//!
//! Inputs are resolved and verified before the query worker starts. Results are
//! staged, read back and committed together with their authoritative manifest.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use ledger_parquet_io::read_table;
use ledger_tabular_protocol::{WorkerQueryInput, WorkerQueryRequest, WorkerQueryResponse};
use ledger_types::{schema_hash, Initiator, QueryInput, QueryRecord, QueryStatus};

use super::failure::AttemptFailure as AttemptError;
use crate::dataset;
use crate::error::{data_error, DataError, ErrorCode};
use crate::store;

pub(crate) const DEFAULT_MAX_ROWS: u64 = 10_000;
const HARD_MAX_ROWS: u64 = 50_000;

pub struct QueryParams {
    pub sql: String,
    pub inputs: Vec<QueryInput>,
    pub max_rows: u64,
    pub initiator: Initiator,
}

/// One query attempt: the record is authoritative, the message is for the
/// caller and is never persisted.
pub struct QueryOutcome {
    pub record: QueryRecord,
    pub message: Option<String>,
}

/// Runs one local query and always leaves a `QueryRecord`, succeeded or failed.
pub fn query(project_dir: &Path, params: QueryParams) -> Result<QueryOutcome, DataError> {
    let query_id = dataset::new_record_id();
    let started_at = store::now();
    let max_rows = params.max_rows.clamp(1, HARD_MAX_ROWS);
    let staging = dataset::query_staging_dir(project_dir, &query_id)?;
    store::ensure_dir(&staging)?;

    match attempt(
        project_dir,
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
            // ADR-029: no manifest.json — the record lives in ledger.db.
            mirror_to_db(project_dir, &record, &staging)?;
            let target = dataset::query_dir(project_dir, &query_id)?;
            dataset::commit_staging(&staging, &target)?;
            Ok(QueryOutcome {
                record,
                message: Some(error.message),
            })
        }
    }
}

fn attempt(
    project_dir: &Path,
    params: &QueryParams,
    query_id: &str,
    staging: &Path,
    started_at: &str,
    max_rows: u64,
) -> Result<QueryRecord, AttemptError> {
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
    // ADR-029: no manifest.json — the record lives in ledger.db.
    // Touch parquet index using the staging path (result.parquet is still
    // there before commit_staging moves it to target).
    mirror_to_db(project_dir, &record, staging).map_err(AttemptError::from_error)?;
    let target = dataset::query_dir(project_dir, query_id)?;
    dataset::commit_staging(staging, &target)?;
    // Retention is best effort and must not fail a query that already
    // committed. The catalog itself checks diff/query/analysis references.
    let _ = dataset::prune_queries(project_dir);
    Ok(record)
}

fn resolve_inputs(
    project_dir: &Path,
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
            let path = dataset::resolve_table_ref(project_dir, &input.table)?;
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

/// ADR-029: mirrors the query record into ledger.db. Source of truth.
/// Failure here is fatal — the registration does not commit without it.
/// `result_dir` is the directory containing `result.parquet` (staging pre-commit).
fn mirror_to_db(project_dir: &Path, record: &QueryRecord, result_dir: &Path) -> Result<(), DataError> {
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
            let row = ledger_db::QueryRunRow {
                query_id: record.query_id.clone(),
                sql: record.sql.clone(),
                inputs: serde_json::to_value(&record.inputs)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                max_rows: record.max_rows as i64,
                status: format!("{:?}", record.status).to_lowercase(),
                schema: record
                    .schema
                    .as_ref()
                    .and_then(|v| serde_json::to_value(v).ok()),
                row_count: record.row_count.map(|n| n as i64),
                bytes: record.bytes.map(|n| n as i64),
                result_ref: record.result_ref.clone(),
                result_hash: record.result_hash.clone(),
                error_code: record
                    .error_code
                    .map(|c| c.as_str().to_string()),
                initiated_by: serde_json::to_value(&record.initiated_by)
                    .map_err(|e| ledger_db::DbError::Serde(e.to_string()))?,
                started_at: record.started_at.clone(),
                finished_at: record.finished_at.clone(),
            };
            ledger_db::insert_query_run(&pool, &row)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            Ok(())
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

fn verify_result(
    staging: &Path,
    result_path: &Path,
    response: &WorkerQueryResponse,
) -> Result<(), DataError> {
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
    use ledger_types::TableRef;

    #[test]
    fn an_invalid_input_commits_a_failed_record_without_a_result() {
        let directory = tempfile::tempdir().expect("temp");
        let outcome = query(
            directory.path(),
            QueryParams {
                sql: String::from("SELECT * FROM input"),
                inputs: vec![QueryInput {
                    alias: String::from("not valid"),
                    table: TableRef::ProjectFile {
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
        assert_eq!(outcome.record.error_code, Some(ErrorCode::InvalidRequest));
        assert!(outcome.message.is_some());
        assert!(outcome.record.result_hash.is_none());
        let target = dataset::query_dir(directory.path(), &outcome.record.query_id).expect("dir");
        // ADR-029: no manifest.json — record lives in ledger.db.
        assert!(!target.join(dataset::RESULT_FILE).exists());
        assert_eq!(fs::read_dir(&target).expect("entries").count(), 0);

        // Read back from DB.
        let query_id = outcome.record.query_id.clone();
        let stored = ledger_db::run_sync(directory.path(), move |pool| {
            let query_id = query_id.clone();
            Box::pin(async move {
                let row = ledger_db::get_query_run(&pool, &query_id)
                    .await
                    .expect("get query run")
                    .expect("query run row exists");
                Ok(row)
            })
        })
        .expect("db query");
        assert_eq!(stored.status, "failed");
        assert!(stored.schema.is_none());
        assert!(stored.result_ref.is_none());
        assert!(stored.result_hash.is_none());
    }
}
