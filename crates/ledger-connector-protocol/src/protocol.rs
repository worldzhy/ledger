//! Line-oriented request and response types of the connector host
//! (implementation spec §5.1, §5.2).
//!
//! Every line is one JSON object. A request carries the envelope fields
//! `version`, `requestId`, `deadlineMs`, `sessionId`, `toolCallId` plus one
//! command; a response reports either one typed body or one `ConnectorError`.
//! The request and the response are closed enums, so a command can never be
//! paired with the wrong body.

use ledger_types::{
    ActivityKind, BatchFile, Catalog, ColumnSchema, Connection, ConnectionKind, WriteBackPlan,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use ledger_error_codes::ErrorCode;

/// Wire protocol version understood by this build.
///
/// The connector host and its client ship inside the same application build,
/// so this constant only ever matches itself during the health handshake.
/// It is pinned to `1`: a wire-shape change does not need a bump, because
/// there is no external consumer to negotiate with. The `VERSION_UNSUPPORTED`
/// check stays only as a handshake guard against a future genuinely external
/// connector — not as a per-build version churn.
pub const PROTOCOL_VERSION: u32 = 1;

/// One request line; the command's fields are flattened into the envelope so a
/// line carries a single object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestEnvelope {
    pub version: u32,
    pub request_id: String,
    /// Request budget in milliseconds, counted from the moment the host read
    /// the line. Absent means no budget.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_ms: Option<u64>,
    /// Audit attribution of the originating agent turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(flatten)]
    pub request: Request,
}

impl RequestEnvelope {
    pub fn new(request_id: impl Into<String>, request: Request) -> Self {
        Self {
            version: PROTOCOL_VERSION,
            request_id: request_id.into(),
            deadline_ms: None,
            session_id: None,
            tool_call_id: None,
            request,
        }
    }
}

/// One command.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", content = "payload", rename_all = "camelCase")]
pub enum Request {
    Discover(DiscoverRequest),
    Extract(ExtractRequest),
    Query(QueryRequest),
    /// Write processed results back to a production connection (ADR-019).
    ///
    /// The host only performs actual writes when `mode` is `Execute`;
    /// `DryRun` never mutates the target. Write access is a property of this
    /// command's mode, not of the stored connection's credentials.
    WriteBack(WriteBackRequest),
    /// Replay a content-addressed snapshot back into a target table
    /// (ADR-028 decision one).
    Restore(RestoreRequest),
    /// Calls one action-style tool of an MCP connection, e.g. post_message
    /// (ADR-020 decision three). First-party connectors refuse it.
    CallTool(CallToolRequest),
    /// Takes no body.
    Health,
    Cancel(CancelRequest),
}

/// Whether a write-back pass mutates the target (ADR-019 decision three).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum WriteBackMode {
    /// Count affected rows and snapshot the before-image; no mutation.
    DryRun,
    /// Apply the plan to the target.
    Execute,
}

/// `writeBack`: one pass of a write-back plan against its target connection.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteBackRequest {
    pub connection: Connection,
    #[serde(default)]
    pub auth: Value,
    /// The logical plan; dialect-independent, carried verbatim.
    pub plan: WriteBackPlan,
    pub mode: WriteBackMode,
    /// The kind of this connector activity (ADR-028).
    ///
    /// The control plane stamps every apply pass with `ActivityKind::Apply`.
    /// The host rejects a pass stamped `Analysis`: write access is granted
    /// only for a genuine apply run, never inferred from the request's
    /// existence. The field is required (no `#[serde(default)]`) so a request
    /// that forgets the stamp fails to decode rather than failing open.
    pub activity_kind: ActivityKind,
    /// Absolute directory holding the processed Parquet batch to write from.
    pub batch_dir: String,
    /// Absolute workspace-relative path the host may write the before-image
    /// snapshot into; required for `Update` dry-run, ignored for `Execute`
    /// of `Insert`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_dir: Option<String>,
}

