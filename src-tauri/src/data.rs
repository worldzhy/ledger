//! Data workbench commands.
//!
//! The workbench bypasses the approval layer: a click is the intent, and the
//! manifests record `initiatedBy = manual`. Discovery and extraction rely on
//! the per-resource locks in `ledger-agent-tools`; deletions take the project_dir lock.

use ledger_db::TaskRunRow;
use ledger_types::{
    ArtifactPreview, Catalog, ConnectorSource, DagState, DeliverPlan, DiffAttempt, DiffRecord,
    ExecutionMode, ExtractionBatchSummary, GraphNode, InputPort, LoadNodeConfig, QueryAttempt,
    QueryInput, DataSetRef, RowImpact, TaskGraph, TransformSpec,
};
use ledger_workspace::credentials::KeychainStore;
use ledger_workspace::{dataset, workbench};
use serde::Serialize;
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
    /// The approved (or frozen) delivery plan — the approval page renders it.
    pub plan: Option<DeliverPlan>,
    /// The row impact the preview measured and the user approved.
    pub approved_row_impact: Option<RowImpact>,
    /// The frozen source for a direct-dataset load; `None` for upstream graphs.
    pub source_ref: Option<DataSetRef>,
    /// The stepwise pause state persisted on the row, when the run has one.
    pub dag_progress: Option<DagProgressDto>,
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
            plan: row.plan.and_then(|value| serde_json::from_value(value).ok()),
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
    /// Parquet path relative to the project root.
    pub path: String,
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
                    path: output.path,
                })
                .collect(),
        }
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
        None,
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

/// Lists deliverable task_runs awaiting confirmation
/// (`phase=deliverable & status=awaiting_confirmation`), newest first.
/// The pending-task approval page renders this list; the conversation-flow
/// approval card no longer pushes deliver approvals (2026-12-01 spec).
#[tauri::command]
#[specta::specta]
pub async fn task_run_list_pending(
    state: State<'_, AppState>,
) -> CommandResult<Vec<TaskRunDto>> {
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    Ok(rows
        .into_iter()
        .filter(|row| row.status == "awaiting_confirmation")
        .map(TaskRunDto::from)
        .collect())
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
    Ok(ledger_workspace::dag::load_finalized(&project_dir, &task_id)?
        .map(|graph| DagGraphDto::from(&graph)))
}

