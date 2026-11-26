use async_trait::async_trait;
use ledger_batch::record_batch;
use ledger_connector_protocol::QueryOutput;
use ledger_core::{
    Catalog, ColumnSchema, Connection, LogicalType, Resource, ResourceKind, ScalarValue, WriteMode,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Semaphore;
use tokio::time::timeout;

use super::*;

use crate::connector::{Connector, ExtractionRequest, QuerySink, ResolvedAuth};
use crate::registry::Registry;
use ledger_batch::BatchSink;
use ledger_connector_protocol::{
    ErrorCode, ExtractRequest, ExtractResponse, QueryRequest, QueryResponse, Request, Response,
};
use ledger_core::ConnectionKind;

struct FixtureConnector;

#[async_trait]
impl Connector for FixtureConnector {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::Sqlite
    }

    async fn discover(
        &self,
        connection: &Connection,
        _auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        Ok(Catalog {
            connection_id: connection.connection_id.clone(),
            resources: vec![resource()],
            discovered_at: String::from("2026-01-01T00:00:00Z"),
            fingerprint: String::from("fixture"),
        })
    }

    async fn read(
        &self,
        _request: &ExtractionRequest<'_>,
        _auth: &ResolvedAuth,
        sink: &mut BatchSink,
    ) -> Result<crate::connector::ReadOutcome, ConnectorError> {
        sink.write(&record_batch(&schema(), &rows()).map_err(batch_failure)?)
            .map_err(batch_failure)?;
        Ok(crate::connector::ReadOutcome {
            cursor_after: Some(json!({ "offset": 2 })),
        })
    }

    async fn query(
        &self,
        request: &ConnectorQueryRequest<'_>,
        _auth: &ResolvedAuth,
        sink: &mut QuerySink,
    ) -> Result<crate::connector::QueryOutcome, ConnectorError> {
        let all = rows();
        let truncated = all.len() as u64 > request.max_rows;
        let kept = all
            .into_iter()
            .take(request.max_rows as usize)
            .collect::<Vec<_>>();
        sink.begin(&schema()).map_err(batch_failure)?;
        sink.write(&schema(), &kept).map_err(batch_failure)?;
        Ok(crate::connector::QueryOutcome { truncated })
    }
}

/// Blocks every read until the test releases a permit; records entries.
struct GatedConnector {
    entered: tokio::sync::mpsc::UnboundedSender<()>,
    permits: Arc<Semaphore>,
}

#[async_trait]
impl Connector for GatedConnector {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::Sqlite
    }

    async fn discover(
        &self,
        _connection: &Connection,
        _auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        unreachable!("gated connector only reads")
    }

    async fn read(
        &self,
        _request: &ExtractionRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut BatchSink,
    ) -> Result<crate::connector::ReadOutcome, ConnectorError> {
        self.entered.send(()).expect("test listening");
        let _permit = self.permits.acquire().await.expect("permit");
        Ok(crate::connector::ReadOutcome::default())
    }

    async fn query(
        &self,
        _request: &ConnectorQueryRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut QuerySink,
    ) -> Result<crate::connector::QueryOutcome, ConnectorError> {
        unreachable!("gated connector only reads")
    }
}

struct PanickingConnector;

#[async_trait]
impl Connector for PanickingConnector {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::Sqlite
    }

    async fn discover(
        &self,
        _connection: &Connection,
        _auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        panic!("boom")
    }

    async fn read(
        &self,
        _request: &ExtractionRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut BatchSink,
    ) -> Result<crate::connector::ReadOutcome, ConnectorError> {
        panic!("boom")
    }

    async fn query(
        &self,
        _request: &ConnectorQueryRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut QuerySink,
    ) -> Result<crate::connector::QueryOutcome, ConnectorError> {
        panic!("boom")
    }
}

/// Exists only to be listed by `Health`; it refuses every call.
struct KindConnector(ConnectionKind);

#[async_trait]
impl Connector for KindConnector {
    fn kind(&self) -> ConnectionKind {
        self.0
    }

    async fn discover(
        &self,
        _connection: &Connection,
        _auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        unreachable!()
    }

