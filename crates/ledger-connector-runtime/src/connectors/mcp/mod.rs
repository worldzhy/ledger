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

mod sql;

use std::collections::HashMap;
use std::time::Duration;

use async_trait::async_trait;
use ledger_connector_protocol::{ConnectorError, DeliverMode, ErrorCode};
use ledger_parquet_io::{record_batch, BatchSink, Row};
use ledger_types::{
    Catalog, ColumnSchema, Connection, ConnectionKind, ConnectionTransport, DeliverPlan,
    LogicalType, Resource, ResourceKind, ScalarValue, WriteMode, WriteStrategy,
};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlparser::ast::{Query, SetExpr, Statement};
use sqlparser::dialect::GenericDialect;
use sqlparser::parser::Parser;

use crate::connector::{
    batch_failure, read_processed_batch, CallToolOutcome, Connector, DeliverOutcome,
    DeliverRequest, ExtractOutcome, ExtractionRequest, QueryOutcome, QueryRequest, QuerySink,
    ResolvedAuth, RowStream,
};

/// Request budget for one JSON-RPC call; a slow action server must not hold
/// the connection lock forever.
const RPC_TIMEOUT: Duration = Duration::from_secs(60);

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
        // server configuration that unlocks it.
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

/// One deliver pass routed through a writable MCP SQL tool.
struct SqlSession<'a> {
    transport: &'a mut Transport,
    tool: &'a str,
    /// Name of the tool's SQL statement parameter, read from its input schema.
    argument: &'a str,
}

impl SqlSession<'_> {
    /// Runs one statement and returns its result.
    async fn run(&mut self, statement: &str) -> Result<CallToolResult, ConnectorError> {
        let arguments = json!({ self.argument: statement });
        let outcome = self.transport.call_tool(self.tool, &arguments).await?;
        if outcome.is_error {
            return Err(invalid(format!(
                "the MCP SQL tool rejected the statement: {}",
                content_text(&outcome)
            )));
        }
        Ok(outcome)
    }

    /// Runs one `SELECT COUNT(*)` and returns its number.
    async fn count(&mut self, statement: &str) -> Result<u64, ConnectorError> {
        let outcome = self.run(statement).await?;
        let rows = rows_of(&outcome).ok_or_else(|| {
            ConnectorError::new(
                ErrorCode::UnsupportedFormat,
                "the MCP SQL tool returned no row for a count query",
            )
        })?;
        rows.first()
            .and_then(|row| row.first())
            .and_then(count_of)
            .ok_or_else(|| {
                ConnectorError::new(
                    ErrorCode::UnsupportedFormat,
                    "the MCP SQL tool returned a count that is not a number",
                )
            })
    }
}

/// Flattens a tool result into text for an error message.
fn content_text(outcome: &CallToolResult) -> String {
    outcome
        .content
        .iter()
        .map(|block| {
            block
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_string)
                .unwrap_or_else(|| block.to_string())
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Reads one count out of a JSON value, accepting the numeric shapes a data
/// server may use (a number, a numeric string, or an object holding one).
fn count_of(value: &Value) -> Option<u64> {
    match value {
        Value::Number(number) => number
            .as_u64()
            .or_else(|| number.as_i64().map(|count| count.max(0) as u64))
            .or_else(|| number.as_f64().map(|count| count.max(0.0) as u64)),
        Value::String(text) => text.trim().parse().ok(),
        Value::Object(object) => object.values().find_map(count_of),
        _ => None,
    }
}

/// Picks the SQL tool a delivery drives (ADR-020 decision two).
///
/// A writable SQL tool is identified by its advertised input schema: it takes a
/// string statement parameter (`sql` for Snowflake's `SYSTEM_EXECUTE_SQL`,
/// optionally `statement` / `query` for a custom tool). A tool annotated
/// `readOnlyHint: true` is skipped; when every SQL tool is read-only the pass
/// fails closed with the server configuration that unlocks writes, mirroring
/// Snowflake's `SYSTEM_EXECUTE_SQL` `config.read_only` (default `true`).
///
/// An absent annotation means "writable": Snowflake only documents annotation
/// overrides for `GENERIC` / `CORTEX_AGENT_RUN` tools, and the SQL tool enforces
/// read-only mode server-side anyway.
fn sql_execution_tool<'a>(
    tools: &'a [ToolDescription],
) -> Result<(&'a ToolDescription, String), ConnectorError> {
    let candidates = sql_candidates(tools);
    if candidates.is_empty() {
        return Err(invalid(
            "the MCP server exposes no tool taking a SQL statement (`sql`); a delivery needs the Snowflake SYSTEM_EXECUTE_SQL tool",
        ));
    }
    for (tool, argument) in candidates {
        if !tool.is_read_only() {
            return Ok((tool, argument));
        }
    }
    Err(invalid(
        "every SQL tool is annotated readOnlyHint: true, so no delivery can be written; configure the MCP server's SYSTEM_EXECUTE_SQL tool with `config.read_only: false`",
    ))
}

/// Admits exactly one read-only SQL query.
///
/// Tool annotations describe server capabilities, but they are not a statement
/// boundary: even a writable SQL tool receives only a statement that parsed as
/// a read-only query. The walk descends into CTEs and set operations, so a
/// data-modifying CTE (`WITH d AS (DELETE ...) SELECT ...`) and `SELECT ... INTO`
/// fail too. DML, DDL, configuration commands, empty input and multiple
/// statements all fail before the first MCP RPC.
fn validate_read_only_statement(sql: &str) -> Result<(), ConnectorError> {
    let statements = Parser::parse_sql(&GenericDialect {}, sql).map_err(|error| {
        invalid(format!(
            "an MCP query must be one valid read-only SELECT statement: {error}"
        ))
    })?;
    if let [Statement::Query(query)] = statements.as_slice() {
        if query_is_read_only(query) {
            return Ok(());
        }
    }
    Err(invalid(
        "an MCP query must contain exactly one read-only SELECT statement; DML, DDL, SELECT ... INTO and multiple statements are not allowed",
    ))
}

/// A query is read-only when every CTE and every set-operation arm is.
fn query_is_read_only(query: &Query) -> bool {
    let ctes_read_only = query.with.as_ref().is_none_or(|with| {
        with.cte_tables
            .iter()
            .all(|cte| query_is_read_only(&cte.query))
    });
    ctes_read_only && body_is_read_only(&query.body)
}

fn body_is_read_only(body: &SetExpr) -> bool {
    match body {
        SetExpr::Select(select) => select.into.is_none(),
        SetExpr::Query(query) => query_is_read_only(query),
        SetExpr::SetOperation { left, right, .. } => {
            body_is_read_only(left) && body_is_read_only(right)
        }
        SetExpr::Values(_) => true,
        // `Insert`/`Update`/`Delete`/`Merge` and anything added later fail
        // closed rather than being assumed harmless.
        _ => false,
    }
}

/// Picks the SQL tool an ad-hoc query drives.
///
/// A read-only tool is preferred. A writable tool is an acceptable fallback
/// only because [`validate_read_only_statement`] has already rejected every
/// statement except one read-only query.
fn sql_query_tool<'a>(
    tools: &'a [ToolDescription],
) -> Result<(&'a ToolDescription, String), ConnectorError> {
    let candidates = sql_candidates(tools);
    if candidates.is_empty() {
        return Err(invalid(
            "the MCP server exposes no tool taking a SQL statement (`sql`)",
        ));
    }
    if let Some(found) = candidates.iter().find(|(tool, _)| tool.is_read_only()) {
        return Ok((found.0, found.1.clone()));
    }
    let (tool, argument) = &candidates[0];
    Ok((tool, argument.clone()))
}