/// `restore`: replay a content-addressed snapshot back to its target table
/// (ADR-028 decision one).
///
/// Restore is an independent operation, not a reverse write-back pass. It
/// reads the snapshot parquet the caller points at and writes its rows into
/// the target using the supplied plan — the plan's `strategy` is a runtime
/// parameter chosen by the caller to match the snapshot's semantics. Restore
/// passes do not gate; the host applies them directly.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreRequest {
    pub connection: Connection,
    #[serde(default)]
    pub auth: Value,
    /// The plan that selects the target table and the write strategy.
    pub plan: WriteBackPlan,
    /// The kind of this connector activity (ADR-028). Restore is an apply
    /// activity; the host fail-closeds `Analysis`.
    pub activity_kind: ActivityKind,
    /// Absolute path of the snapshot parquet to replay into the target.
    pub snapshot_path: String,
}

/// `discover`: connection plus per-call credentials.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoverRequest {
    pub connection: Connection,
    /// Opaque credentials for this call; null when the source needs none.
    #[serde(default)]
    pub auth: Value,
}

/// `extract`: everything the host needs to write one staged batch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractRequest {
    pub connection: Connection,
    #[serde(default)]
    pub auth: Value,
    /// Resource name from the catalog; the resource kind is derived from the
    /// connection kind by the host.
    pub resource: String,
    /// Canonical schema the host must write (ADR-015); the host never infers it.
    pub schema: Vec<ColumnSchema>,
    /// Start watermark; opaque to the transport and interpreted by the connector.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watermark: Option<Value>,
    /// Absolute directory the host may write into; created when missing.
    pub staging_dir: String,
    /// Name prefix; the host writes `<prefix>-0001.parquet` and never renames it.
    pub file_prefix: String,
    /// Row cap; the host rejects the batch that would cross it (`TOO_LARGE`)
    /// before that batch is written, so the connector stops early.
    pub max_rows: u64,
}

/// `query`: one read-only statement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueryRequest {
    pub connection: Connection,
    #[serde(default)]
    pub auth: Value,
    pub sql: String,
    /// Positional values for `$1`, `$2`, … placeholders. Scalars bind
    /// natively; arrays and objects bind as JSONB, null binds as text NULL.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub params: Vec<Value>,
    /// What the host does with the rows; the mode is part of the request so the
    /// caller never has to interpret a `truncated` flag after the fact.
    pub output: QueryOutput,
}

/// Destination and row-cap semantics of one query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum QueryOutput {
    /// Keep the first `max_rows` rows and report `truncated` when more existed.
    #[serde(rename_all = "camelCase")]
    Preview { path: String, max_rows: u64 },
    /// Every row must fit; a longer result fails with `TOO_LARGE` and leaves no
    /// file behind.
    #[serde(rename_all = "camelCase")]
    Materialized { path: String, max_rows: u64 },
}

impl QueryOutput {
    pub fn path(&self) -> &str {
        match self {
            QueryOutput::Preview { path, .. } | QueryOutput::Materialized { path, .. } => path,
        }
    }

    pub fn max_rows(&self) -> u64 {
        match self {
            QueryOutput::Preview { max_rows, .. } | QueryOutput::Materialized { max_rows, .. } => {
                *max_rows
            }
        }
    }

    pub fn mode(&self) -> QueryMode {
        match self {
            QueryOutput::Preview { .. } => QueryMode::Preview,
            QueryOutput::Materialized { .. } => QueryMode::Materialized,
        }
    }
}

/// Row-cap semantics without the destination.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryMode {
    Preview,
    Materialized,
}

/// `callTool`: one action-style tool invocation against an MCP connection
/// (ADR-020 decision three).
///
/// The result is returned inline: it does not land in the extraction or
/// query batches, and the control plane is responsible for archiving it as a
/// session artifact when the caller asks for one.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolRequest {
    pub connection: Connection,
    #[serde(default)]
    pub auth: Value,
    /// Tool name as exposed by the server's `list_tools`.
    pub name: String,
    /// Tool arguments; empty means the tool takes none.
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub arguments: Value,
}

/// `cancel`: aborts an in-flight request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelRequest {
    /// Identifier of the request to abort; not the cancel line's own
    /// `requestId`.
    pub request_id: String,
}

