//! Resolves a `TableRef` to a concrete file with hash verification, and
//! tracks cross-kind references.

use std::fs;
use std::path::{Component, Path, PathBuf};

use ledger_types::{DiffStatus, ExtractionStatus, QueryStatus, TableRef};

use super::paths::{diff_dir, diffs_root, extraction_dir, queries_root, query_dir};
use super::{read_diff_manifest, read_extraction_manifest, read_query_manifest, CatalogError};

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
pub fn resolve_table_ref(project_dir: &Path, table: &TableRef) -> Result<PathBuf, CatalogError> {
    let path = match table {
        TableRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => {
            let directory = extraction_dir(project_dir, connection_id, resource, extraction_id)?;
            // ADR-029: read record from ledger.db instead of manifest.json.
            let extraction_id_owned = extraction_id.clone();
            let record = ledger_db::run_sync(project_dir, move |pool| {
                let extraction_id = extraction_id_owned.clone();
                Box::pin(async move {
                    let row = ledger_db::get_extraction(&pool, &extraction_id)
                        .await
                        .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                        .ok_or_else(|| ledger_db::DbError::Other("not found".to_string()))?;
                    // Decode files JSON
                    let files: Vec<ledger_types::BatchFile> = serde_json::from_value(
                        row.files.clone().unwrap_or(serde_json::json!([])),
                    )
                    .map_err(|e| ledger_db::DbError::Other(format!("files decode: {e}")))?;
                    Ok((row.status, files))
                })
            })
            .map_err(|e| CatalogError::Io(std::io::Error::new(std::io::ErrorKind::Other, e.to_string())))?;
            if record.0 != "committed" {
                return Err(CatalogError::Conflict(
                    "extraction batch is not committed".to_string(),
                ));
            }
            let file = record
                .1
                .first()
                .ok_or_else(|| CatalogError::Conflict("batch has no data files".to_string()))?;
            let path = directory.join(&file.path);
            if hash_file(&path)? != file.sha256 {
                return Err(CatalogError::InputChanged(
                    "batch file no longer matches its manifest".to_string(),
                ));
            }
            path
        }
        TableRef::ProjectFile { path, sha256 } => {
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
        TableRef::QueryResult { query_id, sha256 } => {
            let directory = query_dir(project_dir, query_id)?;
            let record = read_query_manifest(&directory)?;
            if record.status != QueryStatus::Succeeded {
                return Err(CatalogError::Conflict(
                    "query did not produce a result".to_string(),
                ));
            }
            let result_ref = record.result_ref.as_deref().ok_or_else(|| {
                CatalogError::Conflict("query record has no result file".to_string())
            })?;
            let result_hash = record.result_hash.as_deref().ok_or_else(|| {
                CatalogError::Conflict("query record has no result hash".to_string())
            })?;
            let path = resolve_within(&directory, result_ref)?;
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
    };
    Ok(path)
}

/// Whether any diff record references this input.
pub fn referenced_by_diff(project_dir: &Path, target: &TableRef) -> Result<bool, CatalogError> {
    let root = diffs_root(project_dir);
    if !root.is_dir() {
        return Ok(false);
    }
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || entry.file_name() == "_staging" {
            continue;
        }
        let record = match read_diff_manifest(&entry.path()) {
            Ok(record) => record,
            Err(_) => continue,
        };
        if &record.left == target || &record.right == target {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether a query record still uses the table as an input.
pub fn referenced_by_query(project_dir: &Path, target: &TableRef) -> Result<bool, CatalogError> {
    let root = queries_root(project_dir);
    if !root.is_dir() {
        return Ok(false);
    }
    for entry in fs::read_dir(&root)? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() || entry.file_name() == "_staging" {
            continue;
        }
        let record = match read_query_manifest(&entry.path()) {
            Ok(record) => record,
            Err(_) => continue,
        };
        if record.inputs.iter().any(|input| &input.table == target) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Refuses to clean an input that a diff, query or analysis still references.
pub fn ensure_not_referenced(project_dir: &Path, target: &TableRef) -> Result<(), CatalogError> {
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
    if super::analysis::referenced_by_analysis(project_dir, target)? {
        return Err(CatalogError::Conflict(
            "input is referenced by an analysis result and cannot be cleaned".to_string(),
        ));
    }
    Ok(())
}

/// Resolves the `result.parquet` of a succeeded diff and checks its hash.
pub fn resolve_diff_result(project_dir: &Path, diff_id: &str) -> Result<PathBuf, CatalogError> {
    let directory = diff_dir(project_dir, diff_id)?;
    let record = read_diff_manifest(&directory)?;
    if record.status != DiffStatus::Succeeded {
        return Err(CatalogError::Conflict(
            "diff did not produce a result".to_string(),
        ));
    }
    let result_ref = record
        .result_ref
        .as_deref()
        .ok_or_else(|| CatalogError::Conflict("diff record has no result file".to_string()))?;
    let result_hash = record
        .result_hash
        .as_deref()
        .ok_or_else(|| CatalogError::Conflict("diff record has no result hash".to_string()))?;
    let path = resolve_within(&directory, result_ref)?;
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
