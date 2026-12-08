use ledger_connector_protocol::{ConnectorError, ErrorCode};
use serde_json::Value;

#[cfg(test)]
use super::transport::ToolAnnotations;
use super::{error::invalid, transport::ToolDescription};

/// Whether a tool returns rows (data) or a one-shot result (action).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ToolKind {
    Data,
    Action,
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

/// Infers the server's role from the tool's advertised semantics.
///
/// The inference is fail-closed: without an explicit description promising
/// a row set, every tool defaults to `Action` so a mutation tool whose name
/// merely contains `sql` / `query` / `execute` (e.g. `execute_pipeline`,
/// `run_query_job`) is never silently triggered as a data extraction. Only
/// when both the name speaks of executing SQL/query **and** the description
/// advertises rows does the tool become `Data` (ADR-020 decision three).
pub(super) fn tool_kind(tool: &ToolDescription) -> ToolKind {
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

pub(super) fn find_tool<'a>(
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
pub(super) fn sql_execution_tool(
    tools: &[ToolDescription],
) -> Result<(&ToolDescription, String), ConnectorError> {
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

/// Picks the SQL tool an ad-hoc query drives.
///
/// A read-only tool is preferred. A writable tool is an acceptable fallback
/// only because [`validate_read_only_statement`] has already rejected every
/// statement except one read-only query.
pub(super) fn sql_query_tool(
    tools: &[ToolDescription],
) -> Result<(&ToolDescription, String), ConnectorError> {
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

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
    fn a_read_only_hint_is_only_read_when_present() {
        assert!(!sql_tool(None).is_read_only());
        assert!(!sql_tool(Some(false)).is_read_only());
        assert!(sql_tool(Some(true)).is_read_only());
    }
}
