mod approval;
mod execute;
#[cfg(test)]
mod tests;

pub use approval::{
    __cmd__task_run_approve, __cmd__task_run_cancel, __cmd__task_run_preview,
    __specta__fn__task_run_approve, __specta__fn__task_run_cancel, __specta__fn__task_run_preview,
    __tauri_command_name_task_run_approve, __tauri_command_name_task_run_cancel,
    __tauri_command_name_task_run_preview, task_run_approve, task_run_cancel, task_run_preview,
};
pub use execute::{
    __cmd__task_run_abort, __cmd__task_run_next, __cmd__task_run_start,
    __specta__fn__task_run_abort, __specta__fn__task_run_next, __specta__fn__task_run_start,
    __tauri_command_name_task_run_abort, __tauri_command_name_task_run_next,
    __tauri_command_name_task_run_start, task_run_abort, task_run_next, task_run_start,
};

use ledger_db::TaskRunRow;
use ledger_types::{DagState, DatasetRef, DeliverPlan, ExecutionMode, RowImpact, TaskGraph};
use serde::Serialize;
use std::collections::HashMap;
use tauri::State;

use super::{dataset_label, LIST_LIMIT};
use crate::error::{AppError, CommandResult};
use crate::project::project;
use crate::AppState;

/// Specta-visible DTO for one task_run row. The DB row lives in ledger-db
/// (no specta derive there); we map it to this shape so the command surface
/// stays typed for the frontend.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TaskRunDto {
    pub task_run_id: String,
    pub task_id: Option<String>,
    pub phase: String,
    pub status: String,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub error_code: Option<String>,
    pub written_rows: Option<i64>,
    /// The run-level plan of a single-sink run written by an older build;
    /// new runs carry their plans per sink in `deliverables`.
    pub plan: Option<DeliverPlan>,
    /// Run-level row impact, kept for the same reason as `plan`.
    pub approved_row_impact: Option<RowImpact>,
    /// The frozen source for a direct-dataset load; `None` for upstream graphs.
    pub source_ref: Option<DatasetRef>,
    /// The stepwise pause state persisted on the row, when the run has one.
    pub dag_progress: Option<DagProgressDto>,
    /// One entry per load node (sink) of the finalized DAG. Each sink has its
    /// own plan, dry-run measurement, approval and written row count — plans
    /// are never merged across sinks.
    pub deliverables: Vec<DeliverableDto>,
}

/// Specta-visible DTO for one `task_run_deliverable` row.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DeliverableDto {
    /// The load node this sink belongs to.
    pub node_id: String,
    /// `awaiting_confirmation` | `approved` | `running` | `completed` |
    /// `failed` | `cancelled`.
    pub status: String,
    pub plan: Option<DeliverPlan>,
    pub approved_row_impact: Option<RowImpact>,
    pub written_rows: Option<i64>,
    pub error_code: Option<String>,
}

impl From<ledger_db::DeliverableRow> for DeliverableDto {
    fn from(row: ledger_db::DeliverableRow) -> Self {
        Self {
            node_id: row.node_id,
            status: row.status,
            // Columns hold JSON; a row written by an older shape is displayed
            // as "no plan" rather than failing the whole run.
            plan: serde_json::from_value(row.plan).ok(),
            approved_row_impact: row
                .approved_row_impact
                .and_then(|value| serde_json::from_value(value).ok()),
            written_rows: row.written_rows,
            error_code: row.error_code,
        }
    }
}

impl From<TaskRunRow> for TaskRunDto {
    fn from(row: TaskRunRow) -> Self {
        Self {
            task_run_id: row.task_run_id,
            task_id: row.task_id,
            phase: row.phase,
            status: row.status,
            started_at: row.started_at,
            finished_at: row.finished_at,
            error_code: row.error_code,
            written_rows: row.written_rows,
            // These columns hold JSON; a row written by an older shape is
            // displayed as "no plan" rather than failing the whole list.
            plan: row
                .plan
                .and_then(|value| serde_json::from_value(value).ok()),
            approved_row_impact: row
                .approved_row_impact
                .and_then(|value| serde_json::from_value(value).ok()),
            source_ref: row
                .source_ref
                .and_then(|value| serde_json::from_value(value).ok()),
            dag_progress: row
                .dag_state
                .and_then(|value| serde_json::from_value::<DagState>(value).ok())
                .map(DagProgressDto::from),
            deliverables: Vec::new(),
        }
    }
}

