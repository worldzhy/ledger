//! Validation of task-declared analysis flows and their inputs.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;

use ledger_types::{
    AnalysisInput, AnalysisStatus, RecordRef, DataSetRef, TaskAnalysisSpec,
};

use super::AnalysisFailure;
use crate::error::ErrorCode;
use crate::store;

/// Minimal facts needed from a completed run to register its analysis result.
pub struct RunContext<'a> {
    pub id: &'a str,
    pub started_at: &'a str,
    pub finished_at: &'a str,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// Previous analysis this run retries, when the caller asked for a retry.
    pub retry_of: Option<RecordRef>,
}

/// Parameter values a run uses: each declared parameter's default.
pub fn params_from_spec(spec: &TaskAnalysisSpec) -> BTreeMap<String, String> {
    spec.params
        .iter()
        .filter_map(|param| {
            param
                .default
                .as_ref()
                .map(|value| (param.name.clone(), value.clone()))
        })
        .collect()
}

/// Validates a task-declared analysis flow before it is saved: every path must
/// stay inside the project_dir, and a flow must name a result file.
pub fn validate_spec(project_dir: &Path, spec: &TaskAnalysisSpec) -> Result<(), String> {
    if spec.name.trim().is_empty() {
        return Err(String::from("analysis flow name must not be empty"));
    }
    if spec.result_path.trim().is_empty() {
        return Err(String::from("analysis result path must not be empty"));
    }
    for path in std::iter::once(&spec.result_path)
        .chain(spec.evidence_path.iter())
        .chain(spec.inputs_path.iter())
        .chain(spec.implementation_paths.iter())
    {
        store::resolve_within(project_dir, path).map_err(|error| error.to_string())?;
    }
    let mut names = HashSet::new();
    for param in &spec.params {
        let name = param.name.trim();
        if name.is_empty() {
            return Err(String::from("parameter names must not be empty"));
        }
        if !names.insert(name) {
            return Err(format!("duplicate parameter `{name}`"));
        }
    }
    Ok(())
}

/// Validates that every declared input resolves to the artifact it names.
/// Violations are reported together; the first one's code names the failure.
pub(super) fn validate_inputs(
    project_dir: &Path,
    inputs: &[AnalysisInput],
) -> Result<(), AnalysisFailure> {
    let mut failures = Vec::new();
    for input in inputs {
        if let Err(failure) = validate_input(project_dir, input) {
            failures.push(failure);
        }
    }
    let mut failures = failures.into_iter();
    let first = match failures.next() {
        Some(first) => first,
        None => return Ok(()),
    };
    let mut message = first.message.clone();
    for failure in failures {
        message.push_str("; ");
        message.push_str(&failure.message);
    }
    Err(AnalysisFailure {
        code: first.code,
        message,
    })
}

fn validate_input(project_dir: &Path, input: &AnalysisInput) -> Result<(), AnalysisFailure> {
    match input {
        AnalysisInput::Table { table } => validate_table(project_dir, table),
        AnalysisInput::AnalysisResult {
            analysis_id,
            semantic_hash,
        } => validate_analysis_input(project_dir, analysis_id, semantic_hash),
    }
}

