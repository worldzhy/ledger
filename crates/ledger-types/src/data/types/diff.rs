//! Record-level diff domain models (ADR-013).
//!
//! A [`DiffRecord`] is the authority manifest of one left-vs-right row diff;
//! [`ChangeKind`] tags each row of the result so the workbench can render
//! added / removed / changed-before / changed-after rows.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use ledger_error_codes::ErrorCode;

use super::extraction::DatasetRef;
use super::logical::LogicalType;
use super::refs::{Initiator, RecordRef};

/// Result column added by a record-level diff (ADR-013 decision five).
pub const CHANGE_TYPE_COLUMN: &str = "_change_type";

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum DiffStatus {
    Succeeded,
    Failed,
}

/// One side-only column of a diff (ADR-013 decision five).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct SchemaDeltaEntry {
    pub name: String,
    pub logical_type: LogicalType,
}

/// Columns that exist on one side only, sorted by name.
#[derive(
    Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub struct SchemaDelta {
    #[serde(default)]
    pub left_only: Vec<SchemaDeltaEntry>,
    #[serde(default)]
    pub right_only: Vec<SchemaDeltaEntry>,
}

impl SchemaDelta {
    pub fn is_empty(&self) -> bool {
        self.left_only.is_empty() && self.right_only.is_empty()
    }
}

/// Row and key counts of a diff. `changed` and `unchanged` count keys; the
/// other two count rows (ADR-013 decision five).
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub struct DiffCounts {
    pub added: u64,
    pub removed: u64,
    pub changed: u64,
    pub unchanged: u64,
}

/// Record of one record-level diff (ledger.db `diff_run` row).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DiffRecord {
    pub diff_id: String,
    pub left: DatasetRef,
    pub right: DatasetRef,
    /// Present once the inputs parsed; empty means set comparison.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_columns: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema_delta: Option<SchemaDelta>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub counts: Option<DiffCounts>,
    /// Relative path of `result.parquet`; success only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_hash: Option<String>,
    pub status: DiffStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<ErrorCode>,
    pub initiated_by: Initiator,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of: Option<RecordRef>,
    pub started_at: String,
    pub finished_at: String,
}

/// One diff attempt as the workbench sees it: the persisted record plus the
/// human-readable failure detail that manifests do not store.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DiffAttempt {
    pub record: DiffRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// `_change_type` values written to the diff result (ADR-013 decision five).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "snake_case")]
pub enum ChangeKind {
    Added,
    Removed,
    ChangedBefore,
    ChangedAfter,
}

impl ChangeKind {
    /// Single-byte code used in the canonical row stream.
    pub fn code(self) -> u8 {
        match self {
            ChangeKind::Added => 1,
            ChangeKind::Removed => 2,
            ChangeKind::ChangedBefore => 3,
            ChangeKind::ChangedAfter => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ChangeKind::Added => "added",
            ChangeKind::Removed => "removed",
            ChangeKind::ChangedBefore => "changed_before",
            ChangeKind::ChangedAfter => "changed_after",
        }
    }

    /// Fixed ordering of rows that share a key.
    pub fn order(self) -> u8 {
        self.code()
    }
}