/// Every tool taking a SQL statement, in server order.
fn sql_candidates(tools: &[ToolDescription]) -> Vec<(&ToolDescription, String)> {
    tools
        .iter()
        .filter_map(|tool| sql_argument(tool).map(|argument| (tool, argument)))
        .collect()
}

/// The name of the tool's SQL statement parameter, when it takes one.
fn sql_argument(tool: &ToolDescription) -> Option<String> {
    let properties = tool.input_schema.as_ref()?.get("properties")?.as_object()?;
    for name in ["sql", "statement", "query"] {
        if let Some(schema) = properties.get(name) {
            if schema.get("type").and_then(Value::as_str) == Some("string") {
                return Some(name.to_string());
            }
        }
    }
    None
}

/// Runs one plan through the SQL tool, mirroring the PostgreSQL strategies:
/// the same dry-run measurement, the same outcome shape.
#[allow(clippy::too_many_arguments)]
async fn dispatch(
    session: &mut SqlSession<'_>,
    target: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    should_backup: bool,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    match plan.strategy {
        WriteStrategy::UpdateListed => {
            update_listed(
                session,
                target,
                plan,
                mode,
                should_backup,
                rows,
                source_index,
            )
            .await
        }
        WriteStrategy::UpdateAndDeleteNotListed => {
            let base = update_listed(
                session,
                target,
                plan,
                mode,
                should_backup,
                rows,
                source_index,
            )
            .await?;
            let deleted = delete_rows_not_listed(
                session,
                target,
                plan,
                mode == DeliverMode::Execute,
                rows,
                source_index,
            )
            .await?;
            Ok(merge_outcome(base, deleted))
        }
        WriteStrategy::InsertListed => {
            insert_listed(session, target, plan, mode, rows, source_index).await
        }
        WriteStrategy::InsertAndDeleteNotListed => {
            let base = insert_listed(session, target, plan, mode, rows, source_index).await?;
            let deleted = delete_rows_not_listed(
                session,
                target,
                plan,
                mode == DeliverMode::Execute,
                rows,
                source_index,
            )
            .await?;
            Ok(merge_outcome(base, deleted))
        }
        WriteStrategy::UpsertListed => {
            upsert_listed(session, target, plan, mode, rows, source_index).await
        }
        WriteStrategy::UpsertAndDeleteNotListed => {
            let base = upsert_listed(session, target, plan, mode, rows, source_index).await?;
            let deleted = delete_rows_not_listed(
                session,
                target,
                plan,
                mode == DeliverMode::Execute,
                rows,
                source_index,
            )
            .await?;
            Ok(merge_outcome(base, deleted))
        }
        WriteStrategy::DeleteListed => {
            delete_listed(
                session,
                target,
                plan,
                mode,
                should_backup,
                rows,
                source_index,
            )
            .await
        }
        WriteStrategy::DeleteAll => delete_all(session, target, mode, should_backup).await,
    }
}

/// Folds the "not listed" deletion count into the base strategy's outcome.
fn merge_outcome(base: DeliverOutcome, deleted: u64) -> DeliverOutcome {
    DeliverOutcome {
        affected_rows: base.affected_rows + deleted,
        written_rows: base.written_rows + deleted,
        inserted_rows: base.inserted_rows,
        updated_rows: base.updated_rows,
        deleted_rows: base.deleted_rows.map(|count| count + deleted),
        backup_id: base.backup_id,
    }
}

