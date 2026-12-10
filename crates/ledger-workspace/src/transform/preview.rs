//! Bounded previews of transform results.

use std::collections::HashMap;
use std::path::Path;

use ledger_types::{
    cell_text, derive_row_state, ArtifactPreview, Determination, EntryAction, PreviewKind,
    RowState, ScalarValue, DETERMINATION_COLUMN, REVIEW_ROW_ID_COLUMN, REVIEW_STATUS_COLUMN,
};

use super::load_blocking;
use super::register::row_id_of;
use crate::error::WorkspaceError;
use ledger_parquet_catalog as catalog;

/// Rows returned by one review preview (ADR-006: bounded reads only).
pub const PREVIEW_ROWS: usize = 200;

/// Bounded preview of one transform result, optionally filtered to a single
/// derived row state (ADR-040).
pub fn preview(
    project_dir: &Path,
    transform_id: &str,
    status: Option<String>,
    limit: Option<usize>,
) -> Result<ArtifactPreview, WorkspaceError> {
    let record = load_blocking(project_dir, transform_id)?;
    let result_hash = record.result_hash.clone().ok_or_else(|| {
        WorkspaceError::InvalidRequest(format!("transform `{transform_id}` has no result"))
    })?;
    let path = catalog::resolve_transform_result(project_dir, transform_id)?;
    let display_path = format!("parquet/{result_hash}.parquet");
    let limit = limit.unwrap_or(PREVIEW_ROWS).clamp(1, PREVIEW_ROWS);

    match status {
        None => {
            // No filter: bounded preview, then replace _review_status with
            // derived state labels.
            let mut artifact = crate::preview::read_parquet(&path, display_path.clone(), limit)?;

            let entries = super::review::review_entries(project_dir, transform_id)?;
            let mut last: HashMap<&str, &EntryAction> = HashMap::new();
            for entry in &entries {
                last.insert(&entry.row_id, &entry.action);
            }

            let id_idx = artifact
                .headers
                .iter()
                .position(|h| h == REVIEW_ROW_ID_COLUMN);
            let det_idx = artifact
                .headers
                .iter()
                .position(|h| h == DETERMINATION_COLUMN);
            let status_idx = artifact
                .headers
                .iter()
                .position(|h| h == REVIEW_STATUS_COLUMN);

            if let (Some(id_idx), Some(status_idx)) = (id_idx, status_idx) {
                for row in &mut artifact.rows {
                    let row_id = row.get(id_idx).map(|s| s.as_str()).unwrap_or("");
                    let determination = det_idx
                        .and_then(|idx| row.get(idx))
                        .map(|label| Determination::from_label(label))
                        .unwrap_or(Determination::Determined);
                    let state = derive_row_state(determination, last.get(row_id).copied());
                    if status_idx < row.len() {
                        row[status_idx] = state.label().to_string();
                    }
                }
            }

            Ok(artifact)
        }
        Some(status_filter) => {
            // Filter by derived state: read the full table and the ordered DB log.
            let (columns, rows) = ledger_parquet_io::read_table(&path)?;
            let id_index = columns
                .iter()
                .position(|column| column.name == REVIEW_ROW_ID_COLUMN);
            let determination_index = columns
                .iter()
                .position(|column| column.name == DETERMINATION_COLUMN);

            // Load review entries for state derivation.
            let entries = super::review::review_entries(project_dir, transform_id)?;
            let mut last: HashMap<&str, &EntryAction> = HashMap::new();
            for entry in &entries {
                last.insert(&entry.row_id, &entry.action);
            }

            let status_column_index = columns
                .iter()
                .position(|column| column.name == REVIEW_STATUS_COLUMN);

            let headers: Vec<String> = columns.iter().map(|c| c.name.clone()).collect();
            let mut matched: Vec<Vec<String>> = Vec::new();
            let mut truncated = false;

            for row in &rows {
                let row_state = match (id_index, determination_index) {
                    (Some(id_idx), Some(det_idx)) => {
                        let row_id = row_id_of(row, id_idx).unwrap_or_default();
                        let determination = row
                            .get(det_idx)
                            .and_then(|cell| cell.as_ref())
                            .and_then(|cell| match cell {
                                ScalarValue::String(label) => {
                                    Some(Determination::from_label(label))
                                }
                                _ => None,
                            })
                            .unwrap_or(Determination::Determined);
                        derive_row_state(determination, last.get(row_id).copied())
                    }
                    _ => RowState::ReviewPending,
                };

                // "resolution_pending" filter also matches rejected rows
                // (they belong in the resolution queue).
                let matches_filter = row_state.label() == status_filter
                    || (status_filter == "resolution_pending" && row_state == RowState::Rejected);

                if matches_filter {
                    if matched.len() >= limit {
                        truncated = true;
                        break;
                    }
                    let mut cells: Vec<String> = row.iter().map(cell_text).collect();
                    // Replace _review_status with the derived state label.
                    if let Some(idx) = status_column_index {
                        if idx < cells.len() {
                            cells[idx] = row_state.label().to_string();
                        }
                    }
                    matched.push(cells);
                }
            }

            let bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            Ok(ArtifactPreview {
                path: display_path,
                kind: PreviewKind::Table,
                bytes,
                truncated,
                text: None,
                headers,
                rows: matched,
            })
        }
    }
}