/// Starts one deliverable run for the task's finalized DAG.
///
/// Any error after the row exists flips it to `failed` with the error code, so
/// a crash never leaves a `running` row orphaned.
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

    // Load the task's single finalized graph from `task.dag` and hand the whole
    // thing to the DAG executor — every node runs in topological order.
    let graph = ledger_workspace::dag::load_finalized(&project_dir, &task_id)?
        .ok_or_else(|| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                format!("task `{task_id}` has no finalized DAG; finalize it first"),
            ))
        })?;

    // Resume a previewed run: the upstream outputs are already pinned in its
    // dag_state, so we only run the remaining (load) node.
    if let Some(row) = find_awaiting_task_run(&project_dir, &task_id)? {
        let task_run_id = row.task_run_id.clone();
        let resume = match row.dag_state {
            Some(value) => Some(serde_json::from_value::<DagState>(value).map_err(|e| {
                AppError::from(ledger_workspace::error::data_error(
                    ledger_workspace::error::ErrorCode::Internal,
                    format!("decode dag_state for task_run `{task_run_id}`: {e}"),
                ))
            })?),
            None => None,
        };
        mark_task_run_running(&project_dir, &task_run_id)?;
        if let Err(error) = ledger_workspace::executor::execute_graph(
            state.connector.as_ref(),
            &project_dir,
            &graph,
            mode,
            &task_run_id,
            resume,
        )
        .await
        {
            fail_task_run(&project_dir, &task_run_id, error.to_string());
            return Err(AppError::from(error));
        }
        complete_when_graph_finished(&project_dir, &task_run_id, &graph)?;
        return read_task_run(&project_dir, &task_run_id);
    }

    // Fresh run: insert the running row up front so the approval page can
    // observe the execution start, then drive the whole graph.
    let task_run_id = ledger_parquet_catalog::new_record_id();
    let (plan_value, source_value) = frozen_plan_and_source(&graph)?;
    insert_deliverable_run(
        &project_dir,
        &task_id,
        &task_run_id,
        "running",
        plan_value,
        source_value,
    )?;

    if let Err(error) = ledger_workspace::executor::execute_graph(
        state.connector.as_ref(),
        &project_dir,
        &graph,
        mode,
        &task_run_id,
        None,
    )
    .await
    {
        fail_task_run(&project_dir, &task_run_id, error.to_string());
        return Err(AppError::from(error));
    }

    complete_when_graph_finished(&project_dir, &task_run_id, &graph)?;
    read_task_run(&project_dir, &task_run_id)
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task_run `{task_run_id}` not found"),
        ))
    })?;
    if row.status != "running" {
        return Err(AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!(
                "task_run `{task_run_id}` is `{}`; only a stepwise run in progress can advance",
                row.status
            ),
        )));
    }
    let task_id = row.task_id.clone().ok_or_else(|| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task_run `{task_run_id}` has no task"),
        ))
    })?;
    let graph = ledger_workspace::dag::load_finalized(&project_dir, &task_id)?.ok_or_else(|| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task `{task_id}` has no finalized DAG; finalize it first"),
        ))
    })?;
    let resume = match row.dag_state {
        Some(value) => Some(serde_json::from_value::<DagState>(value).map_err(|e| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("decode dag_state for task_run `{task_run_id}`: {e}"),
            ))
        })?),
        None => None,
    };

    if let Err(error) = ledger_workspace::executor::execute_graph(
        state.connector.as_ref(),
        &project_dir,
        &graph,
        ExecutionMode::Stepwise,
        &task_run_id,
        resume,
    )
    .await
    {
        fail_task_run(&project_dir, &task_run_id, error.to_string());
        return Err(AppError::from(error));
    }

    complete_when_graph_finished(&project_dir, &task_run_id, &graph)?;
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task_run `{task_run_id}` not found"),
        ))
    })?;
    if row.status != "running" && row.status != "awaiting_confirmation" {
        return Err(AppError::from(ledger_workspace::error::data_error(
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;

    read_task_run(&project_dir, &task_run_id)
}

/// Stamps `completed` once every node of the graph has run.
///
/// A graph ending in a load node is already stamped by `finalize_execute`; an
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })
}

/// Inserts a deliverable task_run row for a finalized task.
///
/// `status` is the state the run starts in: `running` for a direct execute,
/// `awaiting_confirmation` for a previewed run waiting on the approval page.
fn insert_deliverable_run(
    project_dir: &std::path::Path,
    task_id: &str,
    task_run_id: &str,
    status: &str,
    plan: Option<serde_json::Value>,
    source_ref: Option<serde_json::Value>,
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
        plan,
        approved_row_impact: None,
        rerun_row_impact: None,
        second_gate_passed: None,
        written_rows: None,
        reconciliation: None,
        dag_state: None,
        source_ref,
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })
}

/// Finds the newest `awaiting_confirmation` deliverable run for a task, if
/// one exists — the previewed run that an execute should resume.
fn find_awaiting_task_run(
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    Ok(rows
        .into_iter()
        .find(|row| row.phase == "deliverable" && row.status == "awaiting_confirmation"))
}

/// Flips an awaiting run to `running` before its execute pass resumes.
fn mark_task_run_running(
    project_dir: &std::path::Path,
    task_run_id: &str,
) -> Result<(), AppError> {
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })
}

/// Reads a task_run row back as a DTO — used right after an execute pass.
fn read_task_run(
    project_dir: &std::path::Path,
    task_run_id: &str,
) -> CommandResult<TaskRunDto> {
    let row = get_task_run_row(project_dir, task_run_id)?
        .expect("task_run row re-read after execute");
    Ok(row.into())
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })
}