/// `UpdateListed`: measure the matched target rows, then update each batch row.
async fn update_listed(
    session: &mut SqlSession<'_>,
    target: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    should_backup: bool,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let affected = if rows.is_empty() {
        0
    } else {
        session
            .count(&sql::listed_count(target, plan, rows, source_index)?)
            .await?
    };

    let backup_id = if should_backup && !rows.is_empty() {
        capture_snapshot(
            session,
            sql::snapshot_listed(target, plan, rows, source_index)?,
        )
        .await?
    } else {
        None
    };

    if mode == DeliverMode::DryRun {
        return Ok(DeliverOutcome {
            affected_rows: affected,
            written_rows: 0,
            inserted_rows: Some(0),
            updated_rows: Some(affected),
            deleted_rows: Some(0),
            backup_id,
        });
    }

    for row in rows {
        session
            .run(&sql::update_statement(target, plan, row, source_index)?)
            .await?;
    }
    Ok(DeliverOutcome {
        affected_rows: affected,
        written_rows: affected,
        inserted_rows: Some(0),
        updated_rows: Some(affected),
        deleted_rows: Some(0),
        backup_id,
    })
}

/// `InsertListed`: insert every batch row.
async fn insert_listed(
    session: &mut SqlSession<'_>,
    target: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let affected = rows.len() as u64;
    if mode == DeliverMode::DryRun {
        return Ok(DeliverOutcome {
            affected_rows: affected,
            written_rows: 0,
            inserted_rows: Some(affected),
            updated_rows: Some(0),
            deleted_rows: Some(0),
            backup_id: None,
        });
    }
    for row in rows {
        session
            .run(&sql::insert_statement(target, plan, row, source_index)?)
            .await?;
    }
    Ok(DeliverOutcome {
        affected_rows: affected,
        written_rows: affected,
        inserted_rows: Some(affected),
        updated_rows: Some(0),
        deleted_rows: Some(0),
        backup_id: None,
    })
}

/// `UpsertListed`: `MERGE` every batch row, splitting insert from update by
/// measuring the matched key count before and after (ADR-022).
async fn upsert_listed(
    session: &mut SqlSession<'_>,
    target: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let batch_size = rows.len() as u64;
    let count_statement = if rows.is_empty() {
        None
    } else {
        Some(sql::listed_count(target, plan, rows, source_index)?)
    };

    let before = match &count_statement {
        Some(statement) => session.count(statement).await?,
        None => 0,
    };

    if mode == DeliverMode::DryRun {
        let inserted = batch_size.saturating_sub(before);
        return Ok(DeliverOutcome {
            affected_rows: batch_size,
            written_rows: 0,
            inserted_rows: Some(inserted),
            updated_rows: Some(before),
            deleted_rows: Some(0),
            backup_id: None,
        });
    }

    for row in rows {
        session
            .run(&sql::upsert_statement(target, plan, row, source_index)?)
            .await?;
    }

    let after = match &count_statement {
        Some(statement) => session.count(statement).await?,
        None => 0,
    };
    let inserted = after.saturating_sub(before);
    Ok(DeliverOutcome {
        affected_rows: batch_size,
        written_rows: batch_size,
        inserted_rows: Some(inserted),
        updated_rows: Some(batch_size.saturating_sub(inserted)),
        deleted_rows: Some(0),
        backup_id: None,
    })
}

