//! MCP adapter contract tests.
//!
//! The MCP server is mocked with `wiremock`; no real MCP server is involved.
//! Covers the initialize handshake, the tool catalog, the data/action split,
//! row materialization into Parquet, and the action tool call.

use ledger_connector_protocol::{DeliverMode, ErrorCode, QueryMode};
use ledger_connector_runtime::connector::{
    CallToolRequest, Connector, DeliverRequest, ExtractionRequest, QueryRequest, QuerySink,
    ResolvedAuth,
};
use ledger_connector_runtime::connectors::mcp::McpSource;
use ledger_parquet_io::{read_table, record_batch, BatchSink};
use ledger_types::{
    ColumnSchema, Connection, ConnectionKind, ConnectionTransport, DeliverColumnMap, DeliverPlan,
    LogicalType, ScalarValue, WriteStrategy,
};
use serde_json::{json, Value};
use wiremock::matchers::{body_partial_json, body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn connection(server: &MockServer) -> Connection {
    Connection {
        connection_id: String::from("contract"),
        kind: ConnectionKind::Mcp,
        label: String::from("contract"),
        endpoint: String::new(),
        credential_ref: String::from("contract"),
        transport: ConnectionTransport::Mcp { url: server.uri() },
    }
}

fn auth() -> ResolvedAuth {
    ResolvedAuth {
        material: String::from("mcp-token"),
    }
}

fn column(name: &str, logical_type: LogicalType, nullable: bool) -> ColumnSchema {
    ColumnSchema {
        name: name.to_string(),
        logical_type,
        nullable,
    }
}

fn initialize_response() -> ResponseTemplate {
    ResponseTemplate::new(200)
        .append_header("mcp-session-id", "session-1")
        .set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "serverInfo": { "name": "snowflake-mcp", "version": "1.0" }
            }
        }))
}

fn tools_list_response() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "result": {
            "tools": [
                {
                    "name": "sql_exec_tool",
                    "description": "Executes a SQL query and returns rows"
                },
                {
                    "name": "post_message",
                    "description": "Posts a message to a Slack channel"
                }
            ]
        }
    }))
}

#[tokio::test]
async fn discover_performs_initialize_and_lists_tools() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"initialize\""))
        .and(header("authorization", "Bearer mcp-token"))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"tools/list\""))
        .and(header("mcp-session-id", "session-1"))
        .respond_with(tools_list_response())
        .mount(&server)
        .await;

    let catalog = McpSource
        .discover(&connection(&server), &auth())
        .await
        .expect("discover");

    assert_eq!(catalog.resources.len(), 2);
    assert_eq!(catalog.resources[0].resource, "sql_exec_tool");
    assert_eq!(catalog.resources[1].resource, "post_message");
    assert_eq!(catalog.fingerprint.len(), 64);
}

#[tokio::test]
async fn extraction_calls_data_tool_and_materializes_rows() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"initialize\""))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"tools/list\""))
        .respond_with(tools_list_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"tools/call\""))
        .and(body_string_contains("sql_exec_tool"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": {
                "content": [
                    {
                        "rows": [
                            [1, "alpha", 12.34, true],
                            [2, null, -0.50, false]
                        ]
                    }
                ],
                "isError": false
            }
        })))
        .mount(&server)
        .await;

    let directory = tempfile::tempdir().expect("temp");
    let file = directory.path().join("part-0001.parquet");
    let schema = vec![
        column("id", LogicalType::Int64, false),
        column("name", LogicalType::String, true),
        column(
            "amount",
            LogicalType::Decimal {
                precision: 10,
                scale: 2,
            },
            true,
        ),
        column("active", LogicalType::Boolean, true),
    ];
    let mut sink = BatchSink::create(&file, &schema).expect("sink");
    let connection = connection(&server);
    let request = ExtractionRequest {
        connection: &connection,
        resource: "sql_exec_tool",
        schema: &schema,
        arguments: None,
        watermark: None,
    };
    McpSource
        .extract(&request, &auth(), &mut sink)
        .await
        .expect("read");
    sink.finish().expect("finish");

    let rows = read_table(&file).expect("read").1;
    assert_eq!(rows.len(), 2);
    assert!(matches!(rows[0][0], Some(ScalarValue::Int64(1))));
    assert!(matches!(rows[0][1], Some(ScalarValue::String(ref value)) if value == "alpha"));
    assert!(matches!(
        rows[0][2],
        Some(ScalarValue::Decimal {
            unscaled: 1234,
            scale: 2
        })
    ));
    assert!(matches!(rows[0][3], Some(ScalarValue::Boolean(true))));
    assert!(rows[1][1].is_none());
}