/// `discover` result; the catalog carries its own fingerprint.
pub type DiscoverResponse = Catalog;

/// `extract` result of one staged batch.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExtractResponse {
    /// Files written under the request's staging directory, in write order.
    /// Paths are relative to that directory.
    pub files: Vec<BatchFile>,
    pub row_count: u64,
    pub bytes: u64,
    /// Hash of the schema actually written; the control plane reads the
    /// Parquet metadata back and compares (implementation spec §5.3).
    pub schema_hash: String,
    /// Watermark to persist only after the control plane commits the batch.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watermark_after: Option<Value>,
}

/// `query` result; the variant is the mode the request asked for.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "camelCase")]
pub enum QueryResponse {
    #[serde(rename_all = "camelCase")]
    Preview {
        columns: Vec<ColumnSchema>,
        row_count: u64,
        bytes: u64,
        /// Whether the source held more rows than the cap.
        truncated: bool,
        sha256: String,
    },
    #[serde(rename_all = "camelCase")]
    Materialized {
        columns: Vec<ColumnSchema>,
        row_count: u64,
        bytes: u64,
        sha256: String,
    },
}

impl QueryResponse {
    pub fn columns(&self) -> &[ColumnSchema] {
        match self {
            QueryResponse::Preview { columns, .. }
            | QueryResponse::Materialized { columns, .. } => columns,
        }
    }

    pub fn row_count(&self) -> u64 {
        match self {
            QueryResponse::Preview { row_count, .. }
            | QueryResponse::Materialized { row_count, .. } => *row_count,
        }
    }

    pub fn bytes(&self) -> u64 {
        match self {
            QueryResponse::Preview { bytes, .. } | QueryResponse::Materialized { bytes, .. } => {
                *bytes
            }
        }
    }

    pub fn sha256(&self) -> &str {
        match self {
            QueryResponse::Preview { sha256, .. } | QueryResponse::Materialized { sha256, .. } => {
                sha256
            }
        }
    }
}

/// `writeBack` result of one pass (ADR-019 decision four).
///
/// On `DryRun` the report carries the affected-row count the user approves
/// against; on `Execute` it reports what actually changed. The control plane
/// compares the two row counts to detect drift between approval and execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WriteBackResponse {
    pub mode: WriteBackMode,
    /// Rows the pass touched (or would touch, on dry-run).
    pub affected_rows: u64,
    /// Rows actually persisted; `0` on dry-run.
    #[serde(default)]
    pub written_rows: u64,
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
    /// Workspace-relative path of the before-image snapshot; `None` on
    /// `Insert` execute or when the host did not need one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_image_path: Option<String>,
}

/// `callTool` result of one action-style invocation (ADR-020 decision three).
///
/// `content` mirrors the MCP `content` block list verbatim; `is_error` maps
/// the server's `isError` flag so the control plane can distinguish a tool
/// that failed from a transport failure.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolResponse {
    pub content: Vec<Value>,
    #[serde(default)]
    pub is_error: bool,
}

/// `health` result: the startup probe of the control plane
/// (implementation spec §5.5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResponse {
    pub protocol_version: u32,
    /// Connection kinds this host can serve. Never empty: a host without a
    /// registered connector refuses to start (ADR-012 decision three).
    pub connection_kinds: Vec<ConnectionKind>,
}

/// `cancel` result.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CancelResponse {
    pub cancelled: bool,
}

/// Wire failure: shared code plus a user-safe message.
///
/// Retryability is derived from the code, not transmitted, so the two sides can
/// never disagree about it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorError {
    pub code: ErrorCode,
    pub message: String,
}

impl ConnectorError {
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }
}

/// One response line: one typed body or one error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "camelCase")]
pub enum ResponseEnvelope {
    #[serde(rename_all = "camelCase")]
    Succeeded {
        version: u32,
        request_id: String,
        body: Response,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        version: u32,
        /// Absent when the request line could not be parsed at all.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
        error: ConnectorError,
    },
}

