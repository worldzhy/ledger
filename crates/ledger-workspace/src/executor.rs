//! DAG executor — runs a finalized [`TaskGraph`] topologically.
//!
//! The executor is batch-2's new engine. `task_run_start` in the Tauri layer
//! used to replay the single load node directly (preview → approve → execute).
//! With this executor, the Tauri entry hands the entire graph to us, and we
//! run every node in order — extract → transform → load — while persisting
//! [`DagState`] in `task_run.dag_state`.
//!
//! Two modes:
//! * [`ExecutionMode::Full`] — run all nodes without stopping, stamp the final
//!   dag_state once at completion (or on failure).
//! * [`ExecutionMode::Stepwise`] — run one node, persist its output and the
//!   intermediate dag_state, then stop. The caller polls the `task_run` row
//!   between steps and invokes this module again with `resume`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use ledger_connector_client::ConnectorClient;
use ledger_error_codes::ErrorCode;
use ledger_types::{
    ConnectorSource, DagState, DataSetRef, DeliverPlan, ExecutionMode, GraphNode, InputPort,
    LoadNodeConfig, NodeOutput, RowImpact, TaskGraph, TransformNodeConfig, TransformSpec,
};

use crate::dataset;
use crate::error::{data_error, DataError};

/// The executor's view of a node's runtime artifacts.
struct NodeRuntime {
    /// The parquet path this node wrote its output to (if it has one — load
    /// nodes don't produce a parquet, they deliver to a target connection).
    output_path: Option<PathBuf>,
}

/// Records a node's parquet output on the state as a `project_dir`-relative
/// path, so a later resume can rebuild the runtime registry from it.
fn record_output(
    project_dir: &Path,
    node_id: &str,
    registry: &HashMap<String, NodeRuntime>,
    state: &mut DagState,
) {
    let Some(path) = registry.get(node_id).and_then(|r| r.output_path.as_ref()) else {
        return;
    };
    let relative = path
        .strip_prefix(project_dir)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned();
    state
        .node_outputs
        .retain(|output| output.node_id != node_id);
    state.node_outputs.push(NodeOutput {
        node_id: node_id.to_string(),
        path: relative,
    });
}

/// Rebuilds the runtime registry from a resumed run's recorded node outputs.
///
/// Without this, a resumed run would see its skipped upstream nodes as
/// "not yet executed" and fail to resolve their downstream inputs.
fn seed_registry_from_state(project_dir: &Path, state: &DagState) -> HashMap<String, NodeRuntime> {
    state
        .node_outputs
        .iter()
        .map(|output| {
            (
                output.node_id.clone(),
                NodeRuntime {
                    output_path: Some(project_dir.join(&output.path)),
                },
            )
        })
        .collect()
}

/// Resolve a non-extract node's input to a parquet path the DuckDB runner can
/// read from.
///
/// * [`InputPort::Upstream`] — looks up `from_node` in the runtime registry
///   (populated by already-executed nodes) and returns its output path.
/// * [`InputPort::Dataset`] — delegates to
///   [`dataset::resolve_data_set_ref`].
fn resolve_input_path(
    project_dir: &Path,
    input: &InputPort,
    registry: &HashMap<String, NodeRuntime>,
) -> Result<PathBuf, DataError> {
    match input {
        InputPort::Upstream { from_node } => {
            let runtime = registry.get(from_node).ok_or_else(|| {
                data_error(
                    ErrorCode::Internal,
                    format!("upstream node `{from_node}` not yet executed"),
                )
            })?;
            runtime.output_path.clone().ok_or_else(|| {
                data_error(
                    ErrorCode::Internal,
                    format!("upstream node `{from_node}` has no output path"),
                )
            })
        }
        InputPort::Dataset { dataset } => dataset::resolve_data_set_ref(project_dir, dataset)
            .map_err(|e| data_error(ErrorCode::Internal, format!("resolve dataset path: {e}"))),
    }
}

/// Kahn topological sort of the graph. Returns node ids in execution order.
///
/// The indegree zero set is always drained in alphabetical order so the output
/// is stable (HashMap iteration order is non-deterministic).
fn topological_order(graph: &TaskGraph) -> Result<Vec<String>, DataError> {
    let mut indegree: Vec<(String, usize)> = graph
        .nodes
        .iter()
        .map(|n| (n.node_id().to_string(), 0usize))
        .collect();
    for edge in &graph.edges {
        if let Some(entry) = indegree.iter_mut().find(|(id, _)| id == &edge.to_node) {
            entry.1 += 1;
        } else {
            return Err(data_error(
                ErrorCode::Internal,
                format!("edge to unknown node `{}`", edge.to_node),
            ));
        }
    }

    let mut queue: std::collections::VecDeque<String> = indegree
        .iter()
        .filter(|(_, deg)| *deg == 0)
        .map(|(id, _)| id.clone())
        .collect();
    queue.make_contiguous().sort();
    let mut order: Vec<String> = Vec::new();
    while let Some(id) = queue.pop_front() {
        order.push(id.clone());
        for edge in &graph.edges {
            if edge.from_node == id {
                if let Some(entry) = indegree.iter_mut().find(|(nid, _)| nid == &edge.to_node) {
                    entry.1 -= 1;
                    if entry.1 == 0 {
                        queue.push_back(edge.to_node.clone());
                        // Re-sort whenever a node becomes available so the
                        // greedy pick stays deterministic.
                        queue.make_contiguous().sort();
                    }
                }
            }
        }
    }
    if order.len() != graph.nodes.len() {
        return Err(data_error(
            ErrorCode::Internal,
            "graph contains a cycle".to_string(),
        ));
    }
    Ok(order)
}