    async fn read(
        &self,
        _request: &ExtractionRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut BatchSink,
    ) -> Result<crate::connector::ReadOutcome, ConnectorError> {
        unreachable!()
    }

    async fn query(
        &self,
        _request: &ConnectorQueryRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut QuerySink,
    ) -> Result<crate::connector::QueryOutcome, ConnectorError> {
        unreachable!()
    }
}

/// Ignores the row cap so the host has to enforce it.
struct OutOfCapConnector {
    calls: AtomicUsize,
}

#[async_trait]
impl Connector for OutOfCapConnector {
    fn kind(&self) -> ConnectionKind {
        ConnectionKind::Sqlite
    }

    async fn discover(
        &self,
        _connection: &Connection,
        _auth: &ResolvedAuth,
    ) -> Result<Catalog, ConnectorError> {
        unreachable!()
    }

    async fn read(
        &self,
        _request: &ExtractionRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut BatchSink,
    ) -> Result<crate::connector::ReadOutcome, ConnectorError> {
        unreachable!()
    }

    async fn query(
        &self,
        _request: &ConnectorQueryRequest<'_>,
        _auth: &ResolvedAuth,
        sink: &mut QuerySink,
    ) -> Result<crate::connector::QueryOutcome, ConnectorError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        sink.begin(&schema()).map_err(batch_failure)?;
        sink.write(&schema(), &rows()).map_err(batch_failure)?;
        Ok(crate::connector::QueryOutcome { truncated: false })
    }
}

fn registry() -> Registry {
    Registry::new(vec![Arc::new(FixtureConnector)]).expect("registry")
}

fn gated() -> (
    Registry,
    Arc<Semaphore>,
    tokio::sync::mpsc::UnboundedReceiver<()>,
) {
    let (entered, receiver) = tokio::sync::mpsc::unbounded_channel();
    let permits = Arc::new(Semaphore::new(0));
    let connector = GatedConnector {
        entered,
        permits: Arc::clone(&permits),
    };
    (
        Registry::new(vec![Arc::new(connector)]).expect("registry"),
        permits,
        receiver,
    )
}

fn connection() -> Connection {
    Connection {
        connection_id: String::from("sqlite-abc123"),
        kind: ConnectionKind::Sqlite,
        label: String::from("fixture"),
        endpoint: String::from("file:fixture.db"),
        credential_ref: String::new(),
        read_only: true,
        created_at: String::from("2026-01-01T00:00:00Z"),
    }
}

fn resource() -> Resource {
    Resource {
        resource: String::from("orders"),
        kind: ResourceKind::Table,
        write_mode: WriteMode::Replace,
        schema: Some(schema()),
        primary_key: vec![String::from("id")],
    }
}

fn schema() -> Vec<ColumnSchema> {
    vec![
        ColumnSchema {
            name: String::from("id"),
            logical_type: LogicalType::Int64,
            nullable: false,
        },
        ColumnSchema {
            name: String::from("name"),
            logical_type: LogicalType::String,
            nullable: true,
        },
    ]
}

fn rows() -> Vec<Vec<Option<ScalarValue>>> {
    vec![
        vec![
            Some(ScalarValue::Int64(1)),
            Some(ScalarValue::String(String::from("a"))),
        ],
        vec![
            Some(ScalarValue::Int64(2)),
            Some(ScalarValue::String(String::from("b"))),
        ],
    ]
}

fn extract_request(staging: &std::path::Path) -> ExtractRequest {
    ExtractRequest {
        connection: connection(),
        auth: json!({ "password": "secret" }),
        resource: String::from("orders"),
        schema: schema(),
        cursor: None,
        staging_dir: staging.to_string_lossy().into_owned(),
        file_prefix: String::from("part"),
        max_rows: 100,
    }
}

fn preview_request(result: &std::path::Path) -> QueryRequest {
    QueryRequest {
        connection: connection(),
        auth: Value::Null,
        sql: String::from("select id, name from orders"),
        params: Vec::new(),
        output: QueryOutput::Preview {
            path: result.to_string_lossy().into_owned(),
            max_rows: 100,
        },
    }
}

