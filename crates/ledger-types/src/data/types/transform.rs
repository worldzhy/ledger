//! Project-defined transform run domain models (ADR-016).
//!
//! A [`TransformRecord`] is a sibling aggregate of [`crate::data::DiffRecord`],
//! not a subtype: it owns a named, hashed implementation, content-fixed inputs,
//! an optional review workflow (`ReviewStatus` / `ReviewCounts`), and a
//! semantic hash that pins the result for replay.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use ledger_error_codes::ErrorCode;

use super::extraction::DatasetRef;
use super::logical::ColumnSchema;
use super::refs::{Initiator, RecordRef};

/// Result column carrying the per-row review state (ADR-016 decision four).
pub const REVIEW_STATUS_COLUMN: &str = "_review_status";

/// Result column carrying the stable per-row identity that review actions
/// reference. Reviewable transforms must write it into their result (ADR-016
/// decision four: row order is not a reference).
pub const REVIEW_ROW_ID_COLUMN: &str = "_row_id";

/// Lifecycle state of one project-defined transform run.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum TransformStatus {
    Succeeded,
    Failed,
}

/// Per-row review state written to [`REVIEW_STATUS_COLUMN`] (ADR-016 decision four).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "snake_case")]
pub enum ReviewStatus {
    Pending,
    Accepted,
    Rejected,
    Deferred,
}

impl ReviewStatus {
    /// Value written into the reserved result column.
    pub fn label(self) -> &'static str {
        match self {
            ReviewStatus::Pending => "pending",
            ReviewStatus::Accepted => "accepted",
            ReviewStatus::Rejected => "rejected",
            ReviewStatus::Deferred => "deferred",
        }
    }
}

/// Row counts by review state; present only when the transform requires review.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub struct ReviewCounts {
    pub pending: u64,
    pub accepted: u64,
    pub rejected: u64,
    pub deferred: u64,
}

/// One appended line of `reviews.jsonl`: an immutable audit entry for a
/// row-level review action on one transform result (ADR-016 decision four).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ReviewEntry {
    /// Result file the row belongs to, relative to the transform directory.
    pub result_ref: String,
    pub row_id: String,
    pub action: ReviewStatus,
    pub actor: String,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// One content-fixed input of a transform run. Broader than [`DatasetRef`]: a
/// transform can also consume a prior transform result (ADR-016 decision six).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum TransformInput {
    /// A tabular artifact referenced through the shared [`DatasetRef`] contract.
    Table { table: DatasetRef },
    /// A prior successful transform, fixed by the semantic hash it published.
    TransformResult {
        transform_id: String,
        semantic_hash: String,
    },
}

/// Authority record of one project-defined transform run (ledger.db `task_run`
/// row). A sibling aggregate of `DiffRecord`, not a subtype (ADR-014, ADR-016
/// decision one).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TransformRecord {
    pub transform_id: String,
    /// Transform node id inside the DAG; the name its result is listed under.
    pub name: String,
    /// Hash of the transform implementation (SQL or Python body).
    pub script_hash: String,
    /// Whether result rows require human review (ADR-016 decision three).
    pub requires_review: bool,
    /// Content-fixed inputs in declaration order.
    pub inputs: Vec<TransformInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Vec<ColumnSchema>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_count: Option<u64>,
    /// Relative path of `result.parquet`; success only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_hash: Option<String>,
    /// Semantic hash over the implementation, inputs and parameters; `None` on
    /// failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_hash: Option<String>,
    /// Relative path of `evidence.parquet`; success only (ADR-016 decision six).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_ref: Option<String>,
    /// Present only when `requires_review` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_counts: Option<ReviewCounts>,
    pub status: TransformStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<ErrorCode>,
    pub initiated_by: Initiator,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of: Option<RecordRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub started_at: String,
    pub finished_at: String,
}

/// One transform attempt as the workbench sees it: the persisted record plus the
/// human-readable failure detail that manifests do not store.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TransformAttempt {
    pub record: TransformRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}
