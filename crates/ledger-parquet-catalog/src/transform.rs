//! Path and record storage for transform results (ADR-024 decision five).
//!
//! ADR-029: transform records live in `transform_run` rows; the on-disk
//! directory `.ledger/transforms/<id>/` holds only the copied parquet shards
//! (`result.parquet` / `evidence.parquet`). These helpers thin-wrap the DB so
//! callers (retention, reference checking) do not need to know about the
//! split.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use ledger_types::{
    DatasetRef, Initiator, RecordRef, ReviewCounts, TransformInput, TransformKind, TransformRecord,
    TransformStatus,
};

use super::{validate_entry_name, CatalogError};
pub const TRANSFORMS_DIR: &str = "transforms";
pub const EVIDENCE_FILE: &str = "evidence.parquet";
/// Transform records kept per project before older ones are pruned.
pub const RETAINED_TRANSFORMS_PER_PROJECT: usize = 50;

fn transforms_root(project_dir: &Path) -> PathBuf {
    super::ledger_dir(project_dir).join(TRANSFORMS_DIR)
}

/// Directory holding one transform record's copied parquet artifacts.
pub fn transform_dir(project_dir: &Path, transform_id: &str) -> PathBuf {
    transforms_root(project_dir).join(transform_id)
}

fn db_error(error: ledger_db::DbError) -> CatalogError {
    CatalogError::Conflict(format!("ledger.db: {error}"))
}

/// Loads one transform record by id from ledger.db, rejecting traversal.
pub fn load_transform(
    project_dir: &Path,
    transform_id: &str,
) -> Result<TransformRecord, CatalogError> {
    validate_entry_name(transform_id)?;
    let transform_id = transform_id.to_string();
    ledger_db::run_sync(project_dir, move |pool| {
        let transform_id = transform_id.clone();
        Box::pin(async move {
            let row = ledger_db::get_transform_run(&pool, &transform_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?
                .ok_or_else(|| {
                    ledger_db::DbError::Other(format!("transform `{transform_id}` not found"))
                })?;
            row_to_record(&row).map_err(|e| ledger_db::DbError::Other(format!("row decode: {e}")))
        })
    })
    .map_err(db_error)
}

/// Lists transform records newest first, sourced from ledger.db.
pub fn list_transforms(project_dir: &Path) -> Result<Vec<TransformRecord>, CatalogError> {
    list_transforms_by_kind(project_dir, None)
}

/// Lists transform records of one kind (or every kind when `kind` is `None`),
/// newest first.
pub fn list_transforms_by_kind(
    project_dir: &Path,
    kind: Option<TransformKind>,
) -> Result<Vec<TransformRecord>, CatalogError> {
    let limit = RETAINED_TRANSFORMS_PER_PROJECT * 2;
    ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move {
            let rows = match kind {
                Some(kind) => {
                    ledger_db::list_transform_runs_by_kind(&pool, kind.as_str(), limit).await
                }
                None => ledger_db::list_transform_runs(&pool, limit).await,
            }
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            let mut out = Vec::with_capacity(rows.len());
            for row in rows {
                out.push(
                    row_to_record(&row)
                        .map_err(|e| ledger_db::DbError::Other(format!("row decode: {e}")))?,
                );
            }
            Ok(out)
        })
    })
    .map_err(db_error)
}

