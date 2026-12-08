//! MCP (Model Context Protocol) adapter connector (ADR-020 decision three).
//!
//! One `McpSource` is the universal implementation for any connection whose
//! `backend` is `Mcp { url }`. The connector speaks HTTPS JSON-RPC over the
//! Streamable HTTP transport, performs the `initialize` handshake, and infers
//! the server's role from `list_tools`:
//!
//! - **Data servers** (e.g. Snowflake MCP exposing `sql_exec_tool`): rows
//!   returned by a tool call materialize as Parquet batches through the shared
//!   `RowStream` / `BatchSink` pipeline, exactly like native extraction.
//! - **Action servers** (e.g. Slack / GitHub MCP): results return inline to
//!   the caller and never land in a batch.
//!
//! The server kind is not declared by the user; it is inferred from the tool
//! semantics (ADR-020 decision three) and recorded in the call outcome.
//!
//! Deliver runs through the same data tool. Snowflake's `SYSTEM_EXECUTE_SQL`
//! tool is read-only by default (`config.read_only: true`); once the server is
//! configured with `read_only: false` the same tool executes DML/DDL, which is
//! the write path here. Because an SQL tool call carries no bind parameters,
//! every statement is assembled by [`sql`] with inline literals.
//!
//! Ad-hoc queries and the post-write row-count check are parsed as one
//! read-only query before any tool is called. A writable tool may execute that
//! validated query, but it can never receive DML/DDL through this path. A
//! request carrying bind parameters fails closed because an MCP call has
//! nowhere to bind them.

mod mutate;
mod query;
mod rows;
mod session;
mod sql;
mod tools;
mod transport;

use std::collections::HashMap;

use async_trait::async_trait;
use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_parquet_io::BatchSink;
use ledger_types::{
    Catalog, ColumnSchema, Connection, ConnectionKind, Resource, ResourceKind, WriteMode,
};
use serde_json::json;

use mutate::dispatch;
use query::validate_read_only_statement;
use rows::{convert, extract_rows, infer_columns, rows_of};
use session::SqlSession;
use tools::{find_tool, sql_execution_tool, sql_query_tool, tool_kind, ToolKind};
use transport::{backend_url, Transport};

use crate::connector::{
    batch_failure, read_processed_batch, CallToolOutcome, Connector, DeliverOutcome,
    DeliverRequest, ExtractOutcome, ExtractionRequest, QueryOutcome, QueryRequest, QuerySink,
    ResolvedAuth, RowStream,
};

/// One universal MCP-backed connection.
///
/// The connector itself is transport-level: every call carries the concrete
/// `Connection` (including its `Transport::Mcp { url }`) so a single instance
/// serves every MCP connection.
#[derive(Default)]
pub struct McpSource;