/// The load node's frozen delivery plan and, when it reads a dataset directly,
/// that dataset — recorded on the run row for display.
fn frozen_plan_and_source(
    graph: &TaskGraph,
) -> Result<(Option<serde_json::Value>, Option<serde_json::Value>), AppError> {
    let Some(load_node) = graph.nodes.iter().find_map(|node| match node {
        GraphNode::Load(config) => Some(config),
        _ => None,
    }) else {
        return Ok((None, None));
    };
    let plan = serde_json::to_value(&load_node.delivery).map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("encode plan: {e}"),
        ))
    })?;
    let source = match &load_node.input {
        InputPort::Dataset { dataset } => Some(serde_json::to_value(dataset).map_err(|e| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::Internal,
                format!("encode source: {e}"),
            ))
        })?),
        InputPort::Upstream { .. } => None,
    };
    Ok((Some(plan), source))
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    Ok(rows.into_iter().map(TaskRunDto::from).collect())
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

/// Previews the finalized DAG's write-back step for an awaiting task_run:
/// runs the dry-run with the user-edited plan (if any) and returns the new
/// `RowImpact` without writing anything. Replaces the old
/// `data_deliver_dry_run_rerun` command (2026-12-01 spec).
///
/// When `edited_plan` is provided it rides the preview instead of the frozen
/// plan.
///
/// Graphs whose load node reads a dataset directly are measured in place. A
/// graph with producers (extract/transform) needs their real rows, so the
/// preview runs them once and pins their outputs on an
/// `awaiting_confirmation` task_run — the execute pass then resumes from that
/// row instead of re-extracting (extract is incremental, so a second pass
/// would see a different batch and trip the second gate).
#[tauri::command]
#[specta::specta]
pub async fn task_run_preview(
    state: State<'_, AppState>,
    task_id: String,
    edited_plan: Option<DeliverPlan>,
) -> CommandResult<RowImpact> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;

    let graph = ledger_workspace::dag::load_finalized(&project_dir, &task_id)?
        .ok_or_else(|| {
            AppError::from(ledger_workspace::error::data_error(
                ledger_workspace::error::ErrorCode::InvalidRequest,
                format!("task `{task_id}` has no finalized DAG; finalize it first"),
            ))
        })?;

    // Nothing upstream to run: measure the frozen (or edited) plan directly.
    if has_only_dataset_loads(&graph) {
        let (plan, dataset) = ledger_workspace::dag::load_node_delivery(&graph)?;
        let plan = edited_plan.unwrap_or_else(|| plan.clone());
        let rows_dir =
            ledger_workspace::dataset::resolve_data_set_ref(&project_dir, &dataset)?;
        return ledger_workspace::dag::preview_write_back(
            state.connector.as_ref(),
            &project_dir,
            &plan,
            &rows_dir,
        )
        .await
        .map_err(AppError::from);
    }

    // Reuse the awaiting row so a repeated preview keeps the pinned upstream
    // outputs instead of extracting a fresh (incremental) batch.
    let (task_run_id, resume) = match find_awaiting_task_run(&project_dir, &task_id)? {
        Some(row) => {
            let resume = match row.dag_state {
                Some(value) => Some(serde_json::from_value::<DagState>(value).map_err(|e| {
                    AppError::from(ledger_workspace::error::data_error(
                        ledger_workspace::error::ErrorCode::Internal,
                        format!("decode dag_state for task_run `{}`: {e}", row.task_run_id),
                    ))
                })?),
                None => None,
            };
            (row.task_run_id, resume)
        }
        None => {
            let task_run_id = ledger_parquet_catalog::new_record_id();
            let (plan_value, source_value) = frozen_plan_and_source(&graph)?;
            insert_deliverable_run(
                &project_dir,
                &task_id,
                &task_run_id,
                "awaiting_confirmation",
                plan_value,
                source_value,
            )?;
            (task_run_id, None)
        }
    };

    let outcome = match ledger_workspace::executor::preview_graph(
        state.connector.as_ref(),
        &project_dir,
        &graph,
        &task_run_id,
        edited_plan.as_ref(),
        resume,
    )
    .await
    {
        Ok(outcome) => outcome,
        Err(error) => {
            fail_task_run(&project_dir, &task_run_id, error.to_string());
            return Err(AppError::from(error));
        }
    };

    // Persist the basis the second gate will compare against: exactly the plan
    // that was measured and the row impact it produced.
    let plan = edited_plan.unwrap_or_else(|| {
        graph
            .nodes
            .iter()
            .find_map(|node| match node {
                GraphNode::Load(config) => Some(config.delivery.clone()),
                _ => None,
            })
            .expect("validated graph has a load node")
    });
    persist_run_approval(
        &project_dir,
        &task_run_id,
        &plan,
        serde_json::Value::Null,
        &outcome.impact,
    )?;
    Ok(outcome.impact)
}

