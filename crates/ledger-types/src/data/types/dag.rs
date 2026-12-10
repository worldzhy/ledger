//! Task DAG graph schema (ADR-028 batch-2, decision A1 + B1 + C2).
//!
//! A finalized task is an explicit directed graph of typed nodes. Stored in
//! `task.dag` as a JSON [`TaskGraph`]. Candidate DAGs explored in-session stay
//! in memory only; exactly one finalized graph is persisted per task.
//!
//! Illegal states are unrepresentable: each node is a `#[serde(tag = "kind")]`
//! tagged union, so an extract node can never carry a load config.
//!
//! Three node kinds, each with exactly the fields it needs:
//! * Extract — pulls data from an external connector, MCP tool, or workspace
//!   file. Has no input port (it is a graph source). Fields: `connector:
//!   ConnectorSource`, `output`.
//! * Transform — converts upstream and previously materialized datasets into a
//!   downstream dataset. `inputs` declares content-fixed inputs in binding
//!   order; incoming edges bind their upstream node outputs at execution time.
//!   Fields: `inputs`, `transform: TransformSpec`, `output`.
//! * Load — writes a dataset back to a target system. Input is either upstream
//!   or direct. The delivery plan carries everything the executor needs
//!   (connection, table, strategy, column map) — there is no separate payload
//!   wrapper. Fields: `input`, `delivery: DeliverPlan`.
//!
//! An InputPort can be `Upstream` (the node consumes another node's output,
//! and an edge must link them) or `Dataset` (the node reads a known dataset
//! directly and has no incoming edge). This lets restore flows produce a
//! single-node Load DAG without a no-op extract relay.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::deliver::DeliverPlan;
use super::extraction::DatasetRef;
use super::transform::TransformInput;

/// A finalized task DAG: an explicit directed graph of typed nodes.
///
/// Stored in `task.dag`. The graph is valid when: every edge references
/// existing nodes, node ids are unique, the edges form a DAG (no cycle), and
/// every input declaration is consistent with the edge set (see
/// [`TaskGraph::validate`]).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TaskGraph {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

