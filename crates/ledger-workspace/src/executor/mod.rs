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

use std::collections::HashSet;
use std::path::Path;

use ledger_connector_client::ConnectorClient;
use ledger_error_codes::ErrorCode;
use ledger_types::{DagState, ExecutionMode, GraphNode, TaskGraph};

use crate::error::{workspace_error, WorkspaceError};
use crate::transform_runner::TransformRunner;

use extract::execute_extract;
use graph::topological_order;
use load::execute_load;
use runtime::{persist_dag_state, record_output, seed_registry_from_state};
use transform::execute_transform;

mod extract;
mod graph;
mod load;
mod preview;
mod runtime;
mod transform;

#[cfg(test)]
mod tests;

pub use preview::{preview_graph, PreviewOutcome, PreviewSink};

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
        state.failed_nodes.retain(|failed| failed != node_id);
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

/// Whether the executor stops after the node that just finished.
///
/// Only a stepwise run pauses, and only while a node remains: pausing after the
/// final node would leave a finished graph looking paused.
fn should_pause_after(mode: ExecutionMode, completed: usize, total: usize) -> bool {
    matches!(mode, ExecutionMode::Stepwise) && completed < total
}
