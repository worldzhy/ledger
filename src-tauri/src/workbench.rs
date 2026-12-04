//! Data workbench commands.
//!
//! The workbench bypasses the approval layer: a click is the intent, and the
//! manifests record `initiatedBy = manual`. Discovery and extraction rely on
//! the per-resource locks in `ledger-agent-tools`; deletions take the project_dir lock.

use ledger_db::TaskRunRow;
use ledger_types::{
    ArtifactPreview, Catalog, ConnectorSource, DagState, DatasetRef, DeliverPlan, DiffAttempt,
    DiffRecord, ExecutionMode, ExtractionBatchSummary, GraphNode, InputPort, LoadNodeConfig,
    QueryAttempt, QueryInput, RowImpact, TaskGraph, TransformSpec,
};
use ledger_workspace::credentials::KeychainStore;
use ledger_workspace::{dataset, workbench};
use serde::Serialize;
use std::collections::HashMap;
use tauri::State;

use crate::error::{AppError, CommandResult};
use crate::project::project;
use crate::AppState;

/// Upper bound of one directory scan; the workbench is not paginated yet.
const LIST_LIMIT: usize = 50;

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

/// Short display identity for a dataset reference.
fn dataset_label(dataset: &DatasetRef) -> String {
    match dataset {
        DatasetRef::ExtractionBatch { extraction_id, .. } => {
            format!("extraction:{extraction_id}")
        }
        DatasetRef::TransformResult { transform_id, .. } => format!("transform:{transform_id}"),
        DatasetRef::QueryResult { query_id, .. } => format!("query:{query_id}"),
        DatasetRef::ProjectFile { path, .. } => path.clone(),
        DatasetRef::Backup { backup_id, .. } => format!("backup:{backup_id}"),
    }
}

/// One node of the task's finalized DAG, flattened for the graph panel.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagNodeDto {
    pub node_id: String,
    /// `extract` | `transform` | `load`.
    pub kind: String,
    /// One-line description: the pulled source, the transform mode, or the
    /// target table.
    pub label: String,
}

/// One dependency edge of the task's DAG.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagEdgeDto {
    pub from_node: String,
    pub to_node: String,
}

/// The task's finalized DAG in the shape the graph panel renders.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DagGraphDto {
    pub nodes: Vec<DagNodeDto>,
    pub edges: Vec<DagEdgeDto>,
}

impl From<&TaskGraph> for DagGraphDto {
    fn from(graph: &TaskGraph) -> Self {
        Self {
            nodes: graph
                .nodes
                .iter()
                .map(|node| match node {
                    GraphNode::Extract(config) => DagNodeDto {
                        node_id: config.id.clone(),
                        kind: String::from("extract"),
                        label: match &config.connector {
                            ConnectorSource::Connector {
                                connection_id,
                                resource,
                            } => format!("{connection_id} · {resource}"),
                            ConnectorSource::Mcp {
                                connection_id,
                                tool,
                                ..
                            } => format!("{connection_id} · {tool}"),
                        },
                    },
                    GraphNode::Transform(config) => DagNodeDto {
                        node_id: config.id.clone(),
                        kind: String::from("transform"),
                        label: match &config.transform {
                            TransformSpec::Sql { query } => format!("sql · {}", first_line(query)),
                            TransformSpec::PythonScript { .. } => String::from("python"),
                        },
                    },
                    GraphNode::Load(config) => DagNodeDto {
                        node_id: config.id.clone(),
                        kind: String::from("load"),
                        label: config.delivery.target_table.clone(),
                    },
                })
                .collect(),
            edges: graph
                .edges
                .iter()
                .map(|edge| DagEdgeDto {
                    from_node: edge.from_node.clone(),
                    to_node: edge.to_node.clone(),
                })
                .collect(),
        }
    }
}

/// First line of a multi-line script, shortened for a node label.
fn first_line(text: &str) -> String {
    const LIMIT: usize = 48;
    let line = text.lines().next().unwrap_or_default().trim();
    let mut label: String = line.chars().take(LIMIT).collect();
    if line.chars().count() > LIMIT {
        label.push('…');
    }
    label
}

