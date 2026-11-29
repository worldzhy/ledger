//! Data workbench commands.
//!
//! The workbench bypasses the approval layer: a click is the intent, and the
//! manifests record `initiatedBy = manual`. Discovery and extraction rely on
//! the per-resource locks in `ledger-agent-tools`; deletions take the project_dir lock.

use ledger_types::{
    ArtifactPreview, Catalog, DiffAttempt, DiffRecord, ExtractionBatchSummary, QueryAttempt,
    QueryInput, TableRef,
};
use ledger_workspace::credentials::KeychainStore;
use ledger_workspace::{dataset, workbench};
use tauri::State;

use crate::error::{AppError, CommandResult};
use crate::project::project;
use crate::AppState;

/// Upper bound of one directory scan; the workbench is not paginated yet.
const LIST_LIMIT: usize = 50;

#[tauri::command]
#[specta::specta]
pub async fn data_catalog(
    state: State<'_, AppState>,
    connection_id: String,
) -> CommandResult<Option<Catalog>> {
    let project_dir = project(&state)?;
    dataset::read_catalog(&project_dir, &connection_id).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_discover(
    state: State<'_, AppState>,
    connection_id: String,
) -> CommandResult<Catalog> {
    let project_dir = project(&state)?;
    workbench::discover(
        &project_dir,
        &connection_id,
        state.connector.as_ref(),
        &KeychainStore::new(),
    )
    .await
    .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_extract(
    state: State<'_, AppState>,
    connection_id: String,
    resource: String,
) -> CommandResult<ExtractionBatchSummary> {
    let project_dir = project(&state)?;
    workbench::extract(
        &project_dir,
        &connection_id,
        &resource,
        state.connector.as_ref(),
        &KeychainStore::new(),
    )
    .await
    .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_batches(
    state: State<'_, AppState>,
    connection_id: Option<String>,
    resource: Option<String>,
) -> CommandResult<Vec<ExtractionBatchSummary>> {
    let project_dir = project(&state)?;
    dataset::list_extractions(
        &project_dir,
        connection_id.as_deref(),
        resource.as_deref(),
        LIST_LIMIT,
    )
    .await
    .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_query(
    state: State<'_, AppState>,
    sql: String,
    inputs: Vec<QueryInput>,
    max_rows: Option<u64>,
) -> CommandResult<QueryAttempt> {
    let project_dir = project(&state)?;
    crate::commands::blocking(move || {
        workbench::query(&project_dir, sql, inputs, max_rows)
            .map(|outcome| QueryAttempt {
                record: outcome.record,
                message: outcome.message,
            })
            .map_err(AppError::from)
    })
    .await?
}

#[tauri::command]
#[specta::specta]
pub async fn data_diff(
    state: State<'_, AppState>,
    left: TableRef,
    right: TableRef,
    key_columns: Option<Vec<String>>,
) -> CommandResult<DiffAttempt> {
    let project_dir = project(&state)?;
    workbench::diff(&project_dir, left, right, key_columns)
        .map(|outcome| DiffAttempt {
            record: outcome.record,
            message: outcome.message,
        })
        .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_diffs(state: State<'_, AppState>) -> CommandResult<Vec<DiffRecord>> {
    let project_dir = crate::project::resolve(&state)?;
    dataset::list_diffs(&project_dir, LIST_LIMIT).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_preview(
    state: State<'_, AppState>,
    table: TableRef,
) -> CommandResult<ArtifactPreview> {
    let project_dir = project(&state)?;
    workbench::preview_table(&project_dir, &table).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_preview_diff(
    state: State<'_, AppState>,
    diff_id: String,
) -> CommandResult<ArtifactPreview> {
    let project_dir = crate::project::resolve(&state)?;
    workbench::preview_diff(&project_dir, &diff_id).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_delete_batch(
    state: State<'_, AppState>,
    connection_id: String,
    resource: String,
    extraction_id: String,
) -> CommandResult<Vec<ExtractionBatchSummary>> {
    let project_dir = project(&state)?;
    let table = TableRef::ExtractionBatch {
        connection_id: connection_id.clone(),
        resource: resource.clone(),
        extraction_id,
    };
    let _guard = state.project_dir_lock.lock().await;
    dataset::delete_extraction(&project_dir, &table).map_err(AppError::from)?;
    dataset::list_extractions(
        &project_dir,
        Some(&connection_id),
        Some(&resource),
        LIST_LIMIT,
    )
    .await
    .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn data_delete_diff(
    state: State<'_, AppState>,
    diff_id: String,
) -> CommandResult<Vec<DiffRecord>> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;
    dataset::delete_diff(&project_dir, &diff_id).map_err(AppError::from)?;
    dataset::list_diffs(&project_dir, LIST_LIMIT).map_err(AppError::from)
}
