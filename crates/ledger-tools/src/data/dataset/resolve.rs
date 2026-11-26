use std::fs;
use std::path::{Path, PathBuf};

use ledger_core::{DiffStatus, ExtractionStatus, QueryStatus, TableRef};

use crate::error::{data_error, ErrorCode, ToolError};
use crate::store;

use super::{
    diff_dir, diffs_root, extraction_dir, queries_root, query_dir, read_diff_manifest,
    read_extraction_manifest, read_query_manifest,
};

/// Resolves an input to a concrete file, checking that its content still
/// matches the recorded hash (ADR-013 decision one).
pub fn resolve_table_ref(workspace: &Path, table: &TableRef) -> Result<PathBuf, ToolError> {
    let path = match table {
        TableRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => {
            let directory = extraction_dir(workspace, connection_id, resource, extraction_id)?;
            let record = read_extraction_manifest(&directory)?;
            if record.status != ExtractionStatus::Committed {
                return Err(data_error(
                    ErrorCode::ResourceNotFound,
                    "extraction batch is not committed",
                ));
            }
            let file = record
                .files
                .first()
                .ok_or_else(|| data_error(ErrorCode::Internal, "batch has no data files"))?;
            let path = directory.join(&file.path);
            if store::hash_file(&path)? != file.sha256 {
                return Err(data_error(
                    ErrorCode::InputChanged,
                    "batch file no longer matches its manifest",
                ));
            }
            path
        }
        TableRef::WorkspaceFile { path, sha256 } => {
            let relative = Path::new(path);
            if relative.components().any(|component| {
                matches!(
                    component,
                    std::path::Component::Normal(name)
                        if name == ".ledger" || name == ".git"
                )
            }) {
                return Err(data_error(
                    ErrorCode::InputChanged,
                    "workspace file must not live under .ledger or .git",
                ));
            }
            let path = store::resolve_within(workspace, path)?;
            if !path.is_file() || path.symlink_metadata()?.file_type().is_symlink() {
                return Err(data_error(
                    ErrorCode::ResourceNotFound,
                    "workspace file missing",
                ));
            }
            if store::hash_file(&path)? != *sha256 {
                return Err(data_error(
                    ErrorCode::InputChanged,
                    "workspace file hash does not match",
                ));
            }
            path
        }
        TableRef::QueryResult { query_id, sha256 } => {
            let directory = query_dir(workspace, query_id)?;
            let record = read_query_manifest(&directory)?;
            if record.status != QueryStatus::Succeeded {
                return Err(data_error(
                    ErrorCode::ResourceNotFound,
                    "query did not produce a result",
                ));
            }
            let result_ref = record.result_ref.as_deref().ok_or_else(|| {
                data_error(
                    ErrorCode::ResourceNotFound,
                    "query record has no result file",
                )
            })?;
            let result_hash = record.result_hash.as_deref().ok_or_else(|| {
                data_error(
                    ErrorCode::ResourceNotFound,
                    "query record has no result hash",
                )
            })?;
            let path = store::resolve_within(&directory, result_ref)?;
            if !path.is_file() {
                return Err(data_error(
                    ErrorCode::ResourceNotFound,
                    "query result file is missing",
                ));
            }
            let actual_hash = store::hash_file(&path)?;
            if actual_hash != result_hash || actual_hash != *sha256 {
                return Err(data_error(
                    ErrorCode::InputChanged,
                    "query result no longer matches its manifest or reference",
                ));
            }
            path
        }
    };
    Ok(path)
}

/// Whether any diff record references this input.
pub fn referenced_by_diff(workspace: &Path, target: &TableRef) -> Result<bool, ToolError> {
    let root = diffs_root(workspace);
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
pub fn referenced_by_query(workspace: &Path, target: &TableRef) -> Result<bool, ToolError> {
    let root = queries_root(workspace);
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
pub fn ensure_not_referenced(workspace: &Path, target: &TableRef) -> Result<(), ToolError> {
    if referenced_by_diff(workspace, target)? {
        return Err(data_error(
            ErrorCode::ReadBusy,
            "input is referenced by a diff record and cannot be cleaned",
        ));
    }
    if crate::data::analysis::referenced_by_analysis(workspace, target)? {
        return Err(data_error(
            ErrorCode::ReadBusy,
            "input is referenced by an analysis result and cannot be cleaned",
        ));
    }
    Ok(())
}

/// Resolves the `result.parquet` of a succeeded diff and checks its hash.
pub fn resolve_diff_result(workspace: &Path, diff_id: &str) -> Result<PathBuf, ToolError> {
    let directory = diff_dir(workspace, diff_id)?;
    let record = read_diff_manifest(&directory)?;
    if record.status != DiffStatus::Succeeded {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "diff did not produce a result",
        ));
    }
    let result_ref = record.result_ref.as_deref().ok_or_else(|| {
        data_error(
            ErrorCode::ResourceNotFound,
            "diff record has no result file",
        )
    })?;
    let result_hash = record.result_hash.as_deref().ok_or_else(|| {
        data_error(
            ErrorCode::ResourceNotFound,
            "diff record has no result hash",
        )
    })?;
    let path = store::resolve_within(&directory, result_ref)?;
    if !path.is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "diff result file is missing",
        ));
    }
    if store::hash_file(&path)? != result_hash {
        return Err(data_error(
            ErrorCode::InputChanged,
            "diff result no longer matches its manifest",
        ));
    }
    Ok(path)
}
