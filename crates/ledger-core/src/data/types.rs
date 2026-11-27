//! Dataset records shared by the control plane and the query plane
//! (ADR-011, ADR-013, ADR-014, ADR-015).

use std::cmp::Ordering;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use ledger_codes::ErrorCode;

/// Result column added by a record-level diff (ADR-013 decision five).
pub const CHANGE_TYPE_COLUMN: &str = "_change_type";

/// Logical type of one column (ADR-015 decision one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum LogicalType {
    Boolean,
    Int64,
    Double,
    Decimal { precision: u32, scale: i32 },
    String,
    Binary,
    Date,
    TimestampWithTimezone,
    TimestampWithoutTimezone,
}

impl LogicalType {
    /// Stable tag used by the canonical encoding (ADR-015 decision four).
    pub fn tag(&self) -> u8 {
        match self {
            LogicalType::Boolean => 1,
            LogicalType::Int64 => 2,
            LogicalType::Double => 3,
            LogicalType::Decimal { .. } => 4,
            LogicalType::String => 5,
            LogicalType::Binary => 6,
            LogicalType::Date => 7,
            LogicalType::TimestampWithTimezone => 8,
            LogicalType::TimestampWithoutTimezone => 9,
        }
    }

    /// Human label used by manifests and approval cards.
    pub fn label(&self) -> String {
        match self {
            LogicalType::Boolean => String::from("boolean"),
            LogicalType::Int64 => String::from("int64"),
            LogicalType::Double => String::from("double"),
            LogicalType::Decimal { precision, scale } => {
                format!("decimal({precision},{scale})")
            }
            LogicalType::String => String::from("string"),
            LogicalType::Binary => String::from("binary"),
            LogicalType::Date => String::from("date"),
            LogicalType::TimestampWithTimezone => String::from("timestampWithTimezone"),
            LogicalType::TimestampWithoutTimezone => String::from("timestampWithoutTimezone"),
        }
    }
}

/// One column of a normalized schema.
///
/// Nullability is recorded for display but never participates in type equality
/// or in the schema hash (ADR-015 decision four).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ColumnSchema {
    pub name: String,
    pub logical_type: LogicalType,
    pub nullable: bool,
}

/// One normalized scalar value in a batch or diff row.
///
/// The variant must match the column's [`LogicalType`]; the canonical encoder
/// enforces that.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ScalarValue {
    Boolean(bool),
    Int64(i64),
    Double(f64),
    Decimal { unscaled: i128, scale: i32 },
    String(String),
    Binary(Vec<u8>),
    Date(i32),
    TimestampWithTimezone(i64),
    TimestampWithoutTimezone(i64),
}

impl ScalarValue {
    /// Equality used for row classification (ADR-015 decision three):
    /// NaN equals NaN, negative zero equals positive zero.
    pub fn value_eq(&self, other: &Self) -> bool {
        match (self, other) {
            (ScalarValue::Boolean(a), ScalarValue::Boolean(b)) => a == b,
            (ScalarValue::Int64(a), ScalarValue::Int64(b)) => a == b,
            (ScalarValue::Double(a), ScalarValue::Double(b)) => double_bits(*a) == double_bits(*b),
            (
                ScalarValue::Decimal {
                    unscaled: a,
                    scale: sa,
                },
                ScalarValue::Decimal {
                    unscaled: b,
                    scale: sb,
                },
            ) => a == b && sa == sb,
            (ScalarValue::String(a), ScalarValue::String(b)) => a == b,
            (ScalarValue::Binary(a), ScalarValue::Binary(b)) => a == b,
            (ScalarValue::Date(a), ScalarValue::Date(b)) => a == b,
            (ScalarValue::TimestampWithTimezone(a), ScalarValue::TimestampWithTimezone(b)) => {
                a == b
            }
            (
                ScalarValue::TimestampWithoutTimezone(a),
                ScalarValue::TimestampWithoutTimezone(b),
            ) => a == b,
            _ => false,
        }
    }

