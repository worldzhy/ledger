//! Task DAG graph schema (ADR-028 batch-2, decision A1 + B1).
//!
//! A finalized task is an explicit directed graph of typed nodes — the
//! industry-standard shape (Dagster asset graph / Airbyte source-destination /
//! dbt model layers). The graph is stored in `task.dag` as a JSON
//! [`TaskGraph`]. Candidate DAGs explored in-session stay in memory only;
//! exactly one finalized graph is persisted per task.
//!
//! Illegal states are unrepresentable: each node is a `#[serde(tag = "kind")]`
//! tagged union, so an extract node can never carry a load config. A single
//! extract node (`source`) has no input port; a single load node (sink) has no
//! output port; transform nodes carry both — the enum variants enforce this at
//! compile time rather than via runtime checks.
//!
//! The legacy single-step [`LoadNodePayload`](super::deliver::LoadNodePayload) is not
//! discarded: it is reused as the `write` payload inside
//! [`GraphNode::Load`], so the existing preview/execute/reconcile write-back
//! path is the load node's execution backend.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::deliver::LoadNodePayload;
use super::extraction::DataSetRef;

/// A finalized task DAG: an explicit directed graph of typed nodes.
///
/// Stored in `task.dag`. The graph is valid when: every edge references
/// existing nodes, node ids are unique, and the edges form a DAG (no cycle).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskGraph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

impl TaskGraph {
    /// Validates structural soundness: unique node ids, edges reference real
    /// nodes, and the edge relation is acyclic (topological sort succeeds).
    /// Called once at finalization — not as a per-run runtime gate.
    pub fn validate(&self) -> Result<(), GraphValidationError> {
        use std::collections::{HashMap, HashSet};

        let mut ids: HashSet<String> = HashSet::new();
        for node in &self.nodes {
            if !ids.insert(node.node_id().to_string()) {
                return Err(GraphValidationError::DuplicateNodeId(node.node_id().to_string()));
            }
        }
        for edge in &self.edges {
            if !ids.contains(&edge.from_node) {
                return Err(GraphValidationError::UnknownNode(edge.from_node.clone()));
            }
            if !ids.contains(&edge.to_node) {
                return Err(GraphValidationError::UnknownNode(edge.to_node.clone()));
            }
        }

        // Topological sort (Kahn's algorithm) — a cycle leaves remaining nodes.
        let mut indegree: HashMap<&str, usize> = HashMap::new();
        for node in &self.nodes {
            indegree.insert(node.node_id(), 0);
        }
        for edge in &self.edges {
            *indegree.entry(edge.to_node.as_str()).or_insert(0) += 1;
        }
        let mut queue: Vec<&str> = indegree
            .iter()
            .filter(|(_, deg)| **deg == 0)
            .map(|(id, _)| *id)
            .collect();
        let mut visited = 0;
        while let Some(id) = queue.pop() {
            visited += 1;
            for edge in &self.edges {
                if edge.from_node == id {
                    let deg = indegree.get_mut(edge.to_node.as_str()).expect("edge target exists");
                    *deg -= 1;
                    if *deg == 0 {
                        queue.push(edge.to_node.as_str());
                    }
                }
            }
        }
        if visited != self.nodes.len() {
            return Err(GraphValidationError::Cycle);
        }
        Ok(())
    }
}

/// Structural validation failures for a [`TaskGraph`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum GraphValidationError {
    #[error("duplicate node id `{0}`")]
    DuplicateNodeId(String),
    #[error("edge references unknown node `{0}`")]
    UnknownNode(String),
    #[error("edge relation contains a cycle")]
    Cycle,
}

/// One directed edge: the `from` node's output feeds the `to` node's input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct GraphEdge {
    pub from_node: String,
    pub to_node: String,
}

/// One node in the task DAG. The `kind` tag and the node's config are sealed
/// together: an extract node cannot be constructed with a load config.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum GraphNode {
    /// Source node: pulls data out of a connector (or MCP) into a parquet
    /// dataset. Has no input port.
    Extract(ExtractNodeConfig),
    /// Middle node: transforms an upstream parquet dataset (python script /
    /// sql / logical expression) into a downstream dataset.
    Transform(TransformNodeConfig),
    /// Sink node: writes a processed dataset back to a customer system (or
    /// exports a report). Reuses the legacy [`LoadNodePayload`] write-back path.
    Load(LoadNodeConfig),
}

impl GraphNode {
    /// The node's unique id within the graph.
    pub fn node_id(&self) -> &str {
        match self {
            GraphNode::Extract(c) => &c.id,
            GraphNode::Transform(c) => &c.id,
            GraphNode::Load(c) => &c.id,
        }
    }
}

/// Config for an extract node (source).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExtractNodeConfig {
    pub id: String,
    /// Where the data comes from: a connector resource or an MCP extraction.
    pub source: ExtractSource,
    /// The dataset this node produces (bound after execution).
    pub output: OutputPort,
}

