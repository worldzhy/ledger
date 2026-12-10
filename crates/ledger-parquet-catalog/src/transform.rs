//! Transform records and their content-addressed Parquet projections.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use ledger_types::{
    derive_row_state, DatasetRef, Determination, EntryAction, Initiator, RecordRef, ReviewCounts,
    ReviewEntry, RowState, ScalarValue, TransformInput, TransformKind, TransformRecord,
    TransformStatus, DETERMINATION_COLUMN, REVIEW_ROW_ID_COLUMN,
};

use super::{validate_entry_name, CatalogError};

/// Transform records kept per project before older ones are pruned.
pub const RETAINED_TRANSFORMS_PER_PROJECT: usize = 50;

fn db_error(error: ledger_db::DbError) -> CatalogError {
    CatalogError::Conflict(format!("ledger.db: {error}"))
}

/// Loads one transform record by id from ledger.db, rejecting traversal.
pub fn load_transform(
    project_dir: &Path,
    transform_id: &str,
) -> Result<TransformRecord, CatalogError> {
    validate_entry_name(transform_id)?;
    let project = project_dir.to_path_buf();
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
            let entries = if row.requires_review {
                ledger_db::review::list(&pool, &transform_id).await?
            } else {
                Vec::new()
            };
            row_to_record(&project, &row, &entries)
                .map_err(|e| ledger_db::DbError::Other(format!("row decode: {e}")))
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
    let project = project_dir.to_path_buf();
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
                let entries = if row.requires_review {
                    ledger_db::review::list(&pool, &row.transform_id).await?
                } else {
                    Vec::new()
                };
                out.push(
                    row_to_record(&project, &row, &entries)
                        .map_err(|e| ledger_db::DbError::Other(format!("row decode: {e}")))?,
                );
            }
            Ok(out)
        })
    })
    .map_err(db_error)
}

/// Removes transform records beyond the retention bound. A record still
/// referenced by another transform or a frozen task is kept. Records with an
/// immutable Review audit log are also kept. Unreferenced result and evidence
/// blobs are reclaimed only after their row is deleted.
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
    let dags = super::resolve::task_dags(project_dir)?;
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
        let id = record.transform_id.clone();
        let deleted = ledger_db::run_sync(project_dir, move |pool| {
            let id = id.clone();
            Box::pin(async move {
                if ledger_db::review::has_entries(&pool, &id).await? {
                    return Ok(false);
                }
                ledger_db::delete_transform_run(&pool, &id).await?;
                Ok(true)
            })
        })
        .map_err(db_error)?;
        if deleted {
            for hash in [&record.result_hash, &record.evidence_hash]
                .into_iter()
                .flatten()
            {
                let _ = super::listing::reclaim_parquet_if_unreferenced(project_dir, hash);
            }
        }
    }
    Ok(())
}

/// Whether any transform record declares this table as an input.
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

fn derive_review_counts(
    project_dir: &Path,
    row: &ledger_db::TransformRunRow,
    entries: &[ReviewEntry],
) -> Result<Option<ReviewCounts>, String> {
    if !row.requires_review || row.status != TransformStatus::Succeeded.as_str() {
        return Ok(None);
    }
    let hash = row
        .result_hash
        .as_deref()
        .ok_or_else(|| String::from("reviewable transform has no result hash"))?;
    let path = super::resolve::resolve_parquet_hash(project_dir, hash)
        .map_err(|error| error.to_string())?;
    let (columns, rows) =
        ledger_parquet_io::read_table(&path).map_err(|error| error.to_string())?;
    let id_index = columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
        .ok_or_else(|| String::from("reviewable result has no row ids"))?;
    let determination_index = columns
        .iter()
        .position(|column| column.name == DETERMINATION_COLUMN)
        .ok_or_else(|| String::from("reviewable result has no determination column"))?;

    let mut last: HashMap<&str, &EntryAction> = HashMap::new();
    for entry in entries {
        last.insert(&entry.row_id, &entry.action);
    }
    let mut counts = ReviewCounts::default();
    for row in rows {
        let row_id = match row.get(id_index) {
            Some(Some(ScalarValue::String(id))) => id.as_str(),
            _ => "",
        };
        let determination = row
            .get(determination_index)
            .and_then(|cell| cell.as_ref())
            .and_then(|cell| match cell {
                ScalarValue::String(label) => Some(Determination::from_label(label)),
                _ => None,
            })
            .unwrap_or(Determination::Determined);
        match derive_row_state(determination, last.get(row_id).copied()) {
            RowState::ReviewPending => counts.review_pending += 1,
            RowState::Accepted => counts.accepted += 1,
            RowState::Rejected => counts.rejected += 1,
            RowState::ResolutionPending => counts.resolution_pending += 1,
            RowState::Resolved => counts.resolved += 1,
        }
    }
    Ok(Some(counts))
}

/// Converts a ledger.db `transform_run` row back into the workspace record.
fn row_to_record(
    project_dir: &Path,
    row: &ledger_db::TransformRunRow,
    entries: &[ReviewEntry],
) -> Result<TransformRecord, String> {
    let inputs: Vec<TransformInput> =
        serde_json::from_value(row.inputs.clone()).map_err(|e| format!("decode inputs: {e}"))?;
    let reviewable_columns: Vec<String> = serde_json::from_value(row.reviewable_columns.clone())
        .map_err(|e| format!("decode reviewable columns: {e}"))?;
    let review_counts = derive_review_counts(project_dir, row, entries)?;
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
        result_hash: row.result_hash.clone(),
        semantic_hash: row.semantic_hash.clone(),
        evidence_hash: row.evidence_hash.clone(),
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