fn materialized_request(result: &std::path::Path) -> QueryRequest {
    QueryRequest {
        connection: connection(),
        auth: Value::Null,
        sql: String::from("select id, name from orders"),
        params: Vec::new(),
        output: QueryOutput::Materialized {
            path: result.to_string_lossy().into_owned(),
            max_rows: 100,
        },
    }
}

fn error_code(response: &ResponseEnvelope) -> ErrorCode {
    response.error().expect("error").code
}

fn health_body(response: &ResponseEnvelope) -> &HealthResponse {
    match response.body() {
        Some(Response::Health(health)) => health,
        other => panic!("expected a health body, got {other:?}"),
    }
}

fn extract_body(response: &ResponseEnvelope) -> &ExtractResponse {
    match response.body() {
        Some(Response::Extract(body)) => body,
        other => panic!("expected an extract body, got {other:?}"),
    }
}

fn query_body(response: &ResponseEnvelope) -> &QueryResponse {
    match response.body() {
        Some(Response::Query(body)) => body,
        other => panic!("expected a query body, got {other:?}"),
    }
}

fn line(request: Request) -> String {
    serde_json::to_string(&RequestEnvelope::new("req-1", request)).expect("line")
}

fn named_line(request_id: &str, request: Request) -> String {
    serde_json::to_string(&RequestEnvelope::new(request_id, request)).expect("line")
}

#[tokio::test]
async fn health_reports_the_protocol_version_and_registered_kinds() {
    let response = handle(&line(Request::Health), &registry()).await;
    let health = health_body(&response);
    assert_eq!(health.protocol_version, PROTOCOL_VERSION);
    assert_eq!(health.connection_kinds, vec![ConnectionKind::Sqlite]);
}

#[tokio::test]
async fn a_version_mismatch_is_rejected_and_echoes_the_request_id() {
    let mut envelope = RequestEnvelope::new("req-1", Request::Health);
    envelope.version = PROTOCOL_VERSION + 1;
    let response = handle(
        &serde_json::to_string(&envelope).expect("line"),
        &registry(),
    )
    .await;
    assert_eq!(response.request_id(), Some("req-1"));
    assert_eq!(error_code(&response), ErrorCode::VersionUnsupported);
}