/// Where an extract node pulls data from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum ExtractSource {
    /// A connector resource pull (e.g. a SQL table, an API endpoint).
    Connector { connection_id: String, resource: String },
    /// Restore-from-snapshot: reuses an existing backup parquet blob as the
    /// extract's dataset without pulling from a live source.
    Backup { backup_id: String },
    /// An MCP-driven extraction.
    Mcp { server: String, tool: String },
}

/// Config for a transform node (middle).
///
/// A transform node converts one upstream dataset into a downstream dataset.
/// Two execution paths — both Agent-generated; performance wins pick the
/// primary:
/// * [`TransformSpec::Sql`] (primary): DuckDB SQL executed in-process via the
///   Rust FFI — reads its upstream parquet with `read_parquet(...)`, writes
///   its output parquet with `COPY TO ... (FORMAT PARQUET)`. Declarative,
///   vectorised, agent generates it with a single COPY statement.
/// * [`TransformSpec::PythonScript`] (fallback): a python script spawned as a
///   subprocess — used only when SQL cannot express the transform (custom
///   statistical logic, ML pipelines, external API calls). The script still
///   reads its input and writes its output parquet at paths the executor
///   supplies, so no path is ever hard-coded.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TransformNodeConfig {
    pub id: String,
    /// Which upstream node's output this transform consumes.
    pub input: InputPort,
    /// The transform's implementation — DuckDB SQL (primary) or Python script
    /// (fallback).
    pub transform: TransformSpec,
    /// The dataset this node produces (bound after execution).
    pub output: OutputPort,
}

/// How a transform node computes its output dataset.
///
/// The executor in S4 is responsible for:
/// * for [`TransformSpec::Sql`]: opening one transient DuckDB connection,
///   running the query, and ensuring the SQL ends with
///   `COPY ... TO <output-path> (FORMAT PARQUET)`
/// * for [`TransformSpec::PythonScript`]: spawning a python subprocess with
///   the script, environment variables pointing at the upstream parquet and
///   the expected output path, and waiting for it to exit successfully.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum TransformSpec {
    /// Primary path: DuckDB SQL with inline `read_parquet` + trailing
    /// `COPY TO ... (FORMAT PARQUET)`. Executed in-process via the Rust FFI.
    Sql { query: String },
    /// Fallback path: a python script generated by the agent for logic SQL
    /// cannot express (custom aggregations, UDFs, ML pipelines, external API
    /// calls). Read/write paths are supplied by the executor.
    PythonScript { script: String },
}

/// Config for a load node (sink).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoadNodeConfig {
    pub id: String,
    /// Which upstream node's output this load writes.
    pub input: InputPort,
    /// The write-back payload — reuses the existing preview/execute/reconcile
    /// path. Either a customer-system write or a report export.
    pub write: LoadNodePayload,
}

/// A named input port: which upstream node's output this node consumes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct InputPort {
    pub from_node: String,
}

/// A named output port: the dataset this node produces (bound after execution).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutputPort {
    pub name: String,
    /// The produced dataset; `None` until the node has executed at least once.
    pub dataset_ref: Option<DataSetRef>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_graph() -> TaskGraph {
        TaskGraph {
            nodes: vec![
                GraphNode::Extract(ExtractNodeConfig {
                    id: "extract-1".into(),
                    source: ExtractSource::Connector {
                        connection_id: "conn".into(),
                        resource: "public.customers".into(),
                    },
                    output: OutputPort { name: "main".into(), dataset_ref: None },
                }),
                GraphNode::Transform(TransformNodeConfig {
                    id: "transform-1".into(),
                    input: InputPort { from_node: "extract-1".into() },
                    transform: TransformSpec::Sql { query: "COPY (SELECT * FROM read_parquet('input.parquet') WHERE id IS NOT NULL) TO 'output.parquet' (FORMAT PARQUET)".into() },
                    output: OutputPort { name: "main".into(), dataset_ref: None },
                }),
            ],
            edges: vec![
                GraphEdge { from_node: "extract-1".into(), to_node: "transform-1".into() },
            ],
        }
    }

    #[test]
    fn validate_accepts_sound_graph() {
        sample_graph().validate().expect("sound graph validates");
    }

    #[test]
    fn validate_rejects_unknown_edge_node() {
        let mut g = sample_graph();
        g.edges[0].to_node = "missing".into();
        assert_eq!(
            g.validate(),
            Err(GraphValidationError::UnknownNode("missing".into()))
        );
    }

    #[test]
    fn validate_rejects_cycle() {
        let mut g = sample_graph();
        g.nodes.push(GraphNode::Transform(TransformNodeConfig {
            id: "transform-2".into(),
            input: InputPort { from_node: "transform-2".into() },
            transform: TransformSpec::PythonScript { script: String::from("pass") },
            output: OutputPort { name: "main".into(), dataset_ref: None },
        }));
        g.edges.push(GraphEdge {
            from_node: "transform-2".into(),
            to_node: "transform-2".into(),
        });
        assert_eq!(g.validate(), Err(GraphValidationError::Cycle));
    }

    #[test]
    fn node_id_accessor_reads_variant_field() {
        assert_eq!(sample_graph().nodes[0].node_id(), "extract-1");
    }
}
