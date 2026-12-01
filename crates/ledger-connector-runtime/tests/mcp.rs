//! MCP adapter contract tests.
//!
//! The MCP server is mocked with `wiremock`; no real MCP server is involved.
//! Covers the initialize handshake, the tool catalog, the data/action split,
//! row materialization into Parquet, and the action tool call.

use ledger_connector_protocol::ErrorCode;
use ledger_connector_runtime::connector::{
    CallToolRequest, Connector, ExtractionRequest, ResolvedAuth,
};
use ledger_connector_runtime::connectors::mcp::McpSource;
use ledger_parquet_io::{read_table, BatchSink};
use ledger_types::{
    ColumnSchema, Connection, ConnectionKind, ConnectionTransport, LogicalType, ScalarValue,
};
use serde_json::{json, Value};
use wiremock::matchers::{body_string_contains, header, method, path};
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
    assert!(columns[1].nullable, "a null value makes the column nullable");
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
