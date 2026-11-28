//! Connector implementations loaded by the host process (ADR-012 decision
//! three).
//!
//! The control plane never links these types; it only speaks the wire protocol.

use std::path::PathBuf;

use async_trait::async_trait;
use ledger_connector_protocol::{ConnectorError, ErrorCode, QueryMode, WriteBackMode};
use ledger_parquet_io::{read_table, record_batch, BatchError, BatchSink, BatchSummary, Row};
use ledger_types::{Catalog, ColumnSchema, Connection, ConnectionKind, WriteBackPlan};
use serde_json::Value;

/// Credentials resolved for one call; never persisted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAuth {
    pub material: String,
}

impl ResolvedAuth {
    pub fn none() -> Self {
        Self {
            material: String::new(),
        }
    }
}

/// One staged extraction handed to a connector.
#[derive(Debug)]
pub struct ExtractionRequest<'a> {
    pub connection: &'a Connection,
    /// Resource name from the catalog; the kind comes from the connection.
    pub resource: &'a str,
    /// Canonical schema the control plane committed to (ADR-015).
    pub schema: &'a [ColumnSchema],
    /// Start watermark; opaque to the transport.
    pub watermark: Option<&'a Value>,
}

/// Where the connector stopped; persisted only after the control plane commits.
#[derive(Debug, Clone, Default)]
pub struct ExtractOutcome {
    pub watermark_after: Option<Value>,
}

/// One read-only statement.
#[derive(Debug)]
pub struct QueryRequest<'a> {
    pub connection: &'a Connection,
    pub sql: &'a str,
    pub params: Vec<Value>,
    pub max_rows: u64,
    /// Preview keeps the first `max_rows` rows; materialized requires a full
    /// result.
    pub mode: QueryMode,
}

/// What the connector observed beyond the rows it wrote.
#[derive(Debug, Clone, Copy, Default)]
pub struct QueryOutcome {
    /// Whether the source held more rows than `max_rows`.
    pub truncated: bool,
}

/// One write-back pass the host asks a connector to perform (ADR-019).
///
/// The processed Parquet batch lives on the host; the connector reads it,
/// resolves the plan against its target, and reports how many rows it would
/// touch (dry-run) or actually touched (execute).
#[derive(Debug)]
pub struct WriteBackRequest<'a> {
    pub connection: &'a Connection,
    pub plan: &'a WriteBackPlan,
    pub mode: WriteBackMode,
    /// Absolute directory holding the processed Parquet batch.
    pub batch_dir: &'a str,
    /// Absolute directory the connector may write the before-image snapshot
    /// into; `None` when the caller did not ask for one (e.g. execute of
    /// `Insert`).
    pub snapshot_dir: Option<&'a str>,
}

/// One restore pass (ADR-028 decision one).
///
/// Restore replays a content-addressed snapshot parquet back into the target
/// table using the supplied plan. It is an independent operation — not a
/// reverse write-back pass. The plan's `strategy` is a runtime parameter the
/// caller chooses to match the snapshot's semantics.
#[derive(Debug)]
pub struct RestoreRequest<'a> {
    pub connection: &'a Connection,
    pub plan: &'a WriteBackPlan,
    /// Absolute path of the snapshot parquet to replay.
    pub snapshot_path: &'a str,
}

/// What one write-back pass reported.
#[derive(Debug, Clone, Default)]
pub struct WriteBackOutcome {
    /// Rows the pass touched (or would touch, on dry-run).
    pub affected_rows: u64,
    /// Rows actually persisted; `0` on dry-run.
    pub written_rows: u64,
    /// Inserted row count; `None` when the strategy cannot split insert from
    /// update (upsert classes), `Some(0)` when the strategy does not insert.
    pub inserted_rows: Option<u64>,
    /// Updated row count; `None` when the strategy cannot split insert from
    /// update (upsert classes), `Some(0)` when the strategy does not update.
    pub updated_rows: Option<u64>,
    /// Deleted row count; `None` when the strategy cannot report it,
    /// `Some(0)` when the strategy does not delete.
    pub deleted_rows: Option<u64>,
    /// Workspace-relative path of the before-image snapshot, when captured.
    pub before_image_path: Option<String>,
}

