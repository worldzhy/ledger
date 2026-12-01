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
    DataSetRef, DagState, ExecutionMode, GraphNode, InputPort, LoadNodeConfig, TaskGraph,
    TransformNodeConfig, TransformSpec,
};

use crate::dataset;
use crate::error::{data_error, DataError};

/// The executor's view of a node's runtime artifacts.
struct NodeRuntime {
    /// The parquet path this node wrote its output to (if it has one — load
    /// nodes don't produce a parquet, they deliver to a target connection).
    output_path: Option<PathBuf>,
    /// The frozen dataset_ref bound after execution; `None` until the node has
    /// actually run. Load nodes keep this `None` (they don't produce).
    dataset_ref: Option<DataSetRef>,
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
        InputPort::Dataset { dataset } => {
            dataset::resolve_data_set_ref(project_dir, dataset).map_err(|e| {
                data_error(
                    ErrorCode::Internal,
                    format!("resolve dataset path: {e}"),
                )
            })
        }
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
        return Err(data_error(ErrorCode::Internal, "graph contains a cycle".to_string()));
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
    _client: &dyn ConnectorClient,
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

    // Seed runtime registry with already-completed nodes (resume scenario).
    let mut registry: HashMap<String, NodeRuntime> = HashMap::new();

    // If resuming, skip already-completed nodes and re-populate registry from
    // their frozen OutputPorts (a full executor would have persisted these
    // into task_run; batch-2 minimal stubs this).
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
    });

    for node_id in &order {
        if skip.contains(node_id) {
            state.completed_nodes.push(node_id.clone());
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
                data_error(ErrorCode::Internal, format!("node `{node_id}` missing from graph"))
            })?;

        // Extract → Transform → Load dispatch.
        match node {
            GraphNode::Extract(c) => {
                let runtime = execute_extract(_client, project_dir, c).await?;
                registry.insert(c.id.clone(), runtime);
            }
            GraphNode::Transform(c) => {
                let runtime = execute_transform(project_dir, c, &registry)?;
                registry.insert(c.id.clone(), runtime);
            }
            GraphNode::Load(c) => {
                execute_load(_client, project_dir, c, &registry)?;
                // Load nodes have no output — nothing to register.
            }
        }

        state.completed_nodes.push(node_id.clone());
        state.current_node = None;

        if matches!(mode, ExecutionMode::Stepwise) {
            state.paused_reason = Some(format!("stepwise pause after node `{node_id}`"));
            break;
        }
    }

    persist_dag_state(project_dir, task_run_id, &state)?;
    Ok(state)
}

/// Extract node execution — batch-2 minimal runner stubs this to return an
/// empty runtime. The real extraction path uses
/// `ledger_workspace::workbench::extract` and the connector client.
async fn execute_extract(
    _client: &dyn ConnectorClient,
    _project_dir: &Path,
    config: &ledger_types::ExtractNodeConfig,
) -> Result<NodeRuntime, DataError> {
    // TODO(batch-2-S4): call connector extract, write output parquet, bind
    // dataset_ref. For now, signal downstream that we need a real extract
    // implementation by returning no output path. The callers of
    // `InputPort::Upstream { from_node }` will get an Internal error until
    // we wire this up.
    Err(data_error(
        ErrorCode::Internal,
        format!(
            "extract node `{}` not yet implemented in batch-2 S4 executor",
            config.id
        ),
    ))
}

/// Transform node execution — DuckDB SQL (primary) or Python script (fallback).
///
/// * [`TransformSpec::Sql`] — reads upstream parquet via `read_parquet(...)`
///   and writes its output with `COPY (...) TO ... (FORMAT PARQUET)`. We pass
///   every upstream/input dataset path to DuckDB's `allowed_paths` so the
///   SQL can freely `read_parquet` and `COPY TO` without hitting DuckDB's
///   sandbox.
/// * [`TransformSpec::PythonScript`] — spawn a python subprocess with the
///   script; input/output paths are supplied via env vars. Batch-2 minimal
///   runner currently stubs this.
fn execute_transform(
    project_dir: &Path,
    config: &TransformNodeConfig,
    registry: &HashMap<String, NodeRuntime>,
) -> Result<NodeRuntime, DataError> {
    let input_path = resolve_input_path(project_dir, &config.input, registry)?;

    // Build the output path in the project's tmp directory.
    let output_path = project_dir
        .join("tmp")
        .join(format!("transform-{}.parquet", config.id));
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
            // opens an in-process DuckDB, configures allowed_paths for
            // both the input and output directories, and runs the DML.
            let input_dir = input_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("/"));
            let output_dir = output_path
                .parent()
                .map(|p| p.to_path_buf())
                .unwrap_or_else(|| PathBuf::from("/"));

            ledger_tabular_engine::sql::run_executor_sql(
                query,
                &[input_dir.as_path(), output_dir.as_path()],
                &output_path,
            )
            .map_err(|e| {
                data_error(
                    ErrorCode::InvalidRequest,
                    format!(
                        "transform SQL failed for node {}: code={} message={}",
                        config.id,
                        e.code,
                        e.message
                    ),
                )
            })?;

            Ok(NodeRuntime {
                output_path: Some(output_path),
                dataset_ref: None, // executor binds this after execution
            })
        }
        TransformSpec::PythonScript { script } => {
            // Stub: pass for now. The real runner spawns a python subprocess
            // with LEDGER_INPUT_PATH and LEDGER_OUTPUT_PATH env vars.
            Err(data_error(
                ErrorCode::Internal,
                format!(
                    "python script transform not yet implemented in batch-2 S4 executor (node {}: {} chars)",
                    config.id,
                    script.len()
                ),
            ))
        }
    }
}

/// Load node execution — delivers the upstream/input dataset to the target
/// connection. Batch-2 minimal runner stubs this; the full path reuses the
/// existing `preview_write_back` + `execute_write_back` flow in
/// `ledger_workspace::dag`.
fn execute_load(
    _client: &dyn ConnectorClient,
    project_dir: &Path,
    config: &LoadNodeConfig,
    registry: &HashMap<String, NodeRuntime>,
) -> Result<(), DataError> {
    // Resolve the input dataset for preview/execute.
    let _input_path = resolve_input_path(project_dir, &config.input, registry)?;
    let _plan = &config.delivery;

    // TODO(batch-2-S4): wire preview → second gate → execute → reconcile
    // exactly as `dag::execute_write_back` does today. For now we error out
    // so callers don't silently lose writes.
    Err(data_error(
        ErrorCode::Internal,
        format!(
            "load node `{}` not yet wired in batch-2 S4 executor — use dag::execute_write_back directly until then",
            config.id
        ),
    ))
}

/// Stamps `dag_state` into `task_run.dag_state` so the Tauri layer can observe
/// intermediate progress.
fn persist_dag_state(
    project_dir: &Path,
    task_run_id: &str,
    state: &DagState,
) -> Result<(), DataError> {
    let value = serde_json::to_value(state).map_err(|e| {
        data_error(ErrorCode::Internal, format!("encode dag_state: {e}"))
    })?;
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

    #[test]
    fn topo_order_handles_simple_two_node_graph() {
        let graph = TaskGraph {
            nodes: vec![
                GraphNode::Load(LoadNodeConfig {
                    id: "load-1".into(),
                    input: InputPort::Upstream { from_node: "transform-1".into() },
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
                    transform: TransformSpec::Sql { query: "SELECT 1".into() },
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
                    input: InputPort::Upstream { from_node: "e".into() },
                    transform: TransformSpec::Sql { query: "SELECT 1".into() },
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
                    input: InputPort::Upstream { from_node: "t".into() },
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
}
