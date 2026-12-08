use std::collections::{HashMap, HashSet};
use std::path::Path;

use ledger_connector_client::ConnectorClient;
use ledger_error_codes::ErrorCode;
use ledger_types::{
    DagState, DeliverPlan, ExecutionMode, GraphNode, LoadNodeConfig, RowImpact, TaskGraph,
};

use crate::error::{workspace_error, WorkspaceError};
use crate::transform_runner::TransformRunner;

use super::extract::execute_extract;
use super::graph::topological_order;
use super::runtime::{
    persist_dag_state, record_output, resolve_load_input, seed_registry_from_state,
};
use super::transform::execute_transform;

/// Outcome of [`preview_graph`]: one dry-run result per load node plus the
/// state that pins the upstream outputs for the later execute pass.
#[derive(Debug, Clone)]
pub struct PreviewOutcome {
    pub sinks: Vec<PreviewSink>,
    pub state: DagState,
}

/// One sink's dry-run result.
///
/// Sinks are measured independently: a failure is reported on the sink instead
/// of aborting the preview, so the sinks that did measure keep their approval
/// basis and a retry re-measures only the failed ones.
#[derive(Debug, Clone)]
pub struct PreviewSink {
    /// The load node this result belongs to.
    pub node_id: String,
    pub plan: DeliverPlan,
    /// Project-relative path of the parquet this sink's write reads from.
    pub rows_path: Option<String>,
    pub impact: Option<RowImpact>,
    /// Why the dry run failed, when it did.
    pub error: Option<String>,
}

impl PreviewSink {
    fn failed(
        node_id: String,
        plan: DeliverPlan,
        rows_path: Option<String>,
        error: String,
    ) -> Self {
        Self {
            node_id,
            plan,
            rows_path,
            impact: None,
            error: Some(error),
        }
    }
}

/// Dry-runs every load node of the graph without writing anything.
///
/// Upstream nodes genuinely execute — a dry run needs the real rows — but each
/// load node only measures. Their outputs are recorded in
/// [`DagState::node_outputs`], so the execute pass can resume at the load nodes
/// and reuse exactly the rows that were previewed.
///
/// `resume_from` reuses upstream outputs from a previous preview of the same
/// task, so repeated previews do not re-extract. Sinks that already measured
/// successfully keep that measurement; only missing or failed sinks are
/// measured again.
pub async fn preview_graph(
    client: &dyn ConnectorClient,
    project_dir: &Path,
    runner: &dyn TransformRunner,
    graph: &TaskGraph,
    task_run_id: &str,
    resume_from: Option<DagState>,
) -> Result<PreviewOutcome, WorkspaceError> {
    let order = topological_order(graph)?;
    graph
        .validate()
        .map_err(|e| workspace_error(ErrorCode::InvalidRequest, format!("invalid DAG: {e}")))?;

    let skip: HashSet<String> = resume_from
        .as_ref()
        .map(|s| s.completed_nodes.iter().cloned().collect())
        .unwrap_or_default();

    let mut state = resume_from.unwrap_or(DagState {
        mode: ExecutionMode::Full,
        completed_nodes: Vec::new(),
        current_node: None,
        paused_reason: None,
        failed_nodes: Vec::new(),
        node_outputs: Vec::new(),
    });
    state.current_node = None;
    state.paused_reason = None;
    state.failed_nodes.clear();

    let mut registry = seed_registry_from_state(project_dir, &state);

    // Phase 1: every producer node runs for real. Load nodes are skipped here
    // and measured in phase 2, so the result is never written.
    for node_id in &order {
        let node = graph
            .nodes
            .iter()
            .find(|n| n.node_id() == node_id)
            .ok_or_else(|| {
                workspace_error(
                    ErrorCode::Internal,
                    format!("node `{node_id}` missing from graph"),
                )
            })?;
        if matches!(node, GraphNode::Load(_)) {
            continue;
        }
        let already_done = skip.contains(node_id)
            && registry
                .get(node_id)
                .is_some_and(|runtime| runtime.output_path.is_file());
        if already_done {
            continue;
        }

        state.current_node = Some(node_id.clone());
        let outcome: Result<(), WorkspaceError> = match node {
            GraphNode::Extract(c) => execute_extract(client, project_dir, c, task_run_id)
                .await
                .map(|runtime| {
                    registry.insert(c.id.clone(), runtime);
                }),
            GraphNode::Transform(c) => {
                execute_transform(project_dir, runner, graph, c, &registry, task_run_id)
                    .await
                    .map(|runtime| {
                        registry.insert(c.id.clone(), runtime);
                    })
            }
            GraphNode::Load(_) => unreachable!("load nodes are handled in phase 2"),
        };

        if let Err(err) = outcome {
            state.failed_nodes.push(node_id.clone());
            state.current_node = None;
            state.paused_reason = Some(format!("node `{node_id}` failed"));
            let _ = persist_dag_state(project_dir, task_run_id, &state);
            return Err(err);
        }

        record_output(node_id, &registry, &mut state);
        if !state.completed_nodes.contains(node_id) {
            state.completed_nodes.push(node_id.clone());
        }
        state.current_node = None;
    }

    // Phase 2: measure every load node's write-back — never execute it. Each
    // sink is recorded on its own row, so one failing measurement does not
    // discard the sinks that measured fine; the caller aggregates the run.
    let loads: Vec<&LoadNodeConfig> = graph
        .nodes
        .iter()
        .filter_map(|node| match node {
            GraphNode::Load(config) => Some(config),
            _ => None,
        })
        .collect();
    if loads.is_empty() {
        state.current_node = None;
        persist_dag_state(project_dir, task_run_id, &state)?;
        return Ok(PreviewOutcome {
            sinks: Vec::new(),
            state,
        });
    }

    let already_measured = measured_sinks(project_dir, task_run_id)?;
    let mut sinks = Vec::with_capacity(loads.len());
    for load in loads {
        state.current_node = Some(load.id.clone());
        let plan = load.delivery.clone();
        let sink = match resolve_load_input(project_dir, &load.input, &registry) {
            Err(err) => PreviewSink::failed(load.id.clone(), plan, None, err.to_string()),
            Ok(rows_dir) => match reusable_sink(already_measured.get(&load.id), &rows_dir) {
                Some(sink) => sink,
                None => match crate::dag::preview_write_back(client, project_dir, &plan, &rows_dir)
                    .await
                {
                    Ok(impact) => PreviewSink {
                        node_id: load.id.clone(),
                        plan,
                        rows_path: Some(relative_path(project_dir, &rows_dir)),
                        impact: Some(impact),
                        error: None,
                    },
                    Err(err) => PreviewSink::failed(
                        load.id.clone(),
                        plan,
                        Some(relative_path(project_dir, &rows_dir)),
                        err.to_string(),
                    ),
                },
            },
        };
        persist_sink_measurement(project_dir, task_run_id, &sink)?;
        if sink.error.is_some() {
            state.failed_nodes.push(load.id.clone());
        }
        sinks.push(sink);
    }
    state.current_node = None;
    state.paused_reason = Some("awaiting confirmation".to_string());
    persist_dag_state(project_dir, task_run_id, &state)?;
    Ok(PreviewOutcome { sinks, state })
}