/// A schema-on-read pull: no declared schema, the tool's arguments carry the
/// SQL, and the returned code block describes its own columns.
#[tokio::test]
async fn schema_on_read_extraction_passes_arguments_and_infers_columns() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"initialize\""))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"tools/list\""))
        .respond_with(tools_list_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"tools/call\""))
        .and(body_string_contains("select id, name from orders"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": {
                "content": [
                    {
                        "columns": [{ "name": "ID" }, { "name": "NAME" }],
                        "rows": [[1, "alpha"], [2, null]]
                    }
                ],
                "isError": false
            }
        })))
        .mount(&server)
        .await;

    let directory = tempfile::tempdir().expect("temp");
    let file = directory.path().join("part-0001.parquet");
    let mut sink = BatchSink::create_undeclared(&file, None).expect("sink");
    let connection = connection(&server);
    let arguments = json!({ "sql": "select id, name from orders" });
    let request = ExtractionRequest {
        connection: &connection,
        resource: "sql_exec_tool",
        schema: &[],
        arguments: Some(&arguments),
        watermark: None,
    };
    McpSource
        .extract(&request, &auth(), &mut sink)
        .await
        .expect("read");
    sink.finish().expect("finish");

    let (columns, rows) = read_table(&file).expect("read");
    assert_eq!(columns.len(), 2);
    assert_eq!(columns[0].name, "ID");
    assert_eq!(columns[0].logical_type, LogicalType::Int64);
    assert!(!columns[0].nullable);
    assert_eq!(columns[1].name, "NAME");
    assert_eq!(columns[1].logical_type, LogicalType::String);
    assert!(
        columns[1].nullable,
        "a null value makes the column nullable"
    );
    assert_eq!(rows.len(), 2);
}

#[tokio::test]
async fn action_tool_call_returns_content_inline() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"initialize\""))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"tools/list\""))
        .respond_with(tools_list_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"tools/call\""))
        .and(body_string_contains("post_message"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": {
                "content": [
                    { "type": "text", "text": "message posted" }
                ],
                "isError": false
            }
        })))
        .mount(&server)
        .await;

    let connection = connection(&server);
    let request = CallToolRequest {
        connection: &connection,
        name: "post_message",
        arguments: &json!({ "channel": "#general", "text": "hi" }),
    };
    let outcome = McpSource
        .call_tool(&request, &auth())
        .await
        .expect("call tool");

    assert!(!outcome.is_error);
    assert_eq!(outcome.content.len(), 1);
    assert_eq!(outcome.content[0]["text"], json!("message posted"));
}

/// A Snowflake connection that delegates to MCP stores its native credential
/// object; only the token may reach the wire as the bearer value.
#[tokio::test]
async fn a_kind_owned_credential_object_sends_only_its_token() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"initialize\""))
        .and(header("authorization", "Bearer sf-token"))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"tools/list\""))
        .respond_with(tools_list_response())
        .mount(&server)
        .await;

    let mut connection = connection(&server);
    connection.kind = ConnectionKind::Snowflake;
    let auth = ResolvedAuth {
        material: json!({ "token": "sf-token", "database": "db", "schema": "s" }).to_string(),
    };
    let catalog = McpSource
        .discover(&connection, &auth)
        .await
        .expect("discover with a Snowflake credential object");
    assert_eq!(catalog.resources.len(), 2);
}

#[tokio::test]
async fn a_missing_tool_maps_to_resource_not_found() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"initialize\""))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"tools/list\""))
        .respond_with(tools_list_response())
        .mount(&server)
        .await;

    let connection = connection(&server);
    let request = CallToolRequest {
        connection: &connection,
        name: "missing_tool",
        arguments: &Value::Null,
    };
    let error = McpSource
        .call_tool(&request, &auth())
        .await
        .expect_err("missing tool");
    assert_eq!(error.code, ErrorCode::ResourceNotFound);
}

