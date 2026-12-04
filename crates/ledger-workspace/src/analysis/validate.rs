//! Validation of transform inputs.

use std::path::Path;

use ledger_types::{AnalysisInput, AnalysisStatus, DatasetRef};

use super::AnalysisFailure;
use crate::error::ErrorCode;
use crate::store;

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

fn validate_table(project_dir: &Path, table: &DatasetRef) -> Result<(), AnalysisFailure> {
    match table {
        DatasetRef::ProjectFile { path, sha256 } => {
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
        DatasetRef::ExtractionBatch {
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
            .map_err(|e| AnalysisFailure::new(ErrorCode::Internal, format!("ledger.db: {e}")))?;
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
        DatasetRef::QueryResult { query_id, sha256 } => {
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
            .map_err(|e| AnalysisFailure::new(ErrorCode::Internal, format!("ledger.db: {e}")))?;
            if row.result_hash.as_deref() != Some(sha256) {
                return Err(AnalysisFailure::new(
                    ErrorCode::InputChanged,
                    format!("query result hash mismatch: {query_id}"),
                ));
            }
            Ok(())
        }
        DatasetRef::TransformResult {
            transform_id,
            semantic_hash,
        } => {
            // ADR-038: an upstream transform product is fixed by its semantic
            // identity and must still be a succeeded record.
            let record = match super::load_blocking(project_dir, transform_id) {
                Ok(record) => record,
                Err(error) => {
                    let message = error.to_string();
                    if message.contains("not found") {
                        return Err(AnalysisFailure::new(
                            ErrorCode::ResourceNotFound,
                            format!("transform result not found: {transform_id}"),
                        ));
                    }
                    return Err(AnalysisFailure::new(
                        ErrorCode::Internal,
                        format!("transform result {transform_id}: {error}"),
                    ));
                }
            };
            if record.status != AnalysisStatus::Succeeded {
                return Err(AnalysisFailure::new(
                    ErrorCode::InputChanged,
                    format!("transform result {transform_id} did not succeed"),
                ));
            }
            if record.semantic_hash.as_deref() != Some(semantic_hash.as_str()) {
                return Err(AnalysisFailure::new(
                    ErrorCode::InputChanged,
                    format!("transform result hash mismatch: {transform_id}"),
                ));
            }
            Ok(())
        }
        DatasetRef::Backup { backup_id, sha256 } => {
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
            .map_err(|e| AnalysisFailure::new(ErrorCode::Internal, format!("ledger.db: {e}")))?;
            if row.file_hash != *sha256 {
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
