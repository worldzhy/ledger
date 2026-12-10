//! Data workbench commands.
//!
//! The workbench bypasses the approval layer: a click is the intent, and the
//! manifests record `initiatedBy = manual`. Discovery and extraction rely on
//! the per-resource locks in `ledger-agent-tools`; deletions take the project_dir lock.

mod backup;
mod dag;
mod restore;
mod task_run;

#[allow(unused_imports)]
pub use backup::{
    __cmd__backup_list, __specta__fn__backup_list, __tauri_command_name_backup_list, backup_list,
    BackupRowDto,
};
#[allow(unused_imports)]
pub use dag::{
    __cmd__task_get_graph, __specta__fn__task_get_graph, __tauri_command_name_task_get_graph,
    task_get_graph, DagConnectionDto, DagDatasetDto, DagEdgeDto, DagGraphDto, DagNodeDto,
    DagResourcesDto, DagScriptDto,
};
#[allow(unused_imports)]
pub use restore::{
    __cmd__task_create_restore, __specta__fn__task_create_restore,
    __tauri_command_name_task_create_restore, task_create_restore, RestoreTaskDto,
};
#[allow(unused_imports)]
pub use task_run::{
    __cmd__task_run_abort, __cmd__task_run_approve, __cmd__task_run_cancel,
    __cmd__task_run_list_by_task, __cmd__task_run_list_pending, __cmd__task_run_next,
    __cmd__task_run_preview, __cmd__task_run_start, __specta__fn__task_run_abort,
    __specta__fn__task_run_approve, __specta__fn__task_run_cancel,
    __specta__fn__task_run_list_by_task, __specta__fn__task_run_list_pending,
    __specta__fn__task_run_next, __specta__fn__task_run_preview, __specta__fn__task_run_start,
    __tauri_command_name_task_run_abort, __tauri_command_name_task_run_approve,
    __tauri_command_name_task_run_cancel, __tauri_command_name_task_run_list_by_task,
    __tauri_command_name_task_run_list_pending, __tauri_command_name_task_run_next,
    __tauri_command_name_task_run_preview, __tauri_command_name_task_run_start, task_run_abort,
    task_run_approve, task_run_cancel, task_run_list_by_task, task_run_list_pending, task_run_next,
    task_run_preview, task_run_start, DagOutputDto, DagProgressDto, DeliverableDto, TaskRunDto,
};

use ledger_parquet_catalog as catalog;
use ledger_settings::credentials::KeychainStore;
use ledger_types::{
    ArtifactPreview, Catalog, DatasetRef, DiffAttempt, DiffRecord, ExtractionBatchSummary,
    TransformAttempt, TransformInput,
};
use ledger_workspace::{extraction, workbench};
use tauri::State;

use crate::error::{AppError, CommandResult};
use crate::project::project;
use crate::AppState;

/// Upper bound of one directory scan; the workbench is not paginated yet.
const LIST_LIMIT: usize = 50;

/// Short display identity for a dataset reference.
fn dataset_label(dataset: &DatasetRef) -> String {
    match dataset {
        DatasetRef::ExtractionBatch { extraction_id, .. } => {
            format!("extraction:{extraction_id}")
        }
        DatasetRef::TransformResult { transform_id, .. } => format!("transform:{transform_id}"),
        DatasetRef::ImportedFile {
            imported_file_id, ..
        } => format!("imported:{imported_file_id}"),
        DatasetRef::ProjectFile { path, .. } => path.clone(),
        DatasetRef::Backup { backup_id, .. } => format!("backup:{backup_id}"),
    }
}

#[tauri::command]
#[specta::specta]
pub async fn connection_get_catalog(
    state: State<'_, AppState>,
    connection_id: String,
) -> CommandResult<Option<Catalog>> {
    let project_dir = project(&state)?;
    ledger_connector_client::read_catalog(&project_dir, &connection_id).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn connection_discover(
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
pub async fn connection_extract(
    state: State<'_, AppState>,
    connection_id: String,
    resource: String,
) -> CommandResult<ExtractionBatchSummary> {
    let project_dir = project(&state)?;
    workbench::extract(
        &project_dir,
        &connection_id,
        &resource,
        None,
        state.connector.as_ref(),
        &KeychainStore::new(),
    )
    .await
    .map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn connection_list_batches(
    state: State<'_, AppState>,
    connection_id: Option<String>,
    resource: Option<String>,
) -> CommandResult<Vec<ExtractionBatchSummary>> {
    let project_dir = project(&state)?;
    extraction::list_extractions(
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
pub async fn dataset_transform(
    state: State<'_, AppState>,
    sql: String,
    inputs: Vec<TransformInput>,
    max_rows: Option<u64>,
) -> CommandResult<TransformAttempt> {
    let project_dir = project(&state)?;
    let pool = ledger_db::open(&project_dir)
        .await
        .map_err(AppError::from)?;
    let content = ledger_db::ContentStore::new(&project_dir, pool)
        .await
        .map_err(AppError::from)?;
    let script = content
        .put_transform_script(
            &ledger_parquet_catalog::new_record_id(),
            "manual-sql-transform",
            ledger_types::ScriptLanguage::Sql,
            &sql,
            "manual",
        )
        .await
        .map_err(AppError::from)?;
    let source = content
        .transform_script_source(&script.script_id)
        .await
        .map_err(AppError::from)?;
    let outcome = workbench::execute(
        &project_dir,
        script,
        source,
        inputs,
        max_rows,
        state.transform_runner.as_ref(),
    )
    .await
    .map_err(AppError::from)?;
    Ok(TransformAttempt {
        record: outcome.record,
        message: outcome.message,
    })
}

#[tauri::command]
#[specta::specta]
pub async fn dataset_diff(
    state: State<'_, AppState>,
    left: DatasetRef,
    right: DatasetRef,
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
pub async fn dataset_list_diffs(state: State<'_, AppState>) -> CommandResult<Vec<DiffRecord>> {
    let project_dir = crate::project::resolve(&state)?;
    catalog::list_diffs(&project_dir, LIST_LIMIT).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn dataset_preview(
    state: State<'_, AppState>,
    table: DatasetRef,
) -> CommandResult<ArtifactPreview> {
    let project_dir = project(&state)?;
    workbench::preview_table(&project_dir, &table).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn dataset_preview_diff(
    state: State<'_, AppState>,
    diff_id: String,
) -> CommandResult<ArtifactPreview> {
    let project_dir = crate::project::resolve(&state)?;
    workbench::preview_diff(&project_dir, &diff_id).map_err(AppError::from)
}

#[tauri::command]
#[specta::specta]
pub async fn connection_delete_batch(
    state: State<'_, AppState>,
    connection_id: String,
    resource: String,
    extraction_id: String,
) -> CommandResult<Vec<ExtractionBatchSummary>> {
    let project_dir = project(&state)?;
    let table = DatasetRef::ExtractionBatch {
        connection_id: connection_id.clone(),
        resource: resource.clone(),
        extraction_id,
    };
    let _guard = state.project_dir_lock.lock().await;
    catalog::delete_extraction(&project_dir, &table).map_err(AppError::from)?;
    extraction::list_extractions(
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
pub async fn dataset_delete_diff(
    state: State<'_, AppState>,
    diff_id: String,
) -> CommandResult<Vec<DiffRecord>> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;
    catalog::delete_diff(&project_dir, &diff_id).map_err(AppError::from)?;
    catalog::list_diffs(&project_dir, LIST_LIMIT).map_err(AppError::from)
}
