//! Control-plane orchestration of ad-hoc SQL and Python transforms.
//!
//! An ad-hoc pass is the T stage without a declared DAG node, so its authority
//! record is a [`TransformRecord`] of kind [`TransformKind::Adhoc`]. Inputs are
//! resolved and verified before execution; the result is staged, read back and
//! registered together with its authoritative record.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use ledger_parquet_io::read_table;
use ledger_tabular_protocol::{WorkerQueryInput, WorkerQueryRequest, WorkerQueryResponse};
use ledger_types::{
    schema_hash, DatasetRef, Initiator, ResourceLimits, ScriptLanguage, TransformInput,
    TransformKind, TransformRecord, TransformScript, TransformStatus,
};

use super::failure::AttemptFailure as AttemptError;
use crate::error::{workspace_error, ErrorCode, WorkspaceError};
use crate::store;
use crate::transform_runner::{
    container_input_path, TransformRunOutcome, TransformRunRequest, TransformRunner,
};
use ledger_parquet_catalog as catalog;

pub(crate) const DEFAULT_MAX_ROWS: u64 = 10_000;
const HARD_MAX_ROWS: u64 = 50_000;

pub struct QueryParams {
    pub script: TransformScript,
    pub source: String,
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

/// Runs one ad-hoc transform and always leaves a record, succeeded or failed.
pub async fn execute(
    project_dir: &Path,
    runner: &dyn TransformRunner,
    params: QueryParams,
) -> Result<QueryOutcome, WorkspaceError> {
    let transform_id = catalog::new_record_id();
    let started_at = store::now();
    let max_rows = params.max_rows.clamp(1, HARD_MAX_ROWS);
    let staging = catalog::query_staging_dir(project_dir, &transform_id)?;
    store::ensure_dir(&staging)?;

    let (record, result_source) = match attempt(
        project_dir,
        runner,
        &params,
        &transform_id,
        &staging,
        &started_at,
        max_rows,
    )
    .await
    {
        Ok(record) => {
            let result_path = staging.join(catalog::RESULT_FILE);
            (record, Some(result_path))
        }
        Err(error) => {
            // A failed attempt never exposes a result or any worker scratch
            // files.
            if staging.exists() {
                fs::remove_dir_all(&staging)?;
            }
            let record = TransformRecord {
                transform_id: transform_id.clone(),
                kind: TransformKind::Adhoc,
                node_id: None,
                parent_run_id: None,
                name: params.script.name.clone(),
                implementation: params.source.clone(),
                script_hash: params.script.script_hash.clone(),
                requires_review: false,
                reviewable_columns: Vec::new(),
                inputs: params.inputs.clone(),
                schema: None,
                row_count: None,
                bytes: None,
                result_hash: None,
                semantic_hash: None,
                evidence_hash: None,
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

async fn attempt(
    project_dir: &Path,
    runner: &dyn TransformRunner,
    params: &QueryParams,
    transform_id: &str,
    staging: &Path,
    started_at: &str,
    max_rows: u64,
) -> Result<TransformRecord, AttemptError> {
    let actual_hash = store::sha256_hex(params.source.as_bytes());
    if actual_hash != params.script.script_hash {
        return Err(AttemptError::new(
            ErrorCode::InvalidRequest,
            format!(
                "transform source SHA-256 `{actual_hash}` does not match script hash `{}`",
                params.script.script_hash
            ),
        ));
    }

    let inputs = resolve_inputs(project_dir, &params.inputs)?;
    let result_path = staging.join(catalog::RESULT_FILE);
    let response = match params.script.language {
        ScriptLanguage::Sql => {
            let request = WorkerQueryRequest {
                sql: params.source.clone(),
                inputs,
                result_path: result_path.display().to_string(),
                max_rows,
            };
            let response =
                ledger_tabular_client::query(&request).map_err(AttemptError::from_worker)?;
            verify_sql_staging(staging).map_err(AttemptError::from_error)?;
            response
        }
        ScriptLanguage::Python => {
            execute_python(runner, params, &inputs, staging, &result_path, max_rows).await?
        }
    };
    verify_result(&result_path, &response).map_err(AttemptError::from_error)?;

    Ok(TransformRecord {
        transform_id: transform_id.to_string(),
        kind: TransformKind::Adhoc,
        node_id: None,
        parent_run_id: None,
        name: params.script.name.clone(),
        implementation: params.source.clone(),
        script_hash: params.script.script_hash.clone(),
        requires_review: false,
        reviewable_columns: Vec::new(),
        inputs: params.inputs.clone(),
        schema: Some(response.schema),
        row_count: Some(response.row_count),
        bytes: Some(response.bytes),
        result_hash: Some(response.result_hash),
        semantic_hash: None,
        evidence_hash: None,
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

async fn execute_python(
    runner: &dyn TransformRunner,
    params: &QueryParams,
    inputs: &[WorkerQueryInput],
    staging: &Path,
    result_path: &Path,
    max_rows: u64,
) -> Result<WorkerQueryResponse, AttemptError> {
    let input_paths: Vec<PathBuf> = inputs
        .iter()
        .map(|input| PathBuf::from(&input.path))
        .collect();
    let container_inputs: Vec<String> = input_paths
        .iter()
        .enumerate()
        .map(|(index, path)| container_input_path(index, path))
        .collect();
    let input_ids = params
        .inputs
        .iter()
        .map(|input| match &input.table {
            DatasetRef::ImportedFile {
                imported_file_id, ..
            } => Some(imported_file_id.clone()),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .unwrap_or_default();

    for container_path in &container_inputs {
        let relative = container_path
            .strip_prefix("/work/")
            .expect("container inputs live under /work");
        if let Some(parent) = Path::new(relative).parent() {
            fs::create_dir_all(staging.join(parent)).map_err(|error| {
                AttemptError::new(
                    ErrorCode::Internal,
                    format!("prepare Python query input mount: {error}"),
                )
            })?;
        }
    }
    write_work_file(&staging.join("script.py"), params.source.as_bytes())?;
    let manifest = serde_json::json!({
        "kind": "python",
        "script_file": "/work/script.py",
        "inputs": container_inputs,
        "input_ids": input_ids,
        "output": format!("/work/{}", catalog::RESULT_FILE),
    });
    write_work_file(
        &staging.join("manifest.json"),
        manifest.to_string().as_bytes(),
    )?;

    let outcome = runner
        .run(TransformRunRequest {
            input_paths,
            work_dir: staging.to_path_buf(),
            output_path: result_path.to_path_buf(),
            kind: crate::transform_runner::TransformKind::Python {
                script: params.source.clone(),
            },
            limits: query_resource_limits(),
        })
        .await
        .map_err(|error| AttemptError::new(ErrorCode::InvalidRequest, error.message))?;
    verify_python_outcome(outcome)?;

    let (schema, mut rows) = read_table(result_path)
        .map_err(WorkspaceError::from)
        .map_err(AttemptError::from_error)?;
    validate_schema(&schema).map_err(AttemptError::from_error)?;
    if rows.len() as u64 > max_rows {
        rows.truncate(max_rows as usize);
        crate::transform::RegisterTransform::write_table(result_path, &schema, &rows).map_err(
            |error| {
                AttemptError::new(
                    ErrorCode::Internal,
                    format!("rewrite truncated Python query result: {error}"),
                )
            },
        )?;
    }

    Ok(WorkerQueryResponse {
        schema,
        row_count: rows.len() as u64,
        bytes: fs::metadata(result_path)
            .map_err(WorkspaceError::from)
            .map_err(AttemptError::from_error)?
            .len(),
        result_hash: store::hash_file(result_path)
            .map_err(WorkspaceError::from)
            .map_err(AttemptError::from_error)?,
    })
}

fn write_work_file(path: &Path, contents: &[u8]) -> Result<(), AttemptError> {
    fs::write(path, contents).map_err(|error| {
        AttemptError::new(
            ErrorCode::Internal,
            format!("write Python query file `{}`: {error}", path.display()),
        )
    })
}

fn verify_python_outcome(outcome: TransformRunOutcome) -> Result<(), AttemptError> {
    if outcome.timed_out || outcome.exit_code != Some(0) {
        let code = if outcome.timed_out {
            ErrorCode::Timeout
        } else {
            ErrorCode::InvalidRequest
        };
        return Err(AttemptError::new(
            code,
            format!(
                "Python query failed: exit={:?} timed_out={} {}",
                outcome.exit_code, outcome.timed_out, outcome.stderr_tail
            ),
        ));
    }
    Ok(())
}

/// Resource ceiling matching declared transform execution.
fn query_resource_limits() -> ResourceLimits {
    ResourceLimits {
        memory_bytes: 512 * 1024 * 1024,
        cpu_count: 2,
        time_limit_seconds: 300,
    }
}

fn resolve_inputs(
    project_dir: &Path,
    inputs: &[TransformInput],
) -> Result<Vec<WorkerQueryInput>, AttemptError> {
    let mut aliases = HashSet::new();
    inputs
        .iter()
        .map(|input| {
            let alias = input.alias.as_deref().ok_or_else(|| {
                AttemptError::new(
                    ErrorCode::InvalidRequest,
                    String::from("ad-hoc inputs require an alias"),
                )
            })?;
            validate_alias(alias)?;
            if !aliases.insert(alias.to_ascii_lowercase()) {
                return Err(AttemptError::new(
                    ErrorCode::InvalidRequest,
                    format!("duplicate input alias `{alias}`"),
                ));
            }
            let path = catalog::resolve_dataset_ref(project_dir, &input.table)?;
            Ok(WorkerQueryInput {
                alias: alias.to_string(),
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

fn verify_sql_staging(staging: &Path) -> Result<(), WorkspaceError> {
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        if entry.file_name() != catalog::RESULT_FILE {
            return Err(workspace_error(
                ErrorCode::Internal,
                format!(
                    "query worker left an unexpected staging entry `{}`",
                    entry.file_name().to_string_lossy()
                ),
            ));
        }
    }
    Ok(())
}

fn validate_schema(schema: &[ledger_types::ColumnSchema]) -> Result<(), WorkspaceError> {
    schema_hash(schema).map_err(|error| {
        workspace_error(
            ErrorCode::SchemaMismatch,
            format!("query result schema is invalid: {error}"),
        )
    })?;
    Ok(())
}

fn verify_result(result_path: &Path, response: &WorkerQueryResponse) -> Result<(), WorkspaceError> {
    if !result_path.is_file() {
        return Err(workspace_error(
            ErrorCode::Internal,
            "query worker reported success without a result file",
        ));
    }

    let (schema, rows) = read_table(result_path)?;
    validate_schema(&schema)?;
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
    use crate::transform_runner::{TransformRunError, TransformRunOutcome};
    use ledger_types::{ColumnSchema, LogicalType, ScalarValue};

    struct UnusedRunner;

    #[async_trait::async_trait]
    impl TransformRunner for UnusedRunner {
        async fn run(
            &self,
            _request: TransformRunRequest,
        ) -> Result<TransformRunOutcome, TransformRunError> {
            panic!("SQL queries do not use the transform runner")
        }
    }

    struct PythonRunner;

    #[async_trait::async_trait]
    impl TransformRunner for PythonRunner {
        async fn run(
            &self,
            request: TransformRunRequest,
        ) -> Result<TransformRunOutcome, TransformRunError> {
            assert_eq!(request.output_path, request.work_dir.join("result.parquet"));
            assert_eq!(
                std::fs::read_to_string(request.work_dir.join("script.py")).expect("script"),
                "print('query')"
            );
            let manifest: serde_json::Value = serde_json::from_str(
                &std::fs::read_to_string(request.work_dir.join("manifest.json")).expect("manifest"),
            )
            .expect("manifest JSON");
            assert_eq!(manifest["kind"], "python");
            assert_eq!(manifest["script_file"], "/work/script.py");
            assert_eq!(manifest["output"], "/work/result.parquet");

            let schema = vec![ColumnSchema {
                name: String::from("id"),
                logical_type: LogicalType::Int64,
                nullable: false,
            }];
            let rows = (1..=3)
                .map(|id| vec![Some(ScalarValue::Int64(id))])
                .collect::<Vec<_>>();
            crate::transform::RegisterTransform::write_table(&request.output_path, &schema, &rows)
                .map_err(TransformRunError::new)?;
            Ok(TransformRunOutcome {
                exit_code: Some(0),
                timed_out: false,
                stderr_tail: String::new(),
            })
        }
    }

    fn script(source: &str, language: ScriptLanguage) -> TransformScript {
        TransformScript {
            script_id: String::from("script-1"),
            name: String::from("named-query"),
            language,
            script_hash: store::sha256_hex(source.as_bytes()),
            created_at: String::from("2026-01-01T00:00:00Z"),
        }
    }

    #[tokio::test]
    async fn an_invalid_alias_commits_a_failed_record_without_a_result() {
        let directory = tempfile::tempdir().expect("temp");
        let source = String::from("SELECT * FROM input");
        let outcome = execute(
            directory.path(),
            &UnusedRunner,
            QueryParams {
                script: script(&source, ScriptLanguage::Sql),
                source,
                inputs: vec![TransformInput {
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
        .await
        .expect("failed attempt");

        assert_eq!(outcome.record.kind, TransformKind::Adhoc);
        assert_eq!(outcome.record.name, "named-query");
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
        assert!(stored.result_hash.is_none());
    }

    #[tokio::test]
    async fn python_results_are_host_verified_truncated_and_registered() {
        let directory = tempfile::tempdir().expect("temp");
        let source = String::from("print('query')");
        let outcome = execute(
            directory.path(),
            &PythonRunner,
            QueryParams {
                script: script(&source, ScriptLanguage::Python),
                source: source.clone(),
                inputs: Vec::new(),
                max_rows: 2,
                initiator: Initiator::Manual,
            },
        )
        .await
        .expect("Python query");

        assert_eq!(outcome.record.status, TransformStatus::Succeeded);
        assert_eq!(outcome.record.name, "named-query");
        assert_eq!(outcome.record.implementation, source);
        assert_eq!(outcome.record.row_count, Some(2));
        let result =
            catalog::resolve_transform_result(directory.path(), &outcome.record.transform_id)
                .expect("registered result");
        let (_, rows) = read_table(&result).expect("read registered result");
        assert_eq!(rows.len(), 2);
        let staging = catalog::query_staging_dir(directory.path(), &outcome.record.transform_id)
            .expect("staging path");
        assert!(!staging.exists());
    }
}
