//! Data workbench commands.
//!
//! The workbench bypasses the approval layer: a click is the intent, and the
//! manifests record `initiatedBy = manual`. Discovery and extraction rely on
//! the per-resource locks in `ledger-agent-tools`; deletions take the project_dir lock.

use ledger_types::{
    ArtifactPreview, Catalog, DeliverPending, DeliverPlan, DeliverPreview, DiffAttempt, DiffRecord,
    ExtractionBatchSummary, QueryAttempt, QueryInput, DataSetRef,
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
    left: DataSetRef,
    right: DataSetRef,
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
    table: DataSetRef,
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
    let table = DataSetRef::ExtractionBatch {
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

/// Re-runs the deliver dry-run with the plan as edited on the approval card
/// (Task 2 / ADR-019 decision four, resident preview block). The approval
/// card passes back the source batch the plan writes from and the edited
/// `DeliverPlan`; we run the dry-run data-plane call and return the new
/// `DeliverPreview` so the card can compare N vs M.
///
/// This bypasses the approval layer by design: the user is the one clicking
/// "re-run", not an autonomous agent.
#[tauri::command]
#[specta::specta]
pub async fn data_deliver_dry_run_rerun(
    state: State<'_, AppState>,
    source: DataSetRef,
    plan: DeliverPlan,
) -> CommandResult<DeliverPreview> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;

    let connections = ledger_settings::config::load_connections(&project_dir)
        .map_err(|e| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("load connections: {e}"),
            ))
        })?;
    let resolved = ledger_connector_client::access::resolve(
        &project_dir,
        &plan.connection_id,
        &connections.connections,
        state.connector.as_ref(),
        &KeychainStore::new(),
    )
    .map_err(AppError::from)?;
    let rows_dir = dataset::resolve_data_set_ref(&project_dir, &source).map_err(AppError::from)?;
    let preview = ledger_workspace::deliver::dry_run(
        state.connector.as_ref(),
        &ledger_workspace::deliver::DeliverContext {
            connection: &resolved.connection,
            auth: &resolved.auth,
            plan: &plan,
            rows_dir: &rows_dir,
        },
        &ledger_workspace::deliver::DryRunOptions { should_backup: true },
    )
    .await
    .map_err(AppError::from)?;
    Ok(preview)
}

/// Persists the user-approved (and possibly edited) plan + the re-run M as
/// the new pending snapshot before the execute pass runs. This closes the
/// loop the approval card relies on: the agent's first dry-run wrote the
/// original draft; the user may have edited the plan and re-run dry-run
/// N times. The execute path reads `pending.plan` and
/// `pending.approved_preview`, so without this step the edits are discarded
/// (R10-01 / round10 P0).
#[tauri::command]
#[specta::specta]
pub async fn data_deliver_approve(
    state: State<'_, AppState>,
    source: DataSetRef,
    plan: DeliverPlan,
    approved_preview: DeliverPreview,
) -> CommandResult<()> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;
    let extraction_id = match &source {
        DataSetRef::ExtractionBatch { extraction_id, .. } => extraction_id.clone(),
        _ => {
            return Err(AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                "only an extraction batch can be the deliver source today",
            )));
        }
    };
    let pending = DeliverPending {
        plan,
        approved_preview,
        source,
    };
    ledger_workspace::deliver::save_pending(&project_dir, &extraction_id, &pending)
        .map_err(AppError::from)?;
    Ok(())
}