/// `DeleteListed`: delete the target rows the batch lists.
async fn delete_listed(
    session: &mut SqlSession<'_>,
    target: &str,
    plan: &DeliverPlan,
    mode: DeliverMode,
    should_backup: bool,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<DeliverOutcome, ConnectorError> {
    let affected = if rows.is_empty() {
        0
    } else {
        session
            .count(&sql::listed_count(target, plan, rows, source_index)?)
            .await?
    };

    let backup_id = if should_backup && !rows.is_empty() {
        capture_snapshot(
            session,
            sql::snapshot_listed(target, plan, rows, source_index)?,
        )
        .await?
    } else {
        None
    };

    if mode == DeliverMode::DryRun {
        return Ok(DeliverOutcome {
            affected_rows: affected,
            written_rows: 0,
            inserted_rows: Some(0),
            updated_rows: Some(0),
            deleted_rows: Some(affected),
            backup_id,
        });
    }

    if !rows.is_empty() {
        session
            .run(&sql::delete_listed(target, plan, rows, source_index)?)
            .await?;
    }
    Ok(DeliverOutcome {
        affected_rows: affected,
        written_rows: affected,
        inserted_rows: Some(0),
        updated_rows: Some(0),
        deleted_rows: Some(affected),
        backup_id,
    })
}

/// `DeleteAll`: clear the target table; the batch is not read for values.
async fn delete_all(
    session: &mut SqlSession<'_>,
    target: &str,
    mode: DeliverMode,
    should_backup: bool,
) -> Result<DeliverOutcome, ConnectorError> {
    let affected = session.count(&sql::table_count(target)).await?;

    let backup_id = if should_backup {
        capture_snapshot(session, sql::snapshot_all(target)).await?
    } else {
        None
    };

    if mode == DeliverMode::DryRun {
        return Ok(DeliverOutcome {
            affected_rows: affected,
            written_rows: 0,
            inserted_rows: Some(0),
            updated_rows: Some(0),
            deleted_rows: Some(affected),
            backup_id,
        });
    }

    session.run(&sql::delete_all(target)).await?;
    Ok(DeliverOutcome {
        affected_rows: affected,
        written_rows: affected,
        inserted_rows: Some(0),
        updated_rows: Some(0),
        deleted_rows: Some(affected),
        backup_id,
    })
}

/// Deletes (or measures) the target rows the batch does not list.
async fn delete_rows_not_listed(
    session: &mut SqlSession<'_>,
    target: &str,
    plan: &DeliverPlan,
    execute: bool,
    rows: &[Row],
    source_index: &HashMap<&str, usize>,
) -> Result<u64, ConnectorError> {
    // An empty batch lists nothing, so every target row is "not listed".
    let count = if rows.is_empty() {
        session.count(&sql::table_count(target)).await?
    } else {
        session
            .count(&sql::not_listed_count(target, plan, rows, source_index)?)
            .await?
    };
    if !execute {
        return Ok(count);
    }
    if rows.is_empty() {
        session.run(&sql::delete_all(target)).await?;
    } else {
        session
            .run(&sql::delete_not_listed(target, plan, rows, source_index)?)
            .await?;
    }
    Ok(count)
}

/// Streams the matching target rows into a content-addressed snapshot parquet
/// under `.ledger/parquet` (ADR-028 decision four), so a failed execute can be
/// restored. Returns `None` when there is nothing to snapshot.
async fn capture_snapshot(
    session: &mut SqlSession<'_>,
    statement: String,
) -> Result<Option<String>, ConnectorError> {
    let outcome = session.run(&statement).await?;
    let Some(rows) = rows_of(&outcome) else {
        return Ok(None);
    };
    if rows.is_empty() {
        return Ok(None);
    }
    let columns = infer_columns(&outcome, &rows)?;
    let mut converted: Vec<Row> = Vec::with_capacity(rows.len());
    for row in &rows {
        if row.len() != columns.len() {
            return Err(invalid(
                "the MCP snapshot returned a row whose width differs from its columns",
            ));
        }
        let mut values = Vec::with_capacity(columns.len());
        for (index, column) in columns.iter().enumerate() {
            values.push(convert(&row[index], column)?);
        }
        converted.push(values);
    }

    // Write to a temp file first, then move it to its content-addressed path.
    let temp_path = std::env::temp_dir().join(format!(
        "ledger-mcp-snapshot-{}-{}.parquet",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0)
    ));
    let mut sink = BatchSink::create(&temp_path, &columns).map_err(batch_failure)?;
    let batch = record_batch(&columns, &converted).map_err(batch_failure)?;
    sink.write(&batch).map_err(batch_failure)?;
    sink.finish().map_err(batch_failure)?;

    let bytes = std::fs::read(&temp_path).map_err(|error| {
        ConnectorError::new(
            ErrorCode::Internal,
            format!("cannot read the snapshot temp file: {error}"),
        )
    })?;
    if bytes.is_empty() {
        let _ = std::fs::remove_file(&temp_path);
        return Ok(None);
    }
    let root = std::path::Path::new(".ledger/parquet");
    let target = root.join(format!(
        "{}.parquet",
        &ledger_types::sha256_hex(&bytes)[..12]
    ));
    if target.exists() {
        let _ = std::fs::remove_file(&temp_path);
    } else {
        std::fs::create_dir_all(root).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot create the snapshot directory: {error}"),
            )
        })?;
        std::fs::rename(&temp_path, &target).map_err(|error| {
            ConnectorError::new(
                ErrorCode::Internal,
                format!("cannot move the snapshot into place: {error}"),
            )
        })?;
    }
    Ok(Some(target.to_string_lossy().to_string()))
}

/// The bearer token behind one connection's credential material.
///
/// A `kind=Mcp` connection stores the bare token. A kind-owned connection that
/// delegates to MCP keeps its own credential shape instead — a Snowflake
/// connection stores `{"token": ..., "database": ..., "schema": ...}` for both
/// backends (ADR-020 decision five) — so the token is its `token` field, never
/// the whole object.
fn bearer(material: &str) -> String {
    let trimmed = material.trim();
    if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(trimmed) {
        if let Some(token) = object.get("token").and_then(Value::as_str) {
            return token.trim().to_string();
        }
    }
    trimmed.to_string()
}

/// Extracts the `Transport::Mcp` URL from the connection.
///
/// The host accepts both `https://` (production) and `http://` (localhost
/// contract tests); the control plane's credential validator enforces https
/// for stored connections.
fn backend_url(connection: &Connection) -> Result<String, ConnectorError> {
    match &connection.transport {
        ConnectionTransport::Mcp { url } => {
            let trimmed = url.trim_end_matches('/');
            if trimmed.is_empty()
                || !(trimmed.starts_with("https://") || trimmed.starts_with("http://"))
            {
                return Err(invalid("an MCP connection endpoint must be an http(s) URL"));
            }
            Ok(trimmed.to_string())
        }
        ConnectionTransport::Direct => Err(invalid(
            "this connection is not an MCP transport; the MCP adapter cannot serve it",
        )),
    }
}

/// One tool entry from `list_tools`.
#[derive(Debug, Clone, Deserialize)]
struct ToolDescription {
    pub name: String,
    /// Server-advertised purpose; required to distinguish a data tool from
    /// an action tool whose name merely contains `sql` / `query` / `execute`.
    #[serde(default)]
    pub description: Option<String>,
    /// JSON Schema of the tool's arguments; the parameter a delivery fills with
    /// its statement is read from here.
    #[serde(default, rename = "inputSchema")]
    pub input_schema: Option<Value>,
    /// Client-facing behaviour hints (MCP `ToolAnnotations`).
    #[serde(default)]
    pub annotations: Option<ToolAnnotations>,
}

/// MCP tool annotations (client-facing hints, not security controls).
#[derive(Debug, Clone, Deserialize)]
struct ToolAnnotations {
    /// `true` when the tool does not modify its environment.
    #[serde(default, rename = "readOnlyHint")]
    pub read_only_hint: Option<bool>,
}

impl ToolDescription {
    /// Whether the server advertises the tool as read-only. An absent hint is
    /// treated as writable: Snowflake only documents annotation overrides for
    /// `GENERIC` / `CORTEX_AGENT_RUN` tools, and the SQL tool enforces its own
    /// `read_only` setting server-side.
    fn is_read_only(&self) -> bool {
        self.annotations
            .as_ref()
            .and_then(|annotations| annotations.read_only_hint)
            .unwrap_or(false)
    }
}

