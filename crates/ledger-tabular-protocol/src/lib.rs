//! Wire contract between the control plane and the query worker (ADR-012,
//! ADR-018).
//!
//! One request and one response per worker process in P1; both are JSON lines
//! on stdin/stdout. Paths are absolute and never leave the host report.
//!
//! The client and worker ship in the same application build. Before starting a
//! request, the client runs the worker's `--protocol-version` handshake so an
//! older or externally replaced binary cannot silently interpret the wire data.

use ledger_error_codes::ErrorCode;
use ledger_types::{ColumnSchema, DiffCounts, SchemaDelta};
use serde::{Deserialize, Serialize};

/// Wire protocol understood by the client and worker from the same build.
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "command")]
pub enum WorkerRequest {
    Diff(WorkerDiffRequest),
    Preview(WorkerPreviewRequest),
    Query(WorkerQueryRequest),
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
    pub output_hash: String,
    pub result_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerPreviewRequest {
    pub path: String,
    pub display: String,
    pub max_rows: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerQueryInput {
    pub alias: String,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerQueryRequest {
    pub sql: String,
    pub inputs: Vec<WorkerQueryInput>,
    pub result_path: String,
    #[serde(default = "default_query_max_rows")]
    pub max_rows: u64,
}

fn default_query_max_rows() -> u64 {
    10_000
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerQueryResponse {
    pub schema: Vec<ColumnSchema>,
    pub row_count: u64,
    pub bytes: u64,
    pub result_hash: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerError {
    pub code: ErrorCode,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "status")]
pub enum WorkerEnvelope<T = WorkerDiffResponse> {
    Succeeded(T),
    Failed(WorkerError),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_request_wire_format_is_stable() {
        let request = WorkerRequest::Diff(WorkerDiffRequest {
            left_path: String::from("/tmp/left.parquet"),
            right_path: String::from("/tmp/right.parquet"),
            key_columns: vec![String::from("id")],
            result_path: String::from("/tmp/result.parquet"),
        });
        assert_eq!(
            serde_json::to_value(request).expect("serialize"),
            serde_json::json!({
                "command": "diff",
                "leftPath": "/tmp/left.parquet",
                "rightPath": "/tmp/right.parquet",
                "keyColumns": ["id"],
                "resultPath": "/tmp/result.parquet"
            })
        );
    }

    #[test]
    fn query_max_rows_defaults_to_ten_thousand() {
        let request: WorkerQueryRequest = serde_json::from_value(serde_json::json!({
            "sql": "SELECT 1",
            "inputs": [],
            "resultPath": "/tmp/result.parquet"
        }))
        .expect("query request");
        assert_eq!(request.max_rows, 10_000);
    }

    #[test]
    fn diff_response_wire_format_is_stable() {
        let envelope = WorkerEnvelope::Succeeded(WorkerDiffResponse {
            key_columns: vec![String::from("id")],
            schema_delta: SchemaDelta::default(),
            counts: DiffCounts::default(),
            output_hash: String::from("logical"),
            result_hash: String::from("result"),
        });
        assert_eq!(
            serde_json::to_value(envelope).expect("serialize"),
            serde_json::json!({
                "status": "succeeded",
                "keyColumns": ["id"],
                "schemaDelta": { "leftOnly": [], "rightOnly": [] },
                "counts": { "added": 0, "removed": 0, "changed": 0, "unchanged": 0 },
                "outputHash": "logical",
                "resultHash": "result"
            })
        );
    }
}
