//! Data workbench commands.
//!
//! The workbench bypasses the approval layer: a click is the intent, and the
//! manifests record `initiatedBy = manual`. Discovery and extraction rely on
//! the per-resource locks in `ledger-tools`; deletions take the workspace lock.

use ledger_core::{
    ArtifactPreview, Catalog, DiffAttempt, DiffRecord, ExtractionBatchSummary, QueryAttempt,
    QueryInput, TableRef,
};
use ledger_tools::credentials::KeychainStore;
use ledger_tools::{dataset, workbench};
use tauri::{AppHandle, State};

use crate::workspace::project;
use crate::AppState;

/// Upper bound of one directory scan; the workbench is not paginated yet.
const LIST_LIMIT: usize = 50;

#[tauri::command]
pub async fn data_catalog(
    state: State<'_, AppState>,
    connection_id: String,
) -> Result<Option<Catalog>, String> {
    let workspace = project(&state)?;
    dataset::read_catalog(&workspace, &connection_id).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn data_discover(
    state: State<'_, AppState>,
    connection_id: String,
) -> Result<Catalog, String> {
    let workspace = project(&state)?;
    workbench::discover(
        &workspace,
        &connection_id,
        state.connector.as_ref(),
        &KeychainStore::new(),
    )
    .await
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn data_extract(
    state: State<'_, AppState>,
    connection_id: String,
    resource: String,
) -> Result<ExtractionBatchSummary, String> {
    let workspace = project(&state)?;
    workbench::extract(
        &workspace,
        &connection_id,
        &resource,
        state.connector.as_ref(),
        &KeychainStore::new(),
    )
    .await
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn data_batches(
    state: State<'_, AppState>,
    connection_id: Option<String>,
    resource: Option<String>,
) -> Result<Vec<ExtractionBatchSummary>, String> {
    let workspace = project(&state)?;
    dataset::list_extractions(
        &workspace,
        connection_id.as_deref(),
        resource.as_deref(),
        LIST_LIMIT,
    )
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn data_query(
    state: State<'_, AppState>,
    sql: String,
    inputs: Vec<QueryInput>,
    max_rows: Option<u64>,
) -> Result<QueryAttempt, String> {
    let workspace = project(&state)?;
    crate::commands::blocking(move || {
        workbench::query(&workspace, sql, inputs, max_rows)
            .map(|outcome| QueryAttempt {
                record: outcome.record,
                message: outcome.message,
            })
            .map_err(|error| error.to_string())
    })
    .await?
}

#[tauri::command]
pub async fn data_diff(
    state: State<'_, AppState>,
    left: TableRef,
    right: TableRef,
    key_columns: Option<Vec<String>>,
) -> Result<DiffAttempt, String> {
    let workspace = project(&state)?;
    workbench::diff(&workspace, left, right, key_columns)
        .map(|outcome| DiffAttempt {
            record: outcome.record,
            message: outcome.message,
        })
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn data_diffs(
    app: AppHandle,
    state: State<'_, AppState>,
    scope: Option<ledger_core::SessionScope>,
    session_id: Option<String>,
) -> Result<Vec<DiffRecord>, String> {
    let workspace = crate::workspace::resolve(&app, &state, scope, session_id.as_deref())?;
    dataset::list_diffs(&workspace, LIST_LIMIT).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn data_preview(
    state: State<'_, AppState>,
    table: TableRef,
) -> Result<ArtifactPreview, String> {
    let workspace = project(&state)?;
    workbench::preview_table(&workspace, &table).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn data_preview_diff(
    app: AppHandle,
    state: State<'_, AppState>,
    diff_id: String,
    scope: Option<ledger_core::SessionScope>,
    session_id: Option<String>,
) -> Result<ArtifactPreview, String> {
    let workspace = crate::workspace::resolve(&app, &state, scope, session_id.as_deref())?;
    workbench::preview_diff(&workspace, &diff_id).map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn data_delete_batch(
    state: State<'_, AppState>,
    connection_id: String,
    resource: String,
    extraction_id: String,
) -> Result<Vec<ExtractionBatchSummary>, String> {
    let workspace = project(&state)?;
    let table = TableRef::ExtractionBatch {
        connection_id: connection_id.clone(),
        resource: resource.clone(),
        extraction_id,
    };
    let _guard = state.workspace_lock.lock().await;
    dataset::delete_extraction(&workspace, &table).map_err(|error| error.to_string())?;
    dataset::list_extractions(
        &workspace,
        Some(&connection_id),
        Some(&resource),
        LIST_LIMIT,
    )
    .map_err(|error| error.to_string())
}

#[tauri::command]
pub async fn data_delete_diff(
    state: State<'_, AppState>,
    diff_id: String,
) -> Result<Vec<DiffRecord>, String> {
    let workspace = project(&state)?;
    let _guard = state.workspace_lock.lock().await;
    dataset::delete_diff(&workspace, &diff_id).map_err(|error| error.to_string())?;
    dataset::list_diffs(&workspace, LIST_LIMIT).map_err(|error| error.to_string())
}