    /// Total order within one logical type, used for the deterministic row
    /// order. NaN sorts after every other double; negative zero equals zero.
    pub fn canonical_cmp(&self, other: &Self) -> Ordering {
        match (self, other) {
            (ScalarValue::Boolean(a), ScalarValue::Boolean(b)) => a.cmp(b),
            (ScalarValue::Int64(a), ScalarValue::Int64(b)) => a.cmp(b),
            (ScalarValue::Double(a), ScalarValue::Double(b)) => compare_double(*a, *b),
            (
                ScalarValue::Decimal {
                    unscaled: a,
                    scale: sa,
                },
                ScalarValue::Decimal {
                    unscaled: b,
                    scale: sb,
                },
            ) => compare_decimal(*a, *sa, *b, *sb),
            (ScalarValue::String(a), ScalarValue::String(b)) => a.as_bytes().cmp(b.as_bytes()),
            (ScalarValue::Binary(a), ScalarValue::Binary(b)) => a.cmp(b),
            (ScalarValue::Date(a), ScalarValue::Date(b)) => a.cmp(b),
            (ScalarValue::TimestampWithTimezone(a), ScalarValue::TimestampWithTimezone(b)) => {
                a.cmp(b)
            }
            (
                ScalarValue::TimestampWithoutTimezone(a),
                ScalarValue::TimestampWithoutTimezone(b),
            ) => a.cmp(b),
            _ => Ordering::Equal,
        }
    }
}

fn double_bits(value: f64) -> u64 {
    if value.is_nan() {
        0x7ff8_0000_0000_0000
    } else if value == 0.0 {
        0.0f64.to_bits()
    } else {
        value.to_bits()
    }
}

fn compare_double(left: f64, right: f64) -> Ordering {
    match (left.is_nan(), right.is_nan()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Greater,
        (false, true) => Ordering::Less,
        (false, false) => left
            .partial_cmp(&right)
            .unwrap_or(Ordering::Equal)
            .then_with(|| double_bits(left).cmp(&double_bits(right))),
    }
}

fn compare_decimal(left: i128, left_scale: i32, right: i128, right_scale: i32) -> Ordering {
    let scale = left_scale.max(right_scale);
    match (
        scale_up(left, left_scale, scale),
        scale_up(right, right_scale, scale),
    ) {
        (Some(a), Some(b)) => a.cmp(&b),
        // Values beyond i128 at the common scale fall back to the declared
        // scale and unscaled integer; this keeps the order total.
        _ => left_scale.cmp(&right_scale).then_with(|| left.cmp(&right)),
    }
}

fn scale_up(value: i128, from: i32, to: i32) -> Option<i128> {
    let factor = 10i128.checked_pow(u32::try_from(to - from).ok()?)?;
    value.checked_mul(factor)
}

/// Whether a resource receives whole snapshots or incremental rows (ADR-011).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum WriteMode {
    Replace,
    Append,
}

/// Kind of an external connection.
///
/// Declared order is the reporting order of `Registry::kinds`, so a host's
/// `Health` answer does not depend on registration order.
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
pub enum ConnectionKind {
    Postgres,
    Sqlite,
    S3,
    Http,
    Snowflake,
    /// Universal MCP-backed connection (ADR-020 decision three); one
    /// connector serves every MCP server, the concrete system is read from
    /// the connection's backend and tool catalog.
    Mcp,
}

impl ConnectionKind {
    pub fn label(self) -> &'static str {
        match self {
            ConnectionKind::Postgres => "PostgreSQL",
            ConnectionKind::Sqlite => "SQLite",
            ConnectionKind::S3 => "S3",
            ConnectionKind::Http => "HTTP",
            ConnectionKind::Snowflake => "Snowflake",
            ConnectionKind::Mcp => "MCP",
        }
    }
}

