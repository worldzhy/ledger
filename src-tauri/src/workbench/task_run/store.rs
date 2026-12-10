use ledger_db::TaskRunRow;
use ledger_types::{DagState, TaskRunPhase, TaskRunStatus};

use crate::error::AppError;

/// Decodes the stepwise pause state persisted on a run row.
pub(super) fn decode_dag_state(row: &TaskRunRow) -> Result<Option<DagState>, AppError> {
    match row.dag_state.clone() {
        Some(value) => serde_json::from_value::<DagState>(value)
            .map(Some)
            .map_err(|e| {
                AppError::from(ledger_workspace::error::workspace_error(
                    ledger_workspace::error::ErrorCode::Internal,
                    format!("decode dag_state for task_run `{}`: {e}", row.task_run_id),
                ))
            }),
        None => Ok(None),
    }
}

/// Inserts a deliverable task_run row for a finalized task.
///
/// `status` is the state the run starts in: `running` for a direct execute,
/// `awaiting_confirmation` for a previewed run waiting on the approval page.
/// Plans live on the sink rows, so the run row carries none.
pub(super) fn insert_deliverable_run(
    project_dir: &std::path::Path,
    task_id: &str,
    task_run_id: &str,
    status: TaskRunStatus,
    expected_dag_hash: &str,
) -> Result<(), AppError> {
    let row = TaskRunRow {
        task_run_id: task_run_id.to_string(),
        task_id: Some(task_id.to_string()),
        phase: TaskRunPhase::Deliverable,
        status,
        inputs: None,
        initiated_by: serde_json::json!({"kind": "user"}),
        retry_of: None,
        started_at: ledger_workspace::store::now(),
        finished_at: None,
        error_code: None,
        plan: None,
        approved_row_impact: None,
        rerun_row_impact: None,
        second_gate_passed: None,
        written_rows: None,
        reconciliation: None,
        dag_state: None,
        source_ref: None,
    };
    let project_dir_owned = project_dir.to_path_buf();
    let expected_dag_hash = expected_dag_hash.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let row = row.clone();
        let expected_dag_hash = expected_dag_hash.clone();
        Box::pin(async move {
            ledger_db::insert_deliverable_task_run(&pool, &row, &expected_dag_hash).await
        })
    })
    .map_err(store_error)
}

/// Finds the newest `awaiting_confirmation` deliverable run for a task, if
/// one exists — the previewed run that an execute should resume.
/// Finds the newest deliverable run a preview can resume, if one exists.
///
/// An `awaiting_confirmation` run is a preview waiting for approval; a `failed`
/// run is a preview (or write) that failed and should be retried in place, so
/// the sinks that already measured keep their result.
pub(super) fn find_preview_run(
    project_dir: &std::path::Path,
    task_id: &str,
) -> Result<Option<TaskRunRow>, AppError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_id_owned = task_id.to_string();
    let rows = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_id = task_id_owned.clone();
        Box::pin(async move {
            ledger_db::list_task_runs_by_task(&pool, &task_id)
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
    Ok(rows.into_iter().find(|row| {
        row.phase == TaskRunPhase::Deliverable
            && matches!(
                row.status,
                TaskRunStatus::AwaitingConfirmation | TaskRunStatus::Failed
            )
    }))
}

/// Flips an awaiting run to `running` before its execute pass resumes.
pub(super) fn mark_task_run_running(
    project_dir: &std::path::Path,
    task_run_id: &str,
) -> Result<(), AppError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        Box::pin(
            async move { ledger_db::mark_runnable_task_run_running(&pool, &task_run_id).await },
        )
    })
    .map_err(store_error)
}

/// Revalidates a preview before its producers are rerun.
pub(super) fn ensure_task_run_runnable(
    project_dir: &std::path::Path,
    task_run_id: &str,
) -> Result<(), AppError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        Box::pin(async move { ledger_db::ensure_runnable_task_run(&pool, &task_run_id).await })
    })
    .map_err(store_error)
}

fn store_error(error: ledger_db::DbError) -> AppError {
    let code = match error {
        ledger_db::DbError::Conflict(_) => ledger_workspace::error::ErrorCode::WriteConflict,
        _ => ledger_workspace::error::ErrorCode::Internal,
    };
    AppError::from(ledger_workspace::error::workspace_error(
        code,
        format!("ledger.db: {error}"),
    ))
}

/// Reads one task_run row, or `None` when it does not exist.
pub(super) fn get_task_run_row(
    project_dir: &std::path::Path,
    task_run_id: &str,
) -> Result<Option<TaskRunRow>, AppError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        Box::pin(async move {
            ledger_db::get_task_run(&pool, &task_run_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })
}

/// Flips a running task_run to `failed` with the given message, swallowing
/// DB errors (the outer error path is what surfaces to the user).
pub(super) fn fail_task_run(project_dir: &std::path::Path, task_run_id: &str, message: String) {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let _ = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let message = message.clone();
        Box::pin(async move {
            ledger_db::update_task_run_status(
                &pool,
                &task_run_id,
                TaskRunStatus::Failed,
                Some(&ledger_workspace::store::now()),
                Some(&message),
                None,
                None,
                None,
                None,
                None,
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    });
}
