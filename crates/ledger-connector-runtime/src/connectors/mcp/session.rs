use ledger_connector_protocol::{ConnectorError, ErrorCode};
use serde_json::{json, Value};

use super::{
    error::invalid,
    rows::rows_of,
    transport::{CallToolResult, Transport},
};

/// One deliver pass routed through a writable MCP SQL tool.
pub(super) struct SqlSession<'a> {
    pub(super) transport: &'a mut Transport,
    pub(super) tool: &'a str,
    /// Name of the tool's SQL statement parameter, read from its input schema.
    pub(super) argument: &'a str,
}

impl SqlSession<'_> {
    /// Runs one statement and returns its result.
    pub(super) async fn run(&mut self, statement: &str) -> Result<CallToolResult, ConnectorError> {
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
    pub(super) async fn count(&mut self, statement: &str) -> Result<u64, ConnectorError> {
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