/// Kind of a catalog resource.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum ResourceKind {
    Table,
    ObjectPrefix,
    HttpResource,
    /// An MCP tool the connector classified as an action (one-shot, not a
    /// row set). Surfaced on the catalog so the inference result is
    /// persisted with the connection's discovery record (ADR-020 decision
    /// three) instead of living only in the host process memory.
    McpAction,
}

/// One declared resource of a connection (ADR-011).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Resource {
    pub resource: String,
    pub kind: ResourceKind,
    pub write_mode: WriteMode,
    /// Empty when the connector cannot declare a schema, e.g. object storage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Vec<ColumnSchema>>,
    /// Empty means keyless; only set diff is available (ADR-013).
    #[serde(default)]
    pub primary_key: Vec<String>,
}

/// Output of `discover` (ADR-011).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub connection_id: String,
    pub resources: Vec<Resource>,
    pub discovered_at: String,
    pub fingerprint: String,
}

/// How one connection reaches its external system (ADR-020 decision two).
///
/// The transport is chosen per connection, never per resource or per action:
/// every read, query, write-back and tool call of one connection travels the
/// same path. `Direct` is the ledger-first driver (REST SQL API, native
/// client); `Mcp` delegates the whole connection to a Model Context
/// Protocol server whose URL replaces the `endpoint`.
#[derive(
    Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ConnectionTransport {
    /// Ledger-first driver implementation.
    #[default]
    Direct,
    /// MCP server URL (https) this connection is delegated to.
    Mcp { url: String },
}

/// A stored connection; secrets live in the keychain, never here.
///
/// A connection carries **no read/write capability** (ADR-019 decision
/// three): the application does not care whether a connection is read-only
/// or read-write. Read runs open a read-only transaction and write runs open
/// a writable one; if a connection cannot honor a given run, the failure
/// surfaces during execution instead of being pre-declared on the connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub connection_id: String,
    pub kind: ConnectionKind,
    pub label: String,
    /// DSN, bucket or base URL without secrets.
    pub endpoint: String,
    pub credential_ref: String,
    /// Transport chosen at connection level (ADR-020 decision two); older
    /// stored connections default to `Direct`.
    #[serde(default)]
    pub transport: ConnectionTransport,
}

/// Strategy that interprets one processed batch against the target table
/// (ADR-019, extended beyond the original Update/Insert two-variant design).
///
/// Each variant tells the connector host what the batch *means*; the host
/// derives the concrete SQL (INSERT / UPDATE / DELETE / upsert) from it.
/// `SyncToTarget` is the composite: upsert the batch rows and delete rows
/// that exist in the target but not in the batch (the target becomes the
/// batch).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum BatchStrategy {
    /// Only insert the batch rows into the target; existing rows untouched.
    InsertListed,
    /// Insert the batch rows, then delete target rows not present in the batch.
    InsertAndDeleteNotInBatch,
    /// Only update target rows matched by the batch; unmatched rows untouched.
    UpdateListed,
    /// Update matched rows, then delete target rows not present in the batch.
    UpdateAndDeleteNotInBatch,
    /// Batch rows: update if the match key exists, insert if it does not.
    UpsertListed,
    /// The batch is the target's final state — upsert batch rows and delete
    /// every target row not present in the batch.
    SyncToTarget,
    /// Delete target rows matched by the batch's match keys; others untouched.
    DeleteListedInBatch,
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
    /// `Update`, used as the natural key for `Insert`.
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
    /// Workspace-relative path of the before-image snapshot captured during
    /// dry-run; `None` for `Insert` where rollback is batch-level deletion.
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
    /// Rows the execution-time rerun measured (second gate); `None` when the
    /// user approved but never clicked execute.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rerun_affected_rows: Option<u64>,
    /// Whether the second gate passed (N == M). `None` when execute never ran.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub second_gate_passed: Option<bool>,
    /// Rows the host reported writing; `None` when execute never ran or was blocked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub written_rows: Option<u64>,
    /// Post-execution target row-count reconciliation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reconciliation: Option<WriteBackReconciliation>,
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

