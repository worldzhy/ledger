//! Write-back strategy, plan, preview and pending-record types (ADR-019).
//!
//! The 8-value [`BatchStrategy`] enum is the single field that selects the
//! concrete SQL in the connector host; composite variants (`...AndDeleteNotListed`)
//! reuse the same base functions internally.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::extraction::TableRef;

/// Strategy that interprets one processed batch against the target table
/// (ADR-019, extended beyond the original Update/Insert two-variant design).
///
/// Each variant tells the connector host what the batch *means*; the host
/// derives the concrete SQL (INSERT / UPDATE / DELETE / upsert) from it.
/// Composite variants (`...AndDeleteNotListed`) upsert batch rows and delete
/// target rows not listed in the batch — the target becomes the batch.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum BatchStrategy {
    /// Only insert the batch rows into the target; existing rows untouched.
    InsertListed,
    /// Insert the batch rows, then delete target rows not listed in the batch.
    InsertAndDeleteNotListed,
    /// Only update target rows matched by the batch; unmatched rows untouched.
    UpdateListed,
    /// Update matched rows, then delete target rows not listed in the batch.
    UpdateAndDeleteNotListed,
    /// Batch rows: update if the match key exists, insert if it does not.
    UpsertListed,
    /// The batch is the target's final state — upsert batch rows and delete
    /// every target row not listed in the batch.
    UpsertAndDeleteNotListed,
    /// Delete target rows matched by the batch's match keys; others untouched.
    DeleteListed,
    /// Delete every row in the target table (the batch is not read for values).
    DeleteAll,
}

/// The kind of one connector pass (ADR-019 decision three).
///
/// Write access is a property of the **run kind**, not of the stored
/// connection: connections carry no read/write capability (the same
/// connection can be pulled by one agent and written back by another). The
/// control plane stamps a pass `WriteBack` only when the task actually
/// carries a write-back plan; the connector host fail-closeds any pass that
/// arrives as `Analysis`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum RunKind {
    /// A normal read-only analysis pass; the host must never open a writable
    /// connection. This is the default so a request that forgets the stamp
    /// fails closed instead of silently gaining write access.
    #[default]
    Analysis,
    /// A genuine write-back pass; the host may open a writable connection for
    /// this one pass.
    WriteBack,
}

/// Mapping of one processed column onto the target table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct WriteBackColumnMap {
    /// Source column in the processed Parquet batch.
    pub source: String,
    /// Target column in the destination table.
    pub target: String,
}

/// Dialect-independent logical plan for writing processed results back to a
/// production connection (ADR-019 decision one).
///
/// The plan carries no credentials: execution uses the connection resolved by
/// `connection_id`, and write access is granted only for a `write-back` run
/// (ADR-019 decision three). When attached to a task as
/// `TaskAnalysisSpec.write_back_plan`, all fields are required — a write-back
/// task can never exist with an unresolved target (ADR-019 decision one addendum).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct WriteBackPlan {
    /// Target connection the plan writes to.
    pub connection_id: String,
    /// Destination table name on the target connection.
    pub target_table: String,
    /// Strategy interpreting the processed batch against the target.
    pub strategy: BatchStrategy,
    /// Columns joining the processed batch to the target row; required for
    /// `UpdateListed`, used as the natural key for `InsertListed`.
    pub match_keys: Vec<String>,
    /// Column mapping from processed batch to target table.
    pub column_map: Vec<WriteBackColumnMap>,
}

/// Outcome of one dry-run pass against the target (ADR-019 decision four).
///
/// Captured twice per write-back execution: once as the user's approval basis,
/// and again automatically right before execution. When the row counts diverge
/// the execution is blocked — the approval basis is stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct WriteBackPreview {
    /// Rows the operation would touch on the target.
    pub affected_rows: u64,
    /// Inserted row count; `None` when the strategy cannot split insert from
    /// update (upsert classes), `Some(0)` when the strategy does not insert.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub inserted_rows: Option<u64>,
    /// Updated row count; `None` when the strategy cannot split insert from
    /// update (upsert classes), `Some(0)` when the strategy does not update.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_rows: Option<u64>,
    /// Deleted row count; `None` when the strategy cannot report it,
    /// `Some(0)` when the strategy does not delete.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deleted_rows: Option<u64>,
    /// Workspace-relative path of the before-image snapshot captured during
    /// dry-run; `None` for `InsertListed` where rollback is batch-level deletion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_image_path: Option<String>,
    /// When this preview was taken (ISO 8601).
    pub taken_at: String,
}

/// Persisted outcome of a write-back run (ADR-019 decision four).
///
/// Carries the whole two-gate chain for the run record: the approved preview
/// N, the execution-time rerun M, whether the gate passed, the rows actually
/// written, the before-image path for rollback, and the post-execution target
/// reconciliation. An analysis-only run (no write-back plan) leaves this `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct WriteBackRecord {
    /// The logical plan that was approved and executed.
    pub plan: WriteBackPlan,
    /// The dry-run preview the user approved (first gate).
    pub approved_preview: WriteBackPreview,
    /// The dry-run preview the execution-time rerun measured (second gate);
    /// `None` when the user approved but never clicked execute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerun_preview: Option<WriteBackPreview>,
    /// Whether the second gate passed (breakdown fields all match). `None`
    /// when execute never ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_gate_passed: Option<bool>,
    /// Rows the host reported writing; `None` when execute never ran or was blocked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_rows: Option<u64>,
    /// Post-execution target row-count reconciliation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciliation: Option<WriteBackReconciliation>,
    /// Whether this record is a rollback pass rather than a forward write
    /// (ADR-027 decision three). Rollbacks reverse-rebuild the target from
    /// the before-image instead of applying the processed batch.
    #[serde(default)]
    pub is_rollback: bool,
    /// When `is_rollback`, the extraction id of the forward write-back run
    /// this record reverses (ADR-027 decision three). `None` for a forward
    /// execute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rolls_back_run_id: Option<String>,
}

/// Outcome of post-execution target row-count reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct WriteBackReconciliation {
    /// Target table whose row count was re-read.
    pub target_table: String,
    /// Rows the host reported writing (the expected count).
    pub expected: u64,
    /// Rows the target table actually holds after execution.
    pub actual: u64,
    /// Whether `actual == expected`.
    pub matched: bool,
}

/// Approval snapshot for a dry-run pass that has not yet executed
/// (ADR-019 decision four, first gate pending).
///
/// A dry-run is an approval-basis pass, not a run, so it must not produce a
/// `RunRecord`. Instead the control plane persists the frozen plan plus the
/// approved `WriteBackPreview` here. When the user later clicks execute, the
/// second gate reads this snapshot, re-runs dry-run, and — if N == M — folds
/// the plan and approved preview into the real `RunRecord.write_back`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct WriteBackPending {
    /// The frozen logical plan the user approved (already edited in the card).
    pub plan: WriteBackPlan,
    /// The approved dry-run preview (the first gate / N).
    pub approved_preview: WriteBackPreview,
    /// The processed batch the plan writes from (resolved back to a real path
    /// at execution time, never stored as an absolute path).
    pub source: TableRef,
}