#[tokio::test]
async fn malformed_lines_and_unknown_commands_report_invalid_request() {
    let response = handle("{ not json", &registry()).await;
    assert_eq!(response.request_id(), None);
    assert_eq!(error_code(&response), ErrorCode::InvalidRequest);

    let unknown = json!({
        "version": PROTOCOL_VERSION,
        "requestId": "req-2",
        "command": "fetch",
        "payload": {}
    });
    let response = handle(&unknown.to_string(), &registry()).await;
    assert_eq!(error_code(&response), ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn discover_without_a_registered_connector_reports_unavailable() {
    let request = Request::Discover(ledger_connector_protocol::DiscoverRequest {
        connection: Connection {
            kind: ConnectionKind::Postgres,
            ..connection()
        },
        auth: Value::Null,
    });
    let response = handle(&line(request), &registry()).await;
    assert_eq!(error_code(&response), ErrorCode::ConnectorUnavailable);
}

#[test]
fn a_registry_rejects_an_empty_or_ambiguous_registration() {
    assert!(Registry::new(Vec::new()).is_none());
    assert!(Registry::new(vec![Arc::new(FixtureConnector), Arc::new(FixtureConnector)]).is_none());
}

#[tokio::test]
async fn health_lists_kinds_in_declaration_order() {
    let registry = Registry::new(vec![
        Arc::new(KindConnector(ConnectionKind::Sqlite)),
        Arc::new(KindConnector(ConnectionKind::Postgres)),
    ])
    .expect("registry");
    let response = handle(&line(Request::Health), &registry).await;
    assert_eq!(
        health_body(&response).connection_kinds,
        vec![ConnectionKind::Postgres, ConnectionKind::Sqlite]
    );
}

#[tokio::test]
async fn extract_writes_only_inside_the_given_staging_directory() {
    let root = tempfile::tempdir().expect("temp");
    let staging = root.path().join("staging");
    let response = handle(
        &line(Request::Extract(extract_request(&staging))),
        &registry(),
    )
    .await;
    let body = extract_body(&response);
    assert_eq!(body.row_count, 2);
    assert_eq!(body.files.len(), 1);
    assert_eq!(body.files[0].path, "part-0001.parquet");
    assert_eq!(body.files[0].row_count, 2);
    assert_eq!(body.schema_hash.len(), 64);
    assert_eq!(body.cursor_after, Some(json!({ "offset": 2 })));
    assert!(staging.join("part-0001.parquet").is_file());

    let mut entries = std::fs::read_dir(root.path()).expect("entries");
    let only = entries.next().expect("one entry").expect("entry");
    assert_eq!(only.file_name(), "staging");
    assert!(
        entries.next().is_none(),
        "nothing outside the staging directory"
    );
}

#[tokio::test]
async fn escaping_prefixes_and_relative_directories_are_rejected_before_writing() {
    let root = tempfile::tempdir().expect("temp");
    let staging = root.path().join("staging");

    let mut request = extract_request(&staging);
    request.file_prefix = String::from("../escape");
    let response = handle(&line(Request::Extract(request)), &registry()).await;
    assert_eq!(error_code(&response), ErrorCode::InvalidRequest);
    assert!(!root.path().join("escape-0001.parquet").exists());
    assert!(!staging.exists());

    let mut request = extract_request(&staging);
    request.staging_dir = String::from("relative/staging");
    let response = handle(&line(Request::Extract(request)), &registry()).await;
    assert_eq!(error_code(&response), ErrorCode::InvalidRequest);
}

#[tokio::test]
async fn extract_above_the_row_cap_fails_without_keeping_the_file() {
    let root = tempfile::tempdir().expect("temp");
    let staging = root.path().join("staging");
    let mut request = extract_request(&staging);
    request.max_rows = 1;
    let response = handle(&line(Request::Extract(request)), &registry()).await;
    assert_eq!(error_code(&response), ErrorCode::TooLarge);
    assert!(!staging.join("part-0001.parquet").exists());
    let mut entries = std::fs::read_dir(&staging).expect("staging");
    assert!(entries.next().is_none(), "no partial part may remain");
}

#[test]
fn the_cleanup_guard_removes_the_file_until_disarmed() {
    let root = tempfile::tempdir().expect("temp");

    let kept = root.path().join("kept-0001.parquet");
    std::fs::write(&kept, b"x").expect("file");
    {
        let mut cleanup = FileCleanup::new(kept.clone());
        cleanup.disarm();
        drop(cleanup);
    }
    assert!(kept.is_file());

    let removed = root.path().join("removed-0001.parquet");
    std::fs::write(&removed, b"x").expect("file");
    drop(FileCleanup::new(removed.clone()));
    assert!(!removed.exists());
}

#[tokio::test]
async fn query_preview_reports_truncation_and_writes_the_result_file() {
    let root = tempfile::tempdir().expect("temp");
    let result = root.path().join("result.parquet");
    let request = QueryRequest {
        output: QueryOutput::Preview {
            path: result.to_string_lossy().into_owned(),
            max_rows: 1,
        },
        ..preview_request(&result)
    };
    let response = handle(&line(Request::Query(request)), &registry()).await;
    match query_body(&response) {
        QueryResponse::Preview {
            columns,
            row_count,
            truncated,
            sha256,
            ..
        } => {
            assert_eq!(columns.len(), 2);
            assert_eq!(*row_count, 1);
            assert!(truncated);
            assert_eq!(sha256.len(), 64);
        }
        other => panic!("expected a preview result, got {other:?}"),
    }
    assert!(result.is_file());
}

#[tokio::test]
async fn query_materialized_within_the_cap_writes_every_row() {
    let root = tempfile::tempdir().expect("temp");
    let result = root.path().join("result.parquet");
    let request = materialized_request(&result);
    let response = handle(&line(Request::Query(request)), &registry()).await;
    match query_body(&response) {
        QueryResponse::Materialized {
            columns, row_count, ..
        } => {
            assert_eq!(columns.len(), 2);
            assert_eq!(*row_count, 2);
        }
        other => panic!("expected a materialized result, got {other:?}"),
    }
    assert!(result.is_file());
}

#[tokio::test]
async fn a_materialized_query_above_the_cap_reports_too_large_and_removes_the_file() {
    let root = tempfile::tempdir().expect("temp");
    let result = root.path().join("result.parquet");
    std::fs::write(&result, b"stale").expect("stale result");
    let registry = Registry::new(vec![Arc::new(OutOfCapConnector {
        calls: AtomicUsize::new(0),
    })])
    .expect("registry");
    let request = QueryRequest {
        output: QueryOutput::Materialized {
            path: result.to_string_lossy().into_owned(),
            max_rows: 1,
        },
        ..materialized_request(&result)
    };
    let response = handle(&line(Request::Query(request)), &registry).await;
    assert_eq!(error_code(&response), ErrorCode::TooLarge);
    assert!(!result.exists(), "a capped query leaves no result file");
}

#[tokio::test]
async fn a_panicking_connector_answers_internal_and_keeps_the_host_alive() {
    let registry = Registry::new(vec![Arc::new(PanickingConnector)]).expect("registry");
    let response = handle(&named_line("req-health", Request::Health), &registry).await;
    assert!(response.body().is_some());

    let request = Request::Discover(ledger_connector_protocol::DiscoverRequest {
        connection: connection(),
        auth: Value::Null,
    });
    let response = handle(&named_line("req-panic", request), &registry).await;
    assert_eq!(response.request_id(), Some("req-panic"));
    assert_eq!(error_code(&response), ErrorCode::Internal);

    let response = handle(&named_line("req-after", Request::Health), &registry).await;
    assert!(response.body().is_some());
}

#[tokio::test]
async fn a_deadline_drops_the_request_and_its_partial_file() {
    let root = tempfile::tempdir().expect("temp");
    let staging = root.path().join("staging");
    let (registry, _permits, _entered) = gated();
    let mut envelope =
        RequestEnvelope::new("req-timeout", Request::Extract(extract_request(&staging)));
    envelope.deadline_ms = Some(20);

    let response = timeout(
        Duration::from_secs(2),
        handle(&serde_json::to_string(&envelope).expect("line"), &registry),
    )
    .await
    .expect("the host must honor its own deadline");
    assert_eq!(error_code(&response), ErrorCode::Timeout);
    assert!(!staging.join("part-0001.parquet").exists());
}

#[tokio::test]
async fn cancel_stops_an_in_flight_extraction_and_removes_its_partial_file() {
    let root = tempfile::tempdir().expect("temp");
    let staging = root.path().join("staging");
    let (registry, permits, mut entered) = gated();
    let mut harness = Harness::new(registry);

    harness
        .send(&named_line(
            "req-extract",
            Request::Extract(extract_request(&staging)),
        ))
        .await;
    timeout(Duration::from_secs(2), entered.recv())
        .await
        .expect("connector entered")
        .expect("entry");
    assert!(staging.join("part-0001.parquet").is_file());

    harness
        .send(&named_line(
            "req-cancel",
            Request::Cancel(ledger_connector_protocol::CancelRequest {
                request_id: String::from("req-extract"),
            }),
        ))
        .await;

    let mut responses = Vec::new();
    for _ in 0..2 {
        responses.push(
            timeout(Duration::from_secs(2), harness.next())
                .await
                .expect("both responses"),
        );
    }
    let cancel = responses
        .iter()
        .find(|response| response.request_id() == Some("req-cancel"))
        .expect("cancel response");
    match cancel.body() {
        Some(Response::Cancel(body)) => assert!(body.cancelled),
        other => panic!("expected a cancel body, got {other:?}"),
    }

    let extract = responses
        .iter()
        .find(|response| response.request_id() == Some("req-extract"))
        .expect("extract response");
    assert_eq!(error_code(extract), ErrorCode::Cancelled);
    assert!(!staging.join("part-0001.parquet").exists());
    permits.add_permits(1);
    harness.close().await;
}

#[tokio::test]
async fn a_second_request_on_the_same_connection_reports_read_busy() {
    let root = tempfile::tempdir().expect("temp");
    let first = root.path().join("first");
    let second = root.path().join("second");
    let (registry, permits, mut entered) = gated();
    let mut harness = Harness::new(registry);

    harness
        .send(&named_line(
            "req-first",
            Request::Extract(extract_request(&first)),
        ))
        .await;
    timeout(Duration::from_secs(2), entered.recv())
        .await
        .expect("connector entered")
        .expect("entry");

    harness
        .send(&named_line(
            "req-second",
            Request::Extract(extract_request(&second)),
        ))
        .await;

    let busy = timeout(Duration::from_secs(2), harness.next())
        .await
        .expect("busy response");
    assert_eq!(busy.request_id(), Some("req-second"));
    assert_eq!(error_code(&busy), ErrorCode::ReadBusy);

    permits.add_permits(1);
    let done = timeout(Duration::from_secs(2), harness.next())
        .await
        .expect("first response");
    assert_eq!(done.request_id(), Some("req-first"));
    harness.close().await;
}

#[tokio::test]
async fn concurrent_requests_run_at_the_same_time() {
    let root = tempfile::tempdir().expect("temp");
    let (registry, permits, mut entered) = gated();
    let mut harness = Harness::new(registry);

    let mut requests = Vec::new();
    for index in 0..2 {
        let mut request = extract_request(&root.path().join(format!("staging-{index}")));
        request.connection.connection_id = format!("sqlite-{index}");
        request.connection.kind = ConnectionKind::Sqlite;
        requests.push(named_line(
            &format!("req-{index}"),
            Request::Extract(request),
        ));
        harness.send(&requests[index]).await;
    }

    for _ in 0..2 {
        timeout(Duration::from_secs(2), entered.recv())
            .await
            .expect("both requests must reach the connector")
            .expect("entry");
    }
    permits.add_permits(2);
    for _ in 0..2 {
        timeout(Duration::from_secs(2), harness.next())
            .await
            .expect("both responses");
    }
    harness.close().await;
}

#[tokio::test]
async fn serve_answers_one_line_per_request() {
    let input = format!(
        "{}\n{}\n",
        line(Request::Health),
        line(Request::Discover(
            ledger_connector_protocol::DiscoverRequest {
                connection: connection(),
                auth: Value::Null,
            }
        ))
    );
    let (mut client, server) = tokio::io::duplex(64 * 1024);
    let mut output = Vec::new();
    let (served, read) = tokio::join!(
        serve(
            tokio::io::BufReader::new(input.as_bytes()),
            server,
            Arc::new(registry())
        ),
        tokio::io::AsyncReadExt::read_to_end(&mut client, &mut output)
    );
    served.expect("serve");
    read.expect("read");
    let lines: Vec<&str> = std::str::from_utf8(&output)
        .expect("utf8")
        .lines()
        .collect();
    assert_eq!(lines.len(), 2);
    assert!(lines.iter().any(|line| line.contains("\"health\"")));
    assert!(lines.iter().any(|line| line.contains("\"discover\"")));
}

struct Harness {
    reader: tokio::io::BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>,
    writer: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    task: tokio::task::JoinHandle<std::io::Result<()>>,
}

impl Harness {
    fn new(registry: Registry) -> Self {
        let (client, server) = tokio::io::duplex(64 * 1024);
        let (server_read, server_write) = tokio::io::split(server);
        let registry = Arc::new(registry);
        let task = tokio::spawn(async move {
            serve(
                tokio::io::BufReader::new(server_read),
                server_write,
                registry,
            )
            .await
        });
        let (client_read, writer) = tokio::io::split(client);
        Self {
            reader: tokio::io::BufReader::new(client_read),
            writer,
            task,
        }
    }

    async fn send(&mut self, line: &str) {
        self.writer
            .write_all(line.as_bytes())
            .await
            .expect("write line");
        self.writer.write_all(b"\n").await.expect("newline");
        self.writer.flush().await.expect("flush");
    }

    async fn next(&mut self) -> ResponseEnvelope {
        let mut line = String::new();
        self.reader.read_line(&mut line).await.expect("read line");
        serde_json::from_str(&line).expect("response")
    }

    async fn close(mut self) {
        self.writer.shutdown().await.expect("shutdown");
        self.task.await.expect("serve task").expect("serve");
    }
}
