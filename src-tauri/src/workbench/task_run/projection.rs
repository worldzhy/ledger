use ledger_db::TaskRunRow;
use ledger_types::{
    DagState, DatasetRef, DeliverPlan, ExecutionMode, RowImpact, TaskRunPhase, TaskRunStatus,
};
use serde::Serialize;
use std::collections::HashMap;
use tauri::State;

use super::super::{dataset_label, LIST_LIMIT};
use super::store::get_task_run_row;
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
            phase: row.phase.to_string(),
            status: row.status.to_string(),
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
            ledger_db::list_task_runs_by_phase(&pool, TaskRunPhase::Deliverable, LIST_LIMIT)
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
        .filter(|row| row.status == TaskRunStatus::AwaitingConfirmation)
        .collect();
    with_deliverables(&project_dir, pending)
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

/// Reads a task_run row back as a DTO — used right after an execute pass.
pub(super) fn read_task_run(
    project_dir: &std::path::Path,
    task_run_id: &str,
) -> CommandResult<TaskRunDto> {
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
