//! Read-only provenance graph derived from observed tool calls and runs
//! (ADR-005). Nothing here is declared before execution or inferred: nodes are
//! steps that actually happened, edges are data flow the records can prove.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What one node of the trace graph represents.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    TS,
    JsonSchema,
    specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum TraceNodeKind {
    /// One recorded host-side tool call.
    ToolCall,
    /// One recorded container run.
    Run,
    /// One workspace file touched by a call or changed by a run.
    Artifact,
    /// One recorded transform result produced by a project-defined flow
    /// (ADR-016).
    Transform,
}

/// What kind of observed data flow one edge represents.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    TS,
    JsonSchema,
    specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum TraceEdgeKind {
    /// A workspace file was read into a tool call.
    Consumed,
    /// A tool call wrote a workspace file.
    Produced,
    /// A tool call started a container run.
    Triggered,
    /// A run changed an existing workspace file.
    Changed,
}

/// One observed step or file in the graph.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TraceNode {
    /// Stable identifier, unique inside one graph.
    pub id: String,
    pub kind: TraceNodeKind,
    /// Short human readable title, e.g. a tool name or a file path.
    pub label: String,
    /// Secondary detail such as the target or the exit code.
    pub detail: String,
}

/// One observed data flow between two nodes.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TraceEdge {
    /// Node identifier the flow starts from.
    pub from: String,
    /// Node identifier the flow ends at.
    pub to: String,
    pub kind: TraceEdgeKind,
    /// What was observed, e.g. `read imported-file <id>@<hash>`.
    pub detail: String,
}

/// Read-only graph of recorded calls, runs and the files they touched.
#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TraceGraph {
    pub nodes: Vec<TraceNode>,
    pub edges: Vec<TraceEdge>,
}
