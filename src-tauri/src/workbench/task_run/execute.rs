use ledger_types::{DagState, ExecutionMode, TaskGraph, TaskRunStatus};
use tauri::State;

use super::deliverables::{approve_measured_sinks, cancel_sinks, require_sinks_ready};
use super::projection::{read_task_run, TaskRunDto};
use super::status::settle_run_status;
use super::store::{
    decode_dag_state, fail_task_run, find_preview_run, get_task_run_row, insert_deliverable_run,
    mark_task_run_running,
};
use crate::error::{AppError, CommandResult};
use crate::project::project;
use crate::AppState;

/// Starts one deliverable run for the task's finalized DAG.
///
/// A previewed run is resumed so the producers do not run a second time —
/// extract is incremental, so a second extraction would hand the second gate a
/// different batch and block the write. Without a preview the run measures every
/// sink once and treats that measurement as its approval basis.
///
/// Every sink must be approved (or already completed) before anything is
/// written; a run with a sink still awaiting confirmation is refused.
///
/// `mode` selects `full` (run every node to completion) or `stepwise` (pause
/// after each node so the user can inspect the intermediate output).
#[tauri::command]
#[specta::specta]
pub async fn task_run_start(
    state: State<'_, AppState>,
    task_id: String,
    mode: Option<ExecutionMode>,
) -> CommandResult<TaskRunDto> {
    let mode = mode.unwrap_or(ExecutionMode::Full);
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;

    // Load the task's finalized graph from `task.dag` and hand the whole thing
    // to the DAG executor — every node runs in topological order.
    let graph = ledger_workspace::dag::load_runnable(&project_dir, &task_id)?.ok_or_else(|| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task `{task_id}` has no finalized DAG; finalize it first"),
        ))
    })?;

    let (task_run_id, resume) = match find_preview_run(&project_dir, &task_id)? {
        Some(row) => {
            let resume = decode_dag_state(&row)?;
            (row.task_run_id, resume)
        }
        None => start_unattended_run(&state, &project_dir, &task_id, &graph).await?,
    };

    require_sinks_ready(&project_dir, &task_run_id)?;
    mark_task_run_running(&project_dir, &task_run_id)?;

    if let Err(error) = ledger_workspace::executor::execute_graph(
        state.connector.as_ref(),
        &project_dir,
        state.transform_runner.as_ref(),
        &graph,
        mode,
        &task_run_id,
        resume,
    )
    .await
    {
        settle_run_status(
            &project_dir,
            &task_run_id,
            Some(&graph),
            Some(error.to_string()),
        )?;
        return Err(AppError::from(error));
    }

    settle_run_status(&project_dir, &task_run_id, Some(&graph), None)?;
    read_task_run(&project_dir, &task_run_id)
}

/// Starts a run that has no preview behind it (the DAG panel's one-click run).
///
/// The run measures every sink once and uses that measurement as its approval
/// basis — the only basis an unattended start can have. A sink whose dry run
/// fails aborts the run before anything is written.
async fn start_unattended_run(
    state: &State<'_, AppState>,
    project_dir: &std::path::Path,
    task_id: &str,
    graph: &TaskGraph,
) -> Result<(String, Option<DagState>), AppError> {
    let task_run_id = ledger_parquet_catalog::new_record_id();
    insert_deliverable_run(
        project_dir,
        task_id,
        &task_run_id,
        TaskRunStatus::Running,
        &ledger_workspace::dag::graph_hash(graph),
    )?;

    let preview = ledger_workspace::executor::preview_graph(
        state.connector.as_ref(),
        project_dir,
        state.transform_runner.as_ref(),
        graph,
        &task_run_id,
        None,
    )
    .await
    .map_err(|error| {
        fail_task_run(project_dir, &task_run_id, error.to_string());
        AppError::from(error)
    })?;

    approve_measured_sinks(project_dir, &task_run_id, &preview.sinks)?;
    Ok((task_run_id, Some(preview.state)))
}

/// Advances a paused stepwise run by exactly one node.
///
/// The executor resumes from the `dag_state` already on the row, so the nodes
/// that ran before are not re-executed; the pause reason is refreshed with the
/// node that just finished. A `full` run cannot be advanced this way, and a run
/// that is not `running` (preview, cancelled, completed, failed) is refused
/// rather than silently restarted.
#[tauri::command]
#[specta::specta]
pub async fn task_run_next(
    state: State<'_, AppState>,
    task_run_id: String,
) -> CommandResult<TaskRunDto> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;

    let row = get_task_run_row(&project_dir, &task_run_id)?.ok_or_else(|| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task_run `{task_run_id}` not found"),
        ))
    })?;
    if row.status != TaskRunStatus::Running {
        return Err(AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!(
                "task_run `{task_run_id}` is `{}`; only a stepwise run in progress can advance",
                row.status
            ),
        )));
    }
    let task_id = row.task_id.clone().ok_or_else(|| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task_run `{task_run_id}` has no task"),
        ))
    })?;
    let graph = ledger_workspace::dag::load_stored(&project_dir, &task_id)?.ok_or_else(|| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task `{task_id}` has no finalized DAG; finalize it first"),
        ))
    })?;
    let resume = decode_dag_state(&row)?;

    if let Err(error) = ledger_workspace::executor::execute_graph(
        state.connector.as_ref(),
        &project_dir,
        state.transform_runner.as_ref(),
        &graph,
        ExecutionMode::Stepwise,
        &task_run_id,
        resume,
    )
    .await
    {
        settle_run_status(
            &project_dir,
            &task_run_id,
            Some(&graph),
            Some(error.to_string()),
        )?;
        return Err(AppError::from(error));
    }

    settle_run_status(&project_dir, &task_run_id, Some(&graph), None)?;
    read_task_run(&project_dir, &task_run_id)
}

/// Aborts a run the executor is not currently holding.
///
/// A stepwise run pauses between nodes, so nothing is executing when this is
/// called; a previewed run waits for the second approval gate. A `full` run
/// executes inside [`task_run_start`] while the project lock is held, so it is
/// not abortable here — the caller aborts by stopping the app, not by racing
/// the executor.
#[tauri::command]
#[specta::specta]
pub async fn task_run_abort(
    state: State<'_, AppState>,
    task_run_id: String,
) -> CommandResult<TaskRunDto> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;

    let row = get_task_run_row(&project_dir, &task_run_id)?.ok_or_else(|| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task_run `{task_run_id}` not found"),
        ))
    })?;
    if !matches!(
        row.status,
        TaskRunStatus::Running | TaskRunStatus::AwaitingConfirmation
    ) {
        return Err(AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!(
                "task_run `{task_run_id}` is `{}`; only a running or awaiting run can be aborted",
                row.status
            ),
        )));
    }

    let project_dir_owned = project_dir.clone();
    let task_run_id_owned = task_run_id.clone();
    let finished_at = ledger_workspace::store::now();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let finished_at = finished_at.clone();
        Box::pin(async move {
            ledger_db::update_task_run_status(
                &pool,
                &task_run_id,
                TaskRunStatus::Cancelled,
                Some(&finished_at),
                None,
                None,
                None,
                None,
                None,
                None,
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    cancel_sinks(&project_dir, &task_run_id)?;

    read_task_run(&project_dir, &task_run_id)
}