/// One file of an extraction batch (ADR-011).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct BatchFile {
    /// Path relative to the batch directory.
    pub path: String,
    pub sha256: String,
    pub row_count: u64,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum ExtractionStatus {
    Committed,
    Failed,
}

/// Authority record of one extraction batch (`manifest.json`).
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExtractionRecord {
    pub extraction_id: String,
    pub connection_id: String,
    pub resource: String,
    pub write_mode: WriteMode,
    pub status: ExtractionStatus,
    /// Primary key fixed at write time; empty means keyless.
    #[serde(default)]
    pub primary_key: Vec<String>,
    /// Normalized schema fixed at write time.
    pub schema: Vec<ColumnSchema>,
    pub row_count: u64,
    pub bytes: u64,
    pub files: Vec<BatchFile>,
    /// Hash of the canonical row stream (ADR-011).
    pub content_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_before: Option<serde_json::Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor_after: Option<serde_json::Value>,
    pub initiated_by: Initiator,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_of: Option<RecordRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    pub started_at: String,
    pub finished_at: String,
}

/// Opaque incremental cursor owned by one connector (ADR-011).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ExtractionCursor {
    pub connection_id: String,
    pub resource: String,
    pub cursor: serde_json::Value,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_extraction_id: Option<String>,
}

/// What a diff reads (ADR-013 decision one).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum TableRef {
    ExtractionBatch {
        connection_id: String,
        resource: String,
        extraction_id: String,
    },
    WorkspaceFile {
        path: String,
        sha256: String,
    },
    QueryResult {
        query_id: String,
        sha256: String,
    },
}

/// Read model of one extraction batch for the workbench list and for picking
/// diff inputs.
///
/// The manifest stays authoritative; this drops cursors and file details and
/// carries the [`TableRef`] that preview and diff commands accept.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct ExtractionBatchSummary {
    pub extraction_id: String,
    pub connection_id: String,
    pub resource: String,
    pub write_mode: WriteMode,
    pub status: ExtractionStatus,
    pub row_count: u64,
    pub bytes: u64,
    pub primary_key: Vec<String>,
    pub files: u64,
    pub content_hash: String,
    pub started_at: String,
    pub finished_at: String,
    pub table: TableRef,
}

impl ExtractionBatchSummary {
    pub fn from_record(record: &ExtractionRecord) -> Self {
        Self {
            extraction_id: record.extraction_id.clone(),
            connection_id: record.connection_id.clone(),
            resource: record.resource.clone(),
            write_mode: record.write_mode,
            status: record.status,
            row_count: record.row_count,
            bytes: record.bytes,
            primary_key: record.primary_key.clone(),
            files: record.files.len() as u64,
            content_hash: record.content_hash.clone(),
            started_at: record.started_at.clone(),
            finished_at: record.finished_at.clone(),
            table: TableRef::ExtractionBatch {
                connection_id: record.connection_id.clone(),
                resource: record.resource.clone(),
                extraction_id: record.extraction_id.clone(),
            },
        }
    }
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum RecordKind {
    Extraction,
    Diff,
    Analysis,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct RecordRef {
    pub kind: RecordKind,
    pub id: String,
}

/// Who triggered a data event (ADR-014 decision two).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    tag = "kind"
)]
pub enum Initiator {
    Agent {
        session_id: String,
        tool_call_id: String,
    },
    Manual,
}

/// One named input of a local SQL query.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct QueryInput {
    pub alias: String,
    pub table: TableRef,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum QueryStatus {
    Succeeded,
    Failed,
}

/// Authority record of one local SQL query (`manifest.json`).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct QueryRecord {
    pub query_id: String,
    pub sql: String,
    pub inputs: Vec<QueryInput>,
    pub max_rows: u64,
    pub status: QueryStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Vec<ColumnSchema>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub row_count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// Relative path of `result.parquet`; success only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<ErrorCode>,
    pub initiated_by: Initiator,
    pub started_at: String,
    pub finished_at: String,
}

