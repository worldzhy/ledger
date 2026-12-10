//! Row-level review actions backed by the ordered SQLite log (ADR-040/044).

use std::collections::{HashMap, HashSet};
use std::path::Path;

use ledger_types::{
    derive_row_state, ColumnSchema, Determination, EntryAction, ResolutionAction, ReviewEntry,
    RowState, ScalarValue, TransformRecord, TransformStatus, DETERMINATION_COLUMN,
    REVIEW_ROW_ID_COLUMN, REVIEW_STATUS_COLUMN,
};

use super::load_blocking;
use super::register::row_id_of;
use crate::error::WorkspaceError;
use crate::store;
use ledger_parquet_catalog as catalog;

/// Reviewer identity recorded in the audit log. Accounts are not modeled yet.
pub const REVIEW_ACTOR: &str = "local";

/// Validates and appends one batch atomically. The result and evidence Parquet
/// blobs and all transform hashes remain unchanged; current state and counts
/// are projections of the ordered database entries.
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
    let record = load_blocking(project_dir, transform_id)?;
    if record.status != TransformStatus::Succeeded || !record.requires_review {
        return Err(WorkspaceError::InvalidRequest(format!(
            "transform `{transform_id}` has no reviewable result"
        )));
    }
    let result_hash = record.result_hash.clone().ok_or_else(|| {
        WorkspaceError::InvalidRequest(format!("transform `{transform_id}` has no result"))
    })?;
    let result_path = catalog::resolve_transform_result(project_dir, transform_id)?;
    let evidence_path = catalog::resolve_transform_evidence(project_dir, transform_id)?;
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

    let (evidence_columns, evidence_rows) = ledger_parquet_io::read_table(&evidence_path)?;
    let evidence_index = evidence_columns
        .iter()
        .position(|column| column.name == REVIEW_ROW_ID_COLUMN)
        .ok_or_else(|| WorkspaceError::InvalidRequest(String::from("evidence has no row ids")))?;
    let covered: HashSet<&str> = evidence_rows
        .iter()
        .filter_map(|row| row_id_of(row, evidence_index))
        .collect();
    let mut prepared = Vec::with_capacity(targets.len());
    for position in targets {
        let row = &rows[position];
        let row_id = row_id_of(row, id_index).unwrap_or_default().to_string();
        if !covered.contains(row_id.as_str()) {
            return Err(WorkspaceError::InvalidRequest(format!(
                "no evidence for row {row_id}"
            )));
        }
        let determination = row
            .get(determination_index)
            .and_then(|cell| cell.as_ref())
            .and_then(|cell| match cell {
                ScalarValue::String(label) => Some(Determination::from_label(label)),
                _ => None,
            })
            .unwrap_or(Determination::Determined);
        prepared.push((row_id, determination));
    }

    let at = store::now();
    let action_for_append = action.clone();
    let note = note.map(str::to_string);
    let transform_id_owned = transform_id.to_string();
    ledger_db::run_sync(project_dir, move |pool| {
        let transform_id = transform_id_owned.clone();
        let result_hash = result_hash.clone();
        let action = action_for_append.clone();
        let note = note.clone();
        let prepared = prepared.clone();
        let at = at.clone();
        Box::pin(async move {
            ledger_db::review::append(
                &pool,
                &transform_id,
                &result_hash,
                move |existing, _next_sequence| {
                    let mut last_entries: HashMap<&str, &EntryAction> = HashMap::new();
                    for entry in existing {
                        last_entries.insert(&entry.row_id, &entry.action);
                    }
                    let mut drafts = Vec::with_capacity(prepared.len());
                    for (row_id, determination) in prepared {
                        let current = derive_row_state(
                            determination,
                            last_entries.get(row_id.as_str()).copied(),
                        );
                        validate_action(current, &action)
                            .map_err(|error| ledger_db::DbError::Other(error.to_string()))?;
                        drafts.push(ledger_db::review::ReviewEntryDraft {
                            row_id,
                            action: action.clone(),
                            actor: REVIEW_ACTOR.to_string(),
                            at: at.clone(),
                            note: note.clone(),
                        });
                    }
                    Ok(drafts)
                },
            )
            .await?;
            Ok(())
        })
    })
    .map_err(WorkspaceError::from)?;

    Ok(load_blocking(project_dir, transform_id)?)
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

/// Validates that an action is legal in the current row state.
fn validate_action(current: RowState, action: &EntryAction) -> Result<(), WorkspaceError> {
    let legal = matches!(
        (current, action),
        (RowState::ReviewPending, EntryAction::Review(_))
            | (RowState::ReviewPending, EntryAction::Takeover)
            | (RowState::Rejected, EntryAction::Resolution(_))
            | (RowState::Rejected, EntryAction::Takeover)
            | (RowState::ResolutionPending, EntryAction::Resolution(_))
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

/// Audit log of review actions on one transform, oldest first.
pub fn review_entries(
    project_dir: &Path,
    transform_id: &str,
) -> Result<Vec<ReviewEntry>, WorkspaceError> {
    store::validate_id(transform_id)?;
    let transform_id = transform_id.to_string();
    ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move { ledger_db::review::list(&pool, &transform_id).await })
    })
    .map_err(WorkspaceError::from)
}

/// Materializes the terminal reviewed subset into Parquet staging without
/// changing the source result. Non-reviewable transforms return `None`.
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
    let result_path = catalog::resolve_transform_result(project_dir, transform_id)?;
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

    let entries = review_entries(project_dir, transform_id)?;
    let mut last: HashMap<&str, &EntryAction> = HashMap::new();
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
        if state != RowState::Resolved {
            resolve_overrides.remove(row_id);
        }
    }
    if blocked > 0 {
        return Err(WorkspaceError::InvalidRequest(format!(
            "{blocked} rows awaiting review for transform `{transform_id}`"
        )));
    }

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

    let out_dir = catalog::review_staging_dir(project_dir, transform_id)?;
    store::ensure_dir(&out_dir)?;
    let output = out_dir.join("subset.parquet");
    super::register::write_table(&output, &subset_columns, &subset_rows)
        .map_err(WorkspaceError::InvalidRequest)?;
    Ok(Some(output))
}
