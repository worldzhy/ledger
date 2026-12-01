//! Write-back strategy, plan, row-impact preview and record types (ADR-019).
//!
//! The 8-value [`WriteStrategy`] enum is the single field that selects the
//! concrete SQL in the connector host; composite variants (`...AndDeleteNotListed`)
//! reuse the same base functions internally.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::extraction::DataSetRef;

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
pub enum WriteStrategy {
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

/// The kind of one connector activity (ADR-028).
///
/// Write access is a property of the **activity kind**, not of the stored
/// connection: connections carry no read/write capability (the same
/// connection can be pulled by one agent and written back by another). The
/// control plane stamps a pass `Deliver` only when the task actually
/// carries a deliver plan; the connector host fail-closeds any pass that
/// arrives as `Analysis`.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum ActivityKind {
    /// A normal read-only analysis pass; the host must never open a writable
    /// connection. This is the default so a request that forgets the stamp
    /// fails closed instead of silently gaining write access.
    #[default]
    Analysis,
    /// A genuine deliver pass; the host may open a writable connection for
    /// this one pass.
    Deliver,
}

/// Mapping of one processed column onto the target table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DeliverColumnMap {
    /// Source column in the processed Parquet batch.
    pub source: String,
    /// Target column in the destination table.
    pub target: String,
}

/// Dialect-independent logical plan for writing processed results back to a
/// production connection (ADR-019 decision one).
///
/// The plan carries no credentials: execution uses the connection resolved by
/// `connection_id`, and write access is granted only for a `deliver` run
/// (ADR-019 decision three). When attached to a task as
/// `TaskAnalysisSpec.deliver_plan`, all fields are required — a deliver
/// task can never exist with an unresolved target (ADR-019 decision one addendum).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DeliverPlan {
    /// Target connection the plan writes to.
    pub connection_id: String,
    /// Destination table name on the target connection.
    pub target_table: String,
    /// Strategy interpreting the processed batch against the target.
    pub strategy: WriteStrategy,
    /// Columns joining the processed batch to the target row; required for
    /// `UpdateListed`, used as the natural key for `InsertListed`.
    pub match_keys: Vec<String>,
    /// Column mapping from processed batch to target table.
    pub column_map: Vec<DeliverColumnMap>,
}

/// Outcome of one dry-run pass against the target (2026-12-01 rename from
/// `DeliverPreview` → `RowImpact`).
///
/// Captured twice per deliver execution: once as the user's approval basis,
/// and again automatically right before execution. When the row counts diverge
/// the execution is blocked — the approval basis is stale.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RowImpact {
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
    /// Reference to the backup captured during dry-run (ADR-032).
    /// `None` for `InsertListed` where restore is batch-level deletion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backup_id: Option<String>,
    /// When this row impact was measured (ISO 8601).
    pub taken_at: String,
}

/// Persisted outcome of a deliver run (ADR-019 decision four).
///
/// Carries the whole two-gate chain for the run record: the approved row
/// impact N, the execution-time rerun M, whether the gate passed, the rows
/// actually written, the before-image reference for restore points, and the
/// post-execution target reconciliation. An analysis-only run (no deliver
/// plan) leaves this `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DeliverRecord {
    /// The logical plan that was approved and executed.
    pub plan: DeliverPlan,
    /// The dry-run row impact the user approved (first gate).
    pub approved_row_impact: RowImpact,
    /// The dry-run row impact the execution-time rerun measured (second gate);
    /// `None` when the user approved but never clicked execute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerun_row_impact: Option<RowImpact>,
    /// Whether the second gate passed (breakdown fields all match). `None`
    /// when execute never ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_gate_passed: Option<bool>,
    /// Rows the host reported writing; `None` when execute never ran or was blocked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_rows: Option<u64>,
    /// Post-execution target row-count reconciliation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciliation: Option<DeliverReconciliation>,
}

/// Outcome of post-execution target row-count reconciliation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DeliverReconciliation {
    /// Target table whose row count was re-read.
    pub target_table: String,
    /// Rows the host reported writing (the expected count).
    pub expected: u64,
    /// Rows the target table actually holds after execution.
    pub actual: u64,
    /// Whether `actual == expected`.
    pub matched: bool,
}

/// The finalized, single-step write-back definition of a deliverable task
/// (2026-12-01 spec: task state machine + DAG executor).
///
/// An exploring-phase agent session produces candidate write-backs via dry
/// runs; when the agent calls `task.finalize`, one such definition is frozen
/// into the task's `analysis_dag.dag_schema` row. The DAG executor replays
/// this exact definition for every deliverable task_run — the target
/// connection and table are hard-coded here (D3=A); the user only edits the
/// mapping details (strategy, match keys, column map) on the approval card.
///
/// Only a single step exists today; multi-step DAGs are explicitly out of
/// scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct LoadNodePayload {
    /// The frozen source batch the write-back reads from.
    pub source: DataSetRef,
    /// Target connection the plan writes to (hard-coded at finalization).
    pub connection_id: String,
    /// Target table name on the target connection (hard-coded at finalization).
    pub target_table: String,
    /// The frozen logical plan; the approval card may edit its mapping
    /// details before the execute pass runs.
    pub plan: DeliverPlan,
}
