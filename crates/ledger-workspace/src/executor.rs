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
    ConnectorSource, DagState, DatasetRef, DeliverPlan, ExecutionMode, GraphNode, InputPort,
    LoadNodeConfig, NodeOutput, ResourceLimits, RowImpact, TaskGraph, TransformInput,
    TransformNodeConfig, TransformSpec, TransformStatus,
};
use serde_json::json;

use crate::dataset;
use crate::error::{workspace_error, WorkspaceError};
use crate::transform::{register_transform, reviewed_subset, RegisterTransform};
use crate::transform_runner::{TransformKind, TransformRunRequest, TransformRunner};

/// The executor's view of a node's runtime artifacts: the dataset it produced
/// and the verified parquet path the catalog resolved for it.
struct NodeRuntime {
    dataset: DatasetRef,
    output_path: PathBuf,
}

/// Records a node's produced dataset on the state, so a later resume can
/// rebuild the runtime registry by resolving the dataset reference through the
/// catalog (ADR-038 decision one: nodes pass datasets, not paths).
fn record_output(node_id: &str, registry: &HashMap<String, NodeRuntime>, state: &mut DagState) {
    let Some(runtime) = registry.get(node_id) else {
        return;
    };
    state
        .node_outputs
        .retain(|output| output.node_id != node_id);
    state.node_outputs.push(NodeOutput {
        node_id: node_id.to_string(),
        dataset: runtime.dataset.clone(),
    });
}

/// Rebuilds the runtime registry from a resumed run's recorded node datasets.
///
/// Without this, a resumed run would see its skipped upstream nodes as
/// "not yet executed" and fail to resolve their downstream inputs.
fn seed_registry_from_state(project_dir: &Path, state: &DagState) -> HashMap<String, NodeRuntime> {
    let mut registry = HashMap::new();
    for output in &state.node_outputs {
        if let Ok(output_path) = dataset::resolve_dataset_ref(project_dir, &output.dataset) {
            registry.insert(
                output.node_id.clone(),
                NodeRuntime {
                    dataset: output.dataset.clone(),
                    output_path,
                },
            );
        }
    }
    registry
}

/// Resolve a non-extract node's input dataset plus its verified parquet path.
///
/// * [`InputPort::Upstream`] — looks up `from_node` in the runtime registry
///   (populated by already-executed nodes).
/// * [`InputPort::Dataset`] — delegates to
///   [`dataset::resolve_dataset_ref`].
fn resolve_input_dataset(
    project_dir: &Path,
    input: &InputPort,
    registry: &HashMap<String, NodeRuntime>,
) -> Result<(DatasetRef, PathBuf), WorkspaceError> {
    match input {
        InputPort::Upstream { from_node } => {
            let runtime = registry.get(from_node).ok_or_else(|| {
                workspace_error(
                    ErrorCode::Internal,
                    format!("upstream node `{from_node}` not yet executed"),
                )
            })?;
            Ok((runtime.dataset.clone(), runtime.output_path.clone()))
        }
        InputPort::Dataset { dataset } => {
            let path = dataset::resolve_dataset_ref(project_dir, dataset).map_err(|e| {
                workspace_error(ErrorCode::Internal, format!("resolve dataset path: {e}"))
            })?;
            Ok((dataset.clone(), path))
        }
    }
}

fn resolve_transform_inputs(
    project_dir: &Path,
    graph: &TaskGraph,
    config: &TransformNodeConfig,
    registry: &HashMap<String, NodeRuntime>,
) -> Result<Vec<(TransformInput, PathBuf)>, WorkspaceError> {
    let incoming: Vec<&str> = graph
        .edges
        .iter()
        .filter(|edge| edge.to_node == config.id)
        .map(|edge| edge.from_node.as_str())
        .collect();
    let mut resolved = Vec::with_capacity(incoming.len().max(config.inputs.len()));
    for (index, from_node) in incoming.iter().enumerate() {
        let runtime = registry.get(*from_node).ok_or_else(|| {
            workspace_error(
                ErrorCode::Internal,
                format!("upstream node `{from_node}` not yet executed"),
            )
        })?;
        resolved.push((
            TransformInput {
                table: runtime.dataset.clone(),
                alias: config
                    .inputs
                    .get(index)
                    .and_then(|input| input.alias.clone()),
            },
            runtime.output_path.clone(),
        ));
    }
    for input in config.inputs.iter().skip(incoming.len()) {
        let path = dataset::resolve_dataset_ref(project_dir, &input.table).map_err(|error| {
            workspace_error(
                ErrorCode::Internal,
                format!("resolve dataset path: {error}"),
            )
        })?;
        resolved.push((input.clone(), path));
    }
    Ok(resolved)
}

/// Resolve a Load node's input, applying the review gate (ADR-038 decision
/// four): a reviewable transform may only be delivered as its accepted subset;
/// pending or deferred rows block the load with a counted reason.
fn resolve_load_input(
    project_dir: &Path,
    input: &InputPort,
    registry: &HashMap<String, NodeRuntime>,
) -> Result<PathBuf, WorkspaceError> {
    let (dataset, path) = resolve_input_dataset(project_dir, input, registry)?;
    if let DatasetRef::TransformResult { transform_id, .. } = &dataset {
        if let Some(reviewed) = reviewed_subset(project_dir, transform_id)? {
            return Ok(reviewed);
        }
    }
    Ok(path)
}

/// Read a parquet file's column names off its footer.
///
/// Used by Transform's AST column-reference check — the upstream parquet is
/// always an Extract batch or another Transform's output, and both carry an
/// Arrow schema we can trust. Returns `None` on any read error rather than
/// bubbling up: a missing schema means we can't do the column-drift check,
/// but the AST whitelist and the container sandbox still protect us.
fn upstream_column_names(path: &Path) -> Option<Vec<String>> {
    ledger_parquet_io::read_schema(path)
        .ok()
        .map(|cols| cols.into_iter().map(|c| c.name).collect())
}