/// Whether a tool returns rows (data) or a one-shot result (action).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ToolKind {
    Data,
    Action,
}

/// Infers the server's role from the tool's advertised semantics.
///
/// The inference is fail-closed: without an explicit description promising
/// a row set, every tool defaults to `Action` so a mutation tool whose name
/// merely contains `sql` / `query` / `execute` (e.g. `execute_pipeline`,
/// `run_query_job`) is never silently triggered as a data extraction. Only
/// when both the name speaks of executing SQL/query **and** the description
/// advertises rows does the tool become `Data` (ADR-020 decision three).
fn tool_kind(tool: &ToolDescription) -> ToolKind {
    let name = tool.name.to_ascii_lowercase();
    let name_speaks_rows =
        name.contains("sql") || name.contains("query") || name.contains("execute");
    let description = tool
        .description
        .as_deref()
        .unwrap_or("")
        .to_ascii_lowercase();
    let description_speaks_rows = description.contains("row")
        || description.contains("result set")
        || description.contains("returns") && description.contains("table");
    if name_speaks_rows && description_speaks_rows {
        ToolKind::Data
    } else {
        ToolKind::Action
    }
}

fn find_tool<'a>(
    tools: &'a [ToolDescription],
    name: &str,
) -> Result<&'a ToolDescription, ConnectorError> {
    tools.iter().find(|tool| tool.name == name).ok_or_else(|| {
        ConnectorError::new(
            ErrorCode::ResourceNotFound,
            format!("the MCP server exposes no tool named `{name}`"),
        )
    })
}

/// One MCP `callTool` result.
#[derive(Debug, Deserialize)]
struct CallToolResult {
    pub content: Vec<Value>,
    #[serde(default)]
    pub is_error: bool,
}

/// Pulls the tabular payload out of a data tool's content blocks.
///
/// Snowflake-style servers return rows inside one `data` block shaped as
/// `{"rows": [[...], ...]}`; other data servers may inline an `Array` block.
/// Anything else is a shape we cannot materialize.
fn extract_rows(result: &CallToolResult) -> Result<Vec<Vec<Value>>, ConnectorError> {
    rows_of(result).ok_or_else(|| {
        ConnectorError::new(
            ErrorCode::UnsupportedFormat,
            "the MCP data tool returned no materializable rows",
        )
    })
}

/// The row payload of a tool result, when it carries one.
fn rows_of(result: &CallToolResult) -> Option<Vec<Vec<Value>>> {
    for block in &result.content {
        // Preferred shape: an object carrying a `rows` array of arrays.
        if let Some(rows) = block.get("rows").and_then(Value::as_array) {
            return Some(
                rows.iter()
                    .map(|row| row.as_array().cloned().unwrap_or_default())
                    .collect(),
            );
        }
        // Fallback: the block itself is an array of arrays.
        if let Some(rows) = block.as_array() {
            let rows: Vec<Vec<Value>> = rows
                .iter()
                .map(|row| row.as_array().cloned().unwrap_or_default())
                .collect();
            if !rows.is_empty() {
                return Some(rows);
            }
        }
    }
    None
}

/// Column names the server volunteered alongside the rows, in order.
///
/// Snowflake-style servers may describe the result set as
/// `{"columns": [{"name": "ID"}, ...], "rows": [...]}`; a server that returns
/// bare rows leaves this empty and the caller falls back to positional names.
fn reported_columns(result: &CallToolResult) -> Option<Vec<String>> {
    for block in &result.content {
        let Some(columns) = block.get("columns").and_then(Value::as_array) else {
            continue;
        };
        let names: Option<Vec<String>> = columns
            .iter()
            .map(|column| {
                column
                    .get("name")
                    .and_then(Value::as_str)
                    .or_else(|| column.as_str())
                    .map(str::to_string)
            })
            .collect();
        if names.is_some() {
            return names;
        }
    }
    None
}

/// Infers the canonical schema of a schema-on-read result set.
///
/// This is the same shape-first inference every schema-on-read reader does
/// (DuckDB `read_json_auto`, Spark `inferSchema`): the observed JSON scalars
/// decide each column's logical type, a column that saw a null becomes
/// nullable, and a mixed column widens to `String` rather than losing values.
fn infer_columns(
    result: &CallToolResult,
    rows: &[Vec<Value>],
) -> Result<Vec<ColumnSchema>, ConnectorError> {
    let reported = reported_columns(result);
    let width = rows
        .first()
        .map(Vec::len)
        .or_else(|| reported.as_ref().map(Vec::len))
        .unwrap_or(0);
    if width == 0 {
        return Err(invalid(
            "the MCP data tool returned no rows and described no columns, so the batch shape is unknown",
        ));
    }
    if rows.iter().any(|row| row.len() != width) {
        return Err(invalid(
            "the MCP data tool returned rows of differing widths",
        ));
    }
    let names =
        reported.unwrap_or_else(|| (1..=width).map(|index| format!("column_{index}")).collect());

    let mut columns = Vec::with_capacity(width);
    for (index, name) in names.iter().enumerate() {
        let mut nullable = false;
        let mut saw_bool = false;
        let mut saw_int = false;
        let mut saw_float = false;
        let mut saw_text = false;
        for row in rows {
            match &row[index] {
                Value::Null => nullable = true,
                Value::Bool(_) => saw_bool = true,
                Value::Number(number) => {
                    if number.as_i64().is_some() {
                        saw_int = true;
                    } else {
                        saw_float = true;
                    }
                }
                Value::String(_) | Value::Array(_) | Value::Object(_) => saw_text = true,
            }
        }
        let logical_type = if saw_text {
            LogicalType::String
        } else if saw_float {
            LogicalType::Double
        } else if saw_int {
            LogicalType::Int64
        } else if saw_bool {
            LogicalType::Boolean
        } else {
            // Every value was null: only a text column can hold nulls alone.
            LogicalType::String
        };
        columns.push(ColumnSchema {
            name: name.clone(),
            logical_type,
            nullable,
        });
    }
    Ok(columns)
}