#[tokio::test]
async fn a_non_mcp_transport_is_refused() {
    let server = MockServer::start().await;
    let mut connection = connection(&server);
    connection.transport = ConnectionTransport::Direct;

    let error = McpSource
        .discover(&connection, &auth())
        .await
        .expect_err("direct transport");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn a_non_http_s_url_is_refused() {
    let server = MockServer::start().await;
    let mut connection = connection(&server);
    connection.transport = ConnectionTransport::Mcp {
        url: String::from("ftp://insecure.example.com/mcp"),
    };

    let error = McpSource
        .discover(&connection, &auth())
        .await
        .expect_err("ftp url");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn a_rejected_token_maps_to_unauthorized() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;

    let error = McpSource
        .discover(&connection(&server), &auth())
        .await
        .expect_err("unauthorized");
    assert_eq!(error.code, ErrorCode::Unauthorized);
}

#[tokio::test]
async fn a_data_tool_extracted_as_an_action_tool_is_refused() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"initialize\""))
        .respond_with(initialize_response())
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"tools/list\""))
        .respond_with(tools_list_response())
        .mount(&server)
        .await;

    let connection = connection(&server);
    let request = CallToolRequest {
        connection: &connection,
        name: "sql_exec_tool",
        arguments: &Value::Null,
    };
    let error = McpSource
        .call_tool(&request, &auth())
        .await
        .expect_err("data tool called");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
}

// ------------------------------------------------------------------ deliver
//
// The Snowflake `SYSTEM_EXECUTE_SQL` tool is writable once its server config
// sets `read_only: false`; the tests below assert the exact statement each
// strategy sends, including inline literal escaping (there are no bind
// parameters on the MCP path).

/// A tool list shaped like Snowflake's managed MCP server: the SQL execution
/// tool advertises its `sql` argument, and a non-SQL action tool sits beside it.
fn writable_tools_list_response() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "result": {
            "tools": [
                {
                    "name": "sql_exec_tool",
                    "description": "A tool to execute SQL queries against the connected Snowflake database.",
                    "inputSchema": {
                        "type": "object",
                        "properties": {
                            "sql": { "type": "string", "description": "SQL statement to run" }
                        },
                        "required": ["sql"]
                    }
                },
                {
                    "name": "post_message",
                    "description": "Posts a message to a Slack channel",
                    "inputSchema": {
                        "type": "object",
                        "properties": { "text": { "type": "string" } }
                    }
                }
            ]
        }
    }))
}

async fn mount_handshake_and_tools(server: &MockServer, tools: ResponseTemplate) {
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"initialize\""))
        .respond_with(initialize_response())
        .mount(server)
        .await;
    Mock::given(method("POST"))
        .and(path("/"))
        .and(body_string_contains("\"method\":\"tools/list\""))
        .respond_with(tools)
        .mount(server)
        .await;
}

/// Mounts one `tools/call` whose `sql` argument equals `statement` verbatim.
///
/// When `times` is set the mock stops matching after that many calls, so two
/// identical statements (a before / after count) can answer differently.
async fn mount_statement(server: &MockServer, statement: &str, content: Value, times: Option<u64>) {
    let mut mock = Mock::given(method("POST"))
        .and(path("/"))
        .and(body_partial_json(json!({
            "method": "tools/call",
            "params": {
                "name": "sql_exec_tool",
                "arguments": { "sql": statement }
            }
        })))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "jsonrpc": "2.0",
            "id": 3,
            "result": { "content": content, "isError": false }
        })));
    if let Some(times) = times {
        mock = mock.up_to_n_times(times);
    }
    mock.mount(server).await;
}

/// The content block of a successful DML statement.
fn executed() -> Value {
    json!([{ "type": "text", "text": "Statement executed successfully." }])
}

/// The content block of a count query.
fn counted(count: i64) -> Value {
    json!([{ "columns": [{ "name": "COUNT(*)" }], "rows": [[count]] }])
}

fn rows(values: &[Vec<Option<ScalarValue>>]) -> Vec<Vec<Option<ScalarValue>>> {
    values.to_vec()
}

fn write_batch(
    directory: &std::path::Path,
    columns: &[ColumnSchema],
    rows: &[Vec<Option<ScalarValue>>],
) {
    let path = directory.join("part-0001.parquet");
    let mut sink = BatchSink::create(&path, columns).expect("sink");
    let batch = record_batch(columns, rows).expect("batch");
    sink.write(&batch).expect("write");
    sink.finish().expect("finish");
}

