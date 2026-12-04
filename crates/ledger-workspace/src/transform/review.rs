//! Row-level review actions and their audit log.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use ledger_types::{
    ReviewEntry, ReviewStatus, ScalarValue, TransformRecord, TransformStatus, REVIEW_ROW_ID_COLUMN,
    REVIEW_STATUS_COLUMN,
};

use super::dir;
use super::load_blocking;
use super::preview::count_statuses;
use super::register::{row_id_of, write_table};
use crate::error::{workspace_error, ErrorCode, WorkspaceError};
use crate::store;

/// Append-only audit log of row-level review actions (ADR-016 decision four).
pub const REVIEWS_FILE: &str = "reviews.jsonl";
/// Reviewer identity recorded in the audit log. Accounts are not modeled yet.
pub const REVIEW_ACTOR: &str = "local";

/// Applies one review action to a set of rows: rewrites the status column,
/// appends audit lines and refreshes counts (ADR-016 decision four).
///
/// Rows keep `pending` until the action succeeds in full; the audit log is
/// append-only and never rewritten.
pub fn set_review_status(
    project_dir: &Path,
    transform_id: &str,
    row_ids: &[String],
    action: ReviewStatus,
    note: Option<&str>,
) -> Result<TransformRecord, WorkspaceError> {
    if action == ReviewStatus::Pending {
        return Err(WorkspaceError::InvalidRequest(String::from(
            "pending is not a review action",
        )));
    }
    if row_ids.is_empty() {
        return Err(WorkspaceError::InvalidRequest(String::from(
            "select at least one row",
        )));
    }
    let mut record = load_blocking(project_dir, transform_id)?;
    if record.status != TransformStatus::Succeeded || !record.requires_review {
        return Err(WorkspaceError::InvalidRequest(format!(
            "transform `{transform_id}` has no reviewable result"
        )));
    }
    let result_ref = record.result_ref.clone().ok_or_else(|| {
        WorkspaceError::InvalidRequest(format!("transform `{transform_id}` has no result"))
    })?;
    let evidence_ref = record.evidence_ref.clone().ok_or_else(|| {
        WorkspaceError::InvalidRequest(format!("transform `{transform_id}` has no evidence"))
    })?;
    let target = dir(project_dir, transform_id);
    if !target.join(&evidence_ref).is_file() {
        return Err(WorkspaceError::InvalidRequest(format!(
            "evidence for transform `{transform_id}` is missing"
        )));
    }
    let result_path = target.join(&result_ref);
    let (columns, mut rows) = ledger_parquet_io::read_table(&result_path)?;
    let id_index = columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
        .ok_or_else(|| WorkspaceError::InvalidRequest(String::from("result has no row ids")))?;
    let status_index = columns
        .iter()
        .position(|column| column.name == REVIEW_STATUS_COLUMN)
        .ok_or_else(|| {
            WorkspaceError::InvalidRequest(String::from("result has no review status"))
        })?;

    let positions: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(position, row)| row_id_of(row, id_index).map(|id| (id, position)))
        .collect();
    let mut targets: Vec<usize> = Vec::with_capacity(row_ids.len());
    for id in row_ids {
        let position = *positions
            .get(id.as_str())
            .ok_or_else(|| WorkspaceError::InvalidRequest(format!("row not found: {id}")))?;
        if !targets.contains(&position) {
            targets.push(position);
        }
    }

    // Decision six: a row without locatable evidence never leaves `pending`.
    let (evidence_columns, evidence_rows) =
        ledger_parquet_io::read_table(&target.join(&evidence_ref))?;
    let evidence_index = evidence_columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
        .ok_or_else(|| WorkspaceError::InvalidRequest(String::from("evidence has no row ids")))?;
    let covered: HashSet<&str> = evidence_rows
        .iter()
        .filter_map(|row| row_id_of(row, evidence_index))
        .collect();
    for position in &targets {
        let id = row_id_of(&rows[*position], id_index).unwrap_or_default();
        if !covered.contains(id) {
            return Err(WorkspaceError::InvalidRequest(format!(
                "no evidence for row {id}"
            )));
        }
    }

    let label = action.label().to_string();
    for position in &targets {
        rows[*position][status_index] = Some(ScalarValue::String(label.clone()));
    }
    write_table(&result_path, &columns, &rows).map_err(WorkspaceError::InvalidRequest)?;

    let reviews_path = target.join(REVIEWS_FILE);
    let at = store::now();
    for position in &targets {
        let row_id = row_id_of(&rows[*position], id_index).unwrap_or_default();
        store::append_jsonl(
            &reviews_path,
            &ReviewEntry {
                result_ref: result_ref.clone(),
                row_id: row_id.to_string(),
                action,
                actor: REVIEW_ACTOR.to_string(),
                at: at.clone(),
                note: note.map(str::to_string),
            },
        )?;
    }

    record.review_counts = Some(count_statuses(&rows, status_index));
    record.row_count = Some(rows.len() as u64);
    record.result_hash = Some(store::hash_file(&result_path)?);

    // ADR-029: DB is the source of truth. Mutation must succeed or the call
    // returns an error — no best-effort shadow writes.
    mirror_review_to_db(project_dir, &record)?;
    Ok(record)
}

