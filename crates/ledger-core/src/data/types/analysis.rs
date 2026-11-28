//! Project-defined analysis run domain models (ADR-016).
//!
//! An [`AnalysisRecord`] is a sibling aggregate of [`crate::data::DiffRecord`],
//! not a subtype: it owns a named versioned flow, content-fixed inputs, an
//! optional review workflow (`ReviewStatus` / `ReviewCounts`), and a semantic
//! hash that pins the result for replay.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use ledger_error_codes::ErrorCode;

use super::extraction::TableRef;
use super::logical::ColumnSchema;
use super::refs::{Initiator, RecordRef};

/// Result column carrying the per-row review state (ADR-016 decision four).
pub const REVIEW_STATUS_COLUMN: &str = "_review_status";

/// Result column carrying the stable per-row identity that review actions
/// reference. Reviewable flows must write it into their result (ADR-016
/// decision four: row order is not a reference).
pub const REVIEW_ROW_ID_COLUMN: &str = "_row_id";

/// Lifecycle state of one project-defined analysis run.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum AnalysisStatus {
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

/// Row counts by review state; present only when the flow requires review.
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
/// row-level review action on one analysis result (ADR-016 decision four).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ReviewEntry {
    /// Result file the row belongs to, relative to the analysis directory.
    pub result_ref: String,
    pub row_id: String,
    pub action: ReviewStatus,
    pub actor: String,
    pub at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The named, versioned flow that produced an analysis result (ADR-016 decision two).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisFlowRef {
    pub name: String,
    /// Hash of the flow implementation (script or command body).
    pub script_hash: String,
    /// Hash of the normalized run parameters.
    pub param_hash: String,
    /// Whether result rows require human review (ADR-016 decision three).
    pub requires_review: bool,
}

/// One content-fixed input of an analysis run. Broader than [`TableRef`]: an
/// analysis can also consume a prior analysis result (ADR-016 decision six).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum AnalysisInput {
    /// A tabular artifact referenced through the shared [`TableRef`] contract.
    Table { table: TableRef },
    /// A prior successful analysis, fixed by the semantic hash it published.
    AnalysisResult {
        analysis_id: String,
        semantic_hash: String,
    },
}

/// Authority record of one project-defined analysis run (`manifest.json` under
/// `.ledger/analyses`). A sibling aggregate of `DiffRecord`, not a subtype
/// (ADR-014, ADR-016 decision one).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisRecord {
    pub analysis_id: String,
    pub flow: AnalysisFlowRef,
    /// Content-fixed inputs in declaration order.
    pub inputs: Vec<AnalysisInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Vec<ColumnSchema>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_count: Option<u64>,
    /// Relative path of `result.parquet`; success only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_hash: Option<String>,
    /// Semantic hash over the flow version, inputs and parameters; `None` on failure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub semantic_hash: Option<String>,
    /// Relative path of `evidence.parquet`; success only (ADR-016 decision six).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence_ref: Option<String>,
    /// Present only when `flow.requires_review` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub review_counts: Option<ReviewCounts>,
    pub status: AnalysisStatus,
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

/// One analysis attempt as the workbench sees it: the persisted record plus the
/// human-readable failure detail that manifests do not store.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisAttempt {
    pub record: AnalysisRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}