/// One action-style tool invocation (ADR-020 decision one).
///
/// The result is not materialized into Parquet; it returns inline to the
/// caller. First-party connectors refuse it (`call_tool` default); only the
/// MCP adapter implements it.
#[derive(Debug)]
pub struct CallToolRequest<'a> {
    pub connection: &'a Connection,
    /// Tool name as exposed by the server's `list_tools`.
    pub name: &'a str,
    /// Tool arguments; null when the tool takes none.
    pub arguments: &'a serde_json::Value,
}

/// What one action-style invocation returned.
#[derive(Debug, Clone)]
pub struct CallToolOutcome {
    /// MCP `content` blocks, passed through verbatim.
    pub content: Vec<serde_json::Value>,
    /// The server reported a tool-level failure (not a transport failure).
    pub is_error: bool,
}

/// Parquet destination of one query; the host owns the file, the connector only
/// appends rows of the schema it declares with `begin`.
pub struct QuerySink {
    path: PathBuf,
    max_rows: u64,
    schema: Option<Vec<ColumnSchema>>,
    sink: Option<BatchSink>,
}

/// What one query wrote.
#[derive(Debug)]
pub struct WrittenQuery {
    pub columns: Vec<ColumnSchema>,
    pub summary: BatchSummary,
}

impl QuerySink {
    pub fn new(path: PathBuf, max_rows: u64) -> Self {
        Self {
            path,
            max_rows,
            schema: None,
            sink: None,
        }
    }

    /// Declares the columns before the first write. Idempotent for an equal
    /// schema; a different one is a `SCHEMA_MISMATCH`.
    pub fn begin(&mut self, columns: &[ColumnSchema]) -> Result<(), BatchError> {
        match &self.schema {
            Some(schema) if schema != columns => Err(BatchError::Data {
                code: ErrorCode::SchemaMismatch,
                message: String::from("query columns changed between batches"),
            }),
            Some(_) => Ok(()),
            None => {
                self.sink = Some(BatchSink::create_with_max_rows(
                    &self.path,
                    columns,
                    Some(self.max_rows),
                )?);
                self.schema = Some(columns.to_vec());
                Ok(())
            }
        }
    }

    /// Appends one batch; the schema must match the one declared with `begin`.
    pub fn write(&mut self, columns: &[ColumnSchema], rows: &[Row]) -> Result<(), BatchError> {
        self.begin(columns)?;
        let batch = record_batch(columns, rows)?;
        self.sink
            .as_mut()
            .ok_or_else(|| BatchError::Data {
                code: ErrorCode::Internal,
                message: String::from("query sink is not open"),
            })?
            .write(&batch)
    }

    /// Closes the file. A connector that wrote no rows still calls `begin`, so
    /// an empty result keeps its schema.
    pub fn finish(self) -> Result<WrittenQuery, BatchError> {
        let columns = self.schema.ok_or_else(|| BatchError::Data {
            code: ErrorCode::Internal,
            message: String::from("query produced no schema"),
        })?;
        let sink = self.sink.ok_or_else(|| BatchError::Data {
            code: ErrorCode::Internal,
            message: String::from("query sink is not open"),
        })?;
        Ok(WrittenQuery {
            columns,
            summary: sink.finish()?,
        })
    }
}

/// Maps a batch failure onto the shared wire codes.
///
/// Connectors write through a `BatchSink`, so their `?` paths need this
/// conversion; `BatchError` itself cannot know the wire type.
pub fn batch_failure(error: BatchError) -> ConnectorError {
    match error {
        BatchError::Data { code, message } => ConnectorError::new(code, message),
        BatchError::Io(error) => ConnectorError::new(ErrorCode::Internal, error.to_string()),
    }
}