fn mirror_review_to_db(
    project_dir: &Path,
    record: &ledger_types::TransformRecord,
) -> Result<(), WorkspaceError> {
    let review_counts_json = record
        .review_counts
        .as_ref()
        .and_then(|r| serde_json::to_value(r).ok());
    let transform_id = record.transform_id.clone();
    let row_count = record.row_count;
    let result_hash = record.result_hash.clone();
    let target = dir(project_dir, &transform_id);
    let project_dir_owned = project_dir.to_path_buf();
    ledger_db::run_sync(&project_dir_owned.clone(), move |pool| {
        let review_counts_json = review_counts_json.clone();
        let transform_id = transform_id.clone();
        let result_hash = result_hash.clone();
        let target = target.clone();
        let project_dir_owned = project_dir_owned.clone();
        Box::pin(async move {
            // Review rewrites the result parquet, so the blob index row must
            // exist before transform_run.result_hash can reference it.
            if let (Some(hash), Some(rows)) = (&result_hash, row_count) {
                let size = std::fs::metadata(target.join("result.parquet"))
                    .map(|m| m.len() as i64)
                    .unwrap_or(0);
                let store = ledger_db::ParquetStore::new(&project_dir_owned, pool.clone())
                    .await
                    .map_err(|e| ledger_db::DbError::Other(format!("parquet store: {e}")))?;
                store
                    .touch_index(hash, size, Some(rows as i64))
                    .await
                    .map_err(|e| ledger_db::DbError::Other(format!("touch result: {e}")))?;
            }
            ledger_db::update_transform_review(
                &pool,
                &transform_id,
                review_counts_json.as_ref(),
                row_count,
                result_hash.as_deref(),
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            Ok(())
        })
    })
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

/// Audit log of review actions on one transform, oldest first.
pub fn review_entries(
    project_dir: &Path,
    transform_id: &str,
) -> Result<Vec<ReviewEntry>, WorkspaceError> {
    store::validate_id(transform_id)?;
    store::read_jsonl(&dir(project_dir, transform_id).join(REVIEWS_FILE))
}

/// Load-side review gate (ADR-038 decision four).
///
/// A reviewable transform may not be delivered until every row has left
/// `pending`/`deferred`; otherwise the caller is told how many rows still
/// await review. Once clear, the accepted subset is materialized to a
/// deterministic file under `.ledger/tmp/reviewed/` with the reserved
/// `_row_id` / `_review_status` columns stripped, so preview and execute both
/// read exactly the same rows.
///
/// Returns `None` when the transform does not require review.
pub fn reviewed_subset(
    project_dir: &Path,
    transform_id: &str,
) -> Result<Option<std::path::PathBuf>, WorkspaceError> {
    let record = load_blocking(project_dir, transform_id)?;
    if record.status != TransformStatus::Succeeded {
        return Err(WorkspaceError::InvalidRequest(format!(
            "transform `{transform_id}` did not produce a result"
        )));
    }
    if !record.requires_review {
        return Ok(None);
    }
    let result_ref = record.result_ref.clone().ok_or_else(|| {
        WorkspaceError::InvalidRequest(format!("transform `{transform_id}` has no result"))
    })?;
    let result_path = dir(project_dir, transform_id).join(&result_ref);
    let (columns, rows) = ledger_parquet_io::read_table(&result_path)?;
    let status_index = columns
        .iter()
        .position(|column| column.name == REVIEW_STATUS_COLUMN)
        .ok_or_else(|| {
            WorkspaceError::InvalidRequest(String::from("result has no review status"))
        })?;

    let mut blocked = 0usize;
    let mut accepted: Vec<&ledger_parquet_io::Row> = Vec::new();
    for row in &rows {
        match row
            .get(status_index)
            .and_then(|cell| cell.as_ref())
            .and_then(|cell| match cell {
                ScalarValue::String(label) => Some(label.as_str()),
                _ => None,
            })
            .unwrap_or(ReviewStatus::Pending.label())
        {
            label if label == ReviewStatus::Accepted.label() => accepted.push(row),
            label if label == ReviewStatus::Rejected.label() => {}
            _ => blocked += 1,
        }
    }
    if blocked > 0 {
        return Err(WorkspaceError::InvalidRequest(format!(
            "{blocked} rows awaiting review for transform `{transform_id}`"
        )));
    }

    // Deliver only the effective rows, without the review bookkeeping columns.
    let keep: Vec<usize> = columns
        .iter()
        .enumerate()
        .filter(|(_, column)| {
            column.name != REVIEW_ROW_ID_COLUMN && column.name != REVIEW_STATUS_COLUMN
        })
        .map(|(index, _)| index)
        .collect();
    let subset_columns: Vec<_> = keep.iter().map(|index| columns[*index].clone()).collect();
    let subset_rows: Vec<ledger_parquet_io::Row> = accepted
        .iter()
        .map(|row| keep.iter().map(|index| row[*index].clone()).collect())
        .collect();

    let hash = record.result_hash.as_deref().unwrap_or_default();
    let prefix = &hash[..hash.len().min(12)];
    let out_dir = project_dir.join(".ledger").join("tmp").join("reviewed");
    store::ensure_dir(&out_dir)?;
    let output = out_dir.join(format!("{transform_id}-{prefix}.parquet"));
    super::register::write_table(&output, &subset_columns, &subset_rows)
        .map_err(WorkspaceError::InvalidRequest)?;
    Ok(Some(output))
}
