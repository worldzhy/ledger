//! Listing and retention of parquet artifacts.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use ledger_types::{DataSetRef, DiffRecord};

use super::paths::{deliver_pending_file, parquet_file, tmp_root};
use super::resolve::{referenced_by_diff, referenced_by_query};
use super::{analysis::referenced_by_analysis, CatalogError};

const STALE_STAGING: Duration = Duration::from_secs(24 * 60 * 60);

/// Batches kept for one connection resource before older ones are pruned.
pub const RETAINED_BATCHES_PER_RESOURCE: usize = 50;

/// Query results kept for one project before older ones are pruned.
pub const RETAINED_QUERIES_PER_PROJECT: usize = 50;

/// Lists diff records, newest first.
///
/// ADR-029: sourced from ledger.db.
pub fn list_diffs(project_dir: &Path, limit: usize) -> Result<Vec<DiffRecord>, CatalogError> {
    let rows = ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::list_diff_runs(&pool, limit)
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
    use ledger_types::DiffStatus;
    let left: ledger_types::DataSetRef = serde_json::from_value(row.left.clone())
        .map_err(|e| CatalogError::Conflict(format!("decode left: {e}")))?;
    let right: ledger_types::DataSetRef = serde_json::from_value(row.right.clone())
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
        error_code: row.error_code.as_ref().map(|s| {
            serde_json::from_value(serde_json::json!(s))
                .unwrap_or(ledger_types::ErrorCode::Internal)
        }),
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

/// Deletes one extraction batch that no diff, query or analysis references.
///
/// ADR-032: the parquet blob is content-addressed; we delete by hash.
pub fn delete_extraction(project_dir: &Path, table: &DataSetRef) -> Result<(), CatalogError> {
    let DataSetRef::ExtractionBatch { .. } = table else {
        return Err(CatalogError::Conflict(
            "only extraction batches can be deleted here".to_string(),
        ));
    };
    // R11-01: refuse to delete an input that a diff, query or analysis still
    // references. Same guard as prune_extractions so provenance never dangles.
    if referenced_by_diff(project_dir, table)?
        || referenced_by_query(project_dir, table)?
        || referenced_by_analysis(project_dir, table)?
    {
        return Err(CatalogError::Conflict(
            "extraction batch is still referenced by a diff, query or analysis".to_string(),
        ));
    }
    let extraction_id = match table {
        DataSetRef::ExtractionBatch { extraction_id, .. } => extraction_id.clone(),
        _ => unreachable!("guarded above"),
    };
    // R12-01: a pending deliver approval snapshot still references this batch
    // as its source. Deleting the batch would leave the pending snapshot with
    // no readable input; refuse until the deliver pass executes or is revoked.
    let pending_path = deliver_pending_file(project_dir, &extraction_id)?;
    if pending_path.is_file() {
        return Err(CatalogError::Conflict(
            "extraction batch is the source of a pending deliver approval".to_string(),
        ));
    }
    let row = ledger_db::run_sync(project_dir, move |pool| {
        let extraction_id = extraction_id.clone();
        Box::pin(async move {
            ledger_db::get_extraction(&pool, &extraction_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        CatalogError::Io(std::io::Error::new(
            std::io::ErrorKind::Other,
            e.to_string(),
        ))
    })?
    .ok_or_else(|| CatalogError::NotFound)?;
    let hash = row
        .file_hash
        .as_deref()
        .ok_or_else(|| CatalogError::NotFound)?;
    let path = parquet_file(project_dir, hash)?;
    if !path.is_file() {
        return Err(CatalogError::NotFound);
    }
    // R10-03: only remove the blob if no other extraction row references the
    // same content hash (content-addressed dedup may share this blob).
    let project_dir_for_count = project_dir.to_path_buf();
    let hash_for_count = hash.to_string();
    let ref_count = ledger_db::run_sync(&project_dir_for_count, move |pool| {
        let hash = hash_for_count.clone();
        Box::pin(async move {
            // Subtract 1 because the row we are about to delete still counts.
            Ok(ledger_db::count_by_file_hash(&pool, &hash).await? - 1)
        })
    })
    .map_err(|e| {
        CatalogError::Io(std::io::Error::new(
            std::io::ErrorKind::Other,
            e.to_string(),
        ))
    })?;
    if ref_count == 0 {
        fs::remove_file(path)?;
    }
    Ok(())
}

/// Deletes one diff's result blob; its inputs are left untouched.
pub fn delete_diff(project_dir: &Path, diff_id: &str) -> Result<(), CatalogError> {
    let diff_id_owned = diff_id.to_string();
    let row = ledger_db::run_sync(project_dir, move |pool| {
        let diff_id = diff_id_owned.clone();
        Box::pin(async move {
            ledger_db::get_diff_run(&pool, &diff_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        CatalogError::Io(std::io::Error::new(
            std::io::ErrorKind::Other,
            e.to_string(),
        ))
    })?
    .ok_or_else(|| CatalogError::NotFound)?;
    let Some(hash) = row.result_hash else {
        return Err(CatalogError::NotFound);
    };
    let path = parquet_file(project_dir, &hash)?;
    if !path.is_file() {
        return Err(CatalogError::NotFound);
    }
    fs::remove_file(path)?;
    Ok(())
}

/// Removes extraction batches beyond the per-resource retention bound.
///
/// ADR-032: source of truth is ledger.db; we delete the content-addressed
/// blob by hash. Records still referenced by a diff, query or analysis
/// result are kept so provenance never dangles. Failures are ignored.
pub fn prune_extractions(project_dir: &Path) -> Result<(), CatalogError> {
    let rows = ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::list_extractions(&pool, None, None, 1000)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        CatalogError::Io(std::io::Error::new(
            std::io::ErrorKind::Other,
            e.to_string(),
        ))
    })?;

    // Group by resource, sort each group by started_at desc, prune beyond bound.
    use std::collections::HashMap;
    let mut by_resource: HashMap<String, Vec<ledger_db::ExtractionRow>> = HashMap::new();
    for row in rows {
        by_resource
            .entry(row.resource.clone())
            .or_default()
            .push(row);
    }
    for (_resource, mut batches) in by_resource {
        if batches.len() <= RETAINED_BATCHES_PER_RESOURCE {
            continue;
        }
        batches.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        for batch in batches.into_iter().skip(RETAINED_BATCHES_PER_RESOURCE) {
            let target = DataSetRef::ExtractionBatch {
                connection_id: batch.connection_id.clone(),
                resource: batch.resource.clone(),
                extraction_id: batch.extraction_id.clone(),
            };
            if referenced_by_diff(project_dir, &target)?
                || referenced_by_query(project_dir, &target)?
                || referenced_by_analysis(project_dir, &target)?
            {
                continue;
            }
            // R13-01: skip batches that are still the source of a pending
            // deliver approval. Same guard as delete_extraction so an
            // auto-prune cannot strand an un-executed snapshot.
            if let Ok(pending_path) = deliver_pending_file(project_dir, &batch.extraction_id) {
                if pending_path.is_file() {
                    continue;
                }
            }
            if let Some(hash) = batch.file_hash.as_deref() {
                // R10-04: only remove the blob if no other extraction row
                // references this content hash.
                let project_dir_count = project_dir.to_path_buf();
                let hash_count = hash.to_string();
                let ref_count = ledger_db::run_sync(&project_dir_count, move |pool| {
                    let hash = hash_count.clone();
                    Box::pin(
                        async move { Ok(ledger_db::count_by_file_hash(&pool, &hash).await? - 1) },
                    )
                })
                .unwrap_or(0);
                if ref_count == 0 {
                    if let Ok(path) = parquet_file(project_dir, hash) {
                        let _ = fs::remove_file(path);
                    }
                }
            }
            let extraction_id = batch.extraction_id.clone();
            let project_dir = project_dir.to_path_buf();
            let _ = ledger_db::run_sync(&project_dir, move |pool| {
                let extraction_id = extraction_id.clone();
                Box::pin(async move {
                    let _ = ledger_db::delete_extraction(&pool, &extraction_id).await;
                    Ok(())
                })
            });
        }
    }
    Ok(())
}

/// Removes query results beyond the per-project retention bound.
///
/// ADR-029: sourced from ledger.db. Also removes the DB row.
pub fn prune_queries(project_dir: &Path) -> Result<(), CatalogError> {
    let rows = ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::list_query_runs(&pool, RETAINED_QUERIES_PER_PROJECT * 2)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| CatalogError::Conflict(format!("ledger.db: {e}")))?;

    if rows.len() <= RETAINED_QUERIES_PER_PROJECT {
        return Ok(());
    }

    for row in rows.iter().skip(RETAINED_QUERIES_PER_PROJECT) {
        let Some(hash) = &row.result_hash else {
            continue;
        };
        let target = DataSetRef::QueryResult {
            query_id: row.query_id.clone(),
            sha256: hash.clone(),
        };
        if referenced_by_diff(project_dir, &target)?
            || referenced_by_query(project_dir, &target)?
            || referenced_by_analysis(project_dir, &target)?
        {
            continue;
        }
        // Remove on-disk blob.
        if let Ok(path) = parquet_file(project_dir, hash) {
            let _ = fs::remove_file(path);
        }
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

/// Removes staging directories older than 24 hours that never committed.
///
/// ADR-032: staging lives under `.ledger/tmp/`.
pub fn cleanup_stale_staging(project_dir: &Path) -> Result<(), CatalogError> {
    let roots = [
        tmp_root(project_dir).join("extractions"),
        tmp_root(project_dir).join("diffs"),
        tmp_root(project_dir).join("queries"),
    ];
    let now = SystemTime::now();
    for root in roots {
        if !root.is_dir() {
            continue;
        }
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let path = entry.path();
            // ADR-029: staging no longer writes manifest.json. Treat any
            // non-empty staging dir as completed (has parquet shards).
            if !entry.file_type()?.is_dir()
                || fs::read_dir(&path)
                    .map(|mut d| d.next().is_some())
                    .unwrap_or(false)
            {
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