/// Typed success body; the variant names the command it answers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "command", content = "payload", rename_all = "camelCase")]
pub enum Response {
    Discover(DiscoverResponse),
    Extract(ExtractResponse),
    Query(QueryResponse),
    WriteBack(WriteBackResponse),
    /// Restore reuses the same row-count payload shape as write-back.
    Restore(WriteBackResponse),
    CallTool(CallToolResponse),
    Health(HealthResponse),
    Cancel(CancelResponse),
}

impl ResponseEnvelope {
    pub fn succeeded(request_id: impl Into<String>, body: Response) -> Self {
        Self::Succeeded {
            version: PROTOCOL_VERSION,
            request_id: request_id.into(),
            body,
        }
    }

    pub fn failed(request_id: Option<String>, error: ConnectorError) -> Self {
        Self::Failed {
            version: PROTOCOL_VERSION,
            request_id,
            error,
        }
    }

    pub fn request_id(&self) -> Option<&str> {
        match self {
            ResponseEnvelope::Succeeded { request_id, .. } => Some(request_id),
            ResponseEnvelope::Failed { request_id, .. } => request_id.as_deref(),
        }
    }

    pub fn error(&self) -> Option<&ConnectorError> {
        match self {
            ResponseEnvelope::Succeeded { .. } => None,
            ResponseEnvelope::Failed { error, .. } => Some(error),
        }
    }