impl TaskGraph {
    /// Validates structural soundness: unique node ids, edges reference real
    /// nodes, the edge relation is acyclic (topological sort succeeds), and
    /// every input declaration is consistent with the edge set. Load nodes
    /// retain one [`InputPort`]. Transform inputs bind positionally to incoming
    /// edges, followed by any direct dataset inputs; an empty declaration means
    /// that every input comes from an incoming edge and is bound at execution.
    ///
    /// Called once at finalization — not as a per-run runtime gate.
    pub fn validate(&self) -> Result<(), GraphValidationError> {
        use std::collections::{HashMap, HashSet};

        let mut ids: HashSet<String> = HashSet::new();
        for node in &self.nodes {
            if !ids.insert(node.node_id().to_string()) {
                return Err(GraphValidationError::DuplicateNodeId(
                    node.node_id().to_string(),
                ));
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

        // Index edges by to_node for InputPort consistency checks.
        let mut incoming: HashMap<&str, Vec<&str>> = HashMap::new();
        for node in &self.nodes {
            incoming.entry(node.node_id()).or_default();
        }
        for edge in &self.edges {
            incoming
                .entry(edge.to_node.as_str())
                .or_default()
                .push(edge.from_node.as_str());
        }

        fn check_input_port(
            node_id: &str,
            input: &InputPort,
            incoming: &HashMap<&str, Vec<&str>>,
        ) -> Result<(), GraphValidationError> {
            let in_edges = incoming.get(node_id).cloned().unwrap_or_default();
            match input {
                InputPort::Upstream { from_node } => {
                    if !in_edges.contains(&from_node.as_str()) {
                        return Err(GraphValidationError::MissingIncomingEdge {
                            node: node_id.to_string(),
                            expected_from: from_node.clone(),
                        });
                    }
                    if in_edges.len() > 1 {
                        return Err(GraphValidationError::TooManyIncomingEdges {
                            node: node_id.to_string(),
                            expected_from: from_node.clone(),
                        });
                    }
                }
                InputPort::Dataset { .. } => {
                    if !in_edges.is_empty() {
                        return Err(GraphValidationError::UnexpectedIncomingEdge {
                            node: node_id.to_string(),
                        });
                    }
                }
            }
            Ok(())
        }

        fn check_transform_inputs(
            graph: &TaskGraph,
            config: &TransformNodeConfig,
            incoming: &HashMap<&str, Vec<&str>>,
        ) -> Result<(), GraphValidationError> {
            let in_edges = incoming
                .get(config.id.as_str())
                .cloned()
                .unwrap_or_default();
            if !config.inputs.is_empty() && config.inputs.len() < in_edges.len() {
                return Err(GraphValidationError::MissingTransformInputs {
                    node: config.id.clone(),
                    expected: in_edges.len(),
                    declared: config.inputs.len(),
                });
            }
            for (index, from_node) in in_edges.iter().enumerate() {
                let upstream = graph
                    .nodes
                    .iter()
                    .find(|node| node.node_id() == *from_node)
                    .expect("edge endpoints were checked above");
                let output = match upstream {
                    GraphNode::Extract(c) => &c.output,
                    GraphNode::Transform(c) => &c.output,
                    GraphNode::Load(_) => {
                        return Err(GraphValidationError::InvalidTransformUpstream {
                            node: config.id.clone(),
                            from_node: (*from_node).to_string(),
                        });
                    }
                };
                if let (Some(declared), Some(bound)) =
                    (config.inputs.get(index), output.dataset_ref.as_ref())
                {
                    if &declared.table != bound {
                        return Err(GraphValidationError::TransformInputMismatch {
                            node: config.id.clone(),
                            from_node: (*from_node).to_string(),
                        });
                    }
                }
            }
            if config
                .inputs
                .iter()
                .skip(in_edges.len())
                .any(|input| matches!(input.table, DatasetRef::ProjectFile { .. }))
            {
                return Err(GraphValidationError::DirectProjectFileInput(
                    config.id.clone(),
                ));
            }
            Ok(())
        }

        for node in &self.nodes {
            match node {
                GraphNode::Extract(_) => {} // no input port, nothing to check
                GraphNode::Transform(c) => {
                    check_transform_inputs(self, c, &incoming)?;
                }
                GraphNode::Load(c) => {
                    check_input_port(node.node_id(), &c.input, &incoming)?;
                }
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
                    let deg = indegree
                        .get_mut(edge.to_node.as_str())
                        .expect("edge target exists");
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
    #[error(
        "node `{node}` declares Upstream input from `{expected_from}` but no incoming edge matches"
    )]
    MissingIncomingEdge { node: String, expected_from: String },
    #[error("node `{node}` declares Dataset input but has incoming edges")]
    UnexpectedIncomingEdge { node: String },
    #[error("node `{node}` declares Upstream input from `{expected_from}` but has multiple incoming edges")]
    TooManyIncomingEdges { node: String, expected_from: String },
    #[error(
        "transform node `{node}` has {expected} incoming edges but only {declared} declared inputs"
    )]
    MissingTransformInputs {
        node: String,
        expected: usize,
        declared: usize,
    },
    #[error("transform node `{node}` input for upstream `{from_node}` does not match that node's declared output")]
    TransformInputMismatch { node: String, from_node: String },
    #[error("transform node `{node}` cannot consume load node `{from_node}`")]
    InvalidTransformUpstream { node: String, from_node: String },
    #[error("transform node `{0}` cannot directly consume a workspace file; use an Extract node")]
    DirectProjectFileInput(String),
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
    /// Sink node: delivers a processed dataset back to a target system.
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

/// Config for an extract node (graph source).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExtractNodeConfig {
    pub id: String,
    /// How to pull the data: a connector resource or an MCP tool.
    pub connector: ConnectorSource,
    /// The dataset this node produces (bound after execution).
    pub output: OutputPort,
}

/// How an extract node pulls data from outside the graph.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum ConnectorSource {
    /// A connector resource pull (e.g. a SQL table, an API endpoint).
    Connector {
        connection_id: String,
        resource: String,
    },
    /// An MCP data-tool pull (ADR-020 decision three).
    ///
    /// The connection owns the server URL and credential; `tool` names the
    /// data tool and `arguments` is the JSON body the tool is called with —
    /// for Snowflake's SQL execution tool that is `{"sql": "SELECT ..."}`.
    /// An MCP data tool defines its own result shape, so the node carries no
    /// columns: the executor reads them off the returned rows.
    Mcp {
        connection_id: String,
        tool: String,
        #[serde(default = "no_arguments", skip_serializing_if = "is_empty_object")]
        #[ts(type = "Record<string, unknown>")]
        arguments: serde_json::Value,
    },
    /// A content-fixed imported file. Local files enter a graph only through
    /// this Extract source; transforms consume the resulting dataset.
    ImportedFile {
        imported_file_id: String,
        sha256: String,
    },
}