/// The sinks a previous preview already measured successfully, keyed by node
/// id. Re-previewing after a partial failure must not measure them again: the
/// approved basis would drift and the user's earlier decision would be lost.
fn measured_sinks(
    project_dir: &Path,
    task_run_id: &str,
) -> Result<HashMap<String, ledger_db::DeliverableRow>, WorkspaceError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let rows = ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        Box::pin(async move {
            ledger_db::list_deliverables(&pool, &task_run_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let mut measured = HashMap::new();
    for row in rows {
        let reusable = matches!(
            row.status.as_str(),
            ledger_db::DELIVERABLE_AWAITING
                | ledger_db::DELIVERABLE_APPROVED
                | ledger_db::DELIVERABLE_COMPLETED
        ) && row.approved_row_impact.is_some();
        if reusable {
            measured.insert(row.node_id.clone(), row);
        }
    }
    Ok(measured)
}

/// Rebuilds a sink result from an earlier successful measurement.
fn reusable_sink(
    row: Option<&ledger_db::DeliverableRow>,
    current_rows_dir: &Path,
) -> Option<PreviewSink> {
    let row = row?;
    let impact: RowImpact = serde_json::from_value(row.approved_row_impact.clone()?).ok()?;
    // A review edit can change the materialized subset without changing the
    // transform result itself. Reuse a measurement only for identical bytes.
    if crate::deliver::file_sha256(current_rows_dir).ok()? != impact.input_hash {
        return None;
    }
    let plan: DeliverPlan = serde_json::from_value(row.plan.clone()).ok()?;
    Some(PreviewSink {
        node_id: row.node_id.clone(),
        plan,
        rows_path: row.rows_path.clone(),
        impact: Some(impact),
        error: None,
    })
}

/// Writes one sink's measurement to its `task_run_deliverable` row: awaiting
/// confirmation when the dry run measured it, failed when it errored.
fn persist_sink_measurement(
    project_dir: &Path,
    task_run_id: &str,
    sink: &PreviewSink,
) -> Result<(), WorkspaceError> {
    let status = if sink.error.is_some() {
        ledger_db::DELIVERABLE_FAILED
    } else {
        ledger_db::DELIVERABLE_AWAITING
    };
    let plan = serde_json::to_value(&sink.plan)
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("encode plan: {e}")))?;
    let impact = match &sink.impact {
        Some(impact) => Some(serde_json::to_value(impact).map_err(|e| {
            workspace_error(ErrorCode::Internal, format!("encode row impact: {e}"))
        })?),
        None => None,
    };
    let rows_path = sink.rows_path.clone();
    let error = sink.error.clone();
    let now = crate::store::now();
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let node_id = sink.node_id.clone();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let node_id = node_id.clone();
        let plan = plan.clone();
        let impact = impact.clone();
        let rows_path = rows_path.clone();
        let error = error.clone();
        let now = now.clone();
        Box::pin(async move {
            ledger_db::record_deliverable(
                &pool,
                &task_run_id,
                &node_id,
                &plan,
                rows_path.as_deref(),
                impact.as_ref(),
                status,
                error.as_deref(),
                &now,
                Some(&now),
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

/// Renders an absolute path relative to the project root for storage.
fn relative_path(project_dir: &Path, path: &Path) -> String {
    path.strip_prefix(project_dir)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}
