use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ledger_core::{Catalog, DiffRecord, ExtractionBatchSummary, TableRef};

use crate::error::{data_error, ErrorCode, ToolError};
use crate::store;

use super::{
    catalog_file, diff_dir, diffs_root, ensure_not_referenced, extraction_dir, extractions_root,
    queries_root, read_diff_manifest, read_extraction_manifest, MANIFEST_FILE,
};

const STALE_STAGING: Duration = Duration::from_secs(24 * 60 * 60);

/// Reads the stored catalog of one connection, if discovery has run.
pub fn read_catalog(workspace: &Path, connection_id: &str) -> Result<Option<Catalog>, ToolError> {
    let path = catalog_file(workspace, connection_id)?;
    if !path.is_file() {
        return Ok(None);
    }
    Ok(Some(store::read_json_required(&path)?))
}

/// Lists committed or failed batches, newest first.
///
/// Filters use the manifest fields, never the encoded directory names.
pub fn list_extractions(
    workspace: &Path,
    connection: Option<&str>,
    resource: Option<&str>,
    limit: usize,
) -> Result<Vec<ExtractionBatchSummary>, ToolError> {
    let root = extractions_root(workspace);
    let connection_dirs = match connection {
        Some(connection_id) => {
            store::validate_id(connection_id)?;
            let directory = root.join(connection_id);
            if directory.is_dir() {
                vec![directory]
            } else {
                Vec::new()
            }
        }
        None => subdirectories(&root)?,
    };

    let mut batches = Vec::new();
    for connection_dir in connection_dirs {
        for resource_dir in subdirectories(&connection_dir)? {
            for batch_dir in subdirectories(&resource_dir)? {
                let Ok(record) = read_extraction_manifest(&batch_dir) else {
                    continue;
                };
                if connection.is_some_and(|id| record.connection_id != id)
                    || resource.is_some_and(|name| record.resource != name)
                {
                    continue;
                }
                batches.push(ExtractionBatchSummary::from_record(&record));
            }
        }
    }
    batches.sort_by(|left, right| right.started_at.cmp(&left.started_at));
    batches.truncate(limit);
    Ok(batches)
}

/// Lists diff records, newest first.
pub fn list_diffs(workspace: &Path, limit: usize) -> Result<Vec<DiffRecord>, ToolError> {
    let mut diffs = Vec::new();
    for directory in subdirectories(&diffs_root(workspace))? {
        if let Ok(record) = read_diff_manifest(&directory) {
            diffs.push(record);
        }
    }
    diffs.sort_by(|left, right| right.started_at.cmp(&left.started_at));
    diffs.truncate(limit);
    Ok(diffs)
}

/// Deletes one extraction batch that no diff record references.
pub fn delete_extraction(workspace: &Path, table: &TableRef) -> Result<(), ToolError> {
    let TableRef::ExtractionBatch {
        connection_id,
        resource,
        extraction_id,
    } = table
    else {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            "only extraction batches can be deleted here",
        ));
    };
    ensure_not_referenced(workspace, table)?;
    let directory = extraction_dir(workspace, connection_id, resource, extraction_id)?;
    if !directory.is_dir() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "extraction batch not found",
        ));
    }
    fs::remove_dir_all(directory)?;
    Ok(())
}

/// Deletes one diff directory; its inputs are left untouched.
pub fn delete_diff(workspace: &Path, diff_id: &str) -> Result<(), ToolError> {
    let directory = diff_dir(workspace, diff_id)?;
    if !directory.is_dir() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "diff record not found",
        ));
    }
    fs::remove_dir_all(directory)?;
    Ok(())
}

/// Immediate subdirectories of `root`, excluding the staging area.
fn subdirectories(root: &Path) -> Result<Vec<PathBuf>, ToolError> {
    if !root.is_dir() {
        return Ok(Vec::new());
    }
    let mut directories = Vec::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() && entry.file_name() != "_staging" {
            directories.push(entry.path());
        }
    }
    Ok(directories)
}

/// Removes staging directories older than 24 hours that never committed.
pub fn cleanup_stale_staging(workspace: &Path) -> Result<(), ToolError> {
    let roots = [
        extractions_root(workspace).join("_staging"),
        diffs_root(workspace).join("_staging"),
        queries_root(workspace).join("_staging"),
    ];
    let now = SystemTime::now();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type()?.is_dir() || path.join(MANIFEST_FILE).is_file() {
                continue;
            }
            let modified = entry
                .metadata()?
                .modified()
                .unwrap_or(SystemTime::UNIX_EPOCH);
            let age = now.duration_since(modified).unwrap_or_default();
            if age >= STALE_STAGING {
                fs::remove_dir_all(&path)?;
            }
        }
    }
    Ok(())
}