/// Default for an omitted argument object.
///
/// `serde_json::Value`'s own default is `Null`, but a tool call always takes an
/// object, so an omitted field must read back as `{}`.
fn no_arguments() -> serde_json::Value {
    serde_json::Value::Object(serde_json::Map::new())
}

/// Omits an empty argument object from the stored DAG.
fn is_empty_object(value: &serde_json::Value) -> bool {
    value.as_object().is_some_and(|object| object.is_empty())
}

/// Config for a transform node (middle).
///
/// A transform node converts upstream and previously materialized datasets
/// into a downstream dataset. Incoming edges bind in declaration order to the
/// first `inputs` entries; an empty `inputs` list defers every binding to the
/// incoming edges. Additional entries are direct dataset references. Workspace
/// files must arrive through Extract nodes rather than direct entries.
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
    /// Content-fixed inputs in binding order. Upstream entries are rebound to
    /// the executing nodes' actual outputs; direct entries remain unchanged.
    pub inputs: Vec<TransformInput>,
    /// The transform's implementation — DuckDB SQL (primary) or Python script
    /// (fallback).
    pub transform: TransformSpec,
    /// Whether the produced rows need human review before a downstream Load
    /// may deliver them (ADR-038 decision three). Defaults to false.
    #[serde(default)]
    pub requires_review: bool,
    /// Columns a reviewer may modify through Resolve (ADR-040 decision six).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reviewable_columns: Vec<String>,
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
#[serde(
    tag = "mode",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum TransformSpec {
    /// Primary path: DuckDB SQL with inline `read_parquet` + trailing
    /// `COPY TO ... (FORMAT PARQUET)`. Executed in-process via the Rust FFI.
    Sql { query: String },
    /// Fallback path: an immutable Python script stored by content hash.
    /// Read/write paths are supplied by the executor.
    PythonScript { script_hash: String },
}

/// Config for a load node (graph sink).
///
/// The delivery plan ([`DeliverPlan`]) carries everything the write-back
/// backend needs: target connection, target table, merge strategy, and column
/// mapping. No wrapper payload is needed — the plan is the spec.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct LoadNodeConfig {
    pub id: String,
    /// Where this node's input dataset comes from: an upstream graph node, or
    /// a directly referenced dataset (e.g. a backup snapshot for restore).
    pub input: InputPort,
    /// How to deliver the dataset: target connection, table, merge strategy,
    /// column mapping.
    pub delivery: DeliverPlan,
}

/// Where a non-extract node's input dataset comes from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum InputPort {
    /// Consumes the output of another node in this graph. A directed edge
    /// from `from_node` must exist.
    Upstream { from_node: String },
    /// Reads a known dataset directly (e.g. a restore flow's backup snapshot,
    /// or a previously-frozen extraction batch). No incoming edge.
    Dataset { dataset: DatasetRef },
}

/// A named output port: the dataset this node produces (bound after execution).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct OutputPort {
    pub name: String,
    /// The produced dataset; `None` until the node has executed at least once.
    pub dataset_ref: Option<DatasetRef>,
}

/// DAG execution mode — whether the executor runs every node in one pass or
/// pauses at each boundary so the user can inspect intermediate results.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum ExecutionMode {
    /// Run every node without stopping; the `dag_state` row will only appear
    /// after a failure or at completion.
    Full,
    /// Run one node, persist its output and this state, then stop. The
    /// caller (Tauri) polls the row between steps.
    Stepwise,
}