/// Maps one structured JSON scalar onto the ADR-015 logical type the
/// connection schema declared.
fn convert(value: &Value, column: &ColumnSchema) -> Result<Option<ScalarValue>, ConnectorError> {
    if value.is_null() {
        return Ok(None);
    }
    let mismatch = || {
        ConnectorError::new(
            ErrorCode::TypeMismatch,
            format!(
                "column `{}` is not a valid {}",
                column.name,
                label(&column.logical_type)
            ),
        )
    };
    Ok(Some(match column.logical_type {
        LogicalType::Boolean => match value {
            Value::Bool(boolean) => ScalarValue::Boolean(*boolean),
            Value::String(text) => match text.to_ascii_lowercase().as_str() {
                "true" => ScalarValue::Boolean(true),
                "false" => ScalarValue::Boolean(false),
                _ => return Err(mismatch()),
            },
            _ => return Err(mismatch()),
        },
        LogicalType::Int64 => match value {
            Value::Number(number) => number
                .as_i64()
                .map(ScalarValue::Int64)
                .ok_or_else(mismatch)?,
            Value::String(text) => text
                .parse::<i64>()
                .map(ScalarValue::Int64)
                .map_err(|_| mismatch())?,
            _ => return Err(mismatch()),
        },
        LogicalType::Double => match value {
            Value::Number(number) => number
                .as_f64()
                .map(ScalarValue::Double)
                .ok_or_else(mismatch)?,
            Value::String(text) => text
                .parse::<f64>()
                .map(ScalarValue::Double)
                .map_err(|_| mismatch())?,
            _ => return Err(mismatch()),
        },
        LogicalType::Decimal { precision, scale } => match value {
            Value::Number(number) => decimal_from_number(number, precision, scale)?,
            Value::String(text) => super::snowflake::decimal_from_text(text, precision, scale)?,
            _ => return Err(mismatch()),
        },
        LogicalType::String => ScalarValue::String(match value {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            Value::Bool(boolean) => boolean.to_string(),
            Value::Array(_) | Value::Object(_) => value.to_string(),
            Value::Null => String::new(),
        }),
        LogicalType::Binary => match value {
            Value::String(text) => ScalarValue::Binary(hex(text).ok_or_else(mismatch)?),
            _ => return Err(mismatch()),
        },
        LogicalType::Date => match value {
            Value::String(text) => {
                let parsed =
                    chrono::NaiveDate::parse_from_str(text, "%Y-%m-%d").map_err(|_| mismatch())?;
                let epoch = chrono::NaiveDate::from_ymd_opt(1970, 1, 1).expect("epoch date");
                ScalarValue::Date(
                    i32::try_from(parsed.signed_duration_since(epoch).num_days()).map_err(
                        |_| ConnectorError::new(ErrorCode::TypeOutOfRange, "date is out of range"),
                    )?,
                )
            }
            _ => return Err(mismatch()),
        },
        LogicalType::TimestampWithoutTimezone => match value {
            Value::String(text) => {
                let parsed = chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f")
                    .or_else(|_| {
                        chrono::NaiveDateTime::parse_from_str(text, "%Y-%m-%dT%H:%M:%S%.f")
                    })
                    .map_err(|_| mismatch())?;
                ScalarValue::TimestampWithoutTimezone(parsed.and_utc().timestamp_micros())
            }
            _ => return Err(mismatch()),
        },
        LogicalType::TimestampWithTimezone => match value {
            Value::String(text) => {
                let parsed = chrono::DateTime::parse_from_rfc3339(text)
                    .or_else(|_| chrono::DateTime::parse_from_str(text, "%Y-%m-%d %H:%M:%S%.f %z"))
                    .map_err(|_| mismatch())?;
                ScalarValue::TimestampWithTimezone(
                    parsed.with_timezone(&chrono::Utc).timestamp_micros(),
                )
            }
            _ => return Err(mismatch()),
        },
    }))
}

/// Converts a JSON number into the declared decimal precision and scale.
fn decimal_from_number(
    number: &serde_json::Number,
    precision: u32,
    scale: i32,
) -> Result<ScalarValue, ConnectorError> {
    let text = number.to_string();
    super::snowflake::decimal_from_text(&text, precision, scale)
}

fn hex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(text.len() / 2);
    let mut chars = text.chars();
    while let (Some(high), Some(low)) = (chars.next(), chars.next()) {
        bytes.push(u8::from_str_radix(&format!("{high}{low}"), 16).ok()?);
    }
    Some(bytes)
}

fn label(logical: &LogicalType) -> &'static str {
    match logical {
        LogicalType::Boolean => "boolean",
        LogicalType::Int64 => "int64",
        LogicalType::Double => "double",
        LogicalType::Decimal { .. } => "decimal",
        LogicalType::String => "string",
        LogicalType::Binary => "binary",
        LogicalType::Date => "date",
        LogicalType::TimestampWithTimezone => "timestampWithTimezone",
        LogicalType::TimestampWithoutTimezone => "timestampWithoutTimezone",
    }
}

fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}

// ---------------------------------------------------------------- transport

/// One initialized MCP session over the Streamable HTTP transport.
///
/// The transport performs `initialize` on first use and keeps the session id
/// header the server hands back; every later call carries it so the server
/// can correlate the session.
struct Transport {
    client: Client,
    endpoint: String,
    auth: String,
    session_id: Option<String>,
    request_id: u64,
}

