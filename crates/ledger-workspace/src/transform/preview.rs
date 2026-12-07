//! Bounded previews of transform results.

use std::path::Path;

use ledger_types::{
    ArtifactPreview, ReviewCounts, RowState, ScalarValue, DETERMINATION_COLUMN,
    REVIEW_ROW_ID_COLUMN, REVIEW_STATUS_COLUMN,
};

use super::{dir, load_blocking};
use crate::error::WorkspaceError;

/// Rows returned by one review preview (ADR-006: bounded reads only).
pub const PREVIEW_ROWS: usize = 200;
/// Rows scanned when filtering a preview by review status.
const PREVIEW_SCAN_ROWS: usize = 2_000;

/// Bounded preview of one transform result, optionally filtered to a single
/// review state. Filtering scans a bounded window and reports truncation
/// instead of materializing the whole result (ADR-006).
pub fn preview(
    project_dir: &Path,
    transform_id: &str,
    status: Option<String>,
    limit: Option<usize>,
) -> Result<ArtifactPreview, WorkspaceError> {
    let record = load_blocking(project_dir, transform_id)?;
    let result_ref = record.result_ref.clone().ok_or_else(|| {
        WorkspaceError::InvalidRequest(format!("transform `{transform_id}` has no result"))
    })?;
    let path = dir(project_dir, transform_id).join(&result_ref);
    let limit = limit.unwrap_or(PREVIEW_ROWS).clamp(1, PREVIEW_ROWS);
    let scan = if status.is_some() {
        PREVIEW_SCAN_ROWS.max(limit)
    } else {
        limit
    };
    let mut preview = crate::preview::read_parquet(
        &path,
        format!("transforms/{transform_id}/{result_ref}"),
        scan,
    )?;

    if let Some(status_filter) = status {
        if let Some(index) = preview
            .headers
            .iter()
            .position(|header| header == REVIEW_STATUS_COLUMN)
        {
            let mut matched: Vec<Vec<String>> = preview
                .rows
                .into_iter()
                .filter(|row| row.get(index).map(String::as_str) == Some(&status_filter))
                .collect();
            let more = matched.len() > limit;
            matched.truncate(limit);
            preview.truncated = preview.truncated || more;
            preview.rows = matched;
        }
    }
    Ok(preview)
}

/// Derives review counts from row states (ADR-040 decision four).
pub(super) fn count_states(
    rows: &[ledger_parquet_io::Row],
    id_index: usize,
    determination_index: usize,
    entries: &[ledger_types::ReviewEntry],
) -> ReviewCounts {
    use ledger_types::{derive_row_state, Determination, EntryAction};
    use std::collections::HashMap;

    let mut last: HashMap<&str, &EntryAction> = HashMap::new();
    for entry in entries {
        last.insert(&entry.row_id, &entry.action);
    }
    let mut counts = ReviewCounts::default();
    for row in rows {
        let row_id = super::register::row_id_of(row, id_index).unwrap_or_default();
        let determination = row
            .get(determination_index)
            .and_then(|cell| cell.as_ref())
            .and_then(|cell| match cell {
                ScalarValue::String(label) => Some(Determination::from_label(label)),
                _ => None,
            })
            .unwrap_or(Determination::Determined);
        let state = derive_row_state(determination, last.get(row_id).copied());
        match state {
            RowState::ReviewPending => counts.review_pending += 1,
            RowState::Accepted => counts.accepted += 1,
            RowState::Rejected => counts.rejected += 1,
            RowState::ResolutionPending => counts.resolution_pending += 1,
            RowState::Resolved => counts.resolved += 1,
        }
    }
    counts
}
