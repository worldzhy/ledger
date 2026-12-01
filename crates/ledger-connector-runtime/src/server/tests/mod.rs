use async_trait::async_trait;
use ledger_connector_protocol::QueryOutput;
use ledger_parquet_io::record_batch;
use ledger_types::{
    Catalog, ColumnSchema, Connection, LogicalType, Resource, ResourceKind, ScalarValue, WriteMode,
};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::sync::Semaphore;
use tokio::time::timeout;

use super::*;

use crate::connector::{Connector, ExtractionRequest, QuerySink, ResolvedAuth};
use crate::registry::Registry;
use ledger_connector_protocol::{
    ErrorCode, ExtractRequest, ExtractResponse, QueryRequest, QueryResponse, Request, Response,
};
use ledger_parquet_io::BatchSink;
use ledger_types::ConnectionKind;

mod concurrency;
mod extract_staging;
mod host_resilience;
mod protocol;
mod query;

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

    async fn extract(
        &self,
        _request: &ExtractionRequest<'_>,
        _auth: &ResolvedAuth,
        sink: &mut BatchSink,
    ) -> Result<crate::connector::ExtractOutcome, ConnectorError> {
        sink.write(&record_batch(&schema(), &rows()).map_err(batch_failure)?)
            .map_err(batch_failure)?;
        Ok(crate::connector::ExtractOutcome {
            watermark_after: Some(json!({ "offset": 2 })),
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

    async fn extract(
        &self,
        _request: &ExtractionRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut BatchSink,
    ) -> Result<crate::connector::ExtractOutcome, ConnectorError> {
        self.entered.send(()).expect("test listening");
        let _permit = self.permits.acquire().await.expect("permit");
        Ok(crate::connector::ExtractOutcome::default())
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

    async fn extract(
        &self,
        _request: &ExtractionRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut BatchSink,
    ) -> Result<crate::connector::ExtractOutcome, ConnectorError> {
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

    async fn extract(
        &self,
        _request: &ExtractionRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut BatchSink,
    ) -> Result<crate::connector::ExtractOutcome, ConnectorError> {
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

    async fn extract(
        &self,
        _request: &ExtractionRequest<'_>,
        _auth: &ResolvedAuth,
        _sink: &mut BatchSink,
    ) -> Result<crate::connector::ExtractOutcome, ConnectorError> {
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

pub(super) fn registry() -> Registry {
    Registry::new(vec![Arc::new(FixtureConnector)]).expect("registry")
}

pub(super) fn gated() -> (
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

pub(super) fn connection() -> Connection {
    Connection {
        connection_id: String::from("sqlite-abc123"),
        kind: ConnectionKind::Sqlite,
        label: String::from("fixture"),
        endpoint: String::from("file:fixture.db"),
        credential_ref: String::new(),
        transport: Default::default(),
    }
}

pub(super) fn resource() -> Resource {
    Resource {
        resource: String::from("orders"),
        kind: ResourceKind::Table,
        write_mode: WriteMode::Replace,
        schema: Some(schema()),
        primary_key: vec![String::from("id")],
    }
}

pub(super) fn schema() -> Vec<ColumnSchema> {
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

pub(super) fn rows() -> Vec<Vec<Option<ScalarValue>>> {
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

pub(super) fn extract_request(staging: &std::path::Path) -> ExtractRequest {
    ExtractRequest {
        connection: connection(),
        auth: json!({ "password": "secret" }),
        resource: String::from("orders"),
        schema: schema(),
        arguments: None,
        watermark: None,
        staging_dir: staging.to_string_lossy().into_owned(),
        file_prefix: String::from("part"),
        max_rows: 100,
    }
}

pub(super) fn preview_request(result: &std::path::Path) -> QueryRequest {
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

pub(super) fn materialized_request(result: &std::path::Path) -> QueryRequest {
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

pub(super) fn error_code(response: &ResponseEnvelope) -> ErrorCode {
    response.error().expect("error").code
}

pub(super) fn health_body(response: &ResponseEnvelope) -> &HealthResponse {
    match response.body() {
        Some(Response::Health(health)) => health,
        other => panic!("expected a health body, got {other:?}"),
    }
}

pub(super) fn extract_body(response: &ResponseEnvelope) -> &ExtractResponse {
    match response.body() {
        Some(Response::Extract(body)) => body,
        other => panic!("expected an extract body, got {other:?}"),
    }
}

pub(super) fn query_body(response: &ResponseEnvelope) -> &QueryResponse {
    match response.body() {
        Some(Response::Query(body)) => body,
        other => panic!("expected a query body, got {other:?}"),
    }
}

pub(super) fn line(request: Request) -> String {
    serde_json::to_string(&RequestEnvelope::new("req-1", request)).expect("line")
}

pub(super) fn named_line(request_id: &str, request: Request) -> String {
    serde_json::to_string(&RequestEnvelope::new(request_id, request)).expect("line")
}

pub(super) struct Harness {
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