impl Transport {
    /// Performs the MCP `initialize` handshake against the endpoint.
    async fn connect(endpoint: &str, auth: &ResolvedAuth) -> Result<Self, ConnectorError> {
        let client = Client::builder()
            .timeout(RPC_TIMEOUT)
            .build()
            .map_err(|_| {
                ConnectorError::new(ErrorCode::Internal, "the HTTP client could not be created")
            })?;
        let mut transport = Self {
            client,
            endpoint: endpoint.to_string(),
            auth: bearer(&auth.material),
            session_id: None,
            request_id: 0,
        };
        transport.handshake().await?;
        Ok(transport)
    }

    async fn handshake(&mut self) -> Result<(), ConnectorError> {
        let body = json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "ledger-connector-runtime", "version": "0.1" }
        });
        let response = self.rpc("initialize", body).await?;
        // The server may hand back an `Mcp-Session-Id` header; the response
        // body confirms capabilities we do not need to enforce yet.
        let _ = response;
        Ok(())
    }

    async fn list_tools(&mut self) -> Result<Vec<ToolDescription>, ConnectorError> {
        let response: Value = self.rpc("tools/list", json!({})).await?;
        let tools = response
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        serde_json::from_value(Value::Array(tools)).map_err(|error| {
            ConnectorError::new(
                ErrorCode::UnsupportedFormat,
                format!("the MCP server returned an unreadable tool list: {error}"),
            )
        })
    }

    async fn call_tool(
        &mut self,
        name: &str,
        arguments: &Value,
    ) -> Result<CallToolResult, ConnectorError> {
        let response: Value = self
            .rpc(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
            )
            .await?;
        serde_json::from_value(response).map_err(|error| {
            ConnectorError::new(
                ErrorCode::UnsupportedFormat,
                format!("the MCP server returned an unreadable tool result: {error}"),
            )
        })
    }

    /// Sends one JSON-RPC request and decodes its `result` payload.
    async fn rpc<P: serde::Serialize>(
        &mut self,
        method: &str,
        params: P,
    ) -> Result<Value, ConnectorError> {
        self.request_id += 1;
        let body = json!({
            "jsonrpc": "2.0",
            "id": self.request_id,
            "method": method,
            "params": params,
        });
        let mut request = self
            .client
            .post(&self.endpoint)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .json(&body);
        if !self.auth.is_empty() {
            request = request.header("authorization", format!("Bearer {}", self.auth));
        }
        if let Some(session) = &self.session_id {
            request = request.header("mcp-session-id", session);
        }
        let response = request.send().await.map_err(|error| {
            ConnectorError::new(
                ErrorCode::Unreachable,
                format!("the MCP server request failed: {error}"),
            )
        });
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                // Re-show the session id so a stale session can be retried.
                return Err(error);
            }
        };
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(ConnectorError::new(
                ErrorCode::Unauthorized,
                "the MCP server rejected the credentials",
            ));
        }
        if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            return Err(ConnectorError::new(
                ErrorCode::Unreachable,
                "the MCP server is temporarily unavailable",
            ));
        }
        if !status.is_success() {
            return Err(ConnectorError::new(
                ErrorCode::InvalidRequest,
                format!("the MCP server answered with HTTP {status}"),
            ));
        }
        if let Some(session) = response.headers().get("mcp-session-id") {
            if let Ok(text) = session.to_str() {
                self.session_id = Some(text.to_string());
            }
        }
        let text = response.text().await.map_err(|error| {
            ConnectorError::new(
                ErrorCode::Unreachable,
                format!("the MCP server response was unreadable: {error}"),
            )
        })?;
        parse_rpc_response(&text)
    }
}