/// Runs a finalized DAG to completion (full mode) or one step (stepwise mode).
///
/// `resume_from` is `None` for a fresh run, or the pre-existing dag_state when
/// resuming after a stepwise pause. `client` is the connector client we'll
/// need if any extract node uses a connector source (batch-2 S4 minimal
/// runner still stubs extract nodes).
pub async fn execute_graph(
    client: &dyn ConnectorClient,
    project_dir: &Path,
    graph: &TaskGraph,
    mode: ExecutionMode,
    task_run_id: &str,
    resume_from: Option<DagState>,
) -> Result<DagState, DataError> {
    let order = topological_order(graph)?;
    graph
        .validate()
        .map_err(|e| data_error(ErrorCode::InvalidRequest, format!("invalid DAG: {e}")))?;

    let skip: HashSet<String> = resume_from
        .as_ref()
        .map(|s| s.completed_nodes.iter().cloned().collect())
        .unwrap_or_default();

    let mut state = resume_from.unwrap_or(DagState {
        mode,
        completed_nodes: Vec::new(),
        current_node: None,
        paused_reason: None,
        failed_nodes: Vec::new(),
        node_outputs: Vec::new(),
    });

    // A resumed run reuses the upstream outputs recorded when they ran; it
    // must not re-execute them (an incremental extract would otherwise
    // produce a different batch than the one the user approved).
    let mut registry = seed_registry_from_state(project_dir, &state);

    for node_id in &order {
        if skip.contains(node_id) {
            // Keep the id once — a resumed state already lists it.
            if !state.completed_nodes.contains(node_id) {
                state.completed_nodes.push(node_id.clone());
            }
            continue;
        }
        state.current_node = Some(node_id.clone());
        state.paused_reason = None;

        // Find the node config.
        let node = graph
            .nodes
            .iter()
            .find(|n| n.node_id() == node_id)
            .ok_or_else(|| {
                data_error(
                    ErrorCode::Internal,
                    format!("node `{node_id}` missing from graph"),
                )
            })?;

        // Extract → Transform → Load dispatch.
        let outcome: Result<(), DataError>;
        match node {
            GraphNode::Extract(c) => {
                outcome = execute_extract(client, project_dir, c)
                    .await
                    .map(|runtime| {
                        registry.insert(c.id.clone(), runtime);
                    });
            }
            GraphNode::Transform(c) => {
                outcome = execute_transform(project_dir, c, &registry, task_run_id)
                    .await
                    .map(|runtime| {
                        registry.insert(c.id.clone(), runtime);
                    });
            }
            GraphNode::Load(c) => {
                outcome = execute_load(client, project_dir, c, &registry, task_run_id).await;
                // Load nodes have no output — nothing to register.
            }
        }

        // A failed node blocks its downstream: record it in dag_state, persist
        // so the UI can render the failure, then surface the original error.
        if let Err(err) = outcome {
            state.failed_nodes.push(node_id.clone());
            state.current_node = None;
            state.paused_reason = Some(format!("node `{node_id}` failed"));
            let _ = persist_dag_state(project_dir, task_run_id, &state);
            return Err(err);
        }

        record_output(project_dir, node_id, &registry, &mut state);
        state.completed_nodes.push(node_id.clone());
        state.current_node = None;

        // A stepwise run pauses only while a node remains: pausing after the
        // last node would report "paused" on a graph that is actually done.
        if should_pause_after(mode, state.completed_nodes.len(), graph.nodes.len()) {
            state.paused_reason = Some(format!("stepwise pause after node `{node_id}`"));
            break;
        }
    }

    persist_dag_state(project_dir, task_run_id, &state)?;
    Ok(state)
}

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

