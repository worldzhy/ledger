use ledger_types::{DeliverPlan, RowImpact};
use tauri::State;

use super::deliverables::cancel_sinks;
use super::projection::{read_task_run, TaskRunDto};
use super::status::settle_run_status;
use super::store::{
    decode_dag_state, fail_task_run, find_preview_run, get_task_run_row, insert_deliverable_run,
};
use crate::error::{AppError, CommandResult};
use crate::project::project;
use crate::AppState;

/// Previews the finalized DAG's write-back: dry-runs every load node and
/// records one measurement per sink without writing anything. Replaces the old
/// `data_deliver_dry_run_rerun` command (2026-12-01 spec).
///
/// The run is the whole graph, so a graph with producers (extract/transform)
/// runs them once and pins their outputs on the
/// run — the execute pass then resumes from that row instead of re-extracting
/// (extract is incremental, so a second pass would see a different batch and
/// trip the second gate).
///
/// Sink measurements are independent: a sink that fails does not discard the
/// ones that measured, and re-previewing measures only the missing or failed
/// sinks. The run is `awaiting_confirmation` only when every sink measured.
#[tauri::command]
#[specta::specta]
pub async fn task_run_preview(
    state: State<'_, AppState>,
    task_id: String,
) -> CommandResult<TaskRunDto> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;

    let graph =
        ledger_workspace::dag::load_finalized(&project_dir, &task_id)?.ok_or_else(|| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                format!("task `{task_id}` has no finalized DAG; finalize it first"),
            ))
        })?;

    // Reuse the preview run so a repeated preview keeps the pinned upstream
    // outputs instead of extracting a fresh (incremental) batch.
    let (task_run_id, resume) = match find_preview_run(&project_dir, &task_id)? {
        Some(row) => {
            let resume = decode_dag_state(&row)?;
            (row.task_run_id, resume)
        }
        None => {
            let task_run_id = ledger_parquet_catalog::new_record_id();
            insert_deliverable_run(
                &project_dir,
                &task_id,
                &task_run_id,
                "awaiting_confirmation",
            )?;
            (task_run_id, None)
        }
    };

    if let Err(error) = ledger_workspace::executor::preview_graph(
        state.connector.as_ref(),
        &project_dir,
        state.transform_runner.as_ref(),
        &graph,
        &task_run_id,
        resume,
    )
    .await
    {
        fail_task_run(&project_dir, &task_run_id, error.to_string());
        return Err(AppError::from(error));
    }

    settle_run_status(&project_dir, &task_run_id, Some(&graph), None)?;
    read_task_run(&project_dir, &task_run_id)
}

/// Persists the user's approval for one sink: its plan and the row impact the
/// user confirmed. `task_run_start` writes exactly these rows, so without this
/// step the run is refused and the user's edits are discarded.
///
/// Only an `awaiting_confirmation` sink can be approved; approving the same
/// sink twice, or one that already ran, fails closed.
#[tauri::command]
#[specta::specta]
pub async fn task_run_approve(
    state: State<'_, AppState>,
    task_run_id: String,
    node_id: String,
    plan: DeliverPlan,
    approved_row_impact: RowImpact,
) -> CommandResult<TaskRunDto> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;

    let plan_value = serde_json::to_value(&plan).map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("encode plan: {e}"),
        ))
    })?;
    let impact_value = serde_json::to_value(&approved_row_impact).map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("encode row impact: {e}"),
        ))
    })?;

    let project_dir_owned = project_dir.clone();
    let task_run_id_owned = task_run_id.clone();
    let node_id_owned = node_id.clone();
    let approved = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let node_id = node_id_owned.clone();
        Box::pin(async move {
            ledger_db::approve_deliverable(
                &pool,
                &task_run_id,
                &node_id,
                &plan_value,
                &impact_value,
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
    if !approved {
        return Err(AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!(
                "load node `{node_id}` of task_run `{task_run_id}` is not awaiting confirmation"
            ),
        )));
    }

    settle_run_status(&project_dir, &task_run_id, None, None)?;
    read_task_run(&project_dir, &task_run_id)
}

/// Cancels an `awaiting_confirmation` deliverable run.
///
/// Only an awaiting run can be cancelled: a running one is owned by the
/// execute pass, and a finished one is history. Cancelling removes the row
/// from the pending list and lets a later `task_run_start` start fresh
/// instead of resuming the abandoned preview.
#[tauri::command]
#[specta::specta]
pub async fn task_run_cancel(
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
    if row.status != "awaiting_confirmation" {
        return Err(AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!(
                "task_run `{task_run_id}` is `{}`, not awaiting_confirmation; cannot cancel",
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
                "cancelled",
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
