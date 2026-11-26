//! Snowflake REST SQL API contract tests.
//!
//! The SQL API is mocked with `wiremock`; no Snowflake account is involved.
//! Covers discovery, asynchronous polling, result partitions, type conversion
//! and the error mapping.

use std::path::Path;

use ledger_batch::{read_table, BatchSink};
use ledger_connector_host::connector::{
    Connector, ExtractionRequest, QueryRequest, QuerySink, ResolvedAuth,
};
use ledger_connector_host::connectors::snowflake::Snowflake;
use ledger_connector_protocol::{ErrorCode, QueryMode};
use ledger_core::{
    ColumnSchema, Connection, ConnectionKind, LogicalType, ResourceKind, ScalarValue, WriteMode,
};
use serde_json::{json, Value};
use wiremock::matchers::{
    body_string_contains, header, method, path, query_param, query_param_is_missing,
};
use wiremock::{Mock, MockServer, ResponseTemplate};

const CREDENTIALS: &str = r#"{"token":"pat-token","database":"ANALYTICS","schema":"PUBLIC"}"#;

fn connection(server: &MockServer) -> Connection {
    Connection {
        connection_id: String::from("contract"),
        kind: ConnectionKind::Snowflake,
        label: String::from("contract"),
        endpoint: server.uri(),
        credential_ref: String::from("contract"),
        read_only: true,
        created_at: String::from("2026-01-01T00:00:00Z"),
    }
}

fn auth() -> ResolvedAuth {
    ResolvedAuth {
        material: CREDENTIALS.to_string(),
    }
}

fn column(name: &str, logical_type: LogicalType, nullable: bool) -> ColumnSchema {
    ColumnSchema {
        name: name.to_string(),
        logical_type,
        nullable,
    }
}

fn statement_page(partitions: usize, rows: Value) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "code": "090001",
        "statementHandle": "handle-1",
        "resultSetMetaData": { "partitionInfo": (0..partitions).map(|_| json!({ "rowCount": 1 })).collect::<Vec<_>>() },
        "data": rows,
    }))
}

async fn read_rows(
    server: &MockServer,
    resource: &str,
    schema: &[ColumnSchema],
) -> Result<Vec<Vec<Option<ScalarValue>>>, ledger_connector_protocol::ConnectorError> {
    let directory = tempfile::tempdir().expect("temp");
    let file = directory.path().join("part-0001.parquet");
    let mut sink = BatchSink::create(&file, schema).expect("sink");
    let connection = connection(server);
    let request = ExtractionRequest {
        connection: &connection,
        resource,
        schema,
        cursor: None,
    };
    Snowflake.read(&request, &auth(), &mut sink).await?;
    sink.finish().expect("finish");
    Ok(read_table(&file).expect("read").1)
}

#[tokio::test]
async fn discovery_maps_information_schema_and_skips_unsupported_tables() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v2/statements"))
        .and(body_string_contains("INFORMATION_SCHEMA.COLUMNS"))
        .and(header("authorization", "Bearer pat-token"))
        .and(header(
            "x-snowflake-authorization-token-type",
            "PROGRAMMATIC_ACCESS_TOKEN",
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "statementHandle": "handle-columns",
            "resultSetMetaData": { "partitionInfo": [{"rowCount": 6}] },
            "data": [
                ["ORDERS", "ID", "NUMBER", 18, 0, "NO"],
                ["ORDERS", "AMOUNT", "NUMBER", 10, 2, "YES"],
                ["ORDERS", "UPDATED_AT", "TIMESTAMP_TZ", null, 9, "YES"],
                ["ORDERS", "PAYLOAD", "VARIANT", null, null, "YES"],
                ["ORDERS", "LABEL", "TEXT", null, null, "YES"],
                ["GEO", "SHAPE", "GEOGRAPHY", null, null, "YES"],
            ],
        })))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path("/api/v2/statements"))
        .and(body_string_contains("INFORMATION_SCHEMA.TABLE_CONSTRAINTS"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "statementHandle": "handle-keys",
            "resultSetMetaData": { "partitionInfo": [{"rowCount": 1}] },
            "data": [["ORDERS", "ID"]],
        })))
        .mount(&server)
        .await;

    let catalog = Snowflake
        .discover(&connection(&server), &auth())
        .await
        .expect("discover");

    assert_eq!(catalog.resources.len(), 1);
    let orders = &catalog.resources[0];
    assert_eq!(orders.resource, "ANALYTICS.PUBLIC.ORDERS");
    assert_eq!(orders.kind, ResourceKind::Table);
    assert_eq!(orders.write_mode, WriteMode::Replace);
    assert_eq!(orders.primary_key, vec![String::from("ID")]);
    assert_eq!(catalog.fingerprint.len(), 64);
    let schema = orders.schema.as_ref().expect("schema");
    assert_eq!(
        schema
            .iter()
            .map(|column| (
                &column.name[..],
                column.logical_type.clone(),
                column.nullable
            ))
            .collect::<Vec<_>>(),
        vec![
            ("ID", LogicalType::Int64, false),
            (
                "AMOUNT",
                LogicalType::Decimal {
                    precision: 10,
                    scale: 2
                },
                true
            ),
            ("UPDATED_AT", LogicalType::TimestampWithTimezone, true),
            ("PAYLOAD", LogicalType::String, true),
            ("LABEL", LogicalType::String, true),
        ]
    );
}

