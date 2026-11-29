//! Row-level review actions and their audit log.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use ledger_types::{
    AnalysisRecord, AnalysisStatus, ReviewEntry, ReviewStatus, ScalarValue, REVIEW_ROW_ID_COLUMN,
    REVIEW_STATUS_COLUMN,
};

use super::dir;
use super::load_from_manifest;
use super::preview::count_statuses;
use super::register::{row_id_of, write_table};
use crate::error::DataError;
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
    analysis_id: &str,
    row_ids: &[String],
    action: ReviewStatus,
    note: Option<&str>,
) -> Result<AnalysisRecord, DataError> {
    if action == ReviewStatus::Pending {
        return Err(DataError::InvalidRequest(String::from(
            "pending is not a review action",
        )));
    }
    if row_ids.is_empty() {
        return Err(DataError::InvalidRequest(String::from(
            "select at least one row",
        )));
    }
    let mut record = load_from_manifest(project_dir, analysis_id)?;
    if record.status != AnalysisStatus::Succeeded || !record.flow.requires_review {
        return Err(DataError::InvalidRequest(format!(
            "analysis `{analysis_id}` has no reviewable result"
        )));
    }
    let result_ref = record.result_ref.clone().ok_or_else(|| {
        DataError::InvalidRequest(format!("analysis `{analysis_id}` has no result"))
    })?;
    let evidence_ref = record.evidence_ref.clone().ok_or_else(|| {
        DataError::InvalidRequest(format!("analysis `{analysis_id}` has no evidence"))
    })?;
    let target = dir(project_dir, analysis_id);
    if !target.join(&evidence_ref).is_file() {
        return Err(DataError::InvalidRequest(format!(
            "evidence for analysis `{analysis_id}` is missing"
        )));
    }
    let result_path = target.join(&result_ref);
    let (columns, mut rows) = ledger_parquet_io::read_table(&result_path)?;
    let id_index = columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
        .ok_or_else(|| DataError::InvalidRequest(String::from("result has no row ids")))?;
    let status_index = columns
        .iter()
        .position(|column| column.name == REVIEW_STATUS_COLUMN)
        .ok_or_else(|| DataError::InvalidRequest(String::from("result has no review status")))?;

    let positions: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .filter_map(|(position, row)| row_id_of(row, id_index).map(|id| (id, position)))
        .collect();
    let mut targets: Vec<usize> = Vec::with_capacity(row_ids.len());
    for id in row_ids {
        let position = *positions
            .get(id.as_str())
            .ok_or_else(|| DataError::InvalidRequest(format!("row not found: {id}")))?;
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
        .ok_or_else(|| DataError::InvalidRequest(String::from("evidence has no row ids")))?;
    let covered: HashSet<&str> = evidence_rows
        .iter()
        .filter_map(|row| row_id_of(row, evidence_index))
        .collect();
    for position in &targets {
        let id = row_id_of(&rows[*position], id_index).unwrap_or_default();
        if !covered.contains(id) {
            return Err(DataError::InvalidRequest(format!(
                "no evidence for row {id}"
            )));
        }
    }

    let label = action.label().to_string();
    for position in &targets {
        rows[*position][status_index] = Some(ScalarValue::String(label.clone()));
    }
    write_table(&result_path, &columns, &rows).map_err(DataError::InvalidRequest)?;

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
    const MANIFEST_FILE: &str = "manifest.json";
    store::write_json(&target.join(MANIFEST_FILE), &record)?;

    // ADR-029: best-effort mirror the review mutation to ledger.db so reads
    // via `analysis::load` / `analysis::list` see the fresh counts. Failure
    // here is non-fatal — the manifest.json write above is source of truth
    // until the read path is fully cut over.
    if let Err(e) = mirror_review_to_db(project_dir, &record) {
        eprintln!("warn: ledger.db review mirror failed (non-fatal): {e}");
    }
    Ok(record)
}

fn mirror_review_to_db(
    project_dir: &Path,
    record: &ledger_types::AnalysisRecord,
) -> Result<(), ledger_db::DbError> {
    let review_counts_json = record
        .review_counts
        .as_ref()
        .and_then(|r| serde_json::to_value(r).ok());
    let analysis_id = record.analysis_id.clone();
    let row_count = record.row_count;
    let result_hash = record.result_hash.clone();
    ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move {
            ledger_db::update_analysis_run_review(
                &pool,
                &analysis_id,
                review_counts_json.as_ref(),
                row_count,
                result_hash.as_deref(),
            )
            .await?;
            Ok(())
        })
    })
}

/// Audit log of review actions on one analysis, oldest first.
pub fn review_entries(
    project_dir: &Path,
    analysis_id: &str,
) -> Result<Vec<ReviewEntry>, DataError> {
    store::validate_id(analysis_id)?;
    store::read_jsonl(&dir(project_dir, analysis_id).join(REVIEWS_FILE))
}