fn plan(strategy: WriteStrategy, match_keys: &[&str], mapping: &[(&str, &str)]) -> DeliverPlan {
    DeliverPlan {
        connection_id: String::from("contract"),
        target_table: String::from("DB.S.T"),
        strategy,
        match_keys: match_keys.iter().map(|key| key.to_string()).collect(),
        column_map: mapping
            .iter()
            .map(|(source, target)| DeliverColumnMap {
                source: source.to_string(),
                target: target.to_string(),
            })
            .collect(),
    }
}

#[tokio::test]
async fn deliver_insert_inlines_escaped_literals() {
    let server = MockServer::start().await;
    mount_handshake_and_tools(&server, writable_tools_list_response()).await;
    mount_statement(
        &server,
        "INSERT INTO \"DB\".\"S\".\"T\" (\"id\", \"name\") VALUES (1, 'O''Brien')",
        executed(),
        None,
    )
    .await;
    mount_statement(
        &server,
        "INSERT INTO \"DB\".\"S\".\"T\" (\"id\", \"name\") VALUES (2, NULL)",
        executed(),
        None,
    )
    .await;

    let directory = tempfile::tempdir().expect("temp");
    let columns = vec![
        column("id", LogicalType::Int64, false),
        column("name", LogicalType::String, true),
    ];
    write_batch(
        directory.path(),
        &columns,
        &rows(&[
            vec![
                Some(ScalarValue::Int64(1)),
                Some(ScalarValue::String(String::from("O'Brien"))),
            ],
            vec![Some(ScalarValue::Int64(2)), None],
        ]),
    );

    let plan = plan(
        WriteStrategy::InsertListed,
        &["id"],
        &[("id", "id"), ("name", "name")],
    );
    let rows_dir = directory.path().to_string_lossy().to_string();
    let connection = connection(&server);
    let request = DeliverRequest {
        connection: &connection,
        plan: &plan,
        mode: DeliverMode::Execute,
        rows_dir: &rows_dir,
        should_backup: false,
    };
    let outcome = McpSource
        .deliver(&request, &auth())
        .await
        .expect("insert deliver");

    assert_eq!(outcome.affected_rows, 2);
    assert_eq!(outcome.written_rows, 2);
    assert_eq!(outcome.inserted_rows, Some(2));
    assert_eq!(outcome.updated_rows, Some(0));
    assert_eq!(outcome.deleted_rows, Some(0));
}

#[tokio::test]
async fn deliver_dry_run_measures_matched_rows_without_writing() {
    let server = MockServer::start().await;
    mount_handshake_and_tools(&server, writable_tools_list_response()).await;
    // Only the measurement is mounted: a DML statement would find no mock and
    // fail the test, which is the guarantee a dry-run has to keep.
    mount_statement(
        &server,
        "SELECT COUNT(*) FROM \"DB\".\"S\".\"T\" WHERE (\"id\") IN ((1), (2))",
        counted(2),
        None,
    )
    .await;

    let directory = tempfile::tempdir().expect("temp");
    let columns = vec![
        column("id", LogicalType::Int64, false),
        column("name", LogicalType::String, true),
    ];
    write_batch(
        directory.path(),
        &columns,
        &rows(&[
            vec![Some(ScalarValue::Int64(1)), None],
            vec![Some(ScalarValue::Int64(2)), None],
        ]),
    );

    let plan = plan(
        WriteStrategy::UpdateListed,
        &["id"],
        &[("id", "id"), ("name", "name")],
    );
    let rows_dir = directory.path().to_string_lossy().to_string();
    let connection = connection(&server);
    let request = DeliverRequest {
        connection: &connection,
        plan: &plan,
        mode: DeliverMode::DryRun,
        rows_dir: &rows_dir,
        should_backup: false,
    };
    let outcome = McpSource.deliver(&request, &auth()).await.expect("dry run");

    assert_eq!(outcome.affected_rows, 2);
    assert_eq!(outcome.written_rows, 0);
    assert_eq!(outcome.updated_rows, Some(2));
    assert_eq!(outcome.inserted_rows, Some(0));
    assert_eq!(outcome.deleted_rows, Some(0));
}

