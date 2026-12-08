use ledger_error_codes::ErrorCode;
use ledger_types::TaskGraph;

use crate::error::{workspace_error, WorkspaceError};

/// Kahn topological sort of the graph. Returns node ids in execution order.
///
/// The indegree zero set is always drained in alphabetical order so the output
/// is stable (HashMap iteration order is non-deterministic).
pub(super) fn topological_order(graph: &TaskGraph) -> Result<Vec<String>, WorkspaceError> {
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