/// Whether the executor stops after the node that just finished.
///
/// Only a stepwise run pauses, and only while a node remains: pausing after the
/// final node would leave a finished graph looking paused.
fn should_pause_after(mode: ExecutionMode, completed: usize, total: usize) -> bool {
    matches!(mode, ExecutionMode::Stepwise) && completed < total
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
    graph: &TaskGraph,
    task_run_id: &str,
    resume_from: Option<DagState>,
) -> Result<PreviewOutcome, DataError> {
    let order = topological_order(graph)?;
    graph
        .validate()
        .map_err(|e| data_error(ErrorCode::InvalidRequest, format!("invalid DAG: {e}")))?;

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
                data_error(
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
                .is_some_and(|runtime| runtime.output_path.is_some());
        if already_done {
            continue;
        }

        state.current_node = Some(node_id.clone());
        let outcome: Result<(), DataError> = match node {
            GraphNode::Extract(c) => execute_extract(client, project_dir, c)
                .await
                .map(|runtime| {
                    registry.insert(c.id.clone(), runtime);
                }),
            GraphNode::Transform(c) => execute_transform(project_dir, c, &registry, task_run_id)
                .await
                .map(|runtime| {
                    registry.insert(c.id.clone(), runtime);
                }),
            GraphNode::Load(_) => unreachable!("load nodes are handled in phase 2"),
        };

        if let Err(err) = outcome {
            state.failed_nodes.push(node_id.clone());
            state.current_node = None;
            state.paused_reason = Some(format!("node `{node_id}` failed"));
            let _ = persist_dag_state(project_dir, task_run_id, &state);
            return Err(err);
        }

        record_output(project_dir, node_id, &registry, &mut state);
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
        return Err(data_error(
            ErrorCode::InvalidRequest,
            "graph has no load node; nothing to preview".to_string(),
        ));
    }

    let already_measured = measured_sinks(project_dir, task_run_id)?;
    let mut sinks = Vec::with_capacity(loads.len());
    for load in loads {
        state.current_node = Some(load.id.clone());
        let plan = load.delivery.clone();
        let sink = match resolve_input_path(project_dir, &load.input, &registry) {
            Err(err) => PreviewSink::failed(load.id.clone(), plan, None, err.to_string()),
            Ok(rows_dir) => match reusable_sink(already_measured.get(&load.id)) {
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
) -> Result<HashMap<String, ledger_db::DeliverableRow>, DataError> {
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
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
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
fn reusable_sink(row: Option<&ledger_db::DeliverableRow>) -> Option<PreviewSink> {
    let row = row?;
    let impact: RowImpact = serde_json::from_value(row.approved_row_impact.clone()?).ok()?;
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
) -> Result<(), DataError> {
    let status = if sink.error.is_some() {
        ledger_db::DELIVERABLE_FAILED
    } else {
        ledger_db::DELIVERABLE_AWAITING
    };
    let plan = serde_json::to_value(&sink.plan)
        .map_err(|e| data_error(ErrorCode::Internal, format!("encode plan: {e}")))?;
    let impact = match &sink.impact {
        Some(impact) => Some(
            serde_json::to_value(impact)
                .map_err(|e| data_error(ErrorCode::Internal, format!("encode row impact: {e}")))?,
        ),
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
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

/// Renders an absolute path relative to the project root for storage.
fn relative_path(project_dir: &Path, path: &Path) -> String {
    path.strip_prefix(project_dir)
        .unwrap_or(path)
        .to_string_lossy()
        .into_owned()
}

/// Extract node execution — pulls one connector resource into a fresh,
/// immutable extraction batch and hands its parquet path downstream.
///
/// Reuses `workbench::extract`, so an extract node gets the same guarantees as
/// the manual path: catalog lookup, incremental watermark, staged-and-verified
/// shards, an immutable committed batch, and watermark advance.
///
/// An MCP source names a connection and one of its data tools; the tool's
/// arguments (for Snowflake, the SQL statement) ride the request and the
/// batch schema is read off the returned rows, since an MCP data tool defines
/// its own shape.
async fn execute_extract(
    client: &dyn ConnectorClient,
    project_dir: &Path,
    config: &ledger_types::ExtractNodeConfig,
) -> Result<NodeRuntime, DataError> {
    let (connection_id, resource, arguments) = match &config.connector {
        ConnectorSource::Connector {
            connection_id,
            resource,
        } => (connection_id, resource, None),
        ConnectorSource::Mcp {
            connection_id,
            tool,
            arguments,
        } => (connection_id, tool, Some(arguments.clone())),
    };

    let batch = crate::workbench::extract(
        project_dir,
        connection_id,
        resource,
        arguments,
        client,
        &crate::credentials::KeychainStore::new(),
    )
    .await
    .map_err(|e| {
        data_error(
            ErrorCode::InvalidRequest,
            format!("extract node `{}` failed: {e}", config.id),
        )
    })?;

    // The committed batch names an immutable parquet blob; resolve it so the
    // downstream transform/load can read the file directly.
    let dataset = DataSetRef::ExtractionBatch {
        connection_id: batch.connection_id.clone(),
        resource: batch.resource.clone(),
        extraction_id: batch.extraction_id.clone(),
    };
    let output_path = dataset::resolve_data_set_ref(project_dir, &dataset)?;
    Ok(NodeRuntime {
        output_path: Some(output_path),
    })
}

/// Transform node execution — DuckDB SQL (primary) or Python script (fallback).
///
/// * [`TransformSpec::Sql`] — reads upstream parquet via `read_parquet(...)`
///   and writes its output with `COPY (...) TO ... (FORMAT PARQUET)`. We pass
///   every upstream/input dataset path to DuckDB's `allowed_paths` so the
///   SQL can freely `read_parquet` and `COPY TO` without hitting DuckDB's
///   sandbox.
/// * [`TransformSpec::PythonScript`] — spawn a `python3` subprocess with the
///   script; input/output paths are supplied via `LEDGER_INPUT_PATH` and
///   `LEDGER_OUTPUT_PATH` so no path is ever hard-coded.
async fn execute_transform(
    project_dir: &Path,
    config: &TransformNodeConfig,
    registry: &HashMap<String, NodeRuntime>,
    task_run_id: &str,
) -> Result<NodeRuntime, DataError> {
    let input_path = resolve_input_path(project_dir, &config.input, registry)?;

    // Namespace each run's intermediate output so concurrent runs on the same
    // task never clobber each other.
    let output_path = project_dir
        .join("tmp")
        .join("dag")
        .join(task_run_id)
        .join(format!("{}.parquet", config.id));
    if let Some(parent) = output_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            data_error(
                ErrorCode::Internal,
                format!("create tmp dir for transform {}: {e}", config.id),
            )
        })?;
    }

    match &config.transform {
        TransformSpec::Sql { query } => {
            // Agent-generated DuckDB SQL: reads upstream parquet via
            // `read_parquet('...')` and writes its output with
            // `COPY (...) TO '...' (FORMAT PARQUET)`. `run_executor_sql`
            // opens an in-process DuckDB, allow-lists the input file and the
            // output path, and runs the DML.
            ledger_tabular_engine::sql::run_executor_sql(
                query,
                &[input_path.as_path()],
                &output_path,
            )
            .map_err(|e| {
                data_error(
                    ErrorCode::InvalidRequest,
                    format!(
                        "transform SQL failed for node {}: code={} message={}",
                        config.id, e.code, e.message
                    ),
                )
            })?;

            Ok(NodeRuntime {
                output_path: Some(output_path),
            })
        }
        TransformSpec::PythonScript { script } => {
            run_python_transform(&config.id, script, &input_path, &output_path).await?;
            Ok(NodeRuntime {
                output_path: Some(output_path),
            })
        }
    }
}

/// Upper bound on a python transform subprocess. A hung script must not wedge
/// the whole run, so we kill it (`kill_on_drop`) and fail the node.
const PYTHON_TRANSFORM_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(300);

/// Runs an agent-generated python script as a subprocess.
///
/// The script reads its input parquet and writes its output parquet at the
/// paths we inject, so it stays location-agnostic. Success means: exit status
/// 0 *and* a non-empty output file — a script that silently writes nothing
/// would otherwise hand an empty dataset to the downstream node.
async fn run_python_transform(
    node_id: &str,
    script: &str,
    input_path: &Path,
    output_path: &Path,
) -> Result<(), DataError> {
    use tokio::process::Command;

    let child = Command::new("python3")
        .arg("-c")
        .arg(script)
        .env("LEDGER_INPUT_PATH", input_path)
        .env("LEDGER_OUTPUT_PATH", output_path)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .map_err(|e| {
            data_error(
                ErrorCode::Internal,
                format!("spawn python3 for transform node {node_id}: {e}"),
            )
        })?;

    let output = tokio::time::timeout(PYTHON_TRANSFORM_TIMEOUT, child.wait_with_output())
        .await
        .map_err(|_| {
            data_error(
                ErrorCode::InvalidRequest,
                format!(
                    "python transform node {node_id} timed out after {}s",
                    PYTHON_TRANSFORM_TIMEOUT.as_secs()
                ),
            )
        })?
        .map_err(|e| {
            data_error(
                ErrorCode::Internal,
                format!("wait for python transform node {node_id}: {e}"),
            )
        })?;

    if !output.status.success() {
        // Keep the tail only — a stack trace's useful lines are at the end and
        // an unbounded dump would bury the error message in the UI.
        let stderr = String::from_utf8_lossy(&output.stderr);
        let chars: Vec<char> = stderr.trim().chars().collect();
        let tail: String = chars[chars.len().saturating_sub(2000)..].iter().collect();
        return Err(data_error(
            ErrorCode::InvalidRequest,
            format!(
                "python transform node {node_id} exited with {}: {tail}",
                output.status
            ),
        ));
    }

    let size = std::fs::metadata(output_path)
        .map_err(|e| {
            data_error(
                ErrorCode::InvalidRequest,
                format!(
                    "python transform node {node_id} wrote no output at {}: {e}",
                    output_path.display()
                ),
            )
        })?
        .len();
    if size == 0 {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            format!(
                "python transform node {node_id} wrote an empty output at {}",
                output_path.display()
            ),
        ));
    }
    Ok(())
}

/// Load node execution — delivers one sink's input parquet to its target
/// connection.
///
/// Reuses the shared write-back path, so a sink gets exactly the same
/// guarantees as the direct path: second gate before writing, post-execution
/// reconciliation, and a stamped `task_run_deliverable` row.
///
/// Only an `approved` sink is written: the plan and row impact are the ones the
/// user approved for *this* node, never a run-wide value. A `completed` sink is
/// skipped, so resuming a partially written run never writes a sink twice.
async fn execute_load(
    client: &dyn ConnectorClient,
    project_dir: &Path,
    config: &LoadNodeConfig,
    registry: &HashMap<String, NodeRuntime>,
    task_run_id: &str,
) -> Result<(), DataError> {
    let rows_dir = resolve_input_path(project_dir, &config.input, registry)?;
    let row = read_sink(project_dir, task_run_id, &config.id)?.ok_or_else(|| {
        data_error(
            ErrorCode::InvalidRequest,
            format!(
                "load node `{}` has no deliverable record; preview the run first",
                config.id
            ),
        )
    })?;
    if row.status == ledger_db::DELIVERABLE_COMPLETED {
        return Ok(());
    }
    if row.status != ledger_db::DELIVERABLE_APPROVED {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            format!(
                "load node `{}` is `{}`; every sink must be approved before executing",
                config.id, row.status
            ),
        ));
    }

    let plan: DeliverPlan = serde_json::from_value(row.plan.clone()).map_err(|e| {
        data_error(
            ErrorCode::Internal,
            format!("decode plan for load node `{}`: {e}", config.id),
        )
    })?;
    let approved: RowImpact = match row.approved_row_impact.clone() {
        Some(value) => serde_json::from_value(value).map_err(|e| {
            data_error(
                ErrorCode::Internal,
                format!(
                    "decode approved row impact for load node `{}`: {e}",
                    config.id
                ),
            )
        })?,
        None => crate::dag::preview_write_back(client, project_dir, &plan, &rows_dir).await?,
    };
    mark_sink_running(project_dir, task_run_id, &config.id)?;

    // An edited plan must ride both the second gate and the write, otherwise
    // the gate re-measures with another plan and reports false drift.
    let result = match crate::dag::execute_write_back(
        client,
        project_dir,
        &plan,
        &rows_dir,
        &approved,
        task_run_id,
        &config.id,
    )
    .await
    {
        Ok(crate::deliver::SecondGateOutcome::Executed { .. }) => Ok(()),
        Ok(crate::deliver::SecondGateOutcome::Blocked {
            approved,
            rerun,
            drifted_fields,
        }) => Err(data_error(
            ErrorCode::InvalidRequest,
            format!(
                "load node `{}` blocked by the second gate: approved {} rows, re-measured {} rows (drifted: {})",
                config.id,
                approved.affected_rows,
                rerun.affected_rows,
                drifted_fields.join(", ")
            ),
        )),
        Err(err) => Err(err),
    };
    if let Err(err) = &result {
        mark_sink_failed(project_dir, task_run_id, &config.id, &err.to_string());
    }
    result
}

