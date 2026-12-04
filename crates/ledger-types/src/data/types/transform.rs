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

/// Display name recorded for an ad-hoc transform, which has no DAG node id.
pub const ADHOC_TRANSFORM_NAME: &str = "adhoc";

/// How a transform run came to exist: a one-off SQL pass the agent or the user
/// issued, or a node declared in a task DAG. Both persist the same authority
/// record so downstream stages treat them identically.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum TransformKind {
    /// One-off SQL over named inputs; `max_rows` caps the result.
    Adhoc,
    /// A node of a finalized task DAG, executed for one task run.
    Declared,
}

impl TransformKind {
    /// Value stored in `transform_run.kind`.
    pub fn as_str(self) -> &'static str {
        match self {
            TransformKind::Adhoc => "adhoc",
            TransformKind::Declared => "declared",
        }
    }

    /// Decodes the stored column value.
    pub fn from_stored(value: &str) -> Self {
        match value {
            "declared" => TransformKind::Declared,
            _ => TransformKind::Adhoc,
        }
    }
}

/// Lifecycle state of one project-defined transform run.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum TransformStatus {
    Succeeded,
    Failed,
}

impl TransformStatus {
    /// Value stored in `transform_run.status`.
    pub fn as_str(self) -> &'static str {
        match self {
            TransformStatus::Succeeded => "succeeded",
            TransformStatus::Failed => "failed",
        }
    }

    /// Decodes the stored column value.
    pub fn from_stored(value: &str) -> Self {
        match value {
            "failed" => TransformStatus::Failed,
            _ => TransformStatus::Succeeded,
        }
    }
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
    /// `alias` names it in the SQL of an ad-hoc transform; a declared node
    /// binds its single input positionally instead.
    Table {
        table: DatasetRef,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    /// A prior successful transform, fixed by the semantic hash it published.
    TransformResult {
        transform_id: String,
        semantic_hash: String,
    },
}

/// Authority record of one transform run (ledger.db `transform_run` row). A
/// sibling aggregate of `DiffRecord`, not a subtype (ADR-014, ADR-016
/// decision one).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct TransformRecord {
    pub transform_id: String,
    pub kind: TransformKind,
    /// DAG node id; declared transforms only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<String>,
    /// Task run that executed the node; declared transforms only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_run_id: Option<String>,
    /// Display name: the DAG node id for a declared transform, `adhoc` for a
    /// one-off SQL pass.
    pub name: String,
    /// Implementation source: the SQL or Python body that produced the result.
    pub implementation: String,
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
    /// Size of `result.parquet` in bytes; success only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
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
    /// Row cap of an ad-hoc transform; declared transforms are uncapped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_rows: Option<u64>,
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
