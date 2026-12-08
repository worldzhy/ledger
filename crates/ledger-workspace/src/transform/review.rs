//! Row-level review actions and their audit log (ADR-040).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use ledger_types::{
    derive_row_state, ColumnSchema, Determination, EntryAction, ResolutionAction, ReviewEntry,
    RowState, ScalarValue, TransformRecord, TransformStatus, DETERMINATION_COLUMN,
    REVIEW_ROW_ID_COLUMN, REVIEW_STATUS_COLUMN,
};

use super::dir;
use super::load_blocking;
use super::preview::count_states;
use super::register::row_id_of;
use crate::error::{workspace_error, ErrorCode, WorkspaceError};
use crate::store;

/// Append-only audit log of row-level review actions (ADR-040 decision four).
pub const REVIEWS_FILE: &str = "reviews.jsonl";
/// Reviewer identity recorded in the audit log. Accounts are not modeled yet.
pub const REVIEW_ACTOR: &str = "local";

/// Applies one entry action to a set of rows: appends audit lines and
/// refreshes derived counts (ADR-040 decision four).
///
/// The `_review_status` column in the result parquet is the transform's
/// immutable initial marker. Current state is derived from `reviews.jsonl`.
/// The audit log is append-only and never rewritten.
pub fn apply_entry_action(
    project_dir: &Path,
    transform_id: &str,
    row_ids: &[String],
    action: EntryAction,
    note: Option<&str>,
) -> Result<TransformRecord, WorkspaceError> {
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
    let (columns, rows) = ledger_parquet_io::read_table(&result_path)?;
    let id_index = columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
        .ok_or_else(|| WorkspaceError::InvalidRequest(String::from("result has no row ids")))?;
    let determination_index = columns
        .iter()
        .position(|column| column.name == DETERMINATION_COLUMN)
        .ok_or_else(|| {
            WorkspaceError::InvalidRequest(String::from("result has no determination column"))
        })?;
    if let EntryAction::Resolution(ResolutionAction::Resolve { column, .. }) = &action {
        validate_resolve_target(&record, &columns, column)?;
    }

    // Build row-id → position map.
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

    // Validate evidence coverage (ADR-016 decision six).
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

    // Load existing entries for state derivation.
    let reviews_path = target.join(REVIEWS_FILE);
    let existing: Vec<ReviewEntry> = store::read_jsonl(&reviews_path).unwrap_or_default();
    let mut last_entries: HashMap<&str, &EntryAction> = HashMap::new();
    for entry in &existing {
        last_entries.insert(&entry.row_id, &entry.action);
    }

    // Validate action against current state for each target row.
    for position in &targets {
        let row_id = row_id_of(&rows[*position], id_index).unwrap_or_default();
        let determination = rows[*position]
            .get(determination_index)
            .and_then(|cell| cell.as_ref())
            .and_then(|cell| match cell {
                ScalarValue::String(label) => Some(Determination::from_label(label)),
                _ => None,
            })
            .unwrap_or(Determination::Determined);
        let current = derive_row_state(determination, last_entries.get(row_id).copied());
        validate_action(current, &action)?;
    }

    // Append audit entries.
    let at = store::now();
    for position in &targets {
        let row_id = row_id_of(&rows[*position], id_index).unwrap_or_default();
        store::append_jsonl(
            &reviews_path,
            &ReviewEntry {
                result_ref: result_ref.clone(),
                row_id: row_id.to_string(),
                action: action.clone(),
                actor: REVIEW_ACTOR.to_string(),
                at: at.clone(),
                note: note.map(str::to_string),
            },
        )?;
    }

    // Re-derive counts from full entry log.
    let all_entries: Vec<ReviewEntry> = store::read_jsonl(&reviews_path)?;
    let counts = count_states(&rows, id_index, determination_index, &all_entries);
    record.review_counts = Some(counts);
    record.row_count = Some(rows.len() as u64);
    record.result_hash = Some(store::hash_file(&result_path)?);

    mirror_review_to_db(project_dir, &record)?;
    Ok(record)
}

fn validate_resolve_target(
    record: &TransformRecord,
    columns: &[ColumnSchema],
    column: &str,
) -> Result<(), WorkspaceError> {
    if !record.reviewable_columns.iter().any(|name| name == column) {
        return Err(WorkspaceError::InvalidRequest(format!(
            "column `{column}` is not declared as reviewable"
        )));
    }
    if !columns.iter().any(|candidate| candidate.name == column) {
        return Err(WorkspaceError::InvalidRequest(format!(
            "reviewable column `{column}` does not exist in the result"
        )));
    }
    Ok(())
}