#[tokio::test]
async fn deliver_upsert_sends_a_snowflake_merge() {
    let server = MockServer::start().await;
    mount_handshake_and_tools(&server, writable_tools_list_response()).await;
    // Before-state: the key does not exist yet.
    mount_statement(
        &server,
        "SELECT COUNT(*) FROM \"DB\".\"S\".\"T\" WHERE (\"id\") IN ((1))",
        counted(0),
        Some(1),
    )
    .await;
    // After-state: the merge created the row.
    mount_statement(
        &server,
        "SELECT COUNT(*) FROM \"DB\".\"S\".\"T\" WHERE (\"id\") IN ((1))",
        counted(1),
        None,
    )
    .await;
    mount_statement(
        &server,
        "MERGE INTO \"DB\".\"S\".\"T\" AS target \
         USING (SELECT 1 AS \"id\", 'alpha' AS \"name\") AS source \
         ON target.\"id\" = source.\"id\" \
         WHEN MATCHED THEN UPDATE SET target.\"name\" = source.\"name\" \
         WHEN NOT MATCHED THEN INSERT (\"id\", \"name\") VALUES (source.\"id\", source.\"name\")",
        executed(),
        None,
    )
    .await;

    let directory = tempfile::tempdir().expect("temp");
    let columns = vec![
        column("id", LogicalType::Int64, false),
        column("name", LogicalType::String, true),
    ];
    write_batch(
        directory.path(),
        &columns,
        &rows(&[vec![
            Some(ScalarValue::Int64(1)),
            Some(ScalarValue::String(String::from("alpha"))),
        ]]),
    );

    let plan = plan(
        WriteStrategy::UpsertListed,
        &["id"],
        &[("id", "id"), ("name", "name")],
    );
    let rows_dir = directory.path().to_string_lossy().to_string();
    let connection = connection(&server);
    let request = DeliverRequest {
        connection: &connection,
        plan: &plan,
        mode: DeliverMode::Execute,
        rows_dir: &rows_dir,
        should_backup: false,
    };
    let outcome = McpSource
        .deliver(&request, &auth())
        .await
        .expect("upsert deliver");

    assert_eq!(outcome.affected_rows, 1);
    assert_eq!(outcome.written_rows, 1);
    assert_eq!(outcome.inserted_rows, Some(1));
    assert_eq!(outcome.updated_rows, Some(0));
}

#[tokio::test]
async fn deliver_delete_listed_removes_the_listed_rows() {
    let server = MockServer::start().await;
    mount_handshake_and_tools(&server, writable_tools_list_response()).await;
    mount_statement(
        &server,
        "SELECT COUNT(*) FROM \"DB\".\"S\".\"T\" WHERE (\"id\") IN ((1), (2))",
        counted(2),
        None,
    )
    .await;
    mount_statement(
        &server,
        "DELETE FROM \"DB\".\"S\".\"T\" WHERE (\"id\") IN ((1), (2))",
        executed(),
        None,
    )
    .await;

    let directory = tempfile::tempdir().expect("temp");
    let columns = vec![column("id", LogicalType::Int64, false)];
    write_batch(
        directory.path(),
        &columns,
        &rows(&[
            vec![Some(ScalarValue::Int64(1))],
            vec![Some(ScalarValue::Int64(2))],
        ]),
    );

    let plan = plan(WriteStrategy::DeleteListed, &["id"], &[("id", "id")]);
    let rows_dir = directory.path().to_string_lossy().to_string();
    let connection = connection(&server);
    let request = DeliverRequest {
        connection: &connection,
        plan: &plan,
        mode: DeliverMode::Execute,
        rows_dir: &rows_dir,
        should_backup: false,
    };
    let outcome = McpSource
        .deliver(&request, &auth())
        .await
        .expect("delete deliver");

    assert_eq!(outcome.affected_rows, 2);
    assert_eq!(outcome.written_rows, 2);
    assert_eq!(outcome.deleted_rows, Some(2));
    assert_eq!(outcome.inserted_rows, Some(0));
}