/// Kahn topological sort of the graph. Returns node ids in execution order.
///
/// The indegree zero set is always drained in alphabetical order so the output
/// is stable (HashMap iteration order is non-deterministic).
fn topological_order(graph: &TaskGraph) -> Result<Vec<String>, WorkspaceError> {
    let mut indegree: Vec<(String, usize)> = graph
        .nodes
        .iter()
        .map(|n| (n.node_id().to_string(), 0usize))
        .collect();
    for edge in &graph.edges {
        if !indegree.iter().any(|(id, _)| id == &edge.from_node) {
            return Err(workspace_error(
                ErrorCode::InvalidRequest,
                format!("edge from unknown node `{}`", edge.from_node),
            ));
        }
        if let Some(entry) = indegree.iter_mut().find(|(id, _)| id == &edge.to_node) {
            entry.1 += 1;
        } else {
            return Err(workspace_error(
                ErrorCode::InvalidRequest,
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
        return Err(workspace_error(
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
    runner: &dyn TransformRunner,
    graph: &TaskGraph,
    mode: ExecutionMode,
    task_run_id: &str,
    resume_from: Option<DagState>,
) -> Result<DagState, WorkspaceError> {
    let order = topological_order(graph)?;
    graph
        .validate()
        .map_err(|e| workspace_error(ErrorCode::InvalidRequest, format!("invalid DAG: {e}")))?;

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
                workspace_error(
                    ErrorCode::Internal,
                    format!("node `{node_id}` missing from graph"),
                )
            })?;

        // Extract → Transform → Load dispatch.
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
            // Load nodes have no output — nothing to register.
            GraphNode::Load(c) => {
                execute_load(client, project_dir, c, &registry, task_run_id).await
            }
        };

        // A failed node blocks its downstream: record it in dag_state, persist
        // so the UI can render the failure, then surface the original error.
        if let Err(err) = outcome {
            state.failed_nodes.push(node_id.clone());
            state.current_node = None;
            state.paused_reason = Some(format!("node `{node_id}` failed"));
            let _ = persist_dag_state(project_dir, task_run_id, &state);
            return Err(err);
        }

        record_output(node_id, &registry, &mut state);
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
    task_run_id: &str,
) -> Result<NodeRuntime, WorkspaceError> {
    if let ConnectorSource::ProjectFile { path, sha256 } = &config.connector {
        let output_path = crate::dag::resolve_workspace_file(project_dir, path, sha256)?;
        let dataset = DatasetRef::ProjectFile {
            path: path.clone(),
            sha256: sha256.clone(),
        };
        return Ok(NodeRuntime {
            dataset,
            output_path,
        });
    }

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
        ConnectorSource::ProjectFile { .. } => unreachable!("handled above"),
    };

    let batch = crate::workbench::extract_for_task_run(
        project_dir,
        connection_id,
        resource,
        arguments,
        client,
        &crate::credentials::KeychainStore::new(),
        task_run_id,
    )
    .await
    .map_err(|e| {
        workspace_error(
            ErrorCode::InvalidRequest,
            format!("extract node `{}` failed: {e}", config.id),
        )
    })?;

    // The committed batch names an immutable parquet blob; resolve it so the
    // downstream transform/load can read the file directly.
    let dataset = DatasetRef::ExtractionBatch {
        connection_id: batch.connection_id.clone(),
        resource: batch.resource.clone(),
        extraction_id: batch.extraction_id.clone(),
    };
    let output_path = dataset::resolve_dataset_ref(project_dir, &dataset)?;
    Ok(NodeRuntime {
        dataset,
        output_path,
    })
}

/// Transform node execution — agent-generated SQL or Python.
///
/// Per R16-02 / ADR-033, agent code never runs in the trusted host process.
/// The executor:
/// 1. resolves the declared input and allocates a per-node work dir,
/// 2. translates host absolute-path literals in the agent code into container
///    paths (`/work/inputs/0.parquet`, `/work/output.parquet`) and writes the
///    translated code + a manifest into the work dir,
/// 3. hands the run to an injected [`TransformRunner`] (the Tauri layer runs
///    it in a sandboxed container),
/// 4. independently verifies the container's output parquet on the host — we
///    never trust the container's self-report alone.
async fn execute_transform(
    project_dir: &Path,
    runner: &dyn TransformRunner,
    graph: &TaskGraph,
    config: &TransformNodeConfig,
    registry: &HashMap<String, NodeRuntime>,
    task_run_id: &str,
) -> Result<NodeRuntime, WorkspaceError> {
    let resolved_inputs = resolve_transform_inputs(project_dir, graph, config, registry)?;
    let input_paths: Vec<PathBuf> = resolved_inputs
        .iter()
        .map(|(_, path)| path.clone())
        .collect();
    let container_inputs: Vec<String> = input_paths
        .iter()
        .enumerate()
        .map(|(index, path)| crate::transform_runner::container_input_path(index, path))
        .collect();
    let started_at = crate::store::now();

    // Per-node work dir: mounted read-write at /work inside the container,
    // where the runner writes output.parquet + status.json. Namespaced by run
    // then node so concurrent runs never clobber each other.
    let work_dir = project_dir
        .join("tmp")
        .join("dag")
        .join(task_run_id)
        .join(&config.id);
    std::fs::create_dir_all(&work_dir).map_err(|e| {
        workspace_error(
            ErrorCode::Internal,
            format!("create work dir for transform {}: {e}", config.id),
        )
    })?;
    for container in &container_inputs {
        let relative = container
            .strip_prefix("/work/")
            .expect("container inputs live under /work");
        if let Some(parent) = Path::new(relative).parent() {
            std::fs::create_dir_all(work_dir.join(parent)).map_err(|error| {
                workspace_error(
                    ErrorCode::Internal,
                    format!("prepare input mount for transform {}: {error}", config.id),
                )
            })?;
        }
    }
    let output_path = work_dir.join("output.parquet");

    // Container paths the translated agent code is rewritten to reference.
    let container_output = "/work/output.parquet";

    // The agent embeds real host absolute-path literals: the resolved input
    // path, and the output at the historical convention
    // `tmp/dag/<run>/<node>.parquet` (the same relative path `dag.rs` records
    // in `NodeOutput.path`). Translate both into container paths before handing
    // the code to the runner; any reference to an *undeclared* path is left
    // untouched and fails inside the container (fail-closed). The host reads
    // back from `output_path` inside the per-node work dir, not from the
    // agent-embedded location. Output is replaced before input so an input path
    // that is a prefix of the output path cannot partially collide.
    let agent_output_path = project_dir
        .join("tmp")
        .join("dag")
        .join(task_run_id)
        .join(format!("{}.parquet", config.id));
    let output_host = agent_output_path.to_string_lossy().into_owned();
    let input_hosts: Vec<String> = input_paths
        .iter()
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    let translate = |code: &str| -> String {
        let mut out = code.to_string();
        out = out.replace(&output_host, container_output);
        for (host, container) in input_hosts.iter().zip(&container_inputs) {
            out = out.replace(host, container);
        }
        out
    };

    let python_script = match &config.transform {
        TransformSpec::PythonScript { script } => Some(script.clone()),
        TransformSpec::PythonScriptFile { path, sha256 } => {
            let script_path = crate::dag::resolve_workspace_file(project_dir, path, sha256)?;
            Some(std::fs::read_to_string(&script_path).map_err(|error| {
                workspace_error(
                    ErrorCode::InvalidRequest,
                    format!("read Python script file {path}: {error}"),
                )
            })?)
        }
        TransformSpec::Sql { .. } => None,
    };

    let kind = match &config.transform {
        TransformSpec::Sql { query } => {
            // R16-06 + user 2026-12-02 decision: run two cheap AST checks
            // **before** any container work. These reject DML/DDL/multi-stmt
            // and catch column-name drift — things the container will happily
            // run but produce wrong or no output for.
            crate::sql_safety::ast_whitelist_check(query).map_err(|e| {
                workspace_error(
                    ErrorCode::InvalidRequest,
                    format!("transform {} AST whitelist violation: {e}", config.id),
                )
            })?;
            let upstream_cols: Vec<String> = input_paths
                .iter()
                .flat_map(|path| upstream_column_names(path).unwrap_or_default())
                .collect();
            if let Err(unknown) =
                crate::sql_safety::validate_columns_against_upstream(query, &upstream_cols)
            {
                let available: Vec<_> = upstream_cols.to_vec();
                return Err(workspace_error(
                    ErrorCode::InvalidRequest,
                    format!(
                        "transform {} references unknown columns {:?}; upstream schema has {:?}",
                        config.id, unknown, available
                    ),
                ));
            }

            let translated = translate(query);
            write_work_file(&config.id, &work_dir, "query.sql", &translated)?;
            let manifest = json!({
                "kind": "sql",
                "query_file": "/work/query.sql",
                "inputs": container_inputs,
                "output": container_output,
            });
            write_work_file(
                &config.id,
                &work_dir,
                "manifest.json",
                &manifest.to_string(),
            )?;
            TransformKind::Sql {
                query: query.clone(),
            }
        }
        TransformSpec::PythonScript { .. } | TransformSpec::PythonScriptFile { .. } => {
            let script = python_script
                .as_deref()
                .expect("Python variants have a loaded script");
            let translated = translate(script);
            write_work_file(&config.id, &work_dir, "script.py", &translated)?;
            let manifest = json!({
                "kind": "python",
                "script_file": "/work/script.py",
                "inputs": container_inputs,
                "output": container_output,
            });
            write_work_file(
                &config.id,
                &work_dir,
                "manifest.json",
                &manifest.to_string(),
            )?;
            TransformKind::Python {
                script: script.to_string(),
            }
        }
    };

    let outcome = runner
        .run(TransformRunRequest {
            input_paths: input_paths.clone(),
            work_dir: work_dir.clone(),
            output_path: output_path.clone(),
            kind,
            limits: transform_resource_limits(),
        })
        .await?;

    if outcome.timed_out || outcome.exit_code != Some(0) {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "transform node {} failed: exit={:?} timed_out={} {}",
                config.id, outcome.exit_code, outcome.timed_out, outcome.stderr_tail
            ),
        ));
    }

    // Host-side independent verification (ADR-033 decision 6): a readable,
    // non-empty parquet. The container's status.json is necessary but not
    // sufficient — a compromised container could lie.
    verify_transform_output(&config.id, &output_path)?;

    // ADR-038: the product becomes a first-class dataset. Registration copies
    // the result and evidence into the ledger-owned transform directory,
    // computes the semantic identity, and — when review is required — derives
    // row ids and marks every row pending. A reviewable transform without
    // evidence is registered as failed (fail-closed).
    let implementation = match &config.transform {
        TransformSpec::Sql { query } => query.clone(),
        TransformSpec::PythonScript { .. } | TransformSpec::PythonScriptFile { .. } => {
            python_script.expect("Python variants have a loaded script")
        }
    };
    let evidence_path = work_dir.join("evidence.parquet");
    let attempt = register_transform(
        project_dir,
        RegisterTransform {
            node_id: &config.id,
            task_run_id,
            result_path: &output_path,
            evidence_path: evidence_path.is_file().then_some(evidence_path.as_path()),
            implementation: &implementation,
            inputs: resolved_inputs
                .into_iter()
                .map(|(input, _)| input)
                .collect(),
            requires_review: config.requires_review,
            retry_of: None,
            started_at: &started_at,
            finished_at: &crate::store::now(),
        },
    )?;
    let record = attempt.record;
    if record.status != TransformStatus::Succeeded {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            attempt.message.unwrap_or_else(|| {
                format!(
                    "transform node {} could not be registered as a dataset",
                    config.id
                )
            }),
        ));
    }
    let semantic_hash = record.semantic_hash.clone().ok_or_else(|| {
        workspace_error(
            ErrorCode::Internal,
            format!("transform node {} has no semantic hash", config.id),
        )
    })?;
    let dataset = DatasetRef::TransformResult {
        transform_id: record.transform_id.clone(),
        semantic_hash,
    };
    let result_path = crate::transform::dir(project_dir, &record.transform_id)
        .join(record.result_ref.as_deref().unwrap_or("result.parquet"));
    Ok(NodeRuntime {
        dataset,
        output_path: result_path,
    })
}