/// Removes transform records beyond the retention bound.
///
/// A record still referenced as an input by another transform is kept so
/// provenance never dangles — both when a record cites a prior transform record
/// directly and when a DAG transform cites its upstream product as a
/// [`DatasetRef::TransformResult`] table (ADR-038). Failures are ignored:
/// retention must not fail a completed run.
pub fn prune_transforms(project_dir: &Path) -> Result<(), CatalogError> {
    let records = list_transforms(project_dir)?;
    if records.len() <= RETAINED_TRANSFORMS_PER_PROJECT {
        return Ok(());
    }
    let referenced: HashSet<&str> = records
        .iter()
        .flat_map(|record| record.inputs.iter())
        .filter_map(|input| match &input.table {
            DatasetRef::TransformResult { transform_id, .. } => Some(transform_id.as_str()),
            _ => None,
        })
        .collect();
    // A frozen task DAG pins the products it delivers or consumes, so it is a
    // reference just like another transform's input.
    let dags = super::resolve::task_dags(project_dir)?;
    // Newest-first ordering (list_transforms already sorts by started_at desc).
    for record in records.iter().skip(RETAINED_TRANSFORMS_PER_PROJECT) {
        if referenced.contains(record.transform_id.as_str()) {
            continue;
        }
        let product = serde_json::json!({
            "kind": "transformResult",
            "transformId": record.transform_id,
            "semanticHash": record.semantic_hash.clone().unwrap_or_default(),
        });
        if dags
            .iter()
            .any(|dag| super::resolve::dag_mentions(dag, &product))
        {
            continue;
        }
        let _ = std::fs::remove_dir_all(transform_dir(project_dir, &record.transform_id));
        let id = record.transform_id.clone();
        let _ = ledger_db::run_sync(project_dir, move |pool| {
            let id = id.clone();
            Box::pin(async move {
                let _ = ledger_db::delete_transform_run(&pool, &id).await;
                Ok(())
            })
        });
    }
    Ok(())
}

/// Whether any transform record declares this table as an input. Retention and
/// deletion use it so a batch or transform product a transform consumed is
/// never removed underneath its record (ADR-016 decision six).
pub fn referenced_by_transform(
    project_dir: &Path,
    table: &DatasetRef,
) -> Result<bool, CatalogError> {
    for record in list_transforms(project_dir)? {
        if record.inputs.iter().any(|input| &input.table == table) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Converts a ledger.db `transform_run` row back into the workspace record.
/// Kept here so the catalog crate can read transforms without pulling the
/// workspace crate in.
fn row_to_record(row: &ledger_db::TransformRunRow) -> Result<TransformRecord, String> {
    let inputs: Vec<TransformInput> =
        serde_json::from_value(row.inputs.clone()).map_err(|e| format!("decode inputs: {e}"))?;
    let reviewable_columns: Vec<String> = serde_json::from_value(row.reviewable_columns.clone())
        .map_err(|e| format!("decode reviewable columns: {e}"))?;
    let review_counts: Option<ReviewCounts> = row
        .review_counts
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let error_code = row.error_code.as_ref().map(|s| {
        serde_json::from_value(serde_json::json!(s)).unwrap_or(ledger_types::ErrorCode::Internal)
    });
    let initiated_by: Initiator =
        serde_json::from_value(row.initiated_by.clone()).unwrap_or(Initiator::Manual);
    let retry_of: Option<RecordRef> = row
        .retry_of
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let schema: Option<Vec<ledger_types::ColumnSchema>> = row
        .schema
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    Ok(TransformRecord {
        transform_id: row.transform_id.clone(),
        kind: TransformKind::from_stored(&row.kind)?,
        node_id: row.node_id.clone(),
        parent_run_id: row.parent_run_id.clone(),
        name: row.name.clone(),
        implementation: row.implementation.clone(),
        script_hash: row.script_hash.clone(),
        requires_review: row.requires_review,
        reviewable_columns,
        inputs,
        schema,
        row_count: row.row_count.map(|n| n as u64),
        bytes: row.bytes.map(|n| n as u64),
        result_ref: row.result_ref.clone(),
        result_hash: row.result_hash.clone(),
        semantic_hash: row.semantic_hash.clone(),
        evidence_ref: row.evidence_ref.clone(),
        review_counts,
        status: TransformStatus::from_stored(&row.status)?,
        error_code,
        initiated_by,
        retry_of,
        max_rows: row.max_rows.map(|n| n as u64),
        started_at: row.started_at.clone(),
        finished_at: row.finished_at.clone(),
    })
}