#[tokio::test]
async fn deliver_delete_all_clears_the_table() {
    let server = MockServer::start().await;
    mount_handshake_and_tools(&server, writable_tools_list_response()).await;
    mount_statement(
        &server,
        "SELECT COUNT(*) FROM \"DB\".\"S\".\"T\"",
        counted(5),
        None,
    )
    .await;
    mount_statement(&server, "DELETE FROM \"DB\".\"S\".\"T\"", executed(), None).await;

    let directory = tempfile::tempdir().expect("temp");
    let columns = vec![column("id", LogicalType::Int64, false)];
    write_batch(directory.path(), &columns, &rows(&[]));

    let plan = plan(WriteStrategy::DeleteAll, &["id"], &[("id", "id")]);
    let rows_dir = directory.path().to_string_lossy().to_string();
    let connection = connection(&server);
    let request = DeliverRequest {
        connection: &connection,
        plan: &plan,
        mode: DeliverMode::Execute,
        rows_dir: &rows_dir,
        should_backup: false,
    };
    let outcome = McpSource
        .deliver(&request, &auth())
        .await
        .expect("delete all deliver");

    assert_eq!(outcome.affected_rows, 5);
    assert_eq!(outcome.written_rows, 5);
    assert_eq!(outcome.deleted_rows, Some(5));
}

#[tokio::test]
async fn deliver_fails_closed_when_the_sql_tool_is_read_only() {
    let server = MockServer::start().await;
    // A `read_only: true` server advertises the same tool, annotated read-only.
    let response = json!({
        "jsonrpc": "2.0",
        "id": 2,
        "result": {
            "tools": [{
                "name": "sql_exec_tool",
                "description": "A tool to execute SQL queries against the connected Snowflake database.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "sql": { "type": "string" } },
                    "required": ["sql"]
                },
                "annotations": { "readOnlyHint": true }
            }]
        }
    });
    mount_handshake_and_tools(&server, ResponseTemplate::new(200).set_body_json(response)).await;

    let directory = tempfile::tempdir().expect("temp");
    let columns = vec![column("id", LogicalType::Int64, false)];
    write_batch(
        directory.path(),
        &columns,
        &rows(&[vec![Some(ScalarValue::Int64(1))]]),
    );
    let plan = plan(WriteStrategy::InsertListed, &["id"], &[("id", "id")]);
    let rows_dir = directory.path().to_string_lossy().to_string();
    let connection = connection(&server);
    let request = DeliverRequest {
        connection: &connection,
        plan: &plan,
        mode: DeliverMode::Execute,
        rows_dir: &rows_dir,
        should_backup: false,
    };
    let error = McpSource
        .deliver(&request, &auth())
        .await
        .expect_err("read-only sql tool");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(
        error.message.contains("read_only: false"),
        "the error must name the server setting that unlocks writes: {}",
        error.message
    );
}

#[tokio::test]
async fn deliver_fails_closed_without_a_sql_tool() {
    let server = MockServer::start().await;
    mount_handshake_and_tools(&server, tools_list_response()).await;

    let directory = tempfile::tempdir().expect("temp");
    let columns = vec![column("id", LogicalType::Int64, false)];
    write_batch(
        directory.path(),
        &columns,
        &rows(&[vec![Some(ScalarValue::Int64(1))]]),
    );
    let plan = plan(WriteStrategy::InsertListed, &["id"], &[("id", "id")]);
    let rows_dir = directory.path().to_string_lossy().to_string();
    let connection = connection(&server);
    let request = DeliverRequest {
        connection: &connection,
        plan: &plan,
        mode: DeliverMode::Execute,
        rows_dir: &rows_dir,
        should_backup: false,
    };
    let error = McpSource
        .deliver(&request, &auth())
        .await
        .expect_err("no sql tool");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
}

// -------------------------------------------------------------------- query
//
// The reconciliation pass reads `SELECT COUNT(*) ...` back through the same
// SQL tool, so a query has to work on a default (read-only) server too.

/// A default Snowflake MCP server: the SQL tool is annotated read-only.
fn read_only_tools_list_response() -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "result": {
            "tools": [{
                "name": "sql_exec_tool",
                "description": "A tool to execute SQL queries against the connected Snowflake database.",
                "inputSchema": {
                    "type": "object",
                    "properties": { "sql": { "type": "string" } },
                    "required": ["sql"]
                },
                "annotations": { "readOnlyHint": true }
            }]
        }
    }))
}

