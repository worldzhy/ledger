//! Connector implementations loaded by the host process (ADR-012 decision
//! three).
//!
//! The control plane never links these types; it only speaks the wire protocol.

use std::path::PathBuf;

use async_trait::async_trait;
use ledger_batch::{record_batch, BatchError, BatchSink, BatchSummary, Row};
use ledger_connector_protocol::{ConnectorError, ErrorCode, QueryMode};
use ledger_core::{Catalog, ColumnSchema, Connection, ConnectionKind};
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
    /// Start cursor; opaque to the transport.
    pub cursor: Option<&'a Value>,
}

/// Where the connector stopped; persisted only after the control plane commits.
#[derive(Debug, Clone, Default)]
pub struct ReadOutcome {
    pub cursor_after: Option<Value>,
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

/// One source kind the host can serve.
#[async_trait]
pub trait Connector: Send + Sync {
    fn kind(&self) -> ConnectionKind;

    async fn discover(
        &self,
        connection: &Connection,
        auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError>;

    /// Streams rows into `sink`; the sink is the only writer.
    async fn read(
        &self,
        request: &ExtractionRequest<'_>,
        auth: &ResolvedAuth,
        sink: &mut BatchSink,
    ) -> Result<ReadOutcome, ConnectorError>;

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
}