fn validate_table(project_dir: &Path, table: &DataSetRef) -> Result<(), AnalysisFailure> {
    match table {
        DataSetRef::ProjectFile { path, sha256 } => {
            let resolved = store::resolve_within(project_dir, path).map_err(|error| {
                AnalysisFailure::new(
                    ErrorCode::InvalidRequest,
                    format!("project_dir file {path}: {error}"),
                )
            })?;
            if !resolved.is_file() {
                return Err(AnalysisFailure::new(
                    ErrorCode::ResourceNotFound,
                    format!("project_dir file not found: {path}"),
                ));
            }
            let actual = store::hash_file(&resolved).map_err(|error| {
                AnalysisFailure::new(
                    ErrorCode::Internal,
                    format!("project_dir file {path}: {error}"),
                )
            })?;
            if actual != *sha256 {
                return Err(AnalysisFailure::new(
                    ErrorCode::InputChanged,
                    format!("project_dir file hash mismatch: {path}"),
                ));
            }
            Ok(())
        }
        DataSetRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => {
            // ADR-029: check existence via ledger.db.
            let extraction_id_owned = extraction_id.to_string();
            let exists = ledger_db::run_sync(project_dir, move |pool| {
                let extraction_id = extraction_id_owned.clone();
                Box::pin(async move {
                    let row = ledger_db::get_extraction(&pool, &extraction_id)
                        .await
                        .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
                    Ok(row.is_some())
                })
            })
            .map_err(|e| {
                AnalysisFailure::new(ErrorCode::Internal, format!("ledger.db: {e}"))
            })?;
            if !exists {
                return Err(AnalysisFailure::new(
                    ErrorCode::ResourceNotFound,
                    format!(
                        "extraction batch not found: {connection_id}/{resource}/{extraction_id}"
                    ),
                ));
            }
            Ok(())
        }
        DataSetRef::QueryResult { query_id, sha256 } => {
            // ADR-029: read query record from ledger.db.
            let query_id_owned = query_id.to_string();
            let row = ledger_db::run_sync(project_dir, move |pool| {
                let query_id = query_id_owned.clone();
                Box::pin(async move {
                    ledger_db::get_query_run(&pool, &query_id)
                        .await
                        .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                        .ok_or_else(|| ledger_db::DbError::Other("not found".to_string()))
                })
            })
            .map_err(|e| {
                AnalysisFailure::new(ErrorCode::Internal, format!("ledger.db: {e}"))
            })?;
            if row.result_hash.as_deref() != Some(sha256) {
                return Err(AnalysisFailure::new(
                    ErrorCode::InputChanged,
                    format!("query result hash mismatch: {query_id}"),
                ));
            }
            Ok(())
        }
        DataSetRef::Backup { backup_id, sha256 } => {
            // ADR-032: a backup input must still exist and its blob must match.
            let backup_id_owned = backup_id.to_string();
            let row = ledger_db::run_sync(project_dir, move |pool| {
                let backup_id = backup_id_owned.clone();
                Box::pin(async move {
                    ledger_db::get_backup(&pool, &backup_id)
                        .await
                        .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                        .ok_or_else(|| ledger_db::DbError::Other("not found".to_string()))
                })
            })
            .map_err(|e| {
                AnalysisFailure::new(ErrorCode::Internal, format!("ledger.db: {e}"))
            })?;
            if row.parquet_hash != *sha256 {
                return Err(AnalysisFailure::new(
                    ErrorCode::InputChanged,
                    format!("backup hash mismatch: {backup_id}"),
                ));
            }
            Ok(())
        }
    }
}

/// A prior analysis result must still be the successful record with the
/// semantic hash the consumer fixed (ADR-016 decision six).
fn validate_analysis_input(
    project_dir: &Path,
    analysis_id: &str,
    expected: &str,
) -> Result<(), AnalysisFailure> {
    store::validate_id(analysis_id)
        .map_err(|error| AnalysisFailure::new(ErrorCode::InvalidRequest, error.to_string()))?;
    let record = match super::load_blocking(project_dir, analysis_id) {
        Ok(record) => record,
        Err(error) => {
            let message = error.to_string();
            if message.contains("not found") {
                return Err(AnalysisFailure::new(
                    ErrorCode::ResourceNotFound,
                    format!("analysis result not found: {analysis_id}"),
                ));
            }
            return Err(AnalysisFailure::new(
                ErrorCode::Internal,
                format!("analysis result {analysis_id}: {error}"),
            ));
        }
    };
    if record.status != AnalysisStatus::Succeeded {
        return Err(AnalysisFailure::new(
            ErrorCode::InputChanged,
            format!("analysis result {analysis_id} did not succeed"),
        ));
    }
    if record.semantic_hash.as_deref() != Some(expected) {
        return Err(AnalysisFailure::new(
            ErrorCode::InputChanged,
            format!("analysis result hash mismatch: {analysis_id}"),
        ));
    }
    Ok(())
}
