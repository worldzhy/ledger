//! Listing and retention of parquet artifacts.

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use ledger_types::{DatasetRef, DiffRecord};

use super::paths::{parquet_file, tmp_root};
use super::resolve::{dag_mentions, referenced_by_diff};
use super::{transform::referenced_by_transform, CatalogError};

const STALE_STAGING: Duration = Duration::from_secs(24 * 60 * 60);

/// Batches kept for one connection resource before older ones are pruned.
pub const RETAINED_BATCHES_PER_RESOURCE: usize = 50;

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
    let left: ledger_types::DatasetRef = serde_json::from_value(row.left.clone())
        .map_err(|e| CatalogError::Conflict(format!("decode left: {e}")))?;
    let right: ledger_types::DatasetRef = serde_json::from_value(row.right.clone())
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

/// Reclaims a blob only after the caller has deleted its metadata row and no
/// extraction, diff, transform, or backup row still references the hash.
pub(crate) fn reclaim_parquet_if_unreferenced(
    project_dir: &Path,
    hash: &str,
) -> Result<(), CatalogError> {
    let hash_owned = hash.to_string();
    let ref_count = ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move { ledger_db::count_parquet_references(&pool, &hash_owned).await })
    })
    .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;
    if ref_count == 0 {
        let path = parquet_file(project_dir, hash)?;
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Deletes one extraction batch that no diff or transform references.
///
/// ADR-032: the parquet blob is content-addressed; we delete by hash.
pub fn delete_extraction(project_dir: &Path, table: &DatasetRef) -> Result<(), CatalogError> {
    let DatasetRef::ExtractionBatch { .. } = table else {
        return Err(CatalogError::Conflict(
            "only extraction batches can be deleted here".to_string(),
        ));
    };
    // R11-01: refuse to delete an input that a diff or transform still
    // references. Same guard as prune_extractions so provenance never dangles.
    if referenced_by_diff(project_dir, table)? || referenced_by_transform(project_dir, table)? {
        return Err(CatalogError::Conflict(
            "extraction batch is still referenced by a diff or transform".to_string(),
        ));
    }
    let extraction_id = match table {
        DatasetRef::ExtractionBatch { extraction_id, .. } => extraction_id.clone(),
        _ => unreachable!("guarded above"),
    };
    let extraction_id_for_get = extraction_id.clone();
    let row = ledger_db::run_sync(project_dir, move |pool| {
        let extraction_id = extraction_id_for_get.clone();
        Box::pin(async move {
            ledger_db::get_extraction(&pool, &extraction_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?
    .ok_or(CatalogError::NotFound)?;
    let hash = row.file_hash.as_deref().ok_or(CatalogError::NotFound)?;
    let path = parquet_file(project_dir, hash)?;
    if !path.is_file() {
        return Err(CatalogError::NotFound);
    }
    // Remove the row first so the all-store reference count excludes it.
    let project_dir_del = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir_del, move |pool| {
        Box::pin(async move { ledger_db::delete_extraction(&pool, &extraction_id).await })
    })
    .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;
    reclaim_parquet_if_unreferenced(project_dir, hash)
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
    .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?
    .ok_or(CatalogError::NotFound)?;
    let Some(hash) = row.result_hash else {
        return Err(CatalogError::NotFound);
    };
    let path = parquet_file(project_dir, &hash)?;
    if !path.is_file() {
        return Err(CatalogError::NotFound);
    }
    let project_dir_del = project_dir.to_path_buf();
    let diff_id_del = diff_id.to_string();
    ledger_db::run_sync(&project_dir_del, move |pool| {
        Box::pin(async move { ledger_db::delete_diff_run(&pool, &diff_id_del).await })
    })
    .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;
    reclaim_parquet_if_unreferenced(project_dir, &hash)
}

/// Removes extraction batches beyond the per-resource retention bound.
///
/// ADR-032: source of truth is ledger.db; we delete the content-addressed
/// blob by hash. Records still referenced by a diff or transform
/// result are kept so provenance never dangles. Failures are ignored.
pub fn prune_extractions(project_dir: &Path) -> Result<(), CatalogError> {
    let rows = ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::list_extractions(&pool, None, None, 1000)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| CatalogError::Io(std::io::Error::other(e.to_string())))?;

    // Group by resource, sort each group by started_at desc, prune beyond bound.
    use std::collections::HashMap;
    let mut by_resource: HashMap<String, Vec<ledger_db::ExtractionRow>> = HashMap::new();
    for row in rows {
        by_resource
            .entry(row.resource.clone())
            .or_default()
            .push(row);
    }
    // Frozen task DAGs pin their inputs the same way diff/transform records do.
    let dags = super::resolve::task_dags(project_dir)?;
    for (_resource, mut batches) in by_resource {
        if batches.len() <= RETAINED_BATCHES_PER_RESOURCE {
            continue;
        }
        batches.sort_by(|a, b| b.started_at.cmp(&a.started_at));
        for batch in batches.into_iter().skip(RETAINED_BATCHES_PER_RESOURCE) {
            let target = DatasetRef::ExtractionBatch {
                connection_id: batch.connection_id.clone(),
                resource: batch.resource.clone(),
                extraction_id: batch.extraction_id.clone(),
            };
            let target_json = serde_json::to_value(&target).ok();
            if referenced_by_diff(project_dir, &target)?
                || referenced_by_transform(project_dir, &target)?
                || target_json
                    .as_ref()
                    .is_some_and(|target| dags.iter().any(|dag| dag_mentions(dag, target)))
            {
                continue;
            }
            let extraction_id = batch.extraction_id.clone();
            let project_dir_for_delete = project_dir.to_path_buf();
            let deleted = ledger_db::run_sync(&project_dir_for_delete, move |pool| {
                Box::pin(async move { ledger_db::delete_extraction(&pool, &extraction_id).await })
            })
            .is_ok();
            if deleted {
                if let Some(hash) = batch.file_hash.as_deref() {
                    let _ = reclaim_parquet_if_unreferenced(project_dir, hash);
                }
            }
        }
    }
    Ok(())
}

/// Removes staging directories older than 24 hours that never committed.
///
/// ADR-044: staging lives under `.ledger/parquet/tmp/`.
pub fn cleanup_stale_staging(project_dir: &Path) -> Result<(), CatalogError> {
    let roots = [
        tmp_root(project_dir).join("extractions"),
        tmp_root(project_dir).join("diffs"),
        tmp_root(project_dir).join("queries"),
        tmp_root(project_dir).join("transforms"),
        tmp_root(project_dir).join("reviewed"),
        tmp_root(project_dir).join("backups"),
        tmp_root(project_dir).join("dag"),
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

#[cfg(test)]
mod tests {
    use super::*;

    fn diff_row(diff_id: &str) -> ledger_db::DiffRunRow {
        ledger_db::DiffRunRow {
            diff_id: diff_id.to_string(),
            left: serde_json::json!({}),
            right: serde_json::json!({}),
            key_columns: None,
            schema_delta: None,
            counts: None,
            result_hash: None,
            output_hash: None,
            status: "succeeded".to_string(),
            error_code: None,
            initiated_by: serde_json::json!({"kind": "manual"}),
            retry_of: None,
            started_at: "2026-01-01T00:00:00Z".to_string(),
            finished_at: "2026-01-01T00:00:01Z".to_string(),
        }
    }

    #[test]
    fn deleting_shared_diff_blob_waits_for_last_reference() {
        let project = tempfile::tempdir().expect("project");
        let project_root = project.path().to_path_buf();
        let store_root = project_root.clone();
        let hash = ledger_db::run_sync(&project_root, move |pool| {
            let store_root = store_root.clone();
            Box::pin(async move {
                let store = ledger_db::ParquetStore::new(&store_root, pool.clone()).await?;
                let hash = store.put(b"shared diff result", Some(1)).await?;
                for diff_id in ["diff-1", "diff-2"] {
                    let mut row = diff_row(diff_id);
                    row.result_hash = Some(hash.clone());
                    ledger_db::insert_diff_run(&pool, &row).await?;
                }
                Ok(hash)
            })
        })
        .expect("insert shared diffs");
        let blob = parquet_file(project.path(), &hash).expect("blob path");

        delete_diff(project.path(), "diff-1").expect("delete first diff");
        assert!(blob.is_file());
        assert_eq!(
            super::super::resolve_diff_result(project.path(), "diff-2").expect("resolve second"),
            blob
        );

        delete_diff(project.path(), "diff-2").expect("delete last diff");
        assert!(!blob.exists());
    }
}