    pub fn body(&self) -> Option<&Response> {
        match self {
            ResponseEnvelope::Succeeded { body, .. } => Some(body),
            ResponseEnvelope::Failed { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use ledger_types::{ColumnSchema, ConnectionKind, LogicalType};

    fn connection() -> Connection {
        Connection {
            connection_id: String::from("sqlite-abc123"),
            kind: ConnectionKind::Sqlite,
            label: String::from("local"),
            endpoint: String::from("file:data.db"),
            credential_ref: String::new(),
            transport: Default::default(),
        }
    }

    fn schema() -> Vec<ColumnSchema> {
        vec![ColumnSchema {
            name: String::from("id"),
            logical_type: LogicalType::Int64,
            nullable: false,
        }]
    }

    fn extract_request() -> ExtractRequest {
        ExtractRequest {
            connection: connection(),
            auth: json!({ "password": "secret" }),
            resource: String::from("orders"),
            schema: schema(),
            watermark: Some(json!({ "offset": 10 })),
            staging_dir: String::from("/tmp/work/.ledger/extractions/_staging/x"),
            file_prefix: String::from("part"),
            max_rows: 1000,
        }
    }

    #[test]
    fn extract_request_round_trips_through_one_flat_object() {
        let envelope = RequestEnvelope::new("req-1", Request::Extract(extract_request()));
        let line = serde_json::to_string(&envelope).expect("serialized");
        assert!(line.contains("\"command\":\"extract\""));
        assert!(line.contains("\"payload\":{"));

        let parsed: RequestEnvelope = serde_json::from_str(&line).expect("parsed");
        assert_eq!(parsed.version, PROTOCOL_VERSION);
        assert_eq!(parsed.request_id, "req-1");
        assert_eq!(parsed, envelope);
        assert_eq!(parsed.request, Request::Extract(extract_request()));
    }

    #[test]
    fn health_carries_no_payload_and_rejects_one() {
        let envelope = RequestEnvelope::new("req-health", Request::Health);
        let line = serde_json::to_string(&envelope).expect("serialized");
        assert_eq!(
            line,
            format!("{{\"version\":{PROTOCOL_VERSION},\"requestId\":\"req-health\",\"command\":\"health\"}}")
        );
        assert_eq!(
            serde_json::from_str::<RequestEnvelope>(&line).expect("parsed"),
            envelope
        );

        let with_body = format!(
            "{{\"version\":{PROTOCOL_VERSION},\"requestId\":\"req-health\",\"command\":\"health\",\"payload\":{{}}}}"
        );
        assert!(serde_json::from_str::<RequestEnvelope>(&with_body).is_err());
    }

    #[test]
    fn unknown_command_names_do_not_parse() {
        let line = json!({
            "version": PROTOCOL_VERSION,
            "requestId": "req-1",
            "command": "fetch",
            "payload": {}
        });
        assert!(serde_json::from_value::<RequestEnvelope>(line).is_err());
    }

    #[test]
    fn a_response_is_either_a_typed_body_or_an_error() {
        let body = ExtractResponse {
            files: vec![BatchFile {
                path: String::from("part-0001.parquet"),
                sha256: String::from("00"),
                row_count: 2,
            }],
            row_count: 2,
            bytes: 128,
            schema_hash: String::from("11"),
            watermark_after: Some(json!({ "offset": 12 })),
        };
        let envelope = ResponseEnvelope::succeeded("req-1", Response::Extract(body.clone()));
        let line = serde_json::to_string(&envelope).expect("serialized");
        let parsed: ResponseEnvelope = serde_json::from_str(&line).expect("parsed");
        assert_eq!(parsed, envelope);
        assert_eq!(parsed.request_id(), Some("req-1"));
        assert_eq!(parsed.body(), Some(&Response::Extract(body)));
        assert!(parsed.error().is_none());

        let failed = ResponseEnvelope::failed(
            Some(String::from("req-2")),
            ConnectorError::new(ErrorCode::ReadBusy, "busy"),
        );
        let line = serde_json::to_string(&failed).expect("serialized");
        let parsed: ResponseEnvelope = serde_json::from_str(&line).expect("parsed");
        assert!(parsed.body().is_none());
        let error = parsed.error().expect("error");
        assert_eq!(error.code, ErrorCode::ReadBusy);
        assert!(error.code.retryable());
        assert_eq!(parsed.request_id(), Some("req-2"));
    }

    #[test]
    fn a_query_preview_and_a_materialized_result_have_distinct_shapes() {
        let preview = QueryResponse::Preview {
            columns: schema(),
            row_count: 1,
            bytes: 64,
            truncated: true,
            sha256: String::from("00"),
        };
        let line = serde_json::to_string(&preview).expect("serialized");
        assert!(line.contains("\"outcome\":\"preview\""));
        assert_eq!(
            serde_json::from_str::<QueryResponse>(&line).expect("parsed"),
            preview
        );

        let materialized = QueryResponse::Materialized {
            columns: schema(),
            row_count: 1,
            bytes: 64,
            sha256: String::from("00"),
        };
        let line = serde_json::to_string(&materialized).expect("serialized");
        assert!(line.contains("\"outcome\":\"materialized\""));
        assert!(!line.contains("truncated"));
        assert_eq!(
            serde_json::from_str::<QueryResponse>(&line).expect("parsed"),
            materialized
        );
    }

    #[test]
    fn query_output_serializes_its_mode_with_the_destination() {
        let preview = QueryOutput::Preview {
            path: String::from("/tmp/r.parquet"),
            max_rows: 10,
        };
        let value = serde_json::to_value(&preview).expect("serialized");
        assert_eq!(value["mode"], "preview");
        assert_eq!(value["maxRows"], 10);
        assert_eq!(preview.mode(), QueryMode::Preview);
        assert_eq!(preview.path(), "/tmp/r.parquet");
        assert_eq!(preview.max_rows(), 10);

        let materialized: QueryOutput = serde_json::from_value(
            json!({ "mode": "materialized", "path": "/tmp/r.parquet", "maxRows": 10 }),
        )
        .expect("parsed");
        assert_eq!(materialized.mode(), QueryMode::Materialized);
    }

    #[test]
    fn a_golden_line_pins_the_wire_bytes() {
        let request = RequestEnvelope::new("req-1", Request::Health);
        assert_eq!(
            serde_json::to_string(&request).expect("serialized"),
            format!(
                "{{\"version\":{PROTOCOL_VERSION},\"requestId\":\"req-1\",\"command\":\"health\"}}"
            )
        );

        let response = ResponseEnvelope::succeeded(
            "req-1",
            Response::Health(HealthResponse {
                protocol_version: PROTOCOL_VERSION,
                connection_kinds: vec![ConnectionKind::Sqlite],
            }),
        );
        assert_eq!(
            serde_json::to_string(&response).expect("serialized"),
            format!(
                "{{\"status\":\"succeeded\",\"version\":{PROTOCOL_VERSION},\"requestId\":\"req-1\",\
                 \"body\":{{\"command\":\"health\",\"payload\":{{\"protocolVersion\":{PROTOCOL_VERSION},\
                 \"connectionKinds\":[\"sqlite\"]}}}}}}"
            )
        );
    }

    fn write_back_plan() -> WriteBackPlan {
        WriteBackPlan {
            connection_id: String::from("pg-prod"),
            target_table: String::from("customer"),
            strategy: ledger_types::WriteStrategy::UpdateListed,
            match_keys: vec![String::from("id")],
            column_map: vec![ledger_types::WriteBackColumnMap {
                source: String::from("corrected_name"),
                target: String::from("name"),
            }],
        }
    }

    #[test]
    fn write_back_dry_run_never_mutates_and_keeps_the_snapshot_path() {
        let request = RequestEnvelope::new(
            "req-wb-1",
            Request::WriteBack(WriteBackRequest {
                connection: connection(),
                auth: json!({ "password": "secret" }),
                plan: write_back_plan(),
                mode: WriteBackMode::DryRun,
                activity_kind: ledger_types::ActivityKind::Apply,
                batch_dir: String::from("/tmp/work/.ledger/results/_batch"),
                snapshot_dir: Some(String::from("/tmp/work/.ledger/snapshots/wb-1")),
            }),
        );
        let line = serde_json::to_string(&request).expect("serialized");
        assert!(line.contains("\"command\":\"writeBack\""));
        assert!(line.contains("\"mode\":\"dryRun\""));
        assert!(line.contains("\"activityKind\":\"apply\""));
        // WriteStrategy serializes as camelCase (ADR-015); the plan uses
        // UpdateListed, not a bare "operation":"update".
        assert!(line.contains("\"strategy\":\"updateListed\""));
        assert!(line.contains("\"snapshotDir\""));

        let parsed: RequestEnvelope = serde_json::from_str(&line).expect("parsed");
        let Request::WriteBack(req) = &parsed.request else {
            panic!("expected writeBack request");
        };
        assert_eq!(req.mode, WriteBackMode::DryRun);
        assert_eq!(req.plan, write_back_plan());
        // Dry-run carries a snapshot directory so the host can capture the
        // before-image; execute does not (the snapshot already exists).
        assert!(req.snapshot_dir.is_some());
    }

    #[test]
    fn write_back_execute_reports_written_rows_and_carries_no_snapshot_dir() {
        let request = RequestEnvelope::new(
            "req-wb-2",
            Request::WriteBack(WriteBackRequest {
                connection: connection(),
                auth: json!({}),
                plan: write_back_plan(),
                mode: WriteBackMode::Execute,
                activity_kind: ledger_types::ActivityKind::Apply,
                batch_dir: String::from("/tmp/work/.ledger/results/_batch"),
                snapshot_dir: None,
            }),
        );
        let line = serde_json::to_string(&request).expect("serialized");
        assert!(line.contains("\"mode\":\"execute\""));
        // Execute must not re-snapshot: the field is absent from the line.
        assert!(!line.contains("snapshotDir"));

        let response = ResponseEnvelope::succeeded(
            "req-wb-2",
            Response::WriteBack(WriteBackResponse {
                mode: WriteBackMode::Execute,
                affected_rows: 42,
                written_rows: 42,
                inserted_rows: None,
                updated_rows: None,
                deleted_rows: Some(0),
                before_image_path: Some(String::from(".ledger/snapshots/wb-1/before.parquet")),
            }),
        );
        let line = serde_json::to_string(&response).expect("serialized");
        assert!(line.contains("\"command\":\"writeBack\""));
        assert!(line.contains("\"writtenRows\":42"));

        let parsed: ResponseEnvelope = serde_json::from_str(&line).expect("parsed");
        let Response::WriteBack(body) = parsed.body().expect("body") else {
            panic!("expected writeBack response");
        };
        assert_eq!(body.affected_rows, 42);
        assert_eq!(body.written_rows, 42);
    }
}