#[tokio::test]
async fn query_runs_the_statement_and_materializes_rows() {
    let server = MockServer::start().await;
    mount_handshake_and_tools(&server, read_only_tools_list_response()).await;
    mount_statement(
        &server,
        "SELECT id, name FROM orders",
        json!([{
            "columns": [{ "name": "ID" }, { "name": "NAME" }],
            "rows": [[1, "alpha"], [2, "beta"]]
        }]),
        None,
    )
    .await;

    let directory = tempfile::tempdir().expect("temp");
    let path = directory.path().join("query-result.parquet");
    let mut sink = QuerySink::new(path.clone(), 100);
    let connection = connection(&server);
    let request = QueryRequest {
        connection: &connection,
        sql: "SELECT id, name FROM orders",
        params: vec![],
        max_rows: 100,
        mode: QueryMode::Preview,
    };
    let outcome = McpSource
        .query(&request, &auth(), &mut sink)
        .await
        .expect("query");
    assert!(!outcome.truncated);

    let written = sink.finish().expect("finish");
    assert_eq!(written.columns.len(), 2);
    assert_eq!(written.columns[0].name, "ID");
    assert_eq!(written.columns[0].logical_type, LogicalType::Int64);
    let (_, rows) = read_table(&path).expect("read");
    assert_eq!(rows.len(), 2);
    assert!(matches!(rows[0][1], Some(ScalarValue::String(ref value)) if value == "alpha"));
}

#[tokio::test]
async fn query_reports_truncation_instead_of_writing_past_the_cap() {
    let server = MockServer::start().await;
    mount_handshake_and_tools(&server, read_only_tools_list_response()).await;
    mount_statement(
        &server,
        "SELECT id FROM orders",
        json!([{
            "columns": [{ "name": "ID" }],
            "rows": [[1], [2]]
        }]),
        None,
    )
    .await;

    let directory = tempfile::tempdir().expect("temp");
    let path = directory.path().join("query-result.parquet");
    let mut sink = QuerySink::new(path.clone(), 1);
    let connection = connection(&server);
    let request = QueryRequest {
        connection: &connection,
        sql: "SELECT id FROM orders",
        params: vec![],
        max_rows: 1,
        mode: QueryMode::Preview,
    };
    let outcome = McpSource
        .query(&request, &auth(), &mut sink)
        .await
        .expect("query");
    assert!(outcome.truncated);

    sink.finish().expect("finish");
    let (_, rows) = read_table(&path).expect("read");
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn query_with_bind_parameters_fails_closed_before_any_call() {
    let server = MockServer::start().await;
    // No mocks are mounted: a request carrying a parameter must be rejected
    // before the first RPC, because an MCP SQL call has nowhere to bind it.
    let directory = tempfile::tempdir().expect("temp");
    let path = directory.path().join("query-result.parquet");
    let mut sink = QuerySink::new(path, 10);
    let connection = connection(&server);
    let request = QueryRequest {
        connection: &connection,
        sql: "SELECT * FROM orders WHERE id = ?",
        params: vec![json!(1)],
        max_rows: 10,
        mode: QueryMode::Preview,
    };
    let error = McpSource
        .query(&request, &auth(), &mut sink)
        .await
        .expect_err("bind parameter");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(
        error.message.contains("no bind parameters"),
        "{}",
        error.message
    );
}

#[tokio::test]
async fn query_validates_statements_before_using_a_writable_tool() {
    let server = MockServer::start().await;
    mount_handshake_and_tools(&server, writable_tools_list_response()).await;
    mount_statement(
        &server,
        "SELECT COUNT(*) AS row_count FROM orders",
        counted(2),
        None,
    )
    .await;

    let directory = tempfile::tempdir().expect("temp");
    let path = directory.path().join("query-result.parquet");
    let mut sink = QuerySink::new(path, 10);
    let connection = connection(&server);
    let request = QueryRequest {
        connection: &connection,
        sql: "SELECT COUNT(*) AS row_count FROM orders",
        params: vec![],
        max_rows: 10,
        mode: QueryMode::Preview,
    };
    McpSource
        .query(&request, &auth(), &mut sink)
        .await
        .expect("validated reconciliation query");
    sink.finish().expect("finish");

    // No tools/call mock matches DML: validation must reject it before the
    // initialize handshake, even though the server exposes a writable tool.
    let directory = tempfile::tempdir().expect("temp");
    let path = directory.path().join("rejected.parquet");
    let mut sink = QuerySink::new(path, 10);
    let request = QueryRequest {
        connection: &connection,
        sql: "DELETE FROM orders",
        params: vec![],
        max_rows: 10,
        mode: QueryMode::Preview,
    };
    let error = McpSource
        .query(&request, &auth(), &mut sink)
        .await
        .expect_err("DML");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(
        error.message.contains("read-only SELECT"),
        "{}",
        error.message
    );
}
