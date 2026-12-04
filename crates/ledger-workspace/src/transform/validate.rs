//! Validation of transform inputs.

use std::path::Path;

use ledger_types::{DatasetRef, TransformInput, TransformStatus};

use super::TransformFailure;
use crate::error::ErrorCode;
use crate::store;

/// Validates that every declared input resolves to the artifact it names.
/// Violations are reported together; the first one's code names the failure.
pub(super) fn validate_inputs(
    project_dir: &Path,
    inputs: &[TransformInput],
) -> Result<(), TransformFailure> {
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
    Err(TransformFailure {
        code: first.code,
        message,
    })
}

fn validate_input(project_dir: &Path, input: &TransformInput) -> Result<(), TransformFailure> {
    match input {
        TransformInput::Table { table, .. } => validate_table(project_dir, table),
        TransformInput::TransformResult {
            transform_id,
            semantic_hash,
        } => validate_transform_input(project_dir, transform_id, semantic_hash),
    }
}

fn validate_table(project_dir: &Path, table: &DatasetRef) -> Result<(), TransformFailure> {
    match table {
        DatasetRef::ProjectFile { path, sha256 } => {
            let resolved = store::resolve_within(project_dir, path).map_err(|error| {
                TransformFailure::new(
                    ErrorCode::InvalidRequest,
                    format!("project_dir file {path}: {error}"),
                )
            })?;
            if !resolved.is_file() {
                return Err(TransformFailure::new(
                    ErrorCode::ResourceNotFound,
                    format!("project_dir file not found: {path}"),
                ));
            }
            let actual = store::hash_file(&resolved).map_err(|error| {
                TransformFailure::new(
                    ErrorCode::Internal,
                    format!("project_dir file {path}: {error}"),
                )
            })?;
            if actual != *sha256 {
                return Err(TransformFailure::new(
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
            .map_err(|e| TransformFailure::new(ErrorCode::Internal, format!("ledger.db: {e}")))?;
            if !exists {
                return Err(TransformFailure::new(
                    ErrorCode::ResourceNotFound,
                    format!(
                        "extraction batch not found: {connection_id}/{resource}/{extraction_id}"
                    ),
                ));
            }
            Ok(())
        }
        DatasetRef::QueryResult { query_id, sha256 } => {
            // An ad-hoc transform result: fixed by the hash it published.
            let record = match super::load_blocking(project_dir, query_id) {
                Ok(record) => record,
                Err(error) => {
                    let message = error.to_string();
                    if message.contains("not found") {
                        return Err(TransformFailure::new(
                            ErrorCode::ResourceNotFound,
                            format!("query result not found: {query_id}"),
                        ));
                    }
                    return Err(TransformFailure::new(
                        ErrorCode::Internal,
                        format!("query result {query_id}: {error}"),
                    ));
                }
            };
            if record.result_hash.as_deref() != Some(sha256) {
                return Err(TransformFailure::new(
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
                        return Err(TransformFailure::new(
                            ErrorCode::ResourceNotFound,
                            format!("transform result not found: {transform_id}"),
                        ));
                    }
                    return Err(TransformFailure::new(
                        ErrorCode::Internal,
                        format!("transform result {transform_id}: {error}"),
                    ));
                }
            };
            if record.status != TransformStatus::Succeeded {
                return Err(TransformFailure::new(
                    ErrorCode::InputChanged,
                    format!("transform result {transform_id} did not succeed"),
                ));
            }
            if record.semantic_hash.as_deref() != Some(semantic_hash.as_str()) {
                return Err(TransformFailure::new(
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
            .map_err(|e| TransformFailure::new(ErrorCode::Internal, format!("ledger.db: {e}")))?;
            if row.file_hash != *sha256 {
                return Err(TransformFailure::new(
                    ErrorCode::InputChanged,
                    format!("backup hash mismatch: {backup_id}"),
                ));
            }
            Ok(())
        }
    }
}

/// A prior transform result must still be the successful record with the
/// semantic hash the consumer fixed (ADR-016 decision six).
fn validate_transform_input(
    project_dir: &Path,
    transform_id: &str,
    expected: &str,
) -> Result<(), TransformFailure> {
    store::validate_id(transform_id)
        .map_err(|error| TransformFailure::new(ErrorCode::InvalidRequest, error.to_string()))?;
    let record = match super::load_blocking(project_dir, transform_id) {
        Ok(record) => record,
        Err(error) => {
            let message = error.to_string();
            if message.contains("not found") {
                return Err(TransformFailure::new(
                    ErrorCode::ResourceNotFound,
                    format!("transform result not found: {transform_id}"),
                ));
            }
            return Err(TransformFailure::new(
                ErrorCode::Internal,
                format!("transform result {transform_id}: {error}"),
            ));
        }
    };
    if record.status != TransformStatus::Succeeded {
        return Err(TransformFailure::new(
            ErrorCode::InputChanged,
            format!("transform result {transform_id} did not succeed"),
        ));
    }
    if record.semantic_hash.as_deref() != Some(expected) {
        return Err(TransformFailure::new(
            ErrorCode::InputChanged,
            format!("transform result hash mismatch: {transform_id}"),
        ));
    }
    Ok(())
}