/// Validates that an action is legal in the current row state (ADR-040
/// decision five).
fn validate_action(current: RowState, action: &EntryAction) -> Result<(), WorkspaceError> {
    let legal = matches!(
        (current, action),
        // Review phase: determined rows
        (RowState::ReviewPending, EntryAction::Review(_))
            | (RowState::ReviewPending, EntryAction::Takeover)
            // Rejected rows can go to resolution
            | (RowState::Rejected, EntryAction::Resolution(_))
            | (RowState::Rejected, EntryAction::Takeover)
            // Resolution phase
            | (RowState::ResolutionPending, EntryAction::Resolution(_))
            // Revert from any non-pending state
            | (RowState::Accepted, EntryAction::Revert)
            | (RowState::Rejected, EntryAction::Revert)
            | (RowState::Resolved, EntryAction::Revert)
    );
    if !legal {
        return Err(WorkspaceError::InvalidRequest(format!(
            "action is not legal in state `{}`",
            current.label()
        )));
    }
    Ok(())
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

/// Load-side review gate (ADR-038 decision four, ADR-040 decision seven).
///
/// A reviewable transform may not be delivered until every row has reached a
/// terminal state (`accepted` or `resolved`). Returns the materialized subset
/// with review bookkeeping columns stripped.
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
    let target = dir(project_dir, transform_id);
    let result_path = target.join(&result_ref);
    let (columns, rows) = ledger_parquet_io::read_table(&result_path)?;
    let id_index = columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
        .ok_or_else(|| WorkspaceError::InvalidRequest(String::from("result has no row ids")))?;
    let determination_index = columns
        .iter()
        .position(|column| column.name == DETERMINATION_COLUMN)
        .ok_or_else(|| {
            WorkspaceError::InvalidRequest(String::from("result has no determination column"))
        })?;

    // Derive current states and collect resolve values from entry log.
    let entries: Vec<ReviewEntry> =
        store::read_jsonl(&target.join(REVIEWS_FILE)).unwrap_or_default();
    let mut last: HashMap<&str, &EntryAction> = HashMap::new();
    // Map row_id → (column, value) for rows whose current state is Resolved.
    let mut resolve_overrides: HashMap<&str, (&str, &str)> = HashMap::new();
    for entry in &entries {
        last.insert(&entry.row_id, &entry.action);
        if let EntryAction::Resolution(ResolutionAction::Resolve { column, value }) = &entry.action
        {
            validate_resolve_target(&record, &columns, column)?;
            resolve_overrides.insert(&entry.row_id, (column, value));
        }
    }

    let mut blocked = 0usize;
    let mut accepted: Vec<&ledger_parquet_io::Row> = Vec::new();
    for row in &rows {
        let row_id = row_id_of(row, id_index).unwrap_or_default();
        let determination = row
            .get(determination_index)
            .and_then(|cell| cell.as_ref())
            .and_then(|cell| match cell {
                ScalarValue::String(label) => Some(Determination::from_label(label)),
                _ => None,
            })
            .unwrap_or(Determination::Determined);
        let state = derive_row_state(determination, last.get(row_id).copied());
        if state.is_terminal() {
            accepted.push(row);
        } else {
            blocked += 1;
        }
        // R21-03: remove stale overrides for rows that are no longer Resolved.
        if state != RowState::Resolved {
            resolve_overrides.remove(row_id);
        }
    }
    if blocked > 0 {
        return Err(WorkspaceError::InvalidRequest(format!(
            "{blocked} rows awaiting review for transform `{transform_id}`"
        )));
    }

    // Deliver only terminal rows, without review bookkeeping columns.
    let keep: Vec<usize> = columns
        .iter()
        .enumerate()
        .filter(|(_, column)| {
            column.name != REVIEW_ROW_ID_COLUMN
                && column.name != REVIEW_STATUS_COLUMN
                && column.name != DETERMINATION_COLUMN
        })
        .map(|(index, _)| index)
        .collect();
    let subset_columns: Vec<_> = keep.iter().map(|index| columns[*index].clone()).collect();

    let subset_rows: Vec<ledger_parquet_io::Row> = accepted
        .iter()
        .map(|row| {
            let row_id = row_id_of(row, id_index).unwrap_or_default();
            let mut cells: Vec<Option<ScalarValue>> =
                keep.iter().map(|index| row[*index].clone()).collect();
            // Apply resolve override only for rows whose current state is Resolved.
            if let Some((column_name, value)) = resolve_overrides.get(row_id) {
                let cell_position = keep
                    .iter()
                    .position(|i| columns[*i].name == *column_name)
                    .ok_or_else(|| {
                        WorkspaceError::InvalidRequest(format!(
                            "reviewable column `{column_name}` does not exist in the result"
                        ))
                    })?;
                cells[cell_position] = Some(ScalarValue::String(value.to_string()));
            }
            Ok(cells)
        })
        .collect::<Result<_, WorkspaceError>>()?;

    let hash = record.result_hash.as_deref().unwrap_or_default();
    let prefix = &hash[..hash.len().min(12)];
    let out_dir = project_dir.join(".ledger").join("tmp").join("reviewed");
    store::ensure_dir(&out_dir)?;
    let output = out_dir.join(format!("{transform_id}-{prefix}.parquet"));
    super::register::write_table(&output, &subset_columns, &subset_rows)
        .map_err(WorkspaceError::InvalidRequest)?;
    Ok(Some(output))
}