/// Reads one sink's deliverable row.
fn read_sink(
    project_dir: &Path,
    task_run_id: &str,
    node_id: &str,
) -> Result<Option<ledger_db::DeliverableRow>, DataError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let node_id_owned = node_id.to_string();
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let node_id = node_id_owned.clone();
        Box::pin(async move {
            ledger_db::get_deliverable(&pool, &task_run_id, &node_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

/// Moves a sink to `running` right before its write.
fn mark_sink_running(
    project_dir: &Path,
    task_run_id: &str,
    node_id: &str,
) -> Result<(), DataError> {
    set_sink_status(
        project_dir,
        task_run_id,
        node_id,
        ledger_db::DELIVERABLE_RUNNING,
        None,
    )
}

/// Records a sink's write failure; the run's status is aggregated separately.
fn mark_sink_failed(project_dir: &Path, task_run_id: &str, node_id: &str, message: &str) {
    let _ = set_sink_status(
        project_dir,
        task_run_id,
        node_id,
        ledger_db::DELIVERABLE_FAILED,
        Some(message),
    );
}

fn set_sink_status(
    project_dir: &Path,
    task_run_id: &str,
    node_id: &str,
    status: &'static str,
    error_code: Option<&str>,
) -> Result<(), DataError> {
    let project_dir_owned = project_dir.to_path_buf();
    let task_run_id_owned = task_run_id.to_string();
    let node_id_owned = node_id.to_string();
    let error_code_owned = error_code.map(str::to_string);
    let finished_at = matches!(status, ledger_db::DELIVERABLE_FAILED).then(crate::store::now);
    ledger_db::run_sync(&project_dir_owned, move |pool| {
        let task_run_id = task_run_id_owned.clone();
        let node_id = node_id_owned.clone();
        let error_code = error_code_owned.clone();
        let finished_at = finished_at.clone();
        Box::pin(async move {
            ledger_db::mark_deliverable_status(
                &pool,
                &task_run_id,
                &node_id,
                status,
                error_code.as_deref(),
                finished_at.as_deref(),
            )
            .await
            .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

/// Stamps `dag_state` into `task_run.dag_state` so the Tauri layer can observe
/// intermediate progress.
fn persist_dag_state(
    project_dir: &Path,
    task_run_id: &str,
    state: &DagState,
) -> Result<(), DataError> {
    let project_dir = project_dir.to_path_buf();
    let task_run_id = task_run_id.to_string();
    let state = state.clone();
    ledger_db::run_sync(&project_dir, move |pool| {
        let task_run_id = task_run_id.clone();
        let state = state.clone();
        Box::pin(async move {
            let value = serde_json::to_value(&state)
                .map_err(|e| ledger_db::DbError::Other(format!("encode dag_state: {e}")))?;
            ledger_db::update_task_run_dag_state(&pool, &task_run_id, value)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_connector_client::UnavailableConnectorClient;
    use ledger_db::TaskRunRow;
    use ledger_types::{
        ConnectorSource, DataSetRef, ExtractNodeConfig, GraphEdge, OutputPort, TransformNodeConfig,
        TransformSpec, WriteStrategy,
    };

    /// Connector stub: every deliver dry-run reports 42 rows and every execute
    /// writes 42, so the second gate is exercised without a real host.
    struct DeliverStub;

    #[async_trait::async_trait]
    impl ConnectorClient for DeliverStub {
        fn health(&self) -> ledger_connector_client::HostHealth {
            ledger_connector_client::HostHealth {
                protocol_version: 1,
                connection_kinds: vec![ledger_types::ConnectionKind::Sqlite],
            }
        }
        async fn discover(
            &self,
            _: &ledger_types::Connection,
            _: &str,
        ) -> Result<ledger_types::Catalog, ledger_connector_client::ConnectorClientError> {
            Err(stub_error())
        }
        async fn extract(
            &self,
            _: &ledger_connector_protocol::ExtractRequest,
        ) -> Result<
            ledger_connector_protocol::ExtractResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            Err(stub_error())
        }
        async fn query(
            &self,
            _: &ledger_connector_protocol::QueryRequest,
        ) -> Result<
            ledger_connector_protocol::QueryResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            Ok(ledger_connector_protocol::QueryResponse::Preview {
                columns: vec![],
                row_count: 42,
                bytes: 0,
                truncated: false,
                sha256: String::new(),
            })
        }
        async fn call_tool(
            &self,
            _: &ledger_connector_protocol::CallToolRequest,
        ) -> Result<
            ledger_connector_protocol::CallToolResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            Err(stub_error())
        }
        async fn deliver(
            &self,
            request: &ledger_connector_protocol::DeliverRequest,
        ) -> Result<
            ledger_connector_protocol::DeliverResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            use ledger_connector_protocol::{DeliverMode, DeliverResponse};
            Ok(match request.mode {
                DeliverMode::DryRun => DeliverResponse {
                    mode: DeliverMode::DryRun,
                    affected_rows: 42,
                    written_rows: 0,
                    inserted_rows: Some(42),
                    updated_rows: Some(0),
                    deleted_rows: Some(0),
                    backup_id: None,
                },
                DeliverMode::Execute => DeliverResponse {
                    mode: DeliverMode::Execute,
                    affected_rows: 42,
                    written_rows: 42,
                    inserted_rows: Some(42),
                    updated_rows: Some(0),
                    deleted_rows: Some(0),
                    backup_id: None,
                },
            })
        }
    }

    fn stub_error() -> ledger_connector_client::ConnectorClientError {
        ledger_connector_client::ConnectorClientError::Coded {
            code: ledger_error_codes::ErrorCode::Internal,
            message: String::from("stub"),
        }
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(bytes);
        format!("{:x}", hasher.finalize())
    }

    /// Seeds a sqlite connection in settings and ledger.db — no credential
    /// needed, so the write-back path resolves it in-process.
    fn seed_connection(project_dir: &Path) {
        let mut file = crate::config::ConnectionsFile::default();
        file.connections.push(ledger_types::Connection {
            connection_id: String::from("conn"),
            label: String::from("sqlite"),
            kind: ledger_types::ConnectionKind::Sqlite,
            endpoint: String::from(":memory:"),
            credential_ref: String::new(),
            transport: Default::default(),
        });
        crate::config::save_connections(project_dir, &file).expect("save connections");
    }

    /// Seeds a running task_run row so dag_state persistence has a target.
    async fn seed_task_run(project_dir: &Path, task_run_id: &str) {
        seed_task_run_with_status(project_dir, task_run_id, "running").await;
    }

    async fn seed_task_run_with_status(project_dir: &Path, task_run_id: &str, status: &str) {
        let pool = ledger_db::open(project_dir).await.expect("open ledger.db");
        let row = TaskRunRow {
            task_run_id: task_run_id.to_string(),
            // Unbound run: keeps the FK to `task` out of the picture.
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
        ledger_db::insert_task_run(&pool, &row)
            .await
            .expect("seed task_run");
    }

    /// An MCP extract node names a connection and one of its data tools; the
    /// tool's arguments ride the request and the batch schema comes from the
    /// rows the tool returned, since an MCP data tool defines its own shape.
    #[tokio::test]
    async fn extract_node_runs_an_mcp_tool_and_keeps_its_observed_schema() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run(project_dir, "run-mcp-1").await;
        seed_mcp_connection(project_dir, "snow", "sql_exec_tool");

        let graph = TaskGraph {
            nodes: vec![GraphNode::Extract(ExtractNodeConfig {
                id: String::from("extract-1"),
                connector: ConnectorSource::Mcp {
                    connection_id: String::from("snow"),
                    tool: String::from("sql_exec_tool"),
                    arguments: serde_json::json!({ "sql": "SELECT id FROM orders" }),
                },
                output: OutputPort {
                    name: String::from("main"),
                    dataset_ref: None,
                },
            })],
            edges: Vec::new(),
        };

        let client = McpExtractStub::default();
        let state = execute_graph(
            &client,
            project_dir,
            &graph,
            ExecutionMode::Full,
            "run-mcp-1",
            None,
        )
        .await
        .expect("MCP extract runs");

        assert_eq!(state.completed_nodes, vec![String::from("extract-1")]);
        assert_eq!(state.node_outputs.len(), 1);
        assert!(
            project_dir.join(&state.node_outputs[0].path).is_file(),
            "the batch parquet must exist"
        );
        let seen = client.arguments.lock().expect("arguments");
        assert_eq!(
            seen.as_ref(),
            Some(&serde_json::json!({ "sql": "SELECT id FROM orders" }))
        );
    }

    /// Seeds an MCP-transport connection plus the catalog its discover would
    /// have written: one data tool with no declared schema.
    fn seed_mcp_connection(project_dir: &Path, connection_id: &str, tool: &str) {
        use ledger_types::{Catalog, ConnectionKind, ConnectionTransport, Resource, ResourceKind};

        let mut file = crate::config::ConnectionsFile::default();
        file.connections.push(ledger_types::Connection {
            connection_id: connection_id.to_string(),
            label: String::from("snowflake-mcp"),
            kind: ConnectionKind::Mcp,
            endpoint: String::new(),
            credential_ref: String::new(),
            transport: ConnectionTransport::Mcp {
                url: String::from("https://snowflake.example.invalid/mcp"),
            },
        });
        crate::config::save_connections(project_dir, &file).expect("save connections");

        let catalog = Catalog {
            connection_id: connection_id.to_string(),
            resources: vec![Resource {
                resource: tool.to_string(),
                kind: ResourceKind::Table,
                write_mode: ledger_types::WriteMode::Replace,
                schema: None,
                primary_key: Vec::new(),
            }],
            discovered_at: String::from("2026-12-01T00:00:00Z"),
            fingerprint: String::from("mcp-fingerprint"),
        };
        let path = ledger_connector_client::catalog_file(project_dir, connection_id)
            .expect("catalog path");
        std::fs::create_dir_all(path.parent().expect("catalog dir")).expect("catalog dir");
        std::fs::write(&path, serde_json::to_vec(&catalog).expect("catalog json"))
            .expect("write catalog");
    }

    /// Stub host: serves the MCP kind and answers the tool call with its own
    /// two-column result set, leaving the batch schema to be read from it.
    #[derive(Default)]
    struct McpExtractStub {
        arguments: std::sync::Mutex<Option<serde_json::Value>>,
    }

    #[async_trait::async_trait]
    impl ConnectorClient for McpExtractStub {
        fn health(&self) -> ledger_connector_client::HostHealth {
            ledger_connector_client::HostHealth {
                protocol_version: ledger_connector_protocol::PROTOCOL_VERSION,
                connection_kinds: vec![ledger_types::ConnectionKind::Mcp],
            }
        }
        async fn discover(
            &self,
            _: &ledger_types::Connection,
            _: &str,
        ) -> Result<ledger_types::Catalog, ledger_connector_client::ConnectorClientError> {
            Err(stub_error())
        }
        async fn extract(
            &self,
            request: &ledger_connector_protocol::ExtractRequest,
        ) -> Result<
            ledger_connector_protocol::ExtractResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            assert!(
                request.schema.is_empty(),
                "a schema-on-read source must not be handed a declared schema"
            );
            *self.arguments.lock().expect("arguments") = request.arguments.clone();

            let columns = vec![
                ledger_types::ColumnSchema {
                    name: String::from("id"),
                    logical_type: ledger_types::LogicalType::Int64,
                    nullable: false,
                },
                ledger_types::ColumnSchema {
                    name: String::from("name"),
                    logical_type: ledger_types::LogicalType::String,
                    nullable: true,
                },
            ];
            let rows = vec![vec![
                Some(ledger_types::ScalarValue::Int64(1)),
                Some(ledger_types::ScalarValue::String(String::from("a"))),
            ]];
            let path = Path::new(&request.staging_dir)
                .join(format!("{}-0001.parquet", request.file_prefix));
            let batch = ledger_parquet_io::record_batch(&columns, &rows)
                .map_err(|error| stub_coded(error.to_string()))?;
            let mut sink = ledger_parquet_io::BatchSink::create(&path, &columns)
                .map_err(|error| stub_coded(error.to_string()))?;
            sink.write(&batch)
                .map_err(|error| stub_coded(error.to_string()))?;
            let summary = sink
                .finish()
                .map_err(|error| stub_coded(error.to_string()))?;
            Ok(ledger_connector_protocol::ExtractResponse {
                files: vec![ledger_types::BatchFile {
                    path: path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default(),
                    sha256: summary.sha256,
                    row_count: summary.row_count,
                }],
                row_count: summary.row_count,
                bytes: summary.bytes,
                schema_hash: ledger_types::schema_hash(&columns)
                    .map_err(|error| stub_coded(error.to_string()))?,
                watermark_after: None,
            })
        }
        async fn query(
            &self,
            _: &ledger_connector_protocol::QueryRequest,
        ) -> Result<
            ledger_connector_protocol::QueryResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            Err(stub_error())
        }
        async fn call_tool(
            &self,
            _: &ledger_connector_protocol::CallToolRequest,
        ) -> Result<
            ledger_connector_protocol::CallToolResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            Err(stub_error())
        }
        async fn deliver(
            &self,
            _: &ledger_connector_protocol::DeliverRequest,
        ) -> Result<
            ledger_connector_protocol::DeliverResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            Err(stub_error())
        }
    }

    fn stub_coded(message: String) -> ledger_connector_client::ConnectorClientError {
        ledger_connector_client::ConnectorClientError::Coded {
            code: ErrorCode::Internal,
            message,
        }
    }

    #[tokio::test]
    async fn failed_node_is_recorded_in_dag_state() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run(project_dir, "run-fail-1").await;

        let graph = TaskGraph {
            nodes: vec![GraphNode::Extract(ExtractNodeConfig {
                id: String::from("extract-1"),
                connector: ConnectorSource::Connector {
                    connection_id: String::from("conn"),
                    resource: String::from("public.customers"),
                },
                output: OutputPort {
                    name: String::from("main"),
                    dataset_ref: None,
                },
            })],
            edges: Vec::new(),
        };

        let client = UnavailableConnectorClient::new();
        let result = execute_graph(
            &client,
            project_dir,
            &graph,
            ExecutionMode::Full,
            "run-fail-1",
            None,
        )
        .await;
        assert!(result.is_err(), "stubbed extract node must fail");

        let pool = ledger_db::open(project_dir).await.expect("reopen");
        let row = ledger_db::get_task_run(&pool, "run-fail-1")
            .await
            .expect("read row")
            .expect("row present");
        let state: DagState =
            serde_json::from_value(row.dag_state.expect("dag_state persisted")).expect("decode");
        assert_eq!(state.failed_nodes, vec![String::from("extract-1")]);
        assert!(state.completed_nodes.is_empty());
        assert!(state.current_node.is_none());
    }

    #[test]
    fn topo_order_handles_simple_two_node_graph() {
        let graph = TaskGraph {
            nodes: vec![
                GraphNode::Load(LoadNodeConfig {
                    id: "load-1".into(),
                    input: InputPort::Upstream {
                        from_node: "transform-1".into(),
                    },
                    delivery: ledger_types::DeliverPlan {
                        connection_id: "conn".into(),
                        target_table: "public.customers".into(),
                        strategy: ledger_types::WriteStrategy::UpdateListed,
                        match_keys: vec![],
                        column_map: vec![],
                    },
                }),
                GraphNode::Transform(TransformNodeConfig {
                    id: "transform-1".into(),
                    input: InputPort::Dataset {
                        dataset: DataSetRef::Backup {
                            backup_id: "bak-1".into(),
                            sha256: "abc".into(),
                        },
                    },
                    transform: TransformSpec::Sql {
                        query: "SELECT 1".into(),
                    },
                    output: ledger_types::OutputPort {
                        name: "main".into(),
                        dataset_ref: None,
                    },
                }),
            ],
            edges: vec![], // transform has Dataset input → no edge
        };

        let order = topological_order(&graph).expect("topo");
        // Alphabetical: load-1 < transform-1, both indegree zero, so load
        // drains first via the sorted VecDeque.
        assert_eq!(order, vec!["load-1", "transform-1"]);
    }

    #[test]
    fn topo_order_handles_three_node_with_edges() {
        let graph = TaskGraph {
            nodes: vec![
                GraphNode::Transform(TransformNodeConfig {
                    id: "t".into(),
                    input: InputPort::Upstream {
                        from_node: "e".into(),
                    },
                    transform: TransformSpec::Sql {
                        query: "SELECT 1".into(),
                    },
                    output: ledger_types::OutputPort {
                        name: "main".into(),
                        dataset_ref: None,
                    },
                }),
                GraphNode::Extract(ledger_types::ExtractNodeConfig {
                    id: "e".into(),
                    connector: ledger_types::ConnectorSource::Connector {
                        connection_id: "conn".into(),
                        resource: "r".into(),
                    },
                    output: ledger_types::OutputPort {
                        name: "main".into(),
                        dataset_ref: None,
                    },
                }),
                GraphNode::Load(LoadNodeConfig {
                    id: "l".into(),
                    input: InputPort::Upstream {
                        from_node: "t".into(),
                    },
                    delivery: ledger_types::DeliverPlan {
                        connection_id: "conn".into(),
                        target_table: "public.x".into(),
                        strategy: ledger_types::WriteStrategy::UpdateListed,
                        match_keys: vec![],
                        column_map: vec![],
                    },
                }),
            ],
            edges: vec![
                ledger_types::GraphEdge {
                    from_node: "e".into(),
                    to_node: "t".into(),
                },
                ledger_types::GraphEdge {
                    from_node: "t".into(),
                    to_node: "l".into(),
                },
            ],
        };

        let order = topological_order(&graph).expect("topo");
        assert_eq!(order, vec!["e", "t", "l"]);
    }

    /// Regression: a resumed run must reuse the recorded upstream output, not
    /// extract again. `UnavailableConnectorClient` cannot serve an extract, so
    /// this only passes because the completed node is skipped.
    #[tokio::test]
    async fn resume_skips_completed_extract_instead_of_re_extracting() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run(project_dir, "run-resume-1").await;

        let graph = TaskGraph {
            nodes: vec![GraphNode::Extract(ExtractNodeConfig {
                id: String::from("extract-1"),
                connector: ConnectorSource::Connector {
                    connection_id: String::from("conn"),
                    resource: String::from("public.customers"),
                },
                output: OutputPort {
                    name: String::from("main"),
                    dataset_ref: None,
                },
            })],
            edges: Vec::new(),
        };
        let resume = DagState {
            mode: ExecutionMode::Full,
            completed_nodes: vec![String::from("extract-1")],
            current_node: None,
            paused_reason: None,
            failed_nodes: Vec::new(),
            node_outputs: vec![NodeOutput {
                node_id: String::from("extract-1"),
                path: String::from("tmp/extract-1.parquet"),
            }],
        };

        let client = UnavailableConnectorClient::new();
        let state = execute_graph(
            &client,
            project_dir,
            &graph,
            ExecutionMode::Full,
            "run-resume-1",
            Some(resume),
        )
        .await
        .expect("resume skips the extract instead of calling the connector");
        assert_eq!(state.completed_nodes, vec![String::from("extract-1")]);
        assert_eq!(state.node_outputs.len(), 1);
    }

    /// The whole point of preview → execute: the previewed rows are the rows
    /// the second gate re-measures, so the write is not blocked.
    ///
    /// The upstream transform runs for real during preview (SQL over a real
    /// parquet, output under `tmp/dag/<run>`). Execute then resumes from the
    /// recorded output instead of re-running it, so both dry runs see the same
    /// file.
    #[tokio::test]
    async fn preview_then_execute_reuses_rows_and_passes_second_gate() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run_with_status(project_dir, "run-preview-1", "awaiting_confirmation").await;
        seed_connection(project_dir);

        // A real one-row parquet stands in for the extracted input.
        let input_path = project_dir.join("input.parquet");
        ledger_tabular_engine::sql::run_executor_sql(
            &format!(
                "COPY (SELECT 1 AS id, 'a' AS name) TO '{}' (FORMAT PARQUET)",
                input_path.display()
            ),
            &[input_path.as_path()],
            &input_path,
        )
        .expect("write input parquet");
        let sha256 = sha256_hex(&std::fs::read(&input_path).expect("read input parquet"));

        let output_path = project_dir
            .join("tmp")
            .join("dag")
            .join("run-preview-1")
            .join("transform-1.parquet");
        let plan = ledger_types::DeliverPlan {
            connection_id: String::from("conn"),
            target_table: String::from("public.customers"),
            strategy: WriteStrategy::UpdateListed,
            match_keys: vec![String::from("id")],
            column_map: vec![ledger_types::DeliverColumnMap {
                source: String::from("name"),
                target: String::from("name"),
            }],
        };
        let graph = TaskGraph {
            nodes: vec![
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("transform-1"),
                    input: InputPort::Dataset {
                        dataset: DataSetRef::ProjectFile {
                            path: String::from("input.parquet"),
                            sha256,
                        },
                    },
                    transform: TransformSpec::Sql {
                        query: format!(
                            "COPY (SELECT * FROM read_parquet('{}')) TO '{}' (FORMAT PARQUET)",
                            input_path.display(),
                            output_path.display()
                        ),
                    },
                    output: OutputPort {
                        name: String::from("main"),
                        dataset_ref: None,
                    },
                }),
                GraphNode::Load(LoadNodeConfig {
                    id: String::from("load-1"),
                    input: InputPort::Upstream {
                        from_node: String::from("transform-1"),
                    },
                    delivery: plan.clone(),
                }),
            ],
            edges: vec![GraphEdge {
                from_node: String::from("transform-1"),
                to_node: String::from("load-1"),
            }],
        };

        let client = DeliverStub;
        let preview = preview_graph(&client, project_dir, &graph, "run-preview-1", None)
            .await
            .expect("preview");
        assert_eq!(preview.sinks.len(), 1);
        let sink = &preview.sinks[0];
        assert_eq!(sink.node_id, "load-1");
        assert_eq!(
            sink.impact.as_ref().expect("measured").inserted_rows,
            Some(42)
        );
        assert_eq!(
            preview.state.completed_nodes,
            vec![String::from("transform-1")]
        );
        assert!(
            output_path.is_file(),
            "transform output written during preview"
        );
        assert_eq!(
            preview.state.node_outputs,
            vec![NodeOutput {
                node_id: String::from("transform-1"),
                path: String::from("tmp/dag/run-preview-1/transform-1.parquet"),
            }]
        );

        // What `task_run_approve` persists as this sink's approval basis.
        let pool = ledger_db::open(project_dir)
            .await
            .expect("reopen ledger.db");
        let approved = ledger_db::approve_deliverable(
            &pool,
            "run-preview-1",
            "load-1",
            &serde_json::to_value(&plan).expect("plan json"),
            &serde_json::to_value(sink.impact.as_ref().expect("impact")).expect("impact json"),
        )
        .await
        .expect("persist approval");
        assert!(approved, "the measured sink is awaiting confirmation");

        let state = execute_graph(
            &client,
            project_dir,
            &graph,
            ExecutionMode::Full,
            "run-preview-1",
            Some(preview.state),
        )
        .await
        .expect("execute resumes at the load node and passes the second gate");
        assert_eq!(
            state.completed_nodes,
            vec![String::from("transform-1"), String::from("load-1")]
        );

        let sink = ledger_db::get_deliverable(&pool, "run-preview-1", "load-1")
            .await
            .expect("read sink")
            .expect("sink present");
        assert_eq!(sink.status, ledger_db::DELIVERABLE_COMPLETED);
        assert_eq!(sink.second_gate_passed, Some(true));
        assert_eq!(sink.written_rows, Some(42));
    }

    /// Deliver stub whose dry run fails for the listed target tables, and which
    /// records every table it was asked to measure.
    struct SinkStub {
        failing: std::sync::Mutex<Vec<String>>,
        dry_runs: std::sync::Mutex<Vec<String>>,
    }

    impl SinkStub {
        fn new(failing: &[&str]) -> Self {
            Self {
                failing: std::sync::Mutex::new(failing.iter().map(|t| t.to_string()).collect()),
                dry_runs: std::sync::Mutex::new(Vec::new()),
            }
        }

        fn dry_run_targets(&self) -> Vec<String> {
            self.dry_runs.lock().expect("dry runs").clone()
        }
    }

    #[async_trait::async_trait]
    impl ConnectorClient for SinkStub {
        fn health(&self) -> ledger_connector_client::HostHealth {
            ledger_connector_client::HostHealth {
                protocol_version: 1,
                connection_kinds: vec![ledger_types::ConnectionKind::Sqlite],
            }
        }
        async fn discover(
            &self,
            _: &ledger_types::Connection,
            _: &str,
        ) -> Result<ledger_types::Catalog, ledger_connector_client::ConnectorClientError> {
            Err(stub_error())
        }
        async fn extract(
            &self,
            _: &ledger_connector_protocol::ExtractRequest,
        ) -> Result<
            ledger_connector_protocol::ExtractResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            Err(stub_error())
        }
        async fn query(
            &self,
            _: &ledger_connector_protocol::QueryRequest,
        ) -> Result<
            ledger_connector_protocol::QueryResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            Ok(ledger_connector_protocol::QueryResponse::Preview {
                columns: vec![],
                row_count: 42,
                bytes: 0,
                truncated: false,
                sha256: String::new(),
            })
        }
        async fn call_tool(
            &self,
            _: &ledger_connector_protocol::CallToolRequest,
        ) -> Result<
            ledger_connector_protocol::CallToolResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            Err(stub_error())
        }
        async fn deliver(
            &self,
            request: &ledger_connector_protocol::DeliverRequest,
        ) -> Result<
            ledger_connector_protocol::DeliverResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            use ledger_connector_protocol::{DeliverMode, DeliverResponse};
            let table = request.plan.target_table.clone();
            if request.mode == DeliverMode::DryRun {
                self.dry_runs.lock().expect("dry runs").push(table.clone());
                if self.failing.lock().expect("failing").contains(&table) {
                    return Err(ledger_connector_client::ConnectorClientError::Coded {
                        code: ledger_error_codes::ErrorCode::InvalidRequest,
                        message: format!("cannot preview {table}"),
                    });
                }
            }
            Ok(match request.mode {
                DeliverMode::DryRun => DeliverResponse {
                    mode: DeliverMode::DryRun,
                    affected_rows: 42,
                    written_rows: 0,
                    inserted_rows: Some(42),
                    updated_rows: Some(0),
                    deleted_rows: Some(0),
                    backup_id: None,
                },
                DeliverMode::Execute => DeliverResponse {
                    mode: DeliverMode::Execute,
                    affected_rows: 42,
                    written_rows: 42,
                    inserted_rows: Some(42),
                    updated_rows: Some(0),
                    deleted_rows: Some(0),
                    backup_id: None,
                },
            })
        }
    }

    /// A run is the whole graph: every load node is its own sink. A failing dry
    /// run must not discard the sink that measured, and re-previewing must
    /// measure only the failed one.
    #[tokio::test]
    async fn preview_measures_each_sink_and_retries_only_the_failed_one() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run_with_status(project_dir, "run-sinks-1", "awaiting_confirmation").await;
        seed_connection(project_dir);

        let input_path = project_dir.join("input.parquet");
        ledger_tabular_engine::sql::run_executor_sql(
            &format!(
                "COPY (SELECT 1 AS id) TO '{}' (FORMAT PARQUET)",
                input_path.display()
            ),
            &[input_path.as_path()],
            &input_path,
        )
        .expect("write input parquet");
        let sha256 = sha256_hex(&std::fs::read(&input_path).expect("read input parquet"));

        let load = |id: &str, table: &str| LoadNodeConfig {
            id: String::from(id),
            input: InputPort::Dataset {
                dataset: DataSetRef::ProjectFile {
                    path: String::from("input.parquet"),
                    sha256: sha256.clone(),
                },
            },
            delivery: ledger_types::DeliverPlan {
                connection_id: String::from("conn"),
                target_table: String::from(table),
                strategy: WriteStrategy::UpdateListed,
                match_keys: vec![String::from("id")],
                column_map: vec![ledger_types::DeliverColumnMap {
                    source: String::from("id"),
                    target: String::from("id"),
                }],
            },
        };
        let graph = TaskGraph {
            nodes: vec![
                GraphNode::Load(load("load-good", "public.good")),
                GraphNode::Load(load("load-bad", "public.bad")),
            ],
            edges: Vec::new(),
        };

        let client = SinkStub::new(&["public.bad"]);
        let preview = preview_graph(&client, project_dir, &graph, "run-sinks-1", None)
            .await
            .expect("preview");
        assert_eq!(preview.sinks.len(), 2);
        assert_eq!(
            preview.sinks[0]
                .impact
                .as_ref()
                .expect("measured")
                .inserted_rows,
            Some(42)
        );
        assert!(
            preview.sinks[1].error.is_some(),
            "the bad sink reports its failure"
        );
        assert_eq!(preview.state.failed_nodes, vec![String::from("load-bad")]);
        assert_eq!(client.dry_run_targets(), vec!["public.good", "public.bad"]);

        let pool = ledger_db::open(project_dir)
            .await
            .expect("reopen ledger.db");
        let good = ledger_db::get_deliverable(&pool, "run-sinks-1", "load-good")
            .await
            .expect("read sink")
            .expect("sink row");
        assert_eq!(good.status, ledger_db::DELIVERABLE_AWAITING);

        // Retry: the sink that measured keeps its result, only the failed one is
        // measured again.
        let client = SinkStub::new(&["public.bad"]);
        let retry = preview_graph(
            &client,
            project_dir,
            &graph,
            "run-sinks-1",
            Some(preview.state),
        )
        .await
        .expect("retry preview");
        assert_eq!(
            retry.sinks[0].impact.as_ref().expect("kept").inserted_rows,
            Some(42)
        );
        assert_eq!(
            client.dry_run_targets(),
            vec!["public.bad"],
            "the good sink is not re-measured"
        );

        // Once the dry run passes, both sinks can be approved and written.
        let client = SinkStub::new(&[]);
        let measured = preview_graph(
            &client,
            project_dir,
            &graph,
            "run-sinks-1",
            Some(retry.state),
        )
        .await
        .expect("preview");
        assert!(measured.sinks.iter().all(|sink| sink.error.is_none()));
        for sink in &measured.sinks {
            let approved = ledger_db::approve_deliverable(
                &pool,
                "run-sinks-1",
                &sink.node_id,
                &serde_json::to_value(&sink.plan).expect("plan json"),
                &serde_json::to_value(sink.impact.as_ref().expect("impact")).expect("impact json"),
            )
            .await
            .expect("approve sink");
            assert!(approved, "{} was waiting for approval", sink.node_id);
        }

        let state = execute_graph(
            &client,
            project_dir,
            &graph,
            ExecutionMode::Full,
            "run-sinks-1",
            Some(measured.state),
        )
        .await
        .expect("execute every approved sink");
        assert_eq!(state.completed_nodes.len(), 2);
        for node_id in ["load-good", "load-bad"] {
            let sink = ledger_db::get_deliverable(&pool, "run-sinks-1", node_id)
                .await
                .expect("read sink")
                .expect("sink row");
            assert_eq!(sink.status, ledger_db::DELIVERABLE_COMPLETED, "{node_id}");
            assert_eq!(sink.written_rows, Some(42), "{node_id}");
        }
    }

    /// `python3` is an external runtime, so a machine without it would turn
    /// these checks into environment failures rather than code failures.
    fn python_available() -> bool {
        std::process::Command::new("python3")
            .arg("--version")
            .output()
            .is_ok_and(|output| output.status.success())
    }

    /// A python transform node runs its script with the injected input/output
    /// paths and its output becomes the node's dataset.
    #[tokio::test]
    async fn python_transform_runs_script_and_writes_its_output() {
        if !python_available() {
            eprintln!("skipping: python3 is not on PATH");
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run(project_dir, "run-py-1").await;

        let input_path = project_dir.join("input.parquet");
        ledger_tabular_engine::sql::run_executor_sql(
            &format!(
                "COPY (SELECT 1 AS id) TO '{}' (FORMAT PARQUET)",
                input_path.display()
            ),
            &[input_path.as_path()],
            &input_path,
        )
        .expect("write input parquet");
        let sha256 = sha256_hex(&std::fs::read(&input_path).expect("read input parquet"));

        // Copying the parquet through python needs no third-party library, so
        // the check exercises the subprocess contract without pip.
        let script = String::from(
            "import os, shutil\n\
             shutil.copyfile(os.environ[\"LEDGER_INPUT_PATH\"], os.environ[\"LEDGER_OUTPUT_PATH\"])\n",
        );
        let graph = TaskGraph {
            nodes: vec![GraphNode::Transform(TransformNodeConfig {
                id: String::from("transform-py"),
                input: InputPort::Dataset {
                    dataset: DataSetRef::ProjectFile {
                        path: String::from("input.parquet"),
                        sha256,
                    },
                },
                transform: TransformSpec::PythonScript { script },
                output: OutputPort {
                    name: String::from("main"),
                    dataset_ref: None,
                },
            })],
            edges: vec![],
        };

        let client = UnavailableConnectorClient::new();
        let state = execute_graph(
            &client,
            project_dir,
            &graph,
            ExecutionMode::Full,
            "run-py-1",
            None,
        )
        .await
        .expect("python transform runs");
        assert_eq!(state.completed_nodes, vec![String::from("transform-py")]);

        let output_path = project_dir
            .join("tmp")
            .join("dag")
            .join("run-py-1")
            .join("transform-py.parquet");
        assert_eq!(
            std::fs::read(&output_path).expect("read python transform output"),
            std::fs::read(&input_path).expect("read input parquet"),
        );
    }

    /// A failing script must not report success — the node fails with the
    /// script's stderr so the run is debuggable.
    #[tokio::test]
    async fn python_transform_failure_surfaces_stderr() {
        if !python_available() {
            eprintln!("skipping: python3 is not on PATH");
            return;
        }
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run(project_dir, "run-py-2").await;

        let input_path = project_dir.join("input.parquet");
        ledger_tabular_engine::sql::run_executor_sql(
            &format!(
                "COPY (SELECT 1 AS id) TO '{}' (FORMAT PARQUET)",
                input_path.display()
            ),
            &[input_path.as_path()],
            &input_path,
        )
        .expect("write input parquet");
        let sha256 = sha256_hex(&std::fs::read(&input_path).expect("read input parquet"));

        let graph = TaskGraph {
            nodes: vec![GraphNode::Transform(TransformNodeConfig {
                id: String::from("transform-py"),
                input: InputPort::Dataset {
                    dataset: DataSetRef::ProjectFile {
                        path: String::from("input.parquet"),
                        sha256,
                    },
                },
                transform: TransformSpec::PythonScript {
                    script: String::from("import sys; sys.exit(\"boom\")\n"),
                },
                output: OutputPort {
                    name: String::from("main"),
                    dataset_ref: None,
                },
            })],
            edges: vec![],
        };

        let client = UnavailableConnectorClient::new();
        let err = execute_graph(
            &client,
            project_dir,
            &graph,
            ExecutionMode::Full,
            "run-py-2",
            None,
        )
        .await
        .expect_err("a failing script fails the node");
        let message = err.to_string();
        assert!(
            message.contains("boom"),
            "stderr should ride the error message: {message}"
        );
    }

    #[test]
    fn a_stepwise_run_pauses_only_while_a_node_remains() {
        assert!(should_pause_after(ExecutionMode::Stepwise, 1, 3));
        // The last node completes the graph; a pause here would look stuck.
        assert!(!should_pause_after(ExecutionMode::Stepwise, 3, 3));
        // A full run never pauses.
        assert!(!should_pause_after(ExecutionMode::Full, 1, 3));
    }
}