/// Flattened, specta-visible view of `task_run.dag_state`.
///
/// The stored JSON is a `DagState`; the command surface keeps a plain shape so
/// the frontend renders progress without the whole DAG type graph.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagProgressDto {
    /// `full` or `stepwise`.
    pub mode: String,
    /// Node ids that already ran, in topological order.
    pub completed_nodes: Vec<String>,
    /// The node the executor is running, or `None` between steps.
    pub current_node: Option<String>,
    /// Why the run stopped before the graph finished.
    pub paused_reason: Option<String>,
    /// Node ids whose execution failed.
    pub failed_nodes: Vec<String>,
    /// Datasets the completed nodes produced.
    pub outputs: Vec<DagOutputDto>,
}

/// One node output recorded in `dag_state`.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagOutputDto {
    pub node_id: String,
    /// Human-readable identity of the dataset the node produced.
    pub output: String,
}

impl From<DagState> for DagProgressDto {
    fn from(state: DagState) -> Self {
        Self {
            mode: match state.mode {
                ExecutionMode::Full => String::from("full"),
                ExecutionMode::Stepwise => String::from("stepwise"),
            },
            completed_nodes: state.completed_nodes,
            current_node: state.current_node,
            paused_reason: state.paused_reason,
            failed_nodes: state.failed_nodes,
            outputs: state
                .node_outputs
                .into_iter()
                .map(|output| DagOutputDto {
                    node_id: output.node_id,
                    output: dataset_label(&output.dataset),
                })
                .collect(),
        }
    }
}