/// Reads the processed Parquet batch a write-back plan writes from.
///
/// The control plane stages one batch directory per extraction; this helper
/// takes the first `.parquet` entry in it. Shared across all connectors so
/// they do not each re-implement the directory scan.
pub fn read_processed_batch(
    batch_dir: &str,
) -> Result<(Vec<ColumnSchema>, Vec<Row>), ConnectorError> {
    let dir = std::path::Path::new(batch_dir);
    if !dir.is_dir() {
        return Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            format!("batch directory `{batch_dir}` does not exist"),
        ));
    }
    let file = std::fs::read_dir(dir)
        .map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot read batch directory: {error}"),
            )
        })?
        .flatten()
        .find(|entry| entry.file_name().to_string_lossy().ends_with(".parquet"))
        .ok_or_else(|| {
            ConnectorError::new(
                ErrorCode::InvalidRequest,
                format!("no parquet file in batch directory `{batch_dir}`"),
            )
        })?
        .path();
    read_table(&file).map_err(batch_failure)
}

/// Rows buffered between a source cursor and one Parquet write.
///
/// Every connector that streams rows into a sink hand-wrote the same buffer:
/// push a row, flush when the buffer reaches `WRITE_BATCH`, then flush the
/// remainder. `RowStream` centralizes that loop so the connectors only
/// translate source rows into `ScalarValue`s.
pub const WRITE_BATCH: usize = 1_000;

/// Buffers normalized rows and flushes them into a sink once the buffer fills.
///
/// Two sink shapes exist: `BatchSink.write` takes a pre-built `RecordBatch`
/// (the extraction path), while `QuerySink.write` takes `&[Row]` and builds
/// the batch itself (the query path). `RowStream` is generic over the flush
/// closure so both paths share the same buffering logic. It stores only the
/// buffer, not the schema, so it can outlive the borrowed schema that the
/// caller keeps in its own variable.
pub struct RowStream {
    buffer: Vec<Row>,
}

impl RowStream {
    /// Starts an empty stream.
    pub fn new() -> Self {
        Self {
            buffer: Vec::with_capacity(WRITE_BATCH),
        }
    }

    /// Appends one row; flushes automatically when the buffer fills.
    ///
    /// `flush` receives the buffered rows (at most `WRITE_BATCH`) and returns
    /// the number of rows it actually wrote, or an error.
    pub fn push(
        &mut self,
        row: Row,
        mut flush: impl FnMut(&[Row]) -> Result<u64, ConnectorError>,
    ) -> Result<(), ConnectorError> {
        self.buffer.push(row);
        if self.buffer.len() == WRITE_BATCH {
            flush(&self.buffer)?;
            self.buffer.clear();
        }
        Ok(())
    }

    /// Flushes whatever rows remain in the buffer. Must be called once after
    /// the source is exhausted.
    pub fn finish(
        self,
        flush: impl FnOnce(&[Row]) -> Result<u64, ConnectorError>,
    ) -> Result<(), ConnectorError> {
        if !self.buffer.is_empty() {
            flush(&self.buffer)?;
        }
        Ok(())
    }

    /// Appends one row, flushing straight into `sink` once the buffer fills.
    ///
    /// The shared extraction-path flush: build one Arrow batch from the
    /// buffered rows and write it through `sink`. Connectors that stream rows
    /// into a `BatchSink` use this instead of hand-rolling the closure so the
    /// `record_batch` → `sink.write` pipeline lives in one place.
    pub fn push_batch(
        &mut self,
        row: Row,
        columns: &[ColumnSchema],
        sink: &mut BatchSink,
    ) -> Result<(), ConnectorError> {
        self.push(row, |rows| {
            let batch = record_batch(columns, rows).map_err(batch_failure)?;
            sink.write(&batch).map_err(batch_failure)?;
            Ok(rows.len() as u64)
        })
    }