#[tauri::command]
#[specta::specta]
pub async fn connection_get_catalog(
    state: State<'_, AppState>,
    connection_id: String,
) -> CommandResult<Option<Catalog>> {
    let project_dir = project(&state)?;
    dataset::read_catalog(&project_dir, &connection_id).map_err(AppError::from)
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
pub async fn dataset_transform(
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
    dataset::list_diffs(&project_dir, LIST_LIMIT).map_err(AppError::from)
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
pub async fn dataset_delete_diff(
    state: State<'_, AppState>,
    diff_id: String,
) -> CommandResult<Vec<DiffRecord>> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;
    dataset::delete_diff(&project_dir, &diff_id).map_err(AppError::from)?;
    dataset::list_diffs(&project_dir, LIST_LIMIT).map_err(AppError::from)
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

/// Starts one deliverable task_run for a finalized task and runs its DAG
/// write-back step end-to-end (2026-12-01 spec, `task_run_start`).
///
/// When the approval page already previewed the task there is an
/// `awaiting_confirmation` row carrying the upstream node outputs. We resume
/// that row so the producers do not run a second time — extract is
/// incremental, so a second extraction would hand the second gate a different
/// batch and block the write. Otherwise a fresh run executes the whole graph.
///
/// Returns the task's finalized DAG in the shape the graph panel renders.
///
/// `None` when the task has no finalized graph yet; the panel then shows the
/// empty state instead of calling the run commands.
#[tauri::command]
#[specta::specta]
pub async fn task_graph(
    state: State<'_, AppState>,
    task_id: String,
) -> CommandResult<Option<DagGraphDto>> {
    let project_dir = project(&state)?;
    Ok(
        ledger_workspace::dag::load_finalized(&project_dir, &task_id)?
            .map(|graph| DagGraphDto::from(&graph)),
    )
}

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
    let graph =
        ledger_workspace::dag::load_finalized(&project_dir, &task_id)?.ok_or_else(|| {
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
    insert_deliverable_run(project_dir, task_id, &task_run_id, "running")?;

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
    if row.status != "running" {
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
    let graph =
        ledger_workspace::dag::load_finalized(&project_dir, &task_id)?.ok_or_else(|| {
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
    if row.status != "running" && row.status != "awaiting_confirmation" {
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
        flow_name: None,
        script_hash: None,
        param_hash: None,
        requires_review: None,
        result_ref: None,
        result_hash: None,
        schema: None,
        row_count: None,
        semantic_hash: None,
        evidence_ref: None,
        evidence_hash: None,
        review_counts: None,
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
pub async fn list_task_runs_by_task(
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

/// Specta-visible DTO for the task produced by a restore template.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RestoreTaskDto {
    pub task_id: String,
    pub status: String,
    pub target_table: String,
}

/// Restore template: turns a captured backup blob into a deliverable task.
///
/// This is the "prefill" shortcut described in backlog #5 — it does not
/// create a new execution path. It:
/// 1. Reads the backup row (parquet hash + target table).
/// 2. Seeds a task row tagged `command = "restore"`, status `exploring`.
/// 3. Freezes a LoadNodePayload whose source is `DatasetRef::Backup` and whose
///    strategy is `UpsertAndDeleteNotListed`.
/// 4. Calls `dag::finalize` to move the task to `deliverable`.
///
/// The frontend then drives the existing `task_run_start(task_id)` flow for
/// preview + second-gate approval.
#[tauri::command]
#[specta::specta]
pub async fn restore_create_task(
    state: State<'_, AppState>,
    backup_id: String,
    connection_id: Option<String>,
) -> CommandResult<RestoreTaskDto> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;

    // 1. Read the backup row.
    let project_dir_owned = project_dir.clone();
    let backup_id_owned = backup_id.clone();
    let backup = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let backup_id = backup_id_owned.clone();
        Box::pin(async move {
            ledger_db::get_backup(&pool, &backup_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?
    .ok_or_else(|| {
        AppError::from(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("backup `{backup_id}` not found"),
        ))
    })?;

    // Resolve the target connection: explicit argument wins; fall back to
    // the connection the backup was originally captured against. Old backup
    // rows (pre-migration 0008) have connection_id = None — then we must ask.
    let connection_id = connection_id
        .or_else(|| backup.connection_id.clone())
        .ok_or_else(|| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                format!(
                    "backup `{backup_id}` has no recorded connection; pass connection_id explicitly"
                ),
            ))
        })?;

    // 2. Deterministic task id; idempotent on repeated calls.
    let short: String = backup_id.chars().take(12).collect();
    let task_id = format!("restore-{short}");

    // 3. If the task already exists and is deliverable, return as-is.
    let existing = {
        let project_dir_owned = project_dir.clone();
        let task_id_owned = task_id.clone();
        ledger_db::run_sync(&project_dir_owned, move |pool| {
            let task_id = task_id_owned.clone();
            Box::pin(async move {
                ledger_db::get_task(&pool, &task_id)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))
            })
        })
        .map_err(|e| {
            AppError::from(ledger_workspace::error::workspace_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("ledger.db: {e}"),
            ))
        })?
    };
    if let Some(row) = existing {
        if row.status == "deliverable" {
            return Ok(RestoreTaskDto {
                task_id: row.task_id,
                status: row.status,
                target_table: backup.target_table,
            });
        }
        // Task exists but is not deliverable — refuse to avoid clobbering.
        return Err(ledger_workspace::error::workspace_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!(
                "task `{task_id}` exists in status `{}`, not exploring; refusing to overwrite",
                row.status
            ),
        )
        .into());
    }

    // 4. Seed the task row (status = exploring explicitly).
    let now = ledger_workspace::store::now();
    let analysis_spec = serde_json::json!({
        "kind": "restore",
        "backup_id": backup.backup_id,
        "captured_at": backup.started_at,
    });
    {
        let project_dir_owned = project_dir.clone();
        let task_id_owned = task_id.clone();
        let name = format!("Restore {} from {}", backup.target_table, backup.started_at);
        let origin_run_id = format!("backup:{}", backup.backup_id);
        let analysis_spec = analysis_spec.clone();
        let now = now.clone();
        ledger_db::run_sync(&project_dir_owned, move |pool| {
            let task_id = task_id_owned.clone();
            let name = name.clone();
            let origin_run_id = origin_run_id.clone();
            let analysis_spec = analysis_spec.clone();
            let now = now.clone();
            Box::pin(async move {
                let row = ledger_db::TaskRow {
                    task_id,
                    name,
                    command: String::from("restore"),
                    network: String::from("disabled"),
                    origin_run_id,
                    analysis_spec: Some(analysis_spec),
                    dag: None,
                    status: String::from("exploring"),
                    created_at: now,
                };
                ledger_db::insert_task(&pool, &row)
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
    }

    // 5. Build the DAG: a single load node whose InputPort is the backup
    //    snapshot. No extract relay needed — the load node reads the backup
    //    parquet directly via InputPort::Dataset.
    let plan = DeliverPlan {
        connection_id: connection_id.clone(),
        target_table: backup.target_table.clone(),
        strategy: ledger_types::WriteStrategy::UpsertAndDeleteNotListed,
        match_keys: Vec::new(),
        column_map: Vec::new(),
    };
    let dataset = DatasetRef::Backup {
        backup_id: backup.backup_id.clone(),
        sha256: backup.file_hash.clone(),
    };
    let graph = TaskGraph {
        nodes: vec![GraphNode::Load(LoadNodeConfig {
            id: "load-1".into(),
            input: InputPort::Dataset {
                dataset: dataset.clone(),
            },
            delivery: plan,
        })],
        edges: vec![],
    };

    let finalized =
        ledger_workspace::dag::finalize(&project_dir, &task_id, &graph).map_err(AppError::from)?;

    Ok(RestoreTaskDto {
        task_id: finalized.task.task_id,
        status: finalized.task.status,
        target_table: backup.target_table,
    })
}

/// Specta-visible DTO for one backup row.
#[derive(Debug, Clone, Serialize, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BackupRowDto {
    pub backup_id: String,
    pub file_hash: String,
    pub rows_hash: Option<String>,
    pub task_run_id: Option<String>,
    pub connection_id: Option<String>,
    pub target_table: String,
    pub started_at: String,
    pub finished_at: String,
}

impl From<ledger_db::BackupRow> for BackupRowDto {
    fn from(row: ledger_db::BackupRow) -> Self {
        Self {
            backup_id: row.backup_id,
            file_hash: row.file_hash,
            rows_hash: row.rows_hash,
            task_run_id: row.task_run_id,
            connection_id: row.connection_id,
            target_table: row.target_table,
            started_at: row.started_at,
            finished_at: row.finished_at,
        }
    }
}

/// Lists backup rows newest-first. Powers the restore picker UI.
#[tauri::command]
#[specta::specta]
pub async fn backup_list(state: State<'_, AppState>) -> CommandResult<Vec<BackupRowDto>> {
    let project_dir = project(&state)?;
    let project_dir_owned = project_dir.clone();
    let rows = ledger_db::run_sync(&project_dir_owned, move |pool| {
        Box::pin(async move {
            ledger_db::list_backups(&pool, LIST_LIMIT)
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
    Ok(rows.into_iter().map(BackupRowDto::from).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seeds a deliverable run row without a task (keeps the FK to `task` out
    /// of the picture).
    fn seed_run(project_dir: &std::path::Path, task_run_id: &str, status: &str) {
        let row = TaskRunRow {
            task_run_id: task_run_id.to_string(),
            task_id: None,
            phase: String::from("deliverable"),
            status: status.to_string(),
            inputs: None,
            initiated_by: serde_json::json!({"kind": "user"}),
            retry_of: None,
            started_at: String::from("2026-12-01T00:00:00Z"),
            finished_at: None,
            error_code: None,
            flow_name: None,
            script_hash: None,
            param_hash: None,
            requires_review: None,
            result_ref: None,
            result_hash: None,
            schema: None,
            row_count: None,
            semantic_hash: None,
            evidence_ref: None,
            evidence_hash: None,
            review_counts: None,
            plan: None,
            approved_row_impact: None,
            rerun_row_impact: None,
            second_gate_passed: None,
            written_rows: None,
            reconciliation: None,
            dag_state: None,
            source_ref: None,
        };
        ledger_db::run_sync(project_dir, move |pool| {
            let row = row.clone();
            Box::pin(async move {
                ledger_db::insert_task_run(&pool, &row)
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))
            })
        })
        .expect("seed deliverable run");
    }

    fn seed_sink(
        project_dir: &std::path::Path,
        task_run_id: &str,
        node_id: &str,
        status: &str,
        impact: Option<i64>,
        written: Option<i64>,
    ) {
        let plan = serde_json::json!({"connectionId": "conn", "targetTable": node_id});
        let impact = impact.map(|rows| serde_json::json!({"affectedRows": rows}));
        let task_run_id = task_run_id.to_string();
        let node_id = node_id.to_string();
        let status = status.to_string();
        let written = written.filter(|_| status == ledger_db::DELIVERABLE_COMPLETED);
        ledger_db::run_sync(project_dir, move |pool| {
            let task_run_id = task_run_id.clone();
            let node_id = node_id.clone();
            let status = status.clone();
            Box::pin(async move {
                ledger_db::record_deliverable(
                    &pool,
                    &task_run_id,
                    &node_id,
                    &plan,
                    None,
                    impact.as_ref(),
                    &status,
                    None,
                    "2026-12-01T00:00:00Z",
                    None,
                )
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
                // Only a completed sink carries a written-row count; stamping
                // the others through the same call would mark them completed.
                if let Some(written) = written {
                    ledger_db::stamp_deliverable_executed(
                        &pool,
                        &task_run_id,
                        &node_id,
                        written,
                        &plan,
                        None,
                        None,
                        "2026-12-01T00:00:00Z",
                    )
                    .await
                    .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
                }
                Ok(())
            })
        })
        .expect("seed sink");
    }

    fn temp_project(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ledger-{label}-{}",
            ledger_parquet_catalog::new_record_id()
        ));
        std::fs::create_dir_all(&dir).expect("create project dir");
        dir
    }

    fn run_status(project_dir: &std::path::Path, task_run_id: &str) -> String {
        get_task_run_row(project_dir, task_run_id)
            .expect("read run")
            .expect("run row")
            .status
    }

    /// The run's status is the aggregate of its sinks: one failed sink fails the
    /// run even though the other sink measured fine.
    #[test]
    fn one_failed_sink_fails_the_run() {
        let project_dir = temp_project("settle-failed");
        seed_run(&project_dir, "run-1", "awaiting_confirmation");
        seed_sink(
            &project_dir,
            "run-1",
            "load-good",
            ledger_db::DELIVERABLE_AWAITING,
            Some(7),
            None,
        );
        seed_sink(
            &project_dir,
            "run-1",
            "load-bad",
            ledger_db::DELIVERABLE_FAILED,
            None,
            None,
        );

        settle_run_status(&project_dir, "run-1", None, None).expect("settle");

        let row = get_task_run_row(&project_dir, "run-1")
            .expect("read")
            .expect("row");
        assert_eq!(row.status, "failed");
        assert!(row.finished_at.is_some());
        let _ = std::fs::remove_dir_all(&project_dir);
    }

    /// Every sink completing completes the run and folds their written rows.
    #[test]
    fn every_sink_completed_completes_the_run() {
        let project_dir = temp_project("settle-completed");
        seed_run(&project_dir, "run-2", "running");
        seed_sink(
            &project_dir,
            "run-2",
            "load-a",
            ledger_db::DELIVERABLE_COMPLETED,
            Some(7),
            Some(7),
        );
        seed_sink(
            &project_dir,
            "run-2",
            "load-b",
            ledger_db::DELIVERABLE_COMPLETED,
            Some(35),
            Some(35),
        );

        settle_run_status(&project_dir, "run-2", None, None).expect("settle");

        let row = get_task_run_row(&project_dir, "run-2")
            .expect("read")
            .expect("row");
        assert_eq!(row.status, "completed");
        assert_eq!(row.written_rows, Some(42));
        let _ = std::fs::remove_dir_all(&project_dir);
    }

    /// Approving one sink leaves the run awaiting the other; the second
    /// approval keeps it waiting for the execute pass, not for approval.
    #[test]
    fn approving_every_sink_leaves_the_run_awaiting_execution() {
        let project_dir = temp_project("settle-approved");
        seed_run(&project_dir, "run-3", "awaiting_confirmation");
        seed_sink(
            &project_dir,
            "run-3",
            "load-a",
            ledger_db::DELIVERABLE_APPROVED,
            Some(7),
            None,
        );
        seed_sink(
            &project_dir,
            "run-3",
            "load-b",
            ledger_db::DELIVERABLE_AWAITING,
            Some(35),
            None,
        );

        settle_run_status(&project_dir, "run-3", None, None).expect("settle");
        assert_eq!(run_status(&project_dir, "run-3"), "awaiting_confirmation");

        seed_sink(
            &project_dir,
            "run-3",
            "load-b",
            ledger_db::DELIVERABLE_APPROVED,
            Some(35),
            None,
        );
        settle_run_status(&project_dir, "run-3", None, None).expect("settle");
        assert_eq!(run_status(&project_dir, "run-3"), "awaiting_confirmation");
        let _ = std::fs::remove_dir_all(&project_dir);
    }
}