/// Lists deliverable task_runs awaiting confirmation
/// (`phase=deliverable & status=awaiting_confirmation`), newest first.
/// The pending-task approval page renders this list; the conversation-flow
/// approval card no longer pushes deliver approvals (2026-12-01 spec).
#[tauri::command]
#[specta::specta]
pub async fn task_run_list_pending(state: State<'_, AppState>) -> CommandResult<Vec<TaskRunDto>> {
    let project_dir = project(&state)?;
    let project_dir_owned = project_dir.clone();
    let rows = ledger_db::run_sync(&project_dir_owned, move |pool| {
        Box::pin(async move {
            ledger_db::list_task_runs_by_phase(&pool, "deliverable", LIST_LIMIT)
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
    let pending: Vec<TaskRunRow> = rows
        .into_iter()
        .filter(|row| row.status == "awaiting_confirmation")
        .collect();
    with_deliverables(&project_dir, pending)
}

/// Stamps `completed` once every node of the graph has run.
///
/// A graph ending in a load node is already governed by its sinks; an
/// extract/transform-only graph — and a stepwise run that just executed its
/// last node — has nothing else to do it, so the run would otherwise stay
/// `running` forever.
fn complete_when_graph_finished(
    project_dir: &std::path::Path,
    task_run_id: &str,
    graph: &TaskGraph,
) -> Result<(), AppError> {
    let Some(value) = get_task_run_row(project_dir, task_run_id)?.and_then(|row| row.dag_state)
    else {
        return Ok(());
    };
    let Ok(state) = serde_json::from_value::<DagState>(value) else {
        return Ok(());
    };
    if state.completed_nodes.len() < graph.nodes.len() {
        return Ok(());
    }

    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let finished_at = ledger_workspace::store::now();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let finished_at = finished_at.clone();
        Box::pin(async move {
            ledger_db::update_task_run_status(
                &pool,
                &task_run_id,
                "completed",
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
    })
}

/// Folds the run's status from its sinks.
///
/// A deliverable run is the whole graph, so its status is the aggregate of the
/// independent sink rows: `failed` when any sink failed, `completed` when every
/// sink completed, `running` while one is writing, otherwise awaiting
/// confirmation. `failure` carries an executor error (a producer node failed,
/// so no sink could even be measured) and wins over the aggregate.
///
/// A graph with no sink (extract/transform only) keeps the old rule: completed
/// once every node ran.
fn settle_run_status(
    project_dir: &std::path::Path,
    task_run_id: &str,
    graph: Option<&TaskGraph>,
    failure: Option<String>,
) -> Result<(), AppError> {
    let sinks = list_deliverable_rows(project_dir, task_run_id)?;
    if sinks.is_empty() {
        return match graph {
            Some(graph) => complete_when_graph_finished(project_dir, task_run_id, graph),
            None => Ok(()),
        };
    }

    let (status, error_code, written_rows) = match failure {
        Some(message) => ("failed", Some(message), None),
        None if sinks
            .iter()
            .any(|sink| sink.status == ledger_db::DELIVERABLE_FAILED) =>
        {
            (
                "failed",
                sinks
                    .iter()
                    .find(|sink| sink.status == ledger_db::DELIVERABLE_FAILED)
                    .and_then(|sink| sink.error_code.clone()),
                None,
            )
        }
        None if sinks
            .iter()
            .all(|sink| sink.status == ledger_db::DELIVERABLE_COMPLETED) =>
        {
            (
                "completed",
                None,
                Some(
                    sinks
                        .iter()
                        .filter_map(|sink| sink.written_rows)
                        .sum::<i64>(),
                ),
            )
        }
        None if sinks
            .iter()
            .any(|sink| sink.status == ledger_db::DELIVERABLE_RUNNING) =>
        {
            ("running", None, None)
        }
        None if sinks
            .iter()
            .all(|sink| sink.status == ledger_db::DELIVERABLE_CANCELLED) =>
        {
            ("cancelled", None, None)
        }
        None => ("awaiting_confirmation", None, None),
    };

    let finished_at =
        matches!(status, "completed" | "failed" | "cancelled").then(ledger_workspace::store::now);
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let finished_at = finished_at.clone();
        let error_code = error_code.clone();
        Box::pin(async move {
            ledger_db::update_task_run_status(
                &pool,
                &task_run_id,
                status,
                finished_at.as_deref(),
                error_code.as_deref(),
                None,
                None,
                None,
                written_rows,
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
    })
}

/// Every sink row of one run.
fn list_deliverable_rows(
    project_dir: &std::path::Path,
    task_run_id: &str,
) -> Result<Vec<ledger_db::DeliverableRow>, AppError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        Box::pin(async move {
            ledger_db::list_deliverables(&pool, &task_run_id)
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

/// Attaches every sink row to its run DTO, in one query for the whole list.
fn with_deliverables(
    project_dir: &std::path::Path,
    rows: Vec<TaskRunRow>,
) -> CommandResult<Vec<TaskRunDto>> {
    let ids: Vec<String> = rows.iter().map(|row| row.task_run_id.clone()).collect();
    let project_dir_owned = project_dir.to_path_buf();
    let sinks = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let ids = ids.clone();
        Box::pin(async move {
            ledger_db::list_deliverables_for_runs(&pool, &ids)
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

    let mut by_run: HashMap<String, Vec<DeliverableDto>> = HashMap::new();
    for sink in sinks {
        by_run
            .entry(sink.task_run_id.clone())
            .or_default()
            .push(sink.into());
    }
    Ok(rows
        .into_iter()
        .map(|row| {
            let mut dto = TaskRunDto::from(row);
            dto.deliverables = by_run.remove(&dto.task_run_id).unwrap_or_default();
            dto
        })
        .collect())
}

/// Refuses to execute while any sink still waits for its approval.
fn require_sinks_ready(project_dir: &std::path::Path, task_run_id: &str) -> Result<(), AppError> {
    let pending: Vec<String> = list_deliverable_rows(project_dir, task_run_id)?
        .into_iter()
        .filter(|sink| {
            sink.status != ledger_db::DELIVERABLE_APPROVED
                && sink.status != ledger_db::DELIVERABLE_COMPLETED
        })
        .map(|sink| format!("{} ({})", sink.node_id, sink.status))
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    Err(AppError::from(ledger_workspace::error::workspace_error(
        ledger_workspace::error::ErrorCode::InvalidRequest,
        format!(
            "these sinks are not ready to execute: {}",
            pending.join(", ")
        ),
    )))
}

/// Approves every sink a fresh measurement produced.
///
/// An unattended start has no user to confirm each card, so the measurement it
/// just took becomes the approval basis. A sink whose dry run failed aborts the
/// run before anything is written, and the task stays deliverable so the user
/// can fix the sink and retry.
fn approve_measured_sinks(
    project_dir: &std::path::Path,
    task_run_id: &str,
    sinks: &[ledger_workspace::executor::PreviewSink],
) -> Result<(), AppError> {
    let failed: Vec<&str> = sinks
        .iter()
        .filter(|sink| sink.error.is_some())
        .map(|sink| sink.node_id.as_str())
        .collect();
    if !failed.is_empty() {
        let message = format!("preview failed for load node(s): {}", failed.join(", "));
        fail_task_run(project_dir, task_run_id, message.clone());
        return Err(AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            message,
        )));
    }

    let mut approvals = Vec::with_capacity(sinks.len());
    for sink in sinks {
        let Some(impact) = sink.impact.as_ref() else {
            continue;
        };
        let plan = serde_json::to_value(&sink.plan).map_err(|e| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("encode plan for `{}`: {e}", sink.node_id),
            ))
        })?;
        let impact = serde_json::to_value(impact).map_err(|e| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("encode row impact for `{}`: {e}", sink.node_id),
            ))
        })?;
        approvals.push((sink.node_id.clone(), plan, impact));
    }

    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        Box::pin(async move {
            for (node_id, plan, impact) in approvals {
                ledger_db::approve_deliverable(&pool, &task_run_id, &node_id, &plan, &impact)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            }
            Ok(())
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })
}

/// Cancels every sink that has not finished; completed sinks keep their result.
fn cancel_sinks(project_dir: &std::path::Path, task_run_id: &str) -> Result<(), AppError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let finished_at = ledger_workspace::store::now();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let finished_at = finished_at.clone();
        Box::pin(async move {
            ledger_db::cancel_pending_deliverables(&pool, &task_run_id, &finished_at)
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

/// Decodes the stepwise pause state persisted on a run row.
fn decode_dag_state(row: &TaskRunRow) -> Result<Option<DagState>, AppError> {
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
fn insert_deliverable_run(
    project_dir: &std::path::Path,
    task_id: &str,
    task_run_id: &str,
    status: &str,
) -> Result<(), AppError> {
    let row = TaskRunRow {
        task_run_id: task_run_id.to_string(),
        task_id: Some(task_id.to_string()),
        phase: "deliverable".to_string(),
        status: status.to_string(),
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
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let row = row.clone();
        Box::pin(async move {
            ledger_db::insert_task_run(&pool, &row)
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

/// Finds the newest `awaiting_confirmation` deliverable run for a task, if
/// one exists — the previewed run that an execute should resume.
/// Finds the newest deliverable run a preview can resume, if one exists.
///
/// An `awaiting_confirmation` run is a preview waiting for approval; a `failed`
/// run is a preview (or write) that failed and should be retried in place, so
/// the sinks that already measured keep their result.
fn find_preview_run(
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
        row.phase == "deliverable"
            && (row.status == "awaiting_confirmation" || row.status == "failed")
    }))
}

/// Flips an awaiting run to `running` before its execute pass resumes.
fn mark_task_run_running(project_dir: &std::path::Path, task_run_id: &str) -> Result<(), AppError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        Box::pin(async move {
            ledger_db::update_task_run_status(
                &pool,
                &task_run_id,
                "running",
                None,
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
    })
}

/// Reads a task_run row back as a DTO — used right after an execute pass.
fn read_task_run(project_dir: &std::path::Path, task_run_id: &str) -> CommandResult<TaskRunDto> {
    let row =
        get_task_run_row(project_dir, task_run_id)?.expect("task_run row re-read after execute");
    with_deliverables(project_dir, vec![row])?
        .pop()
        .ok_or_else(|| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::Internal,
                "task_run row vanished while reading it".to_string(),
            ))
        })
}

/// Reads one task_run row, or `None` when it does not exist.
fn get_task_run_row(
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

/// Lists every task_run row for one task, newest first. Powers the task
/// detail view's run history (both exploring and deliverable runs).
#[tauri::command]
#[specta::specta]
pub async fn task_run_list_by_task(
    state: State<'_, AppState>,
    task_id: String,
) -> CommandResult<Vec<TaskRunDto>> {
    let project_dir = project(&state)?;
    let rows = ledger_db::run_sync(&project_dir, move |pool| {
        let task_id = task_id.clone();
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
    with_deliverables(&project_dir, rows)
}

/// Flips a running task_run to `failed` with the given message, swallowing
/// DB errors (the outer error path is what surfaces to the user).
fn fail_task_run(project_dir: &std::path::Path, task_run_id: &str, message: String) {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let _ = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let message = message.clone();
        Box::pin(async move {
            ledger_db::update_task_run_status(
                &pool,
                &task_run_id,
                "failed",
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
