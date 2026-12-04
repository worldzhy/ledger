//! Resolves a `DatasetRef` to a concrete file with hash verification, and
//! tracks cross-kind references.

use std::fs;
use std::path::{Component, Path, PathBuf};

use ledger_types::DatasetRef;

use super::paths::parquet_file;
use super::CatalogError;

fn hash_file(path: &Path) -> Result<String, CatalogError> {
    use sha2::{Digest, Sha256};
    let bytes = fs::read(path)?;
    Ok(hex_lower(Sha256::digest(&bytes)))
}

fn hex_lower(digest: impl AsRef<[u8]>) -> String {
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn resolve_within(root: &Path, relative: &str) -> Result<PathBuf, CatalogError> {
    let mut path = root.to_path_buf();
    for component in Path::new(relative).components() {
        match component {
            Component::Normal(name) => path.push(name),
            Component::ParentDir => {
                path.pop();
            }
            Component::CurDir => {}
            _ => return Err(CatalogError::InvalidId(relative.to_string())),
        }
    }
    Ok(path)
}

/// Resolves an input to a concrete file, checking that its content still
/// matches the recorded hash (ADR-013 decision one).
pub fn resolve_dataset_ref(
    project_dir: &Path,
    table: &DatasetRef,
) -> Result<PathBuf, CatalogError> {
    let path = match table {
        DatasetRef::ExtractionBatch {
            connection_id: _,
            resource: _,
            extraction_id,
        } => {
            // ADR-032: the artifact lives at `.ledger/parquet/<hash>.parquet`;
            // ledger.db is the source of truth for which hash.
            let extraction_id_owned = extraction_id.clone();
            let record = ledger_db::run_sync(project_dir, move |pool| {
                let extraction_id = extraction_id_owned.clone();
                Box::pin(async move {
                    let row = ledger_db::get_extraction(&pool, &extraction_id)
                        .await
                        .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                        .ok_or_else(|| ledger_db::DbError::Other("not found".to_string()))?;
                    Ok((row.status, row.file_hash))
                })
            })
            .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;
            if record.0 != "committed" {
                return Err(CatalogError::Conflict(
                    "extraction batch is not committed".to_string(),
                ));
            }
            let file_hash = record.1.as_deref().ok_or_else(|| {
                CatalogError::Conflict("extraction record has no file hash".to_string())
            })?;
            let path = parquet_file(project_dir, file_hash)?;
            if !path.is_file() {
                // R10-06: blob missing on disk — return NotFound instead of a
                // generic Io from hash_file, matching the QueryResult branch.
                return Err(CatalogError::NotFound);
            }
            if hash_file(&path)? != file_hash {
                return Err(CatalogError::InputChanged(
                    "batch file no longer matches its manifest".to_string(),
                ));
            }
            path
        }
        DatasetRef::ProjectFile { path, sha256 } => {
            let relative = Path::new(path);
            if relative.components().any(|component| {
                matches!(
                    component,
                    Component::Normal(name) if name == ".ledger" || name == ".git"
                )
            }) {
                return Err(CatalogError::Conflict(
                    "project_dir file must not live under .ledger or .git".to_string(),
                ));
            }
            let path = resolve_within(project_dir, path)?;
            if !path.is_file() || path.symlink_metadata()?.file_type().is_symlink() {
                return Err(CatalogError::NotFound);
            }
            if hash_file(&path)? != *sha256 {
                return Err(CatalogError::InputChanged(
                    "project_dir file hash does not match".to_string(),
                ));
            }
            path
        }
        DatasetRef::QueryResult { query_id, sha256 } => {
            // ADR-032: artifact lives at `.ledger/parquet/<hash>.parquet`.
            let query_id_owned = query_id.clone();
            let row = ledger_db::run_sync(project_dir, move |pool| {
                let query_id = query_id_owned.clone();
                Box::pin(async move {
                    ledger_db::get_query_run(&pool, &query_id)
                        .await
                        .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                        .ok_or_else(|| ledger_db::DbError::Other("not found".to_string()))
                })
            })
            .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;
            if row.status != "succeeded" {
                return Err(CatalogError::Conflict(
                    "query did not produce a result".to_string(),
                ));
            }
            let result_hash = row.result_hash.as_deref().ok_or_else(|| {
                CatalogError::Conflict("query record has no result hash".to_string())
            })?;
            let path = parquet_file(project_dir, result_hash)?;
            if !path.is_file() {
                return Err(CatalogError::NotFound);
            }
            let actual_hash = hash_file(&path)?;
            if actual_hash != result_hash || actual_hash != *sha256 {
                return Err(CatalogError::InputChanged(
                    "query result no longer matches its manifest or reference".to_string(),
                ));
            }
            path
        }
        DatasetRef::TransformResult {
            transform_id,
            semantic_hash,
        } => {
            // ADR-038 decision one: a transform product is resolved through its
            // authority record; the semantic hash pins the flow version and its
            // inputs, the recorded result hash pins the file content.
            let record = super::transform::load_transform(project_dir, transform_id)?;
            if record.status != ledger_types::TransformStatus::Succeeded {
                return Err(CatalogError::Conflict(
                    "transform did not produce a result".to_string(),
                ));
            }
            if record.semantic_hash.as_deref() != Some(semantic_hash.as_str()) {
                return Err(CatalogError::InputChanged(
                    "transform result no longer matches its reference".to_string(),
                ));
            }
            let result_ref = record.result_ref.as_deref().ok_or_else(|| {
                CatalogError::Conflict("transform record has no result".to_string())
            })?;
            let path = super::transform::transform_dir(project_dir, transform_id).join(result_ref);
            if !path.is_file() {
                return Err(CatalogError::NotFound);
            }
            let result_hash = record.result_hash.as_deref().ok_or_else(|| {
                CatalogError::Conflict("transform record has no result hash".to_string())
            })?;
            if hash_file(&path)? != result_hash {
                return Err(CatalogError::InputChanged(
                    "transform result no longer matches its manifest".to_string(),
                ));
            }
            path
        }
        DatasetRef::Backup { backup_id, sha256 } => {
            // ADR-032: a backup references the unified parquet blob store.
            let backup_id_owned = backup_id.clone();
            let row = ledger_db::run_sync(project_dir, move |pool| {
                let backup_id = backup_id_owned.clone();
                Box::pin(async move {
                    ledger_db::get_backup(&pool, &backup_id)
                        .await
                        .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                        .ok_or_else(|| ledger_db::DbError::Other("not found".to_string()))
                })
            })
            .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;
            let file_hash = row.file_hash;
            let path = parquet_file(project_dir, &file_hash)?;
            if !path.is_file() {
                return Err(CatalogError::NotFound);
            }
            let actual_hash = hash_file(&path)?;
            if actual_hash != file_hash || actual_hash != *sha256 {
                return Err(CatalogError::InputChanged(
                    "backup blob no longer matches its manifest or reference".to_string(),
                ));
            }
            path
        }
    };
    Ok(path)
}

/// Whether any diff record references this input.
pub fn referenced_by_diff(project_dir: &Path, target: &DatasetRef) -> Result<bool, CatalogError> {
    // ADR-029: read diff records from ledger.db.
    let target_json = serde_json::to_value(target)
        .map_err(|e| CatalogError::Conflict(format!("serialize target: {e}")))?;
    let result = ledger_db::run_sync(project_dir, move |pool| {
        let target_json = target_json.clone();
        Box::pin(async move {
            let rows = ledger_db::list_diff_runs(&pool, 1000)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            for row in rows {
                if row.left == target_json || row.right == target_json {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    })
    .map_err(|e| CatalogError::Conflict(format!("ledger.db: {e}")))?;
    Ok(result)
}

/// Whether a query record still uses the table as an input.
pub fn referenced_by_query(project_dir: &Path, target: &DatasetRef) -> Result<bool, CatalogError> {
    // ADR-029: read query records from ledger.db.
    let target_json = serde_json::to_value(target)
        .map_err(|e| CatalogError::Conflict(format!("serialize target: {e}")))?;
    let result = ledger_db::run_sync(project_dir, move |pool| {
        let target_json = target_json.clone();
        Box::pin(async move {
            let rows = ledger_db::list_query_runs(&pool, 1000)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            for row in rows {
                let inputs: Vec<ledger_types::QueryInput> = serde_json::from_value(row.inputs)
                    .map_err(|e| ledger_db::DbError::Other(format!("decode inputs: {e}")))?;
                if inputs.iter().any(|input| {
                    serde_json::to_value(&input.table).ok() == Some(target_json.clone())
                }) {
                    return Ok(true);
                }
            }
            Ok(false)
        })
    })
    .map_err(|e| CatalogError::Conflict(format!("ledger.db: {e}")))?;
    Ok(result)
}

/// Refuses to clean an input that a diff, query or transform still references.
pub fn ensure_not_referenced(project_dir: &Path, target: &DatasetRef) -> Result<(), CatalogError> {
    if referenced_by_diff(project_dir, target)? {
        return Err(CatalogError::Conflict(
            "input is referenced by a diff record and cannot be cleaned".to_string(),
        ));
    }
    if referenced_by_query(project_dir, target)? {
        return Err(CatalogError::Conflict(
            "input is referenced by a query record and cannot be cleaned".to_string(),
        ));
    }
    if super::transform::referenced_by_transform(project_dir, target)? {
        return Err(CatalogError::Conflict(
            "input is referenced by a transform result and cannot be cleaned".to_string(),
        ));
    }
    Ok(())
}

/// Resolves the result parquet of a succeeded diff and checks its hash.
pub fn resolve_diff_result(project_dir: &Path, diff_id: &str) -> Result<PathBuf, CatalogError> {
    // ADR-032: artifact lives at `.ledger/parquet/<hash>.parquet`.
    let diff_id_owned = diff_id.to_string();
    let row = ledger_db::run_sync(project_dir, move |pool| {
        let diff_id = diff_id_owned.clone();
        Box::pin(async move {
            ledger_db::get_diff_run(&pool, &diff_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                .ok_or_else(|| ledger_db::DbError::Other("not found".to_string()))
        })
    })
    .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;
    if row.status != "succeeded" {
        return Err(CatalogError::Conflict(
            "diff did not produce a result".to_string(),
        ));
    }
    let result_hash = row
        .result_hash
        .as_deref()
        .ok_or_else(|| CatalogError::Conflict("diff record has no result hash".to_string()))?;
    let path = parquet_file(project_dir, result_hash)?;
    if !path.is_file() {
        return Err(CatalogError::NotFound);
    }
    if hash_file(&path)? != result_hash {
        return Err(CatalogError::InputChanged(
            "diff result no longer matches its manifest".to_string(),
        ));
    }
    Ok(path)
}
