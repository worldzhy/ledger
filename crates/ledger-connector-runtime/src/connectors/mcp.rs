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

use std::time::Duration;

use async_trait::async_trait;
use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_parquet_io::BatchSink;
use ledger_types::{
    Catalog, ColumnSchema, Connection, ConnectionKind, ConnectionTransport, LogicalType, Resource,
    ResourceKind, ScalarValue, WriteMode,
};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};

use crate::connector::{
    CallToolOutcome, Connector, ExtractOutcome, ExtractionRequest, QueryOutcome,
    QueryRequest, QuerySink, ResolvedAuth, RowStream,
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
        _request: &QueryRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut QuerySink,
    ) -> Result<QueryOutcome, ConnectorError> {
        Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            "MCP connections expose tools, not free-form SQL",
        ))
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
    for block in &result.content {
        // Preferred shape: an object carrying a `rows` array of arrays.
        if let Some(rows) = block.get("rows").and_then(Value::as_array) {
            let rows: Vec<Vec<Value>> = rows
                .iter()
                .map(|row| row.as_array().cloned().unwrap_or_default())
                .collect();
            return Ok(rows);
        }
        // Fallback: the block itself is an array of arrays.
        if let Some(rows) = block.as_array() {
            let rows: Vec<Vec<Value>> = rows
                .iter()
                .map(|row| row.as_array().cloned().unwrap_or_default())
                .collect();
            if !rows.is_empty() {
                return Ok(rows);
            }
        }
    }
    Err(ConnectorError::new(
        ErrorCode::UnsupportedFormat,
        "the MCP data tool returned no materializable rows",
    ))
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
        return Err(invalid("the MCP data tool returned rows of differing widths"));
    }
    let names = reported.unwrap_or_else(|| {
        (1..=width)
            .map(|index| format!("column_{index}"))
            .collect()
    });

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

    #[test]
    fn data_tools_are_recognized_only_when_name_and_description_agree() {
        // A data tool: the name speaks of executing SQL *and* the
        // description advertises a row set.
        let sql = ToolDescription {
            name: String::from("sql_exec_tool"),
            description: Some(String::from("Executes SQL and returns a table of rows")),
        };
        assert_eq!(tool_kind(&sql), ToolKind::Data);

        // Fail-closed: the name speaks of SQL but the description does not
        // promise rows — treat it as an action tool so a mutation is never
        // silently triggered as data extraction.
        let sql_no_rows = ToolDescription {
            name: String::from("sql_exec_tool"),
            description: None,
        };
        assert_eq!(tool_kind(&sql_no_rows), ToolKind::Action);

        let post = ToolDescription {
            name: String::from("post_message"),
            description: Some(String::from("Posts a message to a channel")),
        };
        assert_eq!(tool_kind(&post), ToolKind::Action);

        // The description mentions "result set" but the name is action-shaped;
        // without a SQL/query/execute name signal the tool stays an action.
        let create_issue = ToolDescription {
            name: String::from("create_issue"),
            description: Some(String::from(
                "Creates a GitHub issue and returns a result set link",
            )),
        };
        assert_eq!(tool_kind(&create_issue), ToolKind::Action);

        // A mutation tool whose name merely contains `execute` must not be
        // treated as a data source.
        let execute_pipeline = ToolDescription {
            name: String::from("execute_pipeline"),
            description: Some(String::from("Runs a data pipeline end to end")),
        };
        assert_eq!(tool_kind(&execute_pipeline), ToolKind::Action);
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