/// A graph whose load nodes all read a dataset directly has no producers, so
/// preview can measure it without creating a run row.
fn has_only_dataset_loads(graph: &TaskGraph) -> bool {
    !graph.nodes.is_empty()
        && graph.nodes.iter().all(|node| match node {
            GraphNode::Load(config) => matches!(config.input, InputPort::Dataset { .. }),
            _ => false,
        })
}

/// Stamps the approved plan, source, and re-measured row impact on an awaiting
/// run row.
fn persist_run_approval(
    project_dir: &std::path::Path,
    task_run_id: &str,
    plan: &DeliverPlan,
    source_ref: serde_json::Value,
    impact: &RowImpact,
) -> Result<(), AppError> {
    let plan_value = serde_json::to_value(plan).map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("encode plan: {e}"),
        ))
    })?;
    let impact_value = serde_json::to_value(impact).map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("encode row impact: {e}"),
        ))
    })?;
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let plan_value = plan_value.clone();
        let impact_value = impact_value.clone();
        let source_ref = source_ref.clone();
        Box::pin(async move {
            ledger_db::update_task_run_approval(
                &pool,
                &task_run_id,
                &plan_value,
                &source_ref,
                &impact_value,
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })
}

/// Persists the user-approved (and possibly edited) plan + re-measured row
/// impact as the approval basis on an awaiting task_run row. `task_run_start`
/// replays this row, so without this step the user's edits are discarded.
/// Merges the old `data_deliver_approve` command into the task_run
/// namespace (2026-12-01 spec).
#[tauri::command]
#[specta::specta]
pub async fn task_run_approve(
    state: State<'_, AppState>,
    task_run_id: String,
    plan: DeliverPlan,
    approved_row_impact: RowImpact,
) -> CommandResult<()> {
    let project_dir = project(&state)?;
    let _guard = state.project_dir_lock.lock().await;

    // The frozen source exists only for a direct-dataset load; an upstream
    // graph's source is the producer output recorded in dag_state, so the row
    // carries none. Keep whatever is there.
    let existing = get_task_run_row(&project_dir, &task_run_id)?.ok_or_else(|| {
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task_run `{task_run_id}` not found"),
        ))
    })?;
    persist_run_approval(
        &project_dir,
        &task_run_id,
        &plan,
        existing.source_ref.unwrap_or(serde_json::Value::Null),
        &approved_row_impact,
    )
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::InvalidRequest,
            format!("task_run `{task_run_id}` not found"),
        ))
    })?;
    if row.status != "awaiting_confirmation" {
        return Err(AppError::from(ledger_workspace::error::data_error(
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;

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
/// 3. Freezes a LoadNodePayload whose source is `DataSetRef::Backup` and whose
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?
    .ok_or_else(|| {
        AppError::from(ledger_workspace::error::data_error(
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
            AppError::from(ledger_workspace::error::data_error(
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
            AppError::from(ledger_workspace::error::data_error(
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
        return Err(ledger_workspace::error::data_error(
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
        let name = format!(
            "Restore {} from {}",
            backup.target_table, backup.started_at
        );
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
            AppError::from(ledger_workspace::error::data_error(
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
    let dataset = DataSetRef::Backup {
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

    let finalized = ledger_workspace::dag::finalize(&project_dir, &task_id, &graph)
        .map_err(AppError::from)?;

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
pub async fn backup_list(
    state: State<'_, AppState>,
) -> CommandResult<Vec<BackupRowDto>> {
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
        AppError::from(ledger_workspace::error::data_error(
            ledger_workspace::error::ErrorCode::Internal,
            format!("ledger.db: {e}"),
        ))
    })?;
    Ok(rows.into_iter().map(BackupRowDto::from).collect())
}
