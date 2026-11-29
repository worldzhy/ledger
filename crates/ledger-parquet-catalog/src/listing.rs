//! Listing and retention of parquet artifacts.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use ledger_types::{DiffRecord, ExtractionBatchSummary, TableRef};

use super::paths::{diff_dir, diffs_root, extraction_dir, extractions_root, queries_root};
use super::resolve::{referenced_by_diff, referenced_by_query};
use super::{
    analysis::referenced_by_analysis, read_extraction_manifest, CatalogError, MANIFEST_FILE,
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
///
/// ADR-029: sourced from ledger.db.
pub fn list_diffs(project_dir: &Path, limit: usize) -> Result<Vec<DiffRecord>, CatalogError> {
    let rows = ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::list_diff_runs_db(&pool, limit)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| CatalogError::Conflict(format!("ledger.db: {e}")))?;
    let mut diffs = Vec::with_capacity(rows.len());
    for row in rows {
        let record = row_to_diff_record(&row)?;
        diffs.push(record);
    }
    Ok(diffs)
}

fn row_to_diff_record(row: &ledger_db::DiffRunRow) -> Result<DiffRecord, CatalogError> {
    use ledger_types::{DiffCounts, DiffStatus, SchemaDelta};
    let left: ledger_types::TableRef = serde_json::from_value(row.left.clone())
        .map_err(|e| CatalogError::Conflict(format!("decode left: {e}")))?;
    let right: ledger_types::TableRef = serde_json::from_value(row.right.clone())
        .map_err(|e| CatalogError::Conflict(format!("decode right: {e}")))?;
    let status = match row.status.as_str() {
        "failed" => DiffStatus::Failed,
        _ => DiffStatus::Succeeded,
    };
    Ok(DiffRecord {
        diff_id: row.diff_id.clone(),
        left,
        right,
        key_columns: row
            .key_columns
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        schema_delta: row
            .schema_delta
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        counts: row
            .counts
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        result_ref: row.result_ref.clone(),
        result_hash: row.result_hash.clone(),
        output_hash: row.output_hash.clone(),
        status,
        error_code: row
            .error_code
            .as_ref()
            .map(|s| serde_json::from_value(serde_json::json!(s)).unwrap_or(ledger_types::ErrorCode::Internal)),
        initiated_by: serde_json::from_value(row.initiated_by.clone())
            .map_err(|e| CatalogError::Conflict(format!("decode initiated_by: {e}")))?,
        retry_of: row
            .retry_of
            .as_ref()
            .and_then(|v| serde_json::from_value(v.clone()).ok()),
        started_at: row.started_at.clone(),
        finished_at: row.finished_at.clone(),
    })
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
    // ADR-029: read batch metadata from ledger.db instead of manifest.json.
    let resource_name: String = resource_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_string();
    // Collect batch directories by scanning the resource dir; the actual
    // ordering comes from the DB.
    let mut batch_dirs: Vec<(std::path::PathBuf, String)> = Vec::new();
    for directory in subdirectories(resource_dir)? {
        let id = directory
            .file_name()
            .and_then(|n| n.to_str())
            .map(|s| s.to_string());
        if let Some(id) = id {
            batch_dirs.push((directory, id));
        }
    }
    if batch_dirs.len() <= RETAINED_BATCHES_PER_RESOURCE {
        return Ok(());
    }
    // Read all batches for this resource from DB, sort by started_at desc.
    let batches = ledger_db::run_sync(project_dir, move |pool| {
        let resource = resource_name.clone();
        Box::pin(async move {
            let rows = ledger_db::list_extractions_db(&pool, None, Some(&resource), 1000)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            Ok(rows)
        })
    })
    .map_err(|e| CatalogError::Io(std::io::Error::new(std::io::ErrorKind::Other, e.to_string())))?;
    // Build a map: extraction_id -> started_at
    use std::collections::HashMap;
    let started_at: HashMap<String, String> = batches
        .iter()
        .map(|r| (r.extraction_id.clone(), r.started_at.clone()))
        .collect();
    // Sort batch_dirs by started_at desc
    batch_dirs.sort_by(|a, b| {
        let a_time = started_at.get(&a.1).map(|s| s.as_str()).unwrap_or("");
        let b_time = started_at.get(&b.1).map(|s| s.as_str()).unwrap_or("");
        b_time.cmp(a_time)
    });
    for (directory, extraction_id) in batch_dirs.into_iter().skip(RETAINED_BATCHES_PER_RESOURCE) {
        let target = TableRef::ExtractionBatch {
            connection_id: String::new(), // unknown, prune checks references by id only
            resource: String::new(),
            extraction_id,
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
///
/// ADR-029: sourced from ledger.db. Also removes the DB row.
pub fn prune_queries(project_dir: &Path) -> Result<(), CatalogError> {
    let rows = ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::list_query_runs_db(&pool, RETAINED_QUERIES_PER_PROJECT * 2)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| CatalogError::Conflict(format!("ledger.db: {e}")))?;

    if rows.len() <= RETAINED_QUERIES_PER_PROJECT {
        return Ok(());
    }

    for row in rows.iter().skip(RETAINED_QUERIES_PER_PROJECT) {
        if let Some(hash) = &row.result_hash {
            let target = TableRef::QueryResult {
                query_id: row.query_id.clone(),
                sha256: hash.clone(),
            };
            if referenced_by_diff(project_dir, &target)?
                || referenced_by_query(project_dir, &target)?
                || referenced_by_analysis(project_dir, &target)?
            {
                continue;
            }
        }
        // Remove on-disk directory.
        let directory = super::paths::query_dir(project_dir, &row.query_id)?;
        let _ = fs::remove_dir_all(directory);
        // Remove DB row.
        let query_id = row.query_id.clone();
        let project_dir = project_dir.to_path_buf();
        let _ = ledger_db::run_sync(&project_dir, move |pool| {
            let query_id = query_id.clone();
            Box::pin(async move {
                let _ = ledger_db::delete_query_run(&pool, &query_id).await;
                Ok(())
            })
        });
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
