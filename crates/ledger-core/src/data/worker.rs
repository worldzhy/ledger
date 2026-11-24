//! Wire contract between the control plane and the query worker (ADR-012).
//!
//! One request and one response per worker process in P1; both are JSON lines
//! on stdin/stdout. Paths are absolute and never leave the host report.

use serde::{Deserialize, Serialize};

use super::{DiffCounts, SchemaDelta};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "command")]
pub enum WorkerRequest {
    Diff(WorkerDiffRequest),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerDiffRequest {
    pub left_path: String,
    pub right_path: String,
    /// Normalized by the control plane; the worker re-validates.
    #[serde(default)]
    pub key_columns: Vec<String>,
    pub result_path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerDiffResponse {
    pub key_columns: Vec<String>,
    pub schema_delta: SchemaDelta,
    pub counts: DiffCounts,
    pub logical_hash: String,
    pub result_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerError {
    pub code: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum WorkerEnvelope {
    Succeeded(WorkerDiffResponse),
    Failed(WorkerError),
}