/// One node's stored dataset, so a resumed run can rebuild its runtime registry
/// without re-executing the node (ADR-038 decision one).
///
/// A node output is addressed by [`DatasetRef`], never by a raw path: extract
/// nodes produce an `ExtractionBatch`, transform nodes a `TransformResult`, and
/// the catalog resolves either to a verified parquet file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct NodeOutput {
    pub node_id: String,
    /// The dataset this node produced; the catalog owns its file address.
    pub dataset: DatasetRef,
}

/// The runtime state persisted in `task_run.dag_state` while a DAG executes.
///
/// Immutable from the outside — only the executor writes it before each node
/// and after each node finishes (and before pausing in stepwise mode).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct DagState {
    /// Full or stepwise — mirrors the mode the run was started with.
    pub mode: ExecutionMode,
    /// Node ids that have executed successfully (in topological order).
    pub completed_nodes: Vec<String>,
    /// The node the executor is currently running, or `None` if the graph
    /// has finished (success or failure).
    pub current_node: Option<String>,
    /// If `Some`, the executor stopped before running this node — because it
    /// was a stepwise boundary, or because a downstream node's inputs were
    /// unavailable, etc.
    pub paused_reason: Option<String>,
    /// Node ids whose execution failed and whose downstream was blocked as a
    /// result. `None` (JSON `null`) while the graph still has no failure.
    pub failed_nodes: Vec<String>,
    /// Outputs of the nodes that have run so far. Defaulted on deserialize so
    /// rows written before this field existed still decode.
    #[serde(default)]
    pub node_outputs: Vec<NodeOutput>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::types::deliver::WriteStrategy;

    fn sample_graph() -> TaskGraph {
        TaskGraph {
            nodes: vec![
                GraphNode::Extract(ExtractNodeConfig {
                    id: "extract-1".into(),
                    connector: ConnectorSource::Connector {
                        connection_id: "conn".into(),
                        resource: "public.customers".into(),
                    },
                    output: OutputPort { name: "main".into(), dataset_ref: None },
                }),
                GraphNode::Transform(TransformNodeConfig {
                    id: "transform-1".into(),
                    inputs: Vec::new(),
                    transform: TransformSpec::Sql { query: "COPY (SELECT * FROM read_parquet('input.parquet') WHERE id IS NOT NULL) TO 'output.parquet' (FORMAT PARQUET)".into() },
                    requires_review: false,
                    reviewable_columns: Vec::new(),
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

    /// An omitted argument object must read back as `{}`: a tool call takes an
    /// object, and `Value::default()` would hand it `null`.
    #[test]
    fn an_omitted_mcp_argument_object_round_trips_as_empty() {
        let json = serde_json::json!({
            "kind": "mcp",
            "connectionId": "snow",
            "tool": "sql_exec_tool"
        });
        let source: ConnectorSource =
            serde_json::from_value(json).expect("decode an MCP source without arguments");
        let ConnectorSource::Mcp { arguments, .. } = &source else {
            panic!("expected an MCP source");
        };
        assert_eq!(arguments, &serde_json::json!({}));

        let stored = serde_json::to_value(&source).expect("encode");
        assert!(
            stored.get("arguments").is_none(),
            "an empty argument object stays out of the stored DAG"
        );
    }

    #[test]
    fn tagged_node_fields_round_trip_in_camel_case() {
        let connector = serde_json::json!({
            "kind": "importedFile",
            "importedFileId": "import-1",
            "sha256": "abc"
        });
        let decoded: ConnectorSource =
            serde_json::from_value(connector.clone()).expect("decode imported file");
        assert_eq!(serde_json::to_value(decoded).expect("encode"), connector);

        let transform = serde_json::json!({
            "mode": "pythonScript",
            "scriptHash": "abc"
        });
        let decoded: TransformSpec =
            serde_json::from_value(transform.clone()).expect("decode Python transform");
        assert_eq!(serde_json::to_value(decoded).expect("encode"), transform);

        let input = serde_json::json!({
            "kind": "upstream",
            "fromNode": "transform-1"
        });
        let decoded: InputPort =
            serde_json::from_value(input.clone()).expect("decode upstream input");
        assert_eq!(serde_json::to_value(decoded).expect("encode"), input);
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
            inputs: Vec::new(),
            transform: TransformSpec::PythonScript {
                script_hash: String::from("pass"),
            },
            requires_review: false,
            reviewable_columns: Vec::new(),
            output: OutputPort {
                name: "main".into(),
                dataset_ref: None,
            },
        }));
        g.edges.push(GraphEdge {
            from_node: "transform-2".into(),
            to_node: "transform-2".into(),
        });
        assert_eq!(g.validate(), Err(GraphValidationError::Cycle));
    }

    #[test]
    fn validate_rejects_direct_workspace_file_transform_input() {
        let mut g = sample_graph();
        g.nodes[1] = GraphNode::Transform(TransformNodeConfig {
            id: "transform-1".into(),
            inputs: vec![TransformInput {
                table: DatasetRef::ProjectFile {
                    path: "input.csv".into(),
                    sha256: "hash".into(),
                },
                alias: None,
            }],
            transform: TransformSpec::Sql {
                query: "SELECT 1".into(),
            },
            requires_review: false,
            reviewable_columns: Vec::new(),
            output: OutputPort {
                name: "main".into(),
                dataset_ref: None,
            },
        });
        g.edges.clear();
        assert_eq!(
            g.validate(),
            Err(GraphValidationError::DirectProjectFileInput(
                "transform-1".into()
            ))
        );
    }

    #[test]
    fn validate_rejects_transform_input_that_disagrees_with_upstream_output() {
        let mut g = sample_graph();
        let upstream = DatasetRef::ExtractionBatch {
            connection_id: "conn".into(),
            resource: "public.customers".into(),
            extraction_id: "ext-1".into(),
        };
        if let GraphNode::Extract(config) = &mut g.nodes[0] {
            config.output.dataset_ref = Some(upstream);
        }
        g.nodes[1] = GraphNode::Transform(TransformNodeConfig {
            id: "transform-1".into(),
            inputs: vec![TransformInput {
                table: DatasetRef::ExtractionBatch {
                    connection_id: "conn".into(),
                    resource: "public.customers".into(),
                    extraction_id: "other".into(),
                },
                alias: None,
            }],
            transform: TransformSpec::Sql {
                query: "SELECT 1".into(),
            },
            requires_review: false,
            reviewable_columns: Vec::new(),
            output: OutputPort {
                name: "main".into(),
                dataset_ref: None,
            },
        });
        assert!(matches!(
            g.validate(),
            Err(GraphValidationError::TransformInputMismatch { .. })
        ));
    }

    #[test]
    fn validate_accepts_single_node_dataset_input() {
        let g = TaskGraph {
            nodes: vec![GraphNode::Load(LoadNodeConfig {
                id: "load-1".into(),
                input: InputPort::Dataset {
                    dataset: DatasetRef::Backup {
                        backup_id: "bak-1".into(),
                        sha256: "deadbeef".into(),
                    },
                },
                delivery: DeliverPlan {
                    connection_id: "conn-target".into(),
                    target_table: "public.customers".into(),
                    strategy: WriteStrategy::UpsertAndDeleteNotListed,
                    match_keys: vec![],
                    column_map: vec![],
                },
            })],
            edges: vec![],
        };
        g.validate().expect("single-node restore graph validates");
    }

    #[test]
    fn node_id_accessor_reads_variant_field() {
        assert_eq!(sample_graph().nodes[0].node_id(), "extract-1");
    }

    /// Rows written before `node_outputs` existed must still decode — the
    /// field is defaulted, not required.
    #[test]
    fn dag_state_decodes_without_node_outputs() {
        let legacy = serde_json::json!({
            "mode": "full",
            "completedNodes": ["extract-1"],
            "currentNode": null,
            "pausedReason": null,
            "failedNodes": [],
        });
        let state: DagState = serde_json::from_value(legacy).expect("legacy dag_state decodes");
        assert!(state.node_outputs.is_empty());
    }
}