/// One query attempt as the workbench sees it: the persisted record plus the
/// human-readable failure detail that manifests do not store.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct QueryAttempt {
    pub record: QueryRecord,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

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

/// Record of one record-level diff (`manifest.json` under `.ledger/diffs`).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct DiffRecord {
    pub diff_id: String,
    pub left: TableRef,
    pub right: TableRef,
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
pub enum ChangeType {
    Added,
    Removed,
    ChangedBefore,
    ChangedAfter,
}

impl ChangeType {
    /// Single-byte code used in the canonical row stream.
    pub fn code(self) -> u8 {
        match self {
            ChangeType::Added => 1,
            ChangeType::Removed => 2,
            ChangeType::ChangedBefore => 3,
            ChangeType::ChangedAfter => 4,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ChangeType::Added => "added",
            ChangeType::Removed => "removed",
            ChangeType::ChangedBefore => "changed_before",
            ChangeType::ChangedAfter => "changed_after",
        }
    }

    /// Fixed ordering of rows that share a key.
    pub fn order(self) -> u8 {
        self.code()
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn review_status_labels_are_snake_case() {
        assert_eq!(ReviewStatus::Pending.label(), "pending");
        assert_eq!(ReviewStatus::Accepted.label(), "accepted");
        assert_eq!(ReviewStatus::Rejected.label(), "rejected");
        assert_eq!(ReviewStatus::Deferred.label(), "deferred");
    }

    #[test]
    fn review_status_serializes_to_its_label() {
        for (status, label) in [
            (ReviewStatus::Pending, "pending"),
            (ReviewStatus::Accepted, "accepted"),
            (ReviewStatus::Rejected, "rejected"),
            (ReviewStatus::Deferred, "deferred"),
        ] {
            assert_eq!(serde_json::to_value(status).unwrap(), json!(label));
        }
    }

    #[test]
    fn record_kind_includes_analysis() {
        assert_eq!(
            serde_json::to_value(RecordKind::Analysis).unwrap(),
            json!("analysis")
        );
    }

    #[test]
    fn analysis_record_uses_camel_case_keys_and_round_trips() {
        let record = AnalysisRecord {
            analysis_id: "a1".into(),
            flow: AnalysisFlowRef {
                name: "phone-dedupe".into(),
                script_hash: "sha".into(),
                param_hash: "pha".into(),
                requires_review: true,
            },
            inputs: vec![AnalysisInput::AnalysisResult {
                analysis_id: "a0".into(),
                semantic_hash: "lh".into(),
            }],
            schema: None,
            row_count: Some(2),
            result_ref: Some("result.parquet".into()),
            result_hash: Some("rh".into()),
            semantic_hash: Some("lh".into()),
            evidence_ref: Some("evidence.parquet".into()),
            review_counts: Some(ReviewCounts {
                pending: 2,
                accepted: 0,
                rejected: 0,
                deferred: 0,
            }),
            status: AnalysisStatus::Succeeded,
            error_code: None,
            initiated_by: Initiator::Agent {
                session_id: "s1".into(),
                tool_call_id: "tc1".into(),
            },
            retry_of: None,
            run_id: Some("run1".into()),
            started_at: "t0".into(),
            finished_at: "t1".into(),
        };

        let value = serde_json::to_value(&record).unwrap();
        assert_eq!(value["analysisId"], "a1");
        assert_eq!(value["flow"]["requiresReview"], true);
        assert_eq!(value["inputs"][0]["kind"], "analysisResult");
        assert_eq!(value["reviewCounts"]["pending"], 2);
        assert_eq!(value["status"], "succeeded");
        // Optional fields serialize as null or are absent; round-trip must still restore None.
        assert!(value.get("schema").is_none_or(|v| v.is_null()));

        let decoded: AnalysisRecord = serde_json::from_value(value.clone()).unwrap();
        assert_eq!(serde_json::to_value(&decoded).unwrap(), value);
    }
}