    /// Flushes the remainder straight into `sink`; the extraction-path twin
    /// of [`Self::push_batch`].
    pub fn finish_batch(
        self,
        columns: &[ColumnSchema],
        sink: &mut BatchSink,
    ) -> Result<(), ConnectorError> {
        self.finish(|rows| {
            let batch = record_batch(columns, rows).map_err(batch_failure)?;
            sink.write(&batch).map_err(batch_failure)?;
            Ok(rows.len() as u64)
        })
    }
}

impl Default for RowStream {
    fn default() -> Self {
        Self::new()
    }
}

/// One source kind the host can serve.
#[async_trait]
pub trait Connector: Send + Sync {
    fn kind(&self) -> ConnectionKind;

    async fn discover(
        &self,
        connection: &Connection,
        auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError>;

    /// Extracts a batch from the source into `sink` (ADR-011).
    ///
    /// "Extract" means: pull rows from the source, decode them into the
    /// canonical logical type, stream them into parquet via the sink, and
    /// report the cursor the next extraction should resume from. This is
    /// the E in ETL — no transform happens here, the sink is the only writer.
    async fn extract(
        &self,
        request: &ExtractionRequest<'_>,
        auth: &ResolvedAuth,
        sink: &mut BatchSink,
    ) -> Result<ExtractOutcome, ConnectorError>;

    /// Streams rows into `sink`. In `Preview` mode the connector writes at most
    /// `request.max_rows` rows and reports whether more existed; in
    /// `Materialized` mode it writes every row and lets the sink reject a result
    /// above the cap.
    async fn query(
        &self,
        request: &QueryRequest<'_>,
        auth: &ResolvedAuth,
        sink: &mut QuerySink,
    ) -> Result<QueryOutcome, ConnectorError>;

    /// Applies (or previews) a write-back plan against the target (ADR-019).
    ///
    /// `DryRun` must never mutate the target: it counts affected rows and,
    /// for `Update`, captures the before-image into `snapshot_dir`. `Execute`
    /// applies the plan and reports what actually changed.
    ///
    /// The default implementation refuses the pass so connectors that have not
    /// opted into writes fail closed instead of silently no-oping.
    async fn write_back(
        &self,
        _request: &WriteBackRequest<'_>,
        _auth: &ResolvedAuth,
    ) -> Result<WriteBackOutcome, ConnectorError> {
        Err(ConnectorError::new(
            ErrorCode::UnsupportedType,
            "this connector does not support write-back",
        ))
    }

    /// Replays a snapshot parquet back into the target table using the plan
    /// supplied by the caller (ADR-028 decision one).
    ///
    /// Restore is an independent operation — it reads the snapshot file the
    /// caller points at and writes its rows into the target. The plan's
    /// `strategy` is a runtime parameter chosen by the caller to match the
    /// snapshot's semantics.
    ///
    /// The default implementation refuses the pass so connectors that have
    /// not opted into restore fail closed instead of silently no-oping.
    async fn restore(
        &self,
        _request: &RestoreRequest<'_>,
        _auth: &ResolvedAuth,
    ) -> Result<WriteBackOutcome, ConnectorError> {
        Err(ConnectorError::new(
            ErrorCode::UnsupportedType,
            "this connector does not support restore",
        ))
    }

    /// Calls one action-style tool (ADR-020 decision one).
    ///
    /// The default implementation refuses the call so first-party connectors
    /// fail closed; only the MCP adapter implements it.
    async fn call_tool(
        &self,
        _request: &CallToolRequest<'_>,
        _auth: &ResolvedAuth,
    ) -> Result<CallToolOutcome, ConnectorError> {
        Err(ConnectorError::new(
            ErrorCode::UnsupportedType,
            "this connector does not support action-style tool calls",
        ))
    }
}
