//! Listing and retention of parquet artifacts.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ledger_types::{DiffRecord, ExtractionBatchSummary, TableRef};

use super::paths::{diff_dir, diffs_root, extraction_dir, extractions_root, queries_root};
use super::resolve::{referenced_by_diff, referenced_by_query};
use super::{
    analysis::referenced_by_analysis, read_diff_manifest, read_extraction_manifest,
    read_query_manifest, CatalogError, MANIFEST_FILE,
};

const STALE_STAGING: Duration = Duration::from_secs(24 * 60 * 60);

/// Batches kept for one connection resource before older ones are pruned.
pub const RETAINED_BATCHES_PER_RESOURCE: usize = 50;

/// Query results kept for one project before older ones are pruned.
pub const RETAINED_QUERIES_PER_PROJECT: usize = 50;

/// Lists committed or failed batches, newest first.
///
/// Filters use the manifest fields, never the encoded directory names.
///
/// ADR-029: this is the legacy JSON read. The default read path now goes
/// through `ledger-workspace::dataset::list_extractions` (ledger.db).
/// This function is retained for tests that verify manifest writes directly.
pub fn list_extractions_from_manifest(
    project_dir: &Path,
    connection: Option<&str>,
    resource: Option<&str>,
    limit: usize,
) -> Result<Vec<ExtractionBatchSummary>, CatalogError> {
    let root = extractions_root(project_dir);
    let connection_dirs = match connection {
        Some(connection_id) => {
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
pub fn list_diffs(project_dir: &Path, limit: usize) -> Result<Vec<DiffRecord>, CatalogError> {
    let mut diffs = Vec::new();
    for directory in subdirectories(&diffs_root(project_dir))? {
        if let Ok(record) = read_diff_manifest(&directory) {
            diffs.push(record);
        }
    }
    diffs.sort_by(|left, right| right.started_at.cmp(&left.started_at));
    diffs.truncate(limit);
    Ok(diffs)
}

/// Deletes one extraction batch that no diff record references.
pub fn delete_extraction(project_dir: &Path, table: &TableRef) -> Result<(), CatalogError> {
    let TableRef::ExtractionBatch {
        connection_id,
        resource,
        extraction_id,
    } = table
    else {
        return Err(CatalogError::Conflict(
            "only extraction batches can be deleted here".to_string(),
        ));
    };
    let directory = extraction_dir(project_dir, connection_id, resource, extraction_id)?;
    if !directory.is_dir() {
        return Err(CatalogError::NotFound);
    }
    fs::remove_dir_all(directory)?;
    Ok(())
}

/// Deletes one diff directory; its inputs are left untouched.
pub fn delete_diff(project_dir: &Path, diff_id: &str) -> Result<(), CatalogError> {
    let directory = diff_dir(project_dir, diff_id)?;
    if !directory.is_dir() {
        return Err(CatalogError::NotFound);
    }
    fs::remove_dir_all(directory)?;
    Ok(())
}

/// Removes extraction batches beyond the per-resource retention bound.
///
/// Records still referenced by a diff, query or analysis result are kept so
/// provenance never dangles. Failures are ignored: retention must not fail a
/// completed run.
pub fn prune_extractions(project_dir: &Path) -> Result<(), CatalogError> {
    for connection_dir in subdirectories(&extractions_root(project_dir))? {
        for resource_dir in subdirectories(&connection_dir)? {
            prune_resource(project_dir, &resource_dir)?;
        }
    }
    Ok(())
}

fn prune_resource(project_dir: &Path, resource_dir: &Path) -> Result<(), CatalogError> {
    let mut batches = Vec::new();
    for directory in subdirectories(resource_dir)? {
        if let Ok(record) = read_extraction_manifest(&directory) {
            batches.push((directory, record));
        }
    }
    if batches.len() <= RETAINED_BATCHES_PER_RESOURCE {
        return Ok(());
    }

    batches.sort_by(|left, right| right.1.started_at.cmp(&left.1.started_at));
    for (directory, record) in batches.into_iter().skip(RETAINED_BATCHES_PER_RESOURCE) {
        let target = TableRef::ExtractionBatch {
            connection_id: record.connection_id,
            resource: record.resource,
            extraction_id: record.extraction_id,
        };
        if referenced_by_diff(project_dir, &target)?
            || referenced_by_query(project_dir, &target)?
            || referenced_by_analysis(project_dir, &target)?
        {
            continue;
        }
        let _ = fs::remove_dir_all(directory);
    }
    Ok(())
}

/// Removes query results beyond the per-project retention bound.
pub fn prune_queries(project_dir: &Path) -> Result<(), CatalogError> {
    let mut queries = Vec::new();
    for directory in subdirectories(&queries_root(project_dir))? {
        if let Ok(record) = read_query_manifest(&directory) {
            queries.push((directory, record));
        }
    }
    if queries.len() <= RETAINED_QUERIES_PER_PROJECT {
        return Ok(());
    }

    queries.sort_by(|left, right| right.1.started_at.cmp(&left.1.started_at));
    for (directory, record) in queries.into_iter().skip(RETAINED_QUERIES_PER_PROJECT) {
        if let Some(hash) = record.result_hash {
            let target = TableRef::QueryResult {
                query_id: record.query_id,
                sha256: hash,
            };
            if referenced_by_diff(project_dir, &target)?
                || referenced_by_query(project_dir, &target)?
                || referenced_by_analysis(project_dir, &target)?
            {
                continue;
            }
        }
        let _ = fs::remove_dir_all(directory);
    }
    Ok(())
}

/// Immediate subdirectories of `root`, excluding the staging area.
fn subdirectories(root: &Path) -> Result<Vec<PathBuf>, CatalogError> {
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
pub fn cleanup_stale_staging(project_dir: &Path) -> Result<(), CatalogError> {
    let roots = [
        extractions_root(project_dir).join("_staging"),
        diffs_root(project_dir).join("_staging"),
        queries_root(project_dir).join("_staging"),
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
