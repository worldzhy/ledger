//! HTTP contract test against an in-process mock endpoint.
//!
//! Covers schema inference, next-token pagination, cursor persistence, header
//! authentication and the error mapping, without needing a real API.

use ledger_connector_protocol::ErrorCode;
use ledger_connector_runtime::connector::{Connector, ExtractionRequest, ResolvedAuth};
use ledger_connector_runtime::connectors::http::Http;
use ledger_parquet_io::{read_table, BatchSink};
use ledger_types::{
    ColumnSchema, Connection, ConnectionKind, LogicalType, ResourceKind, ScalarValue, WriteMode,
};
use serde_json::{json, Value};
use wiremock::matchers::{header, method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn connection(server: &MockServer) -> Connection {
    Connection {
        connection_id: String::from("contract"),
        kind: ConnectionKind::Http,
        label: String::from("contract"),
        endpoint: format!("{}/orders", server.uri()),
        credential_ref: String::from("contract"),
        transport: Default::default(),
    }
}

fn auth(material: &str) -> ResolvedAuth {
    ResolvedAuth {
        material: material.to_string(),
    }
}

fn int_column(name: &str) -> ColumnSchema {
    ColumnSchema {
        name: name.to_string(),
        logical_type: LogicalType::Int64,
        nullable: true,
    }
}

async fn run_extraction(
    server: &MockServer,
    material: &str,
    resource: &str,
    schema: &[ColumnSchema],
    cursor: Option<Value>,
) -> Result<(Option<Value>, Vec<Vec<Option<ScalarValue>>>), ledger_connector_protocol::ConnectorError>
{
    let directory = tempfile::tempdir().expect("temp");
    let file = directory.path().join("part-0001.parquet");
    let mut sink = BatchSink::create(&file, schema).expect("sink");
    let connection = connection(server);
    let request = ExtractionRequest {
        connection: &connection,
        resource,
        schema,
        arguments: None,
        watermark: cursor.as_ref(),
    };
    let outcome = Http.extract(&request, &auth(material), &mut sink).await?;
    sink.finish().expect("finish");
    let (_, rows) = read_table(&file).expect("read");
    Ok((outcome.watermark_after, rows))
}

#[tokio::test]
async fn discovery_samples_one_page_and_infers_a_nullable_schema() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [
                {"id": 1, "amount": 12.5, "name": "alpha"},
                {"id": 2, "amount": 3, "nickname": null}
            ]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let catalog = Http
        .discover(
            &connection(&server),
            &auth(r#"{"dataPath":"data","primaryKey":["id"]}"#),
        )
        .await
        .expect("catalog");

    assert_eq!(catalog.resources.len(), 1);
    let resource = &catalog.resources[0];
    assert_eq!(resource.resource, "/orders");
    assert_eq!(resource.kind, ResourceKind::HttpResource);
    assert_eq!(resource.write_mode, WriteMode::Append);
    assert_eq!(resource.primary_key, vec![String::from("id")]);
    assert_eq!(
        resource.schema.as_ref().expect("schema"),
        &vec![
            ColumnSchema {
                name: String::from("amount"),
                logical_type: LogicalType::Double,
                nullable: true,
            },
            int_column("id"),
            ColumnSchema {
                name: String::from("name"),
                logical_type: LogicalType::String,
                nullable: true,
            },
            ColumnSchema {
                name: String::from("nickname"),
                logical_type: LogicalType::String,
                nullable: true,
            },
        ]
    );
}

#[tokio::test]
async fn nested_values_are_rejected_instead_of_coerced() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [{"id": 1, "address": {"city": "shanghai"}}]
        })))
        .mount(&server)
        .await;

    let error = Http
        .discover(&connection(&server), &auth(r#"{"dataPath":"items"}"#))
        .await
        .expect_err("nested value");
    assert_eq!(error.code, ErrorCode::UnsupportedType);
}

#[tokio::test]
async fn extraction_follows_next_tokens_and_persists_the_last_cursor() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .and(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [{"id": 1}, {"id": 2}],
            "next": "t1"
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .and(query_param("cursor", "t1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [{"id": 3}]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let schema = vec![int_column("id")];
    let (cursor, rows) =
        run_extraction(&server, r#"{"dataPath":"items"}"#, "/orders", &schema, None)
            .await
            .expect("extraction");

    assert_eq!(cursor, Some(json!({"token": "t1"})));
    assert_eq!(rows.len(), 3);
    assert_eq!(
        rows.iter()
            .map(|row| match row[0] {
                Some(ScalarValue::Int64(value)) => value,
                _ => panic!("unexpected row"),
            })
            .collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
}

#[tokio::test]
async fn extraction_starts_from_the_supplied_cursor() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .and(query_param("cursor", "t0"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [{"id": 9}]
        })))
        .expect(1)
        .mount(&server)
        .await;

    let schema = vec![int_column("id")];
    let (cursor, rows) = run_extraction(
        &server,
        r#"{"dataPath":"items"}"#,
        "/orders",
        &schema,
        Some(json!({"token": "t0"})),
    )
    .await
    .expect("extraction");

    // The last requested token is the persisted position; replaying that page
    // on the next run is the overlap the watermark model permits.
    assert_eq!(cursor, Some(json!({"token": "t0"})));
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn a_single_page_without_a_token_leaves_the_cursor_empty() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [
                {"id": 1, "active": true, "name": "alpha", "score": 1.5},
                {"id": 2, "active": false, "name": null, "score": 2}
            ]
        })))
        .mount(&server)
        .await;

    let schema = vec![
        int_column("id"),
        ColumnSchema {
            name: String::from("active"),
            logical_type: LogicalType::Boolean,
            nullable: true,
        },
        ColumnSchema {
            name: String::from("name"),
            logical_type: LogicalType::String,
            nullable: true,
        },
        ColumnSchema {
            name: String::from("score"),
            logical_type: LogicalType::Double,
            nullable: true,
        },
    ];
    let (cursor, rows) =
        run_extraction(&server, r#"{"dataPath":"items"}"#, "/orders", &schema, None)
            .await
            .expect("extraction");

    assert_eq!(cursor, None);
    assert_eq!(rows.len(), 2);
    assert!(matches!(rows[0][1], Some(ScalarValue::Boolean(true))));
    assert!(matches!(rows[0][3], Some(ScalarValue::Double(value)) if value == 1.5));
    assert!(rows[1][2].is_none());
    assert!(matches!(rows[1][3], Some(ScalarValue::Double(value)) if value == 2.0));
}