/// Write a file into the transform work dir with a consistent error shape.
fn write_work_file(
    node_id: &str,
    work_dir: &Path,
    name: &str,
    contents: &str,
) -> Result<(), WorkspaceError> {
    std::fs::write(work_dir.join(name), contents).map_err(|e| {
        workspace_error(
            ErrorCode::Internal,
            format!("write {name} for transform {node_id}: {e}"),
        )
    })
}

/// Resource ceiling applied to every transform container. A runaway query or
/// script must not exhaust the host; 300s mirrors the previous python timeout.
fn transform_resource_limits() -> ResourceLimits {
    ResourceLimits {
        memory_bytes: 512 * 1024 * 1024,
        cpu_count: 2,
        time_limit_seconds: 300,
    }
}

/// Independently verify a transform output on the host: the file must exist,
/// be a readable parquet, and contain at least one row. Reads the parquet
/// footer via `ledger-parquet-io` so a truncated or corrupted file fails here
/// instead of poisoning the downstream node.
fn verify_transform_output(node_id: &str, output_path: &Path) -> Result<(), WorkspaceError> {
    let metadata = std::fs::metadata(output_path).map_err(|e| {
        workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "transform node {node_id} produced no output at {}: {e}",
                output_path.display()
            ),
        )
    })?;
    if metadata.len() == 0 {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "transform node {node_id} wrote an empty output at {}",
                output_path.display()
            ),
        ));
    }
    let rows = ledger_parquet_io::num_rows(output_path).map_err(|e| {
        workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "transform node {node_id} output is not a readable parquet at {}: {e}",
                output_path.display()
            ),
        )
    })?;
    if rows == 0 {
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "transform node {node_id} produced zero rows at {}",
                output_path.display()
            ),
        ));
    }
    // `num_rows` parses the parquet footer, so reaching here means the file is
    // a well-formed, non-empty parquet. Schema read-back / persistence to
    // NodeRuntime is a follow-up — `read_schema` enforces a column-name
    // normalization that DuckDB-written parquets do not yet satisfy, so it is
    // deliberately not part of the v1 gate.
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
) -> Result<(), WorkspaceError> {
    let rows_dir = resolve_load_input(project_dir, &config.input, registry)?;
    let row = read_sink(project_dir, task_run_id, &config.id)?.ok_or_else(|| {
        workspace_error(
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
        return Err(workspace_error(
            ErrorCode::InvalidRequest,
            format!(
                "load node `{}` is `{}`; every sink must be approved before executing",
                config.id, row.status
            ),
        ));
    }

    let plan: DeliverPlan = serde_json::from_value(row.plan.clone()).map_err(|e| {
        workspace_error(
            ErrorCode::Internal,
            format!("decode plan for load node `{}`: {e}", config.id),
        )
    })?;
    let approved: RowImpact = match row.approved_row_impact.clone() {
        Some(value) => serde_json::from_value(value).map_err(|e| {
            workspace_error(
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
        }) => Err(workspace_error(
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
) -> Result<Option<ledger_db::DeliverableRow>, WorkspaceError> {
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
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

/// Moves a sink to `running` right before its write.
fn mark_sink_running(
    project_dir: &Path,
    task_run_id: &str,
    node_id: &str,
) -> Result<(), WorkspaceError> {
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
) -> Result<(), WorkspaceError> {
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
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

/// Stamps `dag_state` into `task_run.dag_state` so the Tauri layer can observe
/// intermediate progress.
fn persist_dag_state(
    project_dir: &Path,
    task_run_id: &str,
    state: &DagState,
) -> Result<(), WorkspaceError> {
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
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transform_runner::{
        TransformRunError, TransformRunOutcome, TransformRunRequest, TransformRunner,
    };
    use ledger_connector_client::UnavailableConnectorClient;
    use ledger_db::TaskRunRow;
    use ledger_types::{
        ConnectorSource, DatasetRef, ExtractNodeConfig, GraphEdge, OutputPort, TransformNodeConfig,
        TransformSpec, WriteStrategy,
    };
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    /// In-process stand-in for the container runner so executor orchestration
    /// tests stay green without Docker. Sandbox correctness is covered by the
    /// contract tests and the container contract tests.
    struct MockTransformRunner;

    /// Captures the work dir the executor handed to the runner so contract
    /// tests can inspect the translated `query.sql`/`script.py` the executor
    /// wrote; otherwise delegates to the same in-process execution as the mock.
    struct CapturingRunner {
        last: Arc<Mutex<Option<PathBuf>>>,
    }

    #[::async_trait::async_trait]
    impl TransformRunner for MockTransformRunner {
        async fn run(
            &self,
            request: TransformRunRequest,
        ) -> Result<TransformRunOutcome, TransformRunError> {
            run_in_process_transform(&request)
        }
    }

    #[::async_trait::async_trait]
    impl TransformRunner for CapturingRunner {
        async fn run(
            &self,
            request: TransformRunRequest,
        ) -> Result<TransformRunOutcome, TransformRunError> {
            if let Ok(mut guard) = self.last.lock() {
                *guard = Some(request.work_dir.clone());
            }
            run_in_process_transform(&request)
        }
    }

    /// Shared in-process execution backing the test runners: reads the manifest
    /// and translated code the executor wrote into the work dir, reverse-translates
    /// the container paths back to host paths, and runs the agent code in-process
    /// as the old executor did.
    fn run_in_process_transform(
        request: &TransformRunRequest,
    ) -> Result<TransformRunOutcome, TransformRunError> {
        const CONTAINER_INPUT: &str = "/work/inputs/0.parquet";
        const CONTAINER_OUTPUT: &str = "/work/output.parquet";

        let manifest_bytes = std::fs::read(request.work_dir.join("manifest.json"))
            .map_err(|e| TransformRunError::new(format!("read manifest: {e}")))?;
        let manifest: serde_json::Value = serde_json::from_slice(&manifest_bytes)
            .map_err(|e| TransformRunError::new(format!("parse manifest: {e}")))?;
        let kind = manifest["kind"].as_str().unwrap_or("");

        let input_host = request
            .input_paths
            .first()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let output_host = request.output_path.to_string_lossy().into_owned();
        let reverse = |code: &str| -> String {
            let mut out = code.to_string();
            out = out.replace(CONTAINER_INPUT, &input_host);
            out = out.replace(CONTAINER_OUTPUT, &output_host);
            out
        };

        let input =
            request.input_paths.first().cloned().ok_or_else(|| {
                TransformRunError::new("transform has no declared input".to_string())
            })?;

        match kind {
            "sql" => {
                let translated = std::fs::read_to_string(request.work_dir.join("query.sql"))
                    .map_err(|e| TransformRunError::new(format!("read query.sql: {e}")))?;
                let code = reverse(&translated);
                ledger_tabular_engine::sql::run_executor_sql(
                    &code,
                    &[input.as_path()],
                    &request.output_path,
                )
                .map_err(|e| {
                    TransformRunError::new(format!(
                        "sql failed: code={} message={}",
                        e.code, e.message
                    ))
                })?;
            }
            "python" => {
                let translated = std::fs::read_to_string(request.work_dir.join("script.py"))
                    .map_err(|e| TransformRunError::new(format!("read script.py: {e}")))?;
                let code = reverse(&translated);
                run_python_mock(&code, &input, &request.output_path)?;
            }
            other => {
                return Err(TransformRunError::new(format!(
                    "unknown manifest kind: {other}"
                )))
            }
        }

        Ok(TransformRunOutcome {
            exit_code: Some(0),
            timed_out: false,
            stderr_tail: String::new(),
        })
    }

    fn run_python_mock(
        script: &str,
        input: &std::path::Path,
        output: &std::path::Path,
    ) -> Result<(), TransformRunError> {
        use std::process::Command;
        let out = Command::new("python3")
            .arg("-c")
            .arg(script)
            .env("LEDGER_INPUT_PATH", input)
            .env("LEDGER_OUTPUT_PATH", output)
            .env(
                "LEDGER_EVIDENCE_PATH",
                output.with_file_name("evidence.parquet"),
            )
            .output()
            .map_err(|e| TransformRunError::new(format!("spawn python3: {e}")))?;
        if !out.status.success() {
            return Err(TransformRunError::new(format!(
                "python failed: {}",
                String::from_utf8_lossy(&out.stderr)
            )));
        }
        Ok(())
    }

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
            &MockTransformRunner,
            &graph,
            ExecutionMode::Full,
            "run-mcp-1",
            None,
        )
        .await
        .expect("MCP extract runs");

        assert_eq!(state.completed_nodes, vec![String::from("extract-1")]);
        assert_eq!(state.node_outputs.len(), 1);
        let output_path = dataset::resolve_dataset_ref(project_dir, &state.node_outputs[0].dataset)
            .expect("resolve batch dataset");
        assert!(output_path.is_file(), "the batch parquet must exist");
        {
            let seen = client.arguments.lock().expect("arguments");
            assert_eq!(
                seen.as_ref(),
                Some(&serde_json::json!({ "sql": "SELECT id FROM orders" }))
            );
        }

        let pool = ledger_db::open(project_dir).await.expect("open ledger.db");
        let batches = ledger_db::list_extractions(&pool, Some("snow"), Some("sql_exec_tool"), 10)
            .await
            .expect("list extractions");
        assert_eq!(batches.len(), 1);
        assert_eq!(batches[0].task_run_id.as_deref(), Some("run-mcp-1"));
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
            &MockTransformRunner,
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

    fn project_file_extract(id: &str, path: &str, sha256: &str) -> GraphNode {
        GraphNode::Extract(ExtractNodeConfig {
            id: id.to_string(),
            connector: ConnectorSource::ProjectFile {
                path: path.to_string(),
                sha256: sha256.to_string(),
            },
            output: OutputPort {
                name: id.to_string(),
                dataset_ref: Some(DatasetRef::ProjectFile {
                    path: path.to_string(),
                    sha256: sha256.to_string(),
                }),
            },
        })
    }

    fn extract_node_for_topology(id: &str) -> GraphNode {
        GraphNode::Extract(ExtractNodeConfig {
            id: id.to_string(),
            connector: ConnectorSource::Connector {
                connection_id: String::from("conn"),
                resource: String::from("public.customers"),
            },
            output: OutputPort {
                name: String::from("main"),
                dataset_ref: None,
            },
        })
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
                    inputs: vec![TransformInput {
                        table: DatasetRef::Backup {
                            backup_id: "bak-1".into(),
                            sha256: "abc".into(),
                        },
                        alias: None,
                    }],
                    transform: TransformSpec::Sql {
                        query: "SELECT 1".into(),
                    },
                    requires_review: false,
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
                    inputs: Vec::new(),
                    transform: TransformSpec::Sql {
                        query: "SELECT 1".into(),
                    },
                    requires_review: false,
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

    #[test]
    fn topo_order_reports_an_unknown_from_node_as_invalid_request() {
        let graph = TaskGraph {
            nodes: vec![extract_node_for_topology("present")],
            edges: vec![GraphEdge {
                from_node: String::from("missing"),
                to_node: String::from("present"),
            }],
        };

        let error = topological_order(&graph).expect_err("unknown from_node must fail");
        assert_eq!(error.error_code(), ErrorCode::InvalidRequest);
        assert!(error.to_string().contains("unknown node `missing`"));
        assert!(!error.to_string().contains("cycle"));
    }

    #[test]
    fn topo_order_still_rejects_a_real_cycle() {
        let graph = TaskGraph {
            nodes: vec![extract_node_for_topology("extract-1")],
            edges: vec![GraphEdge {
                from_node: String::from("extract-1"),
                to_node: String::from("extract-1"),
            }],
        };

        let error = topological_order(&graph).expect_err("cycle must fail");
        assert!(error.to_string().contains("cycle"));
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
                dataset: DatasetRef::ExtractionBatch {
                    connection_id: String::from("conn"),
                    resource: String::from("public.customers"),
                    extraction_id: String::from("batch-resume-1"),
                },
            }],
        };

        let client = UnavailableConnectorClient::new();
        let state = execute_graph(
            &client,
            project_dir,
            &MockTransformRunner,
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

        // The agent embeds the historical output location in its SQL; the
        // executor translates that literal away and actually writes into the
        // per-node work dir, so the on-disk output lands one level deeper.
        let output_path = project_dir
            .join("tmp")
            .join("dag")
            .join("run-preview-1")
            .join("transform-1.parquet");
        let expected_output = project_dir
            .join("tmp")
            .join("dag")
            .join("run-preview-1")
            .join("transform-1")
            .join("output.parquet");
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
                project_file_extract("extract-1", "input.parquet", &sha256),
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("transform-1"),
                    inputs: vec![TransformInput {
                        table: DatasetRef::ProjectFile {
                            path: String::from("input.parquet"),
                            sha256: sha256.clone(),
                        },
                        alias: None,
                    }],
                    transform: TransformSpec::Sql {
                        query: format!(
                            "COPY (SELECT * FROM read_parquet('{}')) TO '{}' (FORMAT PARQUET)",
                            input_path.display(),
                            output_path.display()
                        ),
                    },
                    requires_review: false,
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
            edges: vec![
                GraphEdge {
                    from_node: String::from("extract-1"),
                    to_node: String::from("transform-1"),
                },
                GraphEdge {
                    from_node: String::from("transform-1"),
                    to_node: String::from("load-1"),
                },
            ],
        };

        let client = DeliverStub;
        let preview = preview_graph(
            &client,
            project_dir,
            &MockTransformRunner,
            &graph,
            "run-preview-1",
            None,
        )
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
            vec![String::from("extract-1"), String::from("transform-1")]
        );
        assert!(
            expected_output.is_file(),
            "transform output written during preview"
        );
        assert_eq!(preview.state.node_outputs.len(), 2);
        assert_eq!(preview.state.node_outputs[0].node_id, "extract-1");
        assert_eq!(preview.state.node_outputs[1].node_id, "transform-1");
        assert!(matches!(
            preview.state.node_outputs[1].dataset,
            DatasetRef::TransformResult { .. }
        ));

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
            &MockTransformRunner,
            &graph,
            ExecutionMode::Full,
            "run-preview-1",
            Some(preview.state),
        )
        .await
        .expect("execute resumes at the load node and passes the second gate");
        assert_eq!(
            state.completed_nodes,
            vec![
                String::from("extract-1"),
                String::from("transform-1"),
                String::from("load-1")
            ]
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
                dataset: DatasetRef::ProjectFile {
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
        let preview = preview_graph(
            &client,
            project_dir,
            &MockTransformRunner,
            &graph,
            "run-sinks-1",
            None,
        )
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
            &MockTransformRunner,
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
            &MockTransformRunner,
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
            &MockTransformRunner,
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

    /// A workspace file can flow straight from Extract to Load without a
    /// synthetic Transform node.
    #[tokio::test]
    async fn local_extract_can_feed_load_directly() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run_with_status(project_dir, "run-local-load", "awaiting_confirmation").await;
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
        let graph = TaskGraph {
            nodes: vec![
                project_file_extract("extract-local", "input.parquet", &sha256),
                GraphNode::Load(LoadNodeConfig {
                    id: String::from("load-local"),
                    input: InputPort::Upstream {
                        from_node: String::from("extract-local"),
                    },
                    delivery: ledger_types::DeliverPlan {
                        connection_id: String::from("conn"),
                        target_table: String::from("public.local"),
                        strategy: WriteStrategy::UpdateListed,
                        match_keys: vec![String::from("id")],
                        column_map: vec![ledger_types::DeliverColumnMap {
                            source: String::from("id"),
                            target: String::from("id"),
                        }],
                    },
                }),
            ],
            edges: vec![GraphEdge {
                from_node: String::from("extract-local"),
                to_node: String::from("load-local"),
            }],
        };

        let client = SinkStub::new(&[]);
        let preview = preview_graph(
            &client,
            project_dir,
            &MockTransformRunner,
            &graph,
            "run-local-load",
            None,
        )
        .await
        .expect("preview local Extract to Load");
        assert_eq!(
            preview.state.completed_nodes,
            vec![String::from("extract-local")]
        );
        assert_eq!(preview.sinks.len(), 1);
        assert!(preview.sinks[0].error.is_none());

        let pool = ledger_db::open(project_dir)
            .await
            .expect("reopen ledger.db");
        let sink = &preview.sinks[0];
        assert!(ledger_db::approve_deliverable(
            &pool,
            "run-local-load",
            "load-local",
            &serde_json::to_value(&sink.plan).expect("plan json"),
            &serde_json::to_value(sink.impact.as_ref().expect("impact")).expect("impact json"),
        )
        .await
        .expect("approve local load"));

        let state = execute_graph(
            &client,
            project_dir,
            &MockTransformRunner,
            &graph,
            ExecutionMode::Full,
            "run-local-load",
            Some(preview.state),
        )
        .await
        .expect("execute local Extract to Load");
        assert_eq!(
            state.completed_nodes,
            vec![String::from("extract-local"), String::from("load-local")]
        );
        let delivered = ledger_db::get_deliverable(&pool, "run-local-load", "load-local")
            .await
            .expect("read local load")
            .expect("local load present");
        assert_eq!(delivered.status, ledger_db::DELIVERABLE_COMPLETED);
        assert_eq!(delivered.written_rows, Some(42));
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
        std::fs::write(project_dir.join("script.py"), &script).expect("script file");
        let script_hash = crate::store::sha256_hex(script.as_bytes());
        let graph = TaskGraph {
            nodes: vec![
                project_file_extract("extract-1", "input.parquet", &sha256),
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("transform-py"),
                    inputs: vec![TransformInput {
                        table: DatasetRef::ProjectFile {
                            path: String::from("input.parquet"),
                            sha256: sha256.clone(),
                        },
                        alias: None,
                    }],
                    transform: TransformSpec::PythonScriptFile {
                        path: String::from("script.py"),
                        sha256: script_hash,
                    },
                    requires_review: false,
                    output: OutputPort {
                        name: String::from("main"),
                        dataset_ref: None,
                    },
                }),
            ],
            edges: vec![GraphEdge {
                from_node: String::from("extract-1"),
                to_node: String::from("transform-py"),
            }],
        };

        let client = UnavailableConnectorClient::new();
        let state = execute_graph(
            &client,
            project_dir,
            &MockTransformRunner,
            &graph,
            ExecutionMode::Full,
            "run-py-1",
            None,
        )
        .await
        .expect("python transform runs");
        assert_eq!(
            state.completed_nodes,
            vec![String::from("extract-1"), String::from("transform-py")]
        );

        let output_path = project_dir
            .join("tmp")
            .join("dag")
            .join("run-py-1")
            .join("transform-py")
            .join("output.parquet");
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
            nodes: vec![
                project_file_extract("extract-1", "input.parquet", &sha256),
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("transform-py"),
                    inputs: vec![TransformInput {
                        table: DatasetRef::ProjectFile {
                            path: String::from("input.parquet"),
                            sha256: sha256.clone(),
                        },
                        alias: None,
                    }],
                    transform: TransformSpec::PythonScript {
                        script: String::from("import sys; sys.exit(\"boom\")\n"),
                    },
                    requires_review: false,
                    output: OutputPort {
                        name: String::from("main"),
                        dataset_ref: None,
                    },
                }),
            ],
            edges: vec![GraphEdge {
                from_node: String::from("extract-1"),
                to_node: String::from("transform-py"),
            }],
        };

        let client = UnavailableConnectorClient::new();
        let err = execute_graph(
            &client,
            project_dir,
            &MockTransformRunner,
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

    /// Contract (ADR-033): the executor translates the agent-embedded host
    /// absolute paths — the declared input and the historical output location —
    /// into container paths before handing the code to the runner, and scopes
    /// the manifest to exactly the declared input. Anything undeclared is left
    /// untouched (covered by the next test) and would fail inside the container.
    #[tokio::test]
    async fn transform_translates_declared_paths_and_scopes_manifest() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run(project_dir, "run-xlate-1").await;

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

        // The historical output location the agent embeds in its COPY target.
        let agent_output = project_dir
            .join("tmp")
            .join("dag")
            .join("run-xlate-1")
            .join("transform-1.parquet");
        let input_host = input_path.to_string_lossy().into_owned();
        let output_host = agent_output.to_string_lossy().into_owned();

        let capture = Arc::new(Mutex::new(None));
        let runner = CapturingRunner {
            last: capture.clone(),
        };
        let graph = TaskGraph {
            nodes: vec![
                project_file_extract("extract-1", "input.parquet", &sha256),
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("transform-1"),
                    inputs: vec![TransformInput {
                        table: DatasetRef::ProjectFile {
                            path: String::from("input.parquet"),
                            sha256: sha256.clone(),
                        },
                        alias: None,
                    }],
                    transform: TransformSpec::Sql {
                        query: format!(
                            "COPY (SELECT * FROM read_parquet('{}')) TO '{}' (FORMAT PARQUET)",
                            input_path.display(),
                            agent_output.display()
                        ),
                    },
                    requires_review: false,
                    output: OutputPort {
                        name: String::from("main"),
                        dataset_ref: None,
                    },
                }),
            ],
            edges: vec![GraphEdge {
                from_node: String::from("extract-1"),
                to_node: String::from("transform-1"),
            }],
        };

        execute_graph(
            &UnavailableConnectorClient::new(),
            project_dir,
            &runner,
            &graph,
            ExecutionMode::Full,
            "run-xlate-1",
            None,
        )
        .await
        .expect("transform runs");

        let work_dir = capture
            .lock()
            .expect("capture")
            .clone()
            .expect("runner recorded a work dir");
        let query_sql =
            std::fs::read_to_string(work_dir.join("query.sql")).expect("query.sql written");
        assert!(
            query_sql.contains("/work/inputs/0.parquet"),
            "declared input must be translated to a container path: {query_sql}"
        );
        assert!(
            query_sql.contains("/work/output.parquet"),
            "declared output must be translated to a container path: {query_sql}"
        );
        assert!(
            !query_sql.contains(input_host.as_str()),
            "host input path must not survive translation: {query_sql}"
        );
        assert!(
            !query_sql.contains(output_host.as_str()),
            "agent output path must not survive translation: {query_sql}"
        );

        let manifest: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(work_dir.join("manifest.json")).unwrap())
                .unwrap();
        assert_eq!(
            manifest["inputs"],
            serde_json::json!(["/work/inputs/0.parquet"]),
            "manifest must whitelist only the declared input"
        );
        assert_eq!(manifest["output"], "/work/output.parquet");
        assert_eq!(manifest["query_file"], "/work/query.sql");
    }

    #[tokio::test]
    async fn multi_input_transform_binds_edges_and_completes_without_load() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run(project_dir, "run-multi-input").await;
        let mut datasets = Vec::new();
        let mut paths = Vec::new();
        for (name, value) in [("first", 1), ("second", 2)] {
            let path = project_dir.join(format!("{name}.parquet"));
            ledger_tabular_engine::sql::run_executor_sql(
                &format!(
                    "COPY (SELECT {value} AS id) TO '{}' (FORMAT PARQUET)",
                    path.display()
                ),
                &[path.as_path()],
                &path,
            )
            .expect("write input parquet");
            let sha256 = sha256_hex(&std::fs::read(&path).expect("read input"));
            datasets.push(DatasetRef::ProjectFile {
                path: format!("{name}.parquet"),
                sha256,
            });
            paths.push(path);
        }

        struct FirstInputRunner {
            seen: Arc<Mutex<Option<TransformRunRequest>>>,
        }
        #[::async_trait::async_trait]
        impl TransformRunner for FirstInputRunner {
            async fn run(
                &self,
                request: TransformRunRequest,
            ) -> Result<TransformRunOutcome, TransformRunError> {
                std::fs::copy(&request.input_paths[0], &request.output_path)
                    .map_err(|error| TransformRunError::new(error.to_string()))?;
                *self.seen.lock().expect("capture") = Some(request);
                Ok(TransformRunOutcome {
                    exit_code: Some(0),
                    timed_out: false,
                    stderr_tail: String::new(),
                })
            }
        }
        let seen = Arc::new(Mutex::new(None));
        let runner = FirstInputRunner { seen: seen.clone() };
        let extract = |id: &str, dataset: &DatasetRef| {
            let DatasetRef::ProjectFile { path, sha256 } = dataset else {
                unreachable!()
            };
            project_file_extract(id, path, sha256)
        };
        let graph = TaskGraph {
            nodes: vec![
                extract("extract-first", &datasets[0]),
                extract("extract-second", &datasets[1]),
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("transform-1"),
                    inputs: vec![
                        TransformInput {
                            table: datasets[0].clone(),
                            alias: Some(String::from("left")),
                        },
                        TransformInput {
                            table: datasets[1].clone(),
                            alias: Some(String::from("right")),
                        },
                    ],
                    transform: TransformSpec::PythonScript {
                        script: String::from("runner is mocked"),
                    },
                    requires_review: false,
                    output: OutputPort {
                        name: String::from("output"),
                        dataset_ref: None,
                    },
                }),
            ],
            edges: vec![
                GraphEdge {
                    from_node: String::from("extract-first"),
                    to_node: String::from("transform-1"),
                },
                GraphEdge {
                    from_node: String::from("extract-second"),
                    to_node: String::from("transform-1"),
                },
            ],
        };

        let preview = preview_graph(
            &UnavailableConnectorClient::new(),
            project_dir,
            &runner,
            &graph,
            "run-multi-input",
            None,
        )
        .await
        .expect("no-load preview executes all producers");
        assert!(preview.sinks.is_empty());
        assert_eq!(preview.state.completed_nodes.len(), 3);
        assert_eq!(preview.state.paused_reason, None);
        let request = seen.lock().expect("capture").clone().expect("runner ran");
        assert_eq!(request.input_paths, paths);
        let manifest: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(request.work_dir.join("manifest.json")).expect("manifest"),
        )
        .expect("manifest json");
        assert_eq!(
            manifest["inputs"],
            serde_json::json!(["/work/inputs/0.parquet", "/work/inputs/1.parquet"])
        );
        let output = preview
            .state
            .node_outputs
            .iter()
            .find(|output| output.node_id == "transform-1")
            .expect("transform output");
        let DatasetRef::TransformResult { transform_id, .. } = &output.dataset else {
            panic!("transform product must be a TransformResult")
        };
        let record = crate::transform::load_blocking(project_dir, transform_id).expect("record");
        assert_eq!(
            record.inputs,
            graph
                .nodes
                .iter()
                .find_map(|node| match node {
                    GraphNode::Transform(config) => Some(config.inputs.clone()),
                    _ => None,
                })
                .expect("declared inputs")
        );
    }

    #[tokio::test]
    async fn python_script_file_drift_refuses_execution() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run(project_dir, "run-script-drift").await;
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
        let input_hash = sha256_hex(&std::fs::read(&input_path).expect("read input"));
        std::fs::write(project_dir.join("script.py"), "original").expect("script");
        let script_hash = crate::store::sha256_hex(b"original");
        let dataset = DatasetRef::ProjectFile {
            path: String::from("input.parquet"),
            sha256: input_hash.clone(),
        };
        let graph = TaskGraph {
            nodes: vec![
                project_file_extract("extract-1", "input.parquet", &input_hash),
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("transform-1"),
                    inputs: vec![TransformInput {
                        table: dataset,
                        alias: None,
                    }],
                    transform: TransformSpec::PythonScriptFile {
                        path: String::from("script.py"),
                        sha256: script_hash,
                    },
                    requires_review: false,
                    output: OutputPort {
                        name: String::from("output"),
                        dataset_ref: None,
                    },
                }),
            ],
            edges: vec![GraphEdge {
                from_node: String::from("extract-1"),
                to_node: String::from("transform-1"),
            }],
        };
        std::fs::write(project_dir.join("script.py"), "changed").expect("modify script");
        let error = execute_graph(
            &UnavailableConnectorClient::new(),
            project_dir,
            &MockTransformRunner,
            &graph,
            ExecutionMode::Full,
            "run-script-drift",
            None,
        )
        .await
        .expect_err("modified script must not run");
        assert!(error.to_string().contains("script.py"));
        assert!(error.to_string().contains("hash mismatch"));
    }

    /// A reference to a path the agent did NOT declare must not be translated:
    /// it stays in the translated code, is never mounted, and the run fails
    /// closed. The declared input, by contrast, is translated away.
    #[tokio::test]
    async fn transform_leaves_undeclared_path_untouched_and_fails() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run(project_dir, "run-xlate-2").await;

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

        let agent_output = project_dir
            .join("tmp")
            .join("dag")
            .join("run-xlate-2")
            .join("transform-1.parquet");
        // A path the agent references but never declared: never mounted, never
        // translated, and reading it fails.
        let undeclared = project_dir.join("undeclared.csv");
        let input_host = input_path.to_string_lossy().into_owned();
        let undeclared_host = undeclared.to_string_lossy().into_owned();

        let capture = Arc::new(Mutex::new(None));
        let runner = CapturingRunner {
            last: capture.clone(),
        };
        let graph = TaskGraph {
            nodes: vec![
                project_file_extract("extract-1", "input.parquet", &sha256),
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("transform-1"),
                    inputs: vec![TransformInput {
                        table: DatasetRef::ProjectFile {
                            path: String::from("input.parquet"),
                            sha256: sha256.clone(),
                        },
                        alias: None,
                    }],
                    transform: TransformSpec::Sql {
                        query: format!(
                            "COPY (SELECT id FROM read_parquet('{}') \
                         UNION ALL SELECT id FROM read_csv('{}')) TO '{}' (FORMAT PARQUET)",
                            input_path.display(),
                            undeclared.display(),
                            agent_output.display()
                        ),
                    },
                    requires_review: false,
                    output: OutputPort {
                        name: String::from("main"),
                        dataset_ref: None,
                    },
                }),
            ],
            edges: vec![GraphEdge {
                from_node: String::from("extract-1"),
                to_node: String::from("transform-1"),
            }],
        };

        let err = execute_graph(
            &UnavailableConnectorClient::new(),
            project_dir,
            &runner,
            &graph,
            ExecutionMode::Full,
            "run-xlate-2",
            None,
        )
        .await
        .expect_err("an undeclared path reference must fail the node");
        let message = err.to_string();
        assert!(
            message.contains(undeclared_host.as_str()),
            "the undeclared path must reach execution untranslated: {message}"
        );

        let work_dir = capture
            .lock()
            .expect("capture")
            .clone()
            .expect("runner recorded a work dir even on failure");
        let query_sql =
            std::fs::read_to_string(work_dir.join("query.sql")).expect("query.sql written");
        assert!(
            query_sql.contains(undeclared_host.as_str()),
            "undeclared path must NOT be translated away: {query_sql}"
        );
        assert!(
            !query_sql.contains(input_host.as_str()),
            "declared input must still be translated: {query_sql}"
        );
    }

    /// Writes a parquet file through the shared parquet IO.
    fn write_test_parquet(
        path: &Path,
        columns: &[ledger_types::ColumnSchema],
        rows: &[Vec<Option<ledger_types::ScalarValue>>],
    ) -> Result<(), TransformRunError> {
        let batch = ledger_parquet_io::record_batch(columns, rows)
            .map_err(|e| TransformRunError::new(e.to_string()))?;
        let mut sink = ledger_parquet_io::BatchSink::create(path, columns)
            .map_err(|e| TransformRunError::new(e.to_string()))?;
        sink.write(&batch)
            .map_err(|e| TransformRunError::new(e.to_string()))?;
        sink.finish()
            .map_err(|e| TransformRunError::new(e.to_string()))?;
        Ok(())
    }

    /// Transform runner for the review-path integration test: writes two
    /// result rows and positional evidence, so the host derives row ids.
    struct ReviewRunner;

    #[async_trait::async_trait]
    impl TransformRunner for ReviewRunner {
        async fn run(
            &self,
            request: TransformRunRequest,
        ) -> Result<TransformRunOutcome, TransformRunError> {
            use ledger_types::{ColumnSchema, LogicalType, ScalarValue};
            let columns = vec![
                ColumnSchema {
                    name: String::from("id"),
                    logical_type: LogicalType::Int64,
                    nullable: false,
                },
                ColumnSchema {
                    name: String::from("name"),
                    logical_type: LogicalType::String,
                    nullable: true,
                },
            ];
            let rows = vec![
                vec![
                    Some(ScalarValue::Int64(1)),
                    Some(ScalarValue::String(String::from("a"))),
                ],
                vec![
                    Some(ScalarValue::Int64(2)),
                    Some(ScalarValue::String(String::from("b"))),
                ],
            ];
            write_test_parquet(&request.output_path, &columns, &rows)?;

            let evidence_columns = vec![ColumnSchema {
                name: String::from("reason"),
                logical_type: LogicalType::String,
                nullable: false,
            }];
            let evidence_rows = vec![
                vec![Some(ScalarValue::String(String::from("duplicate")))],
                vec![Some(ScalarValue::String(String::from("duplicate")))],
            ];
            write_test_parquet(
                &request.work_dir.join("evidence.parquet"),
                &evidence_columns,
                &evidence_rows,
            )?;
            Ok(TransformRunOutcome {
                exit_code: Some(0),
                timed_out: false,
                stderr_tail: String::new(),
            })
        }
    }

    /// Seeds both the sqlite deliver connection and the MCP extract connection
    /// (plus its catalog) in one settings file.
    fn seed_review_connections(project_dir: &Path) {
        use ledger_types::{
            Catalog, Connection, ConnectionKind, ConnectionTransport, Resource, ResourceKind,
        };
        let mut file = crate::config::ConnectionsFile::default();
        file.connections.push(Connection {
            connection_id: String::from("conn"),
            label: String::from("sqlite"),
            kind: ConnectionKind::Sqlite,
            endpoint: String::from(":memory:"),
            credential_ref: String::new(),
            transport: Default::default(),
        });
        file.connections.push(Connection {
            connection_id: String::from("snow-review"),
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
            connection_id: String::from("snow-review"),
            resources: vec![Resource {
                resource: String::from("sql_exec_tool_review"),
                kind: ResourceKind::Table,
                write_mode: ledger_types::WriteMode::Replace,
                schema: None,
                primary_key: Vec::new(),
            }],
            discovered_at: String::from("2026-12-01T00:00:00Z"),
            fingerprint: String::from("mcp-fingerprint"),
        };
        let path = ledger_connector_client::catalog_file(project_dir, "snow-review")
            .expect("catalog path");
        std::fs::create_dir_all(path.parent().expect("catalog dir")).expect("catalog dir");
        std::fs::write(&path, serde_json::to_vec(&catalog).expect("catalog json"))
            .expect("write catalog");
    }

    /// ADR-038 phase one: E → T (declared, requires_review) → review gate → L.
    ///
    /// The first preview runs the producers, registers the transform product,
    /// and the review gate blocks the sink. After every row is accepted a
    /// resumed preview measures the accepted subset without re-running the
    /// producers, and the execute pass writes exactly those rows.
    #[tokio::test]
    async fn declared_reviewable_transform_blocks_then_delivers_after_review() {
        let dir = tempfile::tempdir().expect("temp dir");
        let project_dir = dir.path();
        seed_task_run_with_status(project_dir, "run-review-1", "awaiting_confirmation").await;
        seed_review_connections(project_dir);

        let graph = TaskGraph {
            nodes: vec![
                GraphNode::Extract(ExtractNodeConfig {
                    id: String::from("extract-1"),
                    connector: ConnectorSource::Mcp {
                        connection_id: String::from("snow-review"),
                        tool: String::from("sql_exec_tool_review"),
                        arguments: serde_json::json!({ "sql": "SELECT id FROM orders" }),
                    },
                    output: OutputPort {
                        name: String::from("main"),
                        dataset_ref: None,
                    },
                }),
                GraphNode::Transform(TransformNodeConfig {
                    id: String::from("transform-1"),
                    inputs: Vec::new(),
                    transform: TransformSpec::PythonScript {
                        script: String::from("raise SystemExit('runner is mocked')"),
                    },
                    requires_review: true,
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
                    delivery: ledger_types::DeliverPlan {
                        connection_id: String::from("conn"),
                        target_table: String::from("public.customers"),
                        strategy: WriteStrategy::UpdateListed,
                        match_keys: vec![String::from("id")],
                        column_map: vec![ledger_types::DeliverColumnMap {
                            source: String::from("id"),
                            target: String::from("id"),
                        }],
                    },
                }),
            ],
            edges: vec![
                GraphEdge {
                    from_node: String::from("extract-1"),
                    to_node: String::from("transform-1"),
                },
                GraphEdge {
                    from_node: String::from("transform-1"),
                    to_node: String::from("load-1"),
                },
            ],
        };

        let extract = McpExtractStub::default();
        // The extract stub and the deliver stub are separate traits; the graph
        // needs both. Use an adapter that serves MCP extract and deliver.
        let combined = CombinedStub {
            extract,
            deliver: DeliverStub,
        };
        let preview = preview_graph(
            &combined,
            project_dir,
            &ReviewRunner,
            &graph,
            "run-review-1",
            None,
        )
        .await
        .expect("first preview");
        assert_eq!(preview.state.completed_nodes.len(), 2);
        let transform_id = preview
            .state
            .node_outputs
            .iter()
            .find_map(|output| match &output.dataset {
                DatasetRef::TransformResult { transform_id, .. } => Some(transform_id.clone()),
                _ => None,
            })
            .expect("transform product registered");
        assert_eq!(preview.sinks.len(), 1);
        assert!(
            preview.sinks[0]
                .error
                .as_deref()
                .unwrap_or_default()
                .contains("awaiting review"),
            "the gate must block the sink: {:?}",
            preview.sinks[0].error
        );

        // Accept every row the host derived.
        let result_path = crate::dataset::resolve_dataset_ref(
            project_dir,
            &preview.state.node_outputs[1].dataset,
        )
        .expect("resolve transform product");
        let (columns, rows) = ledger_parquet_io::read_table(&result_path).expect("read result");
        let id_index = columns
            .iter()
            .position(|column| column.name == ledger_types::REVIEW_ROW_ID_COLUMN)
            .expect("derived row ids");
        let ids: Vec<String> = rows
            .iter()
            .filter_map(|row| match row.get(id_index) {
                Some(Some(ledger_types::ScalarValue::String(id))) => Some(id.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(ids.len(), 2);
        crate::transform::apply_entry_action(
            project_dir,
            &transform_id,
            &ids,
            ledger_types::EntryAction::Review(ledger_types::ReviewAction::Accept),
            Some("reviewed"),
        )
        .expect("accept rows");

        // Retry preview: producers are reused, the gate clears, the sink is
        // measured against the accepted subset.
        let retry = preview_graph(
            &combined,
            project_dir,
            &ReviewRunner,
            &graph,
            "run-review-1",
            Some(preview.state),
        )
        .await
        .expect("retry preview");
        assert!(retry.sinks[0].error.is_none(), "{:?}", retry.sinks[0].error);
        assert_eq!(
            retry.sinks[0]
                .impact
                .as_ref()
                .expect("measured")
                .inserted_rows,
            Some(42)
        );

        let pool = ledger_db::open(project_dir).await.expect("open ledger.db");
        assert!(ledger_db::approve_deliverable(
            &pool,
            "run-review-1",
            "load-1",
            &serde_json::to_value(&retry.sinks[0].plan).expect("plan json"),
            &serde_json::to_value(retry.sinks[0].impact.as_ref().expect("impact"))
                .expect("impact json"),
        )
        .await
        .expect("approve sink"));

        let state = execute_graph(
            &combined,
            project_dir,
            &ReviewRunner,
            &graph,
            ExecutionMode::Full,
            "run-review-1",
            Some(retry.state),
        )
        .await
        .expect("execute approved sink");
        assert_eq!(
            state.completed_nodes,
            vec![
                String::from("extract-1"),
                String::from("transform-1"),
                String::from("load-1")
            ]
        );
        let sink = ledger_db::get_deliverable(&pool, "run-review-1", "load-1")
            .await
            .expect("read sink")
            .expect("sink present");
        assert_eq!(sink.status, ledger_db::DELIVERABLE_COMPLETED);
        assert_eq!(sink.second_gate_passed, Some(true));

        // The delivered file is the accepted subset without review columns.
        let rows_path = sink.rows_path.expect("rows path recorded");
        let (delivered_columns, delivered_rows) =
            ledger_parquet_io::read_table(&project_dir.join(&rows_path)).expect("read delivered");
        assert_eq!(delivered_rows.len(), 2);
        assert!(delivered_columns.iter().all(|column| {
            column.name != ledger_types::REVIEW_ROW_ID_COLUMN
                && column.name != ledger_types::REVIEW_STATUS_COLUMN
        }));
    }

    /// Serves MCP extract (from [`McpExtractStub`]) and deliver (from
    /// [`DeliverStub`]) for the end-to-end review test.
    struct CombinedStub {
        extract: McpExtractStub,
        deliver: DeliverStub,
    }

    #[async_trait::async_trait]
    impl ConnectorClient for CombinedStub {
        fn health(&self) -> ledger_connector_client::HostHealth {
            let mut health = self.extract.health();
            health
                .connection_kinds
                .push(ledger_types::ConnectionKind::Sqlite);
            health
        }
        async fn discover(
            &self,
            connection: &ledger_types::Connection,
            secret: &str,
        ) -> Result<ledger_types::Catalog, ledger_connector_client::ConnectorClientError> {
            self.extract.discover(connection, secret).await
        }
        async fn extract(
            &self,
            request: &ledger_connector_protocol::ExtractRequest,
        ) -> Result<
            ledger_connector_protocol::ExtractResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            self.extract.extract(request).await
        }
        async fn query(
            &self,
            request: &ledger_connector_protocol::QueryRequest,
        ) -> Result<
            ledger_connector_protocol::QueryResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            self.deliver.query(request).await
        }
        async fn call_tool(
            &self,
            request: &ledger_connector_protocol::CallToolRequest,
        ) -> Result<
            ledger_connector_protocol::CallToolResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            self.deliver.call_tool(request).await
        }
        async fn deliver(
            &self,
            request: &ledger_connector_protocol::DeliverRequest,
        ) -> Result<
            ledger_connector_protocol::DeliverResponse,
            ledger_connector_client::ConnectorClientError,
        > {
            self.deliver.deliver(request).await
        }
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