#[tokio::test]
async fn extraction_downloads_every_partition_and_converts_values() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v2/statements"))
        .and(body_string_contains("SELECT TO_VARCHAR"))
        .respond_with(statement_page(
            2,
            json!([[
                "1",
                "alpha",
                "12.34",
                "true",
                "2024-01-02",
                "2024-01-02 03:04:05.123456789 +0000",
                "00ff",
                "{\"a\":1}",
            ]]),
        ))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/statements/handle-1"))
        .and(query_param("partition", "1"))
        .respond_with(statement_page(
            2,
            json!([[
                "2",
                null,
                "-0.50",
                "false",
                "1999-12-31",
                "1999-12-31 23:59:59.000000000 +0000",
                "",
                "",
            ]]),
        ))
        .mount(&server)
        .await;

    let schema = vec![
        column("ID", LogicalType::Int64, false),
        column("NAME", LogicalType::String, true),
        column(
            "AMOUNT",
            LogicalType::Decimal {
                precision: 10,
                scale: 2,
            },
            true,
        ),
        column("ACTIVE", LogicalType::Boolean, true),
        column("DAY", LogicalType::Date, true),
        column("AT", LogicalType::TimestampWithTimezone, true),
        column("RAW", LogicalType::Binary, true),
        column("PAYLOAD", LogicalType::String, true),
    ];
    let rows = read_rows(&server, "ANALYTICS.PUBLIC.ORDERS", &schema)
        .await
        .expect("read");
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
    assert!(matches!(rows[0][4], Some(ScalarValue::Date(19724))));
    assert!(matches!(
        rows[0][5],
        Some(ScalarValue::TimestampWithTimezone(1_704_164_645_123_456))
    ));
    assert!(matches!(rows[0][6], Some(ScalarValue::Binary(ref value)) if value == &[0, 255]));
    assert!(matches!(rows[0][7], Some(ScalarValue::String(ref value)) if value == "{\"a\":1}"));

    assert!(matches!(rows[1][0], Some(ScalarValue::Int64(2))));
    assert!(rows[1][1].is_none());
    assert!(matches!(
        rows[1][2],
        Some(ScalarValue::Decimal {
            unscaled: -50,
            scale: 2
        })
    ));
    assert!(matches!(rows[1][3], Some(ScalarValue::Boolean(false))));
    assert!(matches!(rows[1][6], Some(ScalarValue::Binary(ref value)) if value.is_empty()));
}

#[tokio::test]
async fn asynchronous_statements_are_polled_until_they_finish() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v2/statements"))
        .and(body_string_contains("SELECT TO_VARCHAR"))
        .respond_with(
            ResponseTemplate::new(202)
                .set_body_json(json!({ "statementHandle": "handle-202", "code": "333333" })),
        )
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/v2/statements/handle-202"))
        .and(query_param_is_missing("partition"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "code": "090001",
            "statementHandle": "handle-202",
            "resultSetMetaData": { "partitionInfo": [{"rowCount": 1}] },
            "data": [["7", "late"]],
        })))
        .mount(&server)
        .await;

    let schema = vec![
        column("ID", LogicalType::Int64, false),
        column("NAME", LogicalType::String, true),
    ];
    let rows = read_rows(&server, "ANALYTICS.PUBLIC.ORDERS", &schema)
        .await
        .expect("read");
    assert_eq!(rows.len(), 1);
    assert!(matches!(rows[0][0], Some(ScalarValue::Int64(7))));
}

#[tokio::test]
async fn rejected_tokens_map_to_unauthorized() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v2/statements"))
        .respond_with(
            ResponseTemplate::new(401)
                .set_body_json(json!({ "message": "Invalid OAuth access token" })),
        )
        .mount(&server)
        .await;

    let error = Snowflake
        .discover(&connection(&server), &auth())
        .await
        .expect_err("unauthorized");
    assert_eq!(error.code, ErrorCode::Unauthorized);
}

#[tokio::test]
async fn a_missing_relation_maps_to_resource_not_found() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/api/v2/statements"))
        .and(body_string_contains("SELECT TO_VARCHAR"))
        .respond_with(ResponseTemplate::new(422).set_body_json(json!({
            "code": "002003",
            "sqlState": "42S02",
            "message": "Object 'ANALYTICS.PUBLIC.MISSING' does not exist or not authorized.",
        })))
        .mount(&server)
        .await;

    let schema = vec![column("ID", LogicalType::Int64, false)];
    let error = read_rows(&server, "ANALYTICS.PUBLIC.MISSING", &schema)
        .await
        .expect_err("missing relation");
    assert_eq!(error.code, ErrorCode::ResourceNotFound);
}

#[tokio::test]
async fn credentials_without_a_token_or_scope_are_rejected() {
    let server = MockServer::start().await;
    let connection = connection(&server);
    let error = Snowflake
        .discover(
            &connection,
            &ResolvedAuth {
                material: String::from(r#"{"token":"t","database":"D"}"#),
            },
        )
        .await
        .expect_err("missing schema");
    assert_eq!(error.code, ErrorCode::InvalidRequest);

    let error = Snowflake
        .discover(&connection, &ResolvedAuth::none())
        .await
        .expect_err("empty credentials");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn query_is_not_supported() {
    let server = MockServer::start().await;
    let connection = connection(&server);
    let directory = tempfile::tempdir().expect("temp");
    let mut sink = QuerySink::new(Path::new(directory.path()).join("result.parquet"), 10);
    let request = QueryRequest {
        connection: &connection,
        sql: "SELECT 1",
        params: Vec::new(),
        max_rows: 10,
        mode: QueryMode::Preview,
    };
    let error = Snowflake
        .query(&request, &auth(), &mut sink)
        .await
        .expect_err("unsupported query");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
}