#[tokio::test]
async fn a_repeated_token_is_rejected_instead_of_looping() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .and(query_param_is_missing("cursor"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [],
            "next": "t1"
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .and(query_param("cursor", "t1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [],
            "next": "t1"
        })))
        .mount(&server)
        .await;

    let schema = vec![int_column("id")];
    let error = run_extraction(&server, r#"{"dataPath":"items"}"#, "/orders", &schema, None)
        .await
        .expect_err("repeated token");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn authentication_headers_and_pagination_parameters_are_configurable() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .and(query_param_is_missing("pageToken"))
        .and(query_param("pageSize", "50"))
        .and(header("authorization", "Bearer secret-token"))
        .and(header("x-api-key", "api-key"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [{"id": 1}],
            "meta": {"next": "n1"}
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .and(query_param("pageToken", "n1"))
        .and(query_param("pageSize", "50"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "data": [],
            "meta": {}
        })))
        .expect(1)
        .mount(&server)
        .await;

    let material = r#"{
        "bearer": "secret-token",
        "headers": {"X-Api-Key": "api-key"},
        "dataPath": "data",
        "pagination": {
            "tokenParam": "pageToken",
            "tokenPath": "meta.next",
            "limitParam": "pageSize",
            "pageSize": 50
        }
    }"#;
    let schema = vec![int_column("id")];
    let (cursor, rows) = run_extraction(&server, material, "/orders", &schema, None)
        .await
        .expect("extraction");

    assert_eq!(cursor, Some(json!({"token": "n1"})));
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn statuses_map_to_shared_codes_without_echoing_credentials() {
    async fn discover_error(
        status: u16,
        body: &str,
        material: &str,
    ) -> ledger_connector_protocol::ConnectorError {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/orders"))
            .respond_with(ResponseTemplate::new(status).set_body_string(body))
            .mount(&server)
            .await;
        Http.discover(&connection(&server), &auth(material))
            .await
            .expect_err("failed discovery")
    }

    let unauthorized = discover_error(401, "denied", r#"{"bearer":"secret-token"}"#).await;
    assert_eq!(unauthorized.code, ErrorCode::Unauthorized);
    assert!(!unauthorized.message.contains("secret-token"));

    assert_eq!(
        discover_error(404, "", "{}").await.code,
        ErrorCode::ResourceNotFound
    );
    assert_eq!(
        discover_error(429, "", "{}").await.code,
        ErrorCode::Unreachable
    );
    assert_eq!(
        discover_error(500, "", "{}").await.code,
        ErrorCode::Unreachable
    );
    assert_eq!(
        discover_error(200, "not json", "{}").await.code,
        ErrorCode::UnsupportedFormat
    );
}

#[tokio::test]
async fn discovery_rejects_an_empty_sample_page() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({ "items": [] })))
        .mount(&server)
        .await;

    let error = Http
        .discover(&connection(&server), &auth(r#"{"dataPath":"items"}"#))
        .await
        .expect_err("empty sample");
    assert_eq!(error.code, ErrorCode::UnsupportedFormat);
}

#[tokio::test]
async fn extraction_rejects_values_that_drift_from_the_declared_schema() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/orders"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({
            "items": [{"id": "not-an-integer"}]
        })))
        .mount(&server)
        .await;

    let schema = vec![int_column("id")];
    let error = run_extraction(&server, r#"{"dataPath":"items"}"#, "/orders", &schema, None)
        .await
        .expect_err("type drift");
    assert_eq!(error.code, ErrorCode::TypeMismatch);
}

#[tokio::test]
async fn resources_other_than_the_endpoint_are_rejected() {
    let server = MockServer::start().await;
    let schema = vec![int_column("id")];
    let error = run_extraction(&server, "{}", "/other", &schema, None)
        .await
        .expect_err("unknown resource");
    assert_eq!(error.code, ErrorCode::ResourceNotFound);
}