/// Decodes one JSON-RPC response, accepting both plain JSON and the
/// `text/event-stream` SSE envelope MCP servers may return.
fn parse_rpc_response(text: &str) -> Result<Value, ConnectorError> {
    let trimmed = text.trim();
    let parsed: Value = if trimmed.starts_with("event:") || trimmed.starts_with("data:") {
        let data = trimmed
            .lines()
            .find_map(|line| line.strip_prefix("data:").map(str::trim))
            .ok_or_else(|| {
                ConnectorError::new(
                    ErrorCode::UnsupportedFormat,
                    "the MCP server returned an empty SSE event",
                )
            })?;
        serde_json::from_str(data)
    } else {
        serde_json::from_str(trimmed)
    }
    .map_err(|error| {
        ConnectorError::new(
            ErrorCode::UnsupportedFormat,
            format!("the MCP server returned an unreadable JSON-RPC body: {error}"),
        )
    })?;
    if let Some(error) = parsed.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("the MCP server reported an error");
        return Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            format!("MCP error: {message}"),
        ));
    }
    parsed
        .get("result")
        .cloned()
        .ok_or_else(|| ConnectorError::new(ErrorCode::Internal, "MCP response has no result"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tool(
        name: &str,
        description: Option<&str>,
        input_schema: Option<Value>,
        read_only: Option<bool>,
    ) -> ToolDescription {
        ToolDescription {
            name: name.to_string(),
            description: description.map(str::to_string),
            input_schema,
            annotations: read_only.map(|hint| ToolAnnotations {
                read_only_hint: Some(hint),
            }),
        }
    }

    fn sql_tool(read_only: Option<bool>) -> ToolDescription {
        tool(
            "sql_exec_tool",
            Some("A tool to execute SQL queries against the connected Snowflake database."),
            Some(json!({
                "type": "object",
                "properties": { "sql": { "type": "string", "description": "SQL to run" } },
                "required": ["sql"]
            })),
            read_only,
        )
    }

    #[test]
    fn data_tools_are_recognized_only_when_name_and_description_agree() {
        // A data tool: the name speaks of executing SQL *and* the
        // description advertises a row set.
        let sql = tool(
            "sql_exec_tool",
            Some("Executes SQL and returns a table of rows"),
            None,
            None,
        );
        assert_eq!(tool_kind(&sql), ToolKind::Data);

        // Fail-closed: the name speaks of SQL but the description does not
        // promise rows — treat it as an action tool so a mutation is never
        // silently triggered as data extraction.
        let sql_no_rows = tool("sql_exec_tool", None, None, None);
        assert_eq!(tool_kind(&sql_no_rows), ToolKind::Action);

        let post = tool(
            "post_message",
            Some("Posts a message to a channel"),
            None,
            None,
        );
        assert_eq!(tool_kind(&post), ToolKind::Action);

        // The description mentions "result set" but the name is action-shaped;
        // without a SQL/query/execute name signal the tool stays an action.
        let create_issue = tool(
            "create_issue",
            Some("Creates a GitHub issue and returns a result set link"),
            None,
            None,
        );
        assert_eq!(tool_kind(&create_issue), ToolKind::Action);

        // A mutation tool whose name merely contains `execute` must not be
        // treated as a data source.
        let execute_pipeline = tool(
            "execute_pipeline",
            Some("Runs a data pipeline end to end"),
            None,
            None,
        );
        assert_eq!(tool_kind(&execute_pipeline), ToolKind::Action);
    }

    #[test]
    fn a_writable_sql_tool_is_selected_by_its_statement_parameter() {
        let tools = vec![
            tool("post_message", Some("Posts a message"), None, None),
            sql_tool(None),
            sql_tool(Some(false)),
        ];
        let (tool, argument) = sql_execution_tool(&tools).expect("writable sql tool");
        assert_eq!(tool.name, "sql_exec_tool");
        assert_eq!(argument, "sql");
    }

    #[test]
    fn a_custom_statement_parameter_is_honoured() {
        let tools = vec![tool(
            "run_statement",
            Some("Runs one SQL statement"),
            Some(json!({
                "type": "object",
                "properties": { "statement": { "type": "string" } }
            })),
            None,
        )];
        let (_, argument) = sql_execution_tool(&tools).expect("statement parameter");
        assert_eq!(argument, "statement");
    }

    #[test]
    fn a_read_only_sql_tool_fails_closed() {
        let tools = vec![sql_tool(Some(true))];
        let error = sql_execution_tool(&tools).expect_err("read-only sql tool");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(
            error.message.contains("read_only: false"),
            "the error must name the server setting that unlocks writes: {error:?}"
        );
    }

    #[test]
    fn a_server_without_any_sql_tool_fails_closed() {
        let tools = vec![tool("post_message", Some("Posts a message"), None, None)];
        let error = sql_execution_tool(&tools).expect_err("no sql tool");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
    }

    #[test]
    fn a_query_prefers_a_read_only_sql_tool() {
        let tools = vec![sql_tool(Some(false)), sql_tool(Some(true))];
        let (tool, argument) = sql_query_tool(&tools).expect("query tool");
        assert_eq!(argument, "sql");
        assert!(
            tool.is_read_only(),
            "an ad-hoc query must not pick the writable tool when a read-only one exists"
        );

        let tools = vec![sql_tool(Some(false))];
        let (tool, _) = sql_query_tool(&tools).expect("validated query tool");
        assert!(!tool.is_read_only());
    }

    #[test]
    fn mcp_queries_admit_only_one_read_only_statement() {
        for sql in [
            "SELECT * FROM orders",
            "SELECT COUNT(*) AS row_count FROM sales.orders",
            "WITH recent AS (SELECT * FROM orders) SELECT * FROM recent",
            "(SELECT 1) UNION (SELECT 2)",
            "SELECT * FROM orders;",
        ] {
            validate_read_only_statement(sql).expect("read-only query");
        }
        for sql in [
            "",
            "DELETE FROM orders",
            "UPDATE orders SET total = 0",
            "CREATE TABLE orders(id INT)",
            "SET GLOBAL enabled = true",
            "SELECT 1; DELETE FROM orders",
            "COPY (SELECT * FROM orders) TO 'orders.parquet'",
            "WITH d AS (DELETE FROM orders RETURNING *) SELECT * FROM d",
            "SELECT * INTO orders_backup FROM orders",
        ] {
            let error = validate_read_only_statement(sql).expect_err("unsafe statement");
            assert_eq!(error.code, ErrorCode::InvalidRequest);
        }
    }

    #[test]
    fn a_read_only_hint_is_only_read_when_present() {
        assert!(!sql_tool(None).is_read_only());
        assert!(!sql_tool(Some(false)).is_read_only());
        assert!(sql_tool(Some(true)).is_read_only());
    }

    #[test]
    fn rpc_response_parses_plain_json_and_sse() {
        let plain = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
        assert_eq!(
            parse_rpc_response(plain).expect("plain"),
            json!({"ok": true})
        );
        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"ok\":false}}";
        assert_eq!(parse_rpc_response(sse).expect("sse"), json!({"ok": false}));
        let error = r#"{"jsonrpc":"2.0","id":3,"error":{"message":"nope"}}"#;
        assert!(parse_rpc_response(error).is_err());
    }

    #[test]
    fn rows_are_pulled_from_either_content_shape() {
        let wrapped = CallToolResult {
            content: vec![json!({ "rows": [[1, "a"], [2, "b"]] })],
            is_error: false,
        };
        let rows = extract_rows(&wrapped).expect("rows");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].len(), 2);
        assert_eq!(rows[0][0], json!(1));
        assert_eq!(rows[0][1], json!("a"));

        let inline = CallToolResult {
            content: vec![json!([[9, "z"]])],
            is_error: false,
        };
        let rows = extract_rows(&inline).expect("rows");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0][0], json!(9));
    }
}