#[async_trait]
impl Connector for McpSource {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::Mcp
    }

    async fn discover(
        &self,
        connection: &Connection,
        auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        let url = backend_url(connection)?;
        let mut transport = Transport::connect(&url, auth).await?;
        let tools = transport.list_tools().await?;

        let mut resources = Vec::with_capacity(tools.len());
        for tool in &tools {
            // The inferred role is carried on the catalog itself so it is
            // persisted with the connection's discovery record instead of
            // living only in host memory (ADR-020 decision three).
            let kind = match tool_kind(tool) {
                ToolKind::Data => ResourceKind::Table,
                ToolKind::Action => ResourceKind::McpAction,
            };
            resources.push(Resource {
                resource: tool.name.clone(),
                kind,
                write_mode: WriteMode::Append,
                // A data tool's columns only exist once its statement runs, so
                // discovery declares none: extraction is schema-on-read.
                schema: None,
                primary_key: Vec::new(),
            });
        }
        let fingerprint = serde_json::to_string(&resources)
            .map(|text| ledger_types::sha256_hex(text.as_bytes()))
            .map_err(|error| {
                ConnectorError::new(
                    ErrorCode::Internal,
                    format!("catalog encoding failed: {error}"),
                )
            })?;
        Ok(Catalog {
            connection_id: connection.connection_id.clone(),
            resources,
            discovered_at: chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            fingerprint,
        })
    }

    async fn extract(
        &self,
        request: &ExtractionRequest<'_>,
        auth: &ResolvedAuth,
        sink: &mut BatchSink,
    ) -> Result<ExtractOutcome, ConnectorError> {
        let connection = request.connection;
        let url = backend_url(connection)?;
        let mut transport = Transport::connect(&url, auth).await?;
        let tools = transport.list_tools().await?;
        let tool = find_tool(&tools, request.resource)?;
        if tool_kind(tool) != ToolKind::Data {
            return Err(invalid(format!(
                "tool `{}` is an action tool, not a data source; use callTool",
                request.resource
            )));
        }

        // The staged schema declares the columns the control plane committed
        // to; a schema-on-read request leaves it empty and the tool's own
        // result set defines the shape instead.
        let empty = json!({});
        let arguments = request.arguments.unwrap_or(&empty);
        let outcome = transport.call_tool(request.resource, arguments).await?;
        let rows = extract_rows(&outcome)?;
        let columns: Vec<ColumnSchema> = if request.schema.is_empty() {
            infer_columns(&outcome, &rows)?
        } else {
            request.schema.to_vec()
        };
        let schema = columns.as_slice();
        sink.declare_schema(schema)
            .map_err(|error| ConnectorError::new(error.code(), error.message()))?;

        let mut stream = RowStream::new();
        for row in &rows {
            if row.len() != schema.len() {
                return Err(ConnectorError::new(
                    ErrorCode::TypeMismatch,
                    format!(
                        "row has {} values but the schema declares {}",
                        row.len(),
                        schema.len()
                    ),
                ));
            }
            let mut values = Vec::with_capacity(schema.len());
            for (index, column) in schema.iter().enumerate() {
                values.push(convert(&row[index], column)?);
            }
            stream.push_batch(values, schema, sink)?;
        }
        stream.finish_batch(schema, sink)?;
        Ok(ExtractOutcome::default())
    }

    async fn query(
        &self,
        request: &QueryRequest<'_>,
        auth: &ResolvedAuth,
        sink: &mut QuerySink,
    ) -> Result<QueryOutcome, ConnectorError> {
        validate_read_only_statement(request.sql)?;
        // The managed MCP SQL tool takes one statement string; a positional
        // parameter has nowhere to go, so a request carrying one fails closed
        // instead of silently dropping it.
        if !request.params.is_empty() {
            return Err(invalid(
                "an MCP SQL tool takes no bind parameters; inline the values into the statement",
            ));
        }
        let url = backend_url(request.connection)?;
        let mut transport = Transport::connect(&url, auth).await?;
        let tools = transport.list_tools().await?;
        let (tool, argument) = sql_query_tool(&tools)?;
        let mut session = SqlSession {
            transport: &mut transport,
            tool: tool.name.as_str(),
            argument: &argument,
        };
        let outcome = session.run(request.sql).await?;
        let rows = rows_of(&outcome).unwrap_or_default();
        // The result set declares its own shape: an ad-hoc query has no
        // committed schema, exactly like schema-on-read extraction.
        let columns = infer_columns(&outcome, &rows)?;
        sink.begin(&columns).map_err(batch_failure)?;

        let max_rows = request.max_rows as usize;
        let truncated = rows.len() > max_rows;
        let mut stream = RowStream::new();
        for row in rows.iter().take(max_rows) {
            if row.len() != columns.len() {
                return Err(invalid(format!(
                    "the MCP SQL tool returned a row with {} values but {} columns",
                    row.len(),
                    columns.len()
                )));
            }
            let mut values = Vec::with_capacity(columns.len());
            for (index, column) in columns.iter().enumerate() {
                values.push(convert(&row[index], column)?);
            }
            stream.push(values, |batch| {
                sink.write(&columns, batch).map_err(batch_failure)?;
                Ok(batch.len() as u64)
            })?;
        }
        stream.finish(|batch| {
            sink.write(&columns, batch).map_err(batch_failure)?;
            Ok(batch.len() as u64)
        })?;
        Ok(QueryOutcome { truncated })
    }

    async fn call_tool(
        &self,
        request: &crate::connector::CallToolRequest<'_>,
        auth: &ResolvedAuth,
    ) -> Result<CallToolOutcome, ConnectorError> {
        let url = backend_url(request.connection)?;
        let mut transport = Transport::connect(&url, auth).await?;
        let tools = transport.list_tools().await?;
        let tool = find_tool(&tools, request.name)?;
        if tool_kind(tool) != ToolKind::Action {
            return Err(invalid(format!(
                "tool `{}` returns rows; it is extracted, not called",
                request.name
            )));
        }
        let outcome = transport.call_tool(request.name, request.arguments).await?;
        Ok(CallToolOutcome {
            content: outcome.content,
            is_error: outcome.is_error,
        })
    }

    async fn deliver(
        &self,
        request: &DeliverRequest<'_>,
        auth: &ResolvedAuth,
    ) -> Result<DeliverOutcome, ConnectorError> {
        let url = backend_url(request.connection)?;
        let mut transport = Transport::connect(&url, auth).await?;
        let tools = transport.list_tools().await?;
        // Fail closed before reading the batch: without a writable SQL tool
        // there is nothing this pass could do, and the error should name the
        // server configuration that unlocks writes.
        let (tool, argument) = sql_execution_tool(&tools)?;

        let target = sql::target(&request.plan.target_table)?;
        let (batch_schema, rows) = read_processed_batch(request.rows_dir)?;
        let source_index: HashMap<&str, usize> = batch_schema
            .iter()
            .enumerate()
            .map(|(index, column)| (column.name.as_str(), index))
            .collect();

        let mut session = SqlSession {
            transport: &mut transport,
            tool: tool.name.as_str(),
            argument: &argument,
        };
        dispatch(
            &mut session,
            &target,
            request.plan,
            request.mode,
            request.should_backup,
            &rows,
            &source_index,
        )
        .await
    }
}

fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}
