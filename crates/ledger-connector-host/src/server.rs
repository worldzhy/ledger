//! Line loop and concurrent command dispatch (implementation spec §5.1, §5.2,
//! §5.5).
//!
//! One request per line is read; each valid request runs in its own task so a
//! long extraction cannot block a `cancel` line. Responses may arrive out of
//! order and are correlated by `requestId`.

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::task::Poll;
use std::time::Duration;

use ledger_batch::{read_schema, BatchSink};
use ledger_connector::{
    CancelResponse, ConnectorError, ErrorCode, ExtractRequest, ExtractResponse, HealthResponse,
    QueryMode, QueryRequest, QueryResponse, Request, RequestEnvelope, Response, ResponseEnvelope,
    PROTOCOL_VERSION,
};
use ledger_core::{BatchFile, ConnectionKind, EncodingError};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};
use tokio::sync::{watch, Mutex as AsyncMutex, OwnedMutexGuard};
use tokio::task::{JoinError, JoinSet};
use tokio::time::Instant;

use crate::connector::{
    batch_failure, Connector, ExtractionRequest, QueryRequest as ConnectorQueryRequest, QuerySink,
    ResolvedAuth,
};
use crate::paths;
use crate::registry::Registry;

/// Reads one request per line until EOF, answering each valid line from its own
/// task.
pub async fn serve<R, W>(reader: R, writer: W, registry: Arc<Registry>) -> std::io::Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let writer = Arc::new(AsyncMutex::new(writer));
    let state = Arc::new(InFlight::default());
    let mut tasks = JoinSet::new();
    let mut lines = reader.lines();
    loop {
        tokio::select! {
            line = lines.next_line() => {
                let Some(line) = line? else {
                    break;
                };
                if line.trim().is_empty() {
                    continue;
                }
                // The budget is counted from the moment this line was read, not
                // from when a worker gets to it.
                let started_at = Instant::now();
                match prepare(&line) {
                    Prepared::Respond(response) => write_response(&writer, &response).await?,
                    Prepared::Run {
                        request_id,
                        deadline_ms,
                        request,
                    } => {
                        let registry = Arc::clone(&registry);
                        let state = Arc::clone(&state);
                        tasks.spawn(async move {
                            run_with(
                                request_id,
                                deadline_ms,
                                started_at,
                                request,
                                &registry,
                                &state,
                            )
                            .await
                        });
                    }
                }
            }
            Some(joined) = tasks.join_next(), if !tasks.is_empty() => {
                write_response(&writer, &joined_response(joined)).await?;
            }
        }
    }
    // A closed input still owes a response for every request already read.
    while let Some(joined) = tasks.join_next().await {
        write_response(&writer, &joined_response(joined)).await?;
    }
    Ok(())
}

/// Handles one request line outside `serve`; used by tests and one-shot callers.
///
/// Never fails: every outcome is a response line so the control plane can
/// record the attempt.
pub async fn handle(line: &str, registry: &Registry) -> ResponseEnvelope {
    let started_at = Instant::now();
    let state = Arc::new(InFlight::default());
    match prepare(line) {
        Prepared::Respond(response) => response,
        Prepared::Run {
            request_id,
            deadline_ms,
            request,
        } => {
            run_with(
                request_id,
                deadline_ms,
                started_at,
                request,
                registry,
                &state,
            )
            .await
        }
    }
}

enum Prepared {
    Respond(ResponseEnvelope),
    Run {
        request_id: String,
        deadline_ms: Option<u64>,
        request: Request,
    },
}

fn prepare(line: &str) -> Prepared {
    let envelope: RequestEnvelope = match serde_json::from_str(line) {
        Ok(envelope) => envelope,
        Err(error) => {
            return Prepared::Respond(ResponseEnvelope::failed(
                None,
                invalid(format!("invalid request envelope: {error}")),
            ))
        }
    };
    let request_id = envelope.request_id.clone();
    if envelope.version != PROTOCOL_VERSION {
        return Prepared::Respond(ResponseEnvelope::failed(
            Some(request_id),
            ConnectorError::new(
                ErrorCode::VersionUnsupported,
                format!(
                    "unsupported protocol version {}; this host speaks version {PROTOCOL_VERSION}",
                    envelope.version
                ),
            ),
        ));
    }
    Prepared::Run {
        request_id,
        deadline_ms: envelope.deadline_ms,
        request: envelope.request,
    }
}

async fn run_with(
    request_id: String,
    deadline_ms: Option<u64>,
    started_at: Instant,
    request: Request,
    registry: &Registry,
    state: &Arc<InFlight>,
) -> ResponseEnvelope {
    let (mut cancel, _registration) = match state.register(&request_id) {
        Ok(registration) => registration,
        Err(error) => return ResponseEnvelope::failed(Some(request_id), error),
    };
    let deadline = deadline_ms.map(|milliseconds| started_at + Duration::from_millis(milliseconds));

    // A panic in connector code becomes this request's `INTERNAL` response
    // instead of aborting the host.
    let result = catch_panic(run_command(request, registry, state, &mut cancel, deadline)).await;
    match result {
        Ok(response) => ResponseEnvelope::succeeded(request_id, response),
        Err(error) => ResponseEnvelope::failed(Some(request_id), error),
    }
}

async fn run_command(
    request: Request,
    registry: &Registry,
    state: &Arc<InFlight>,
    cancel: &mut watch::Receiver<bool>,
    deadline: Option<Instant>,
) -> Result<Response, ConnectorError> {
    let dispatch = dispatch(request, registry, state);
    match deadline {
        Some(deadline) => tokio::select! {
            biased;
            _ = cancel.changed() => Err(cancelled()),
            result = tokio::time::timeout_at(deadline, dispatch) => match result {
                Ok(result) => result,
                Err(_) => Err(ConnectorError::new(
                    ErrorCode::Timeout,
                    "connector request exceeded its deadline",
                )),
            },
        },
        None => tokio::select! {
            biased;
            _ = cancel.changed() => Err(cancelled()),
            result = dispatch => result,
        },
    }
}

/// Polls a future while containing panics, so the task keeps its request id.
async fn catch_panic<F>(future: F) -> Result<Response, ConnectorError>
where
    F: Future<Output = Result<Response, ConnectorError>>,
{
    let mut future = std::pin::pin!(future);
    std::future::poll_fn(|context| {
        match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            future.as_mut().poll(context)
        })) {
            Ok(Poll::Pending) => Poll::Pending,
            Ok(Poll::Ready(result)) => Poll::Ready(result),
            Err(_) => Poll::Ready(Err(ConnectorError::new(
                ErrorCode::Internal,
                "connector request panicked",
            ))),
        }
    })
    .await
}

async fn dispatch(
    request: Request,
    registry: &Registry,
    state: &Arc<InFlight>,
) -> Result<Response, ConnectorError> {
    match request {
        Request::Health => Ok(Response::Health(HealthResponse {
            protocol_version: PROTOCOL_VERSION,
            connection_kinds: registry.kinds(),
        })),
        Request::Cancel(request) => Ok(Response::Cancel(CancelResponse {
            cancelled: state.cancel(&request.request_id),
        })),
        Request::Discover(request) => {
            let _guard = state
                .lock_connection(&request.connection.connection_id)
                .await?;
            let connector = connector(registry, request.connection.kind)?;
            let catalog = connector
                .discover(&request.connection, &auth(&request.auth))
                .await?;
            Ok(Response::Discover(catalog))
        }
        Request::Extract(request) => {
            let _guard = state
                .lock_connection(&request.connection.connection_id)
                .await?;
            extract(registry, request).await.map(Response::Extract)
        }
        Request::Query(request) => {
            let _guard = state
                .lock_connection(&request.connection.connection_id)
                .await?;
            query(registry, request).await.map(Response::Query)
        }
    }
}

async fn extract(
    registry: &Registry,
    request: ExtractRequest,
) -> Result<ExtractResponse, ConnectorError> {
    let connector = connector(registry, request.connection.kind)?;
    if request.schema.is_empty() {
        return Err(invalid("extract requires a non-empty canonical schema"));
    }
    let staging = paths::staging_dir(&request.staging_dir)?;
    let part = paths::part_file(&staging, &request.file_prefix, 1)?;
    let file_name = part
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| ConnectorError::new(ErrorCode::Internal, "part file has no usable name"))?
        .to_string();
    std::fs::create_dir_all(&staging).map_err(io_error)?;

    // Removing on drop also covers a request aborted by cancel or deadline:
    // the sink is dropped at the same point and the guard then deletes the
    // partial shard.
    let mut cleanup = FileCleanup::new(part.clone());
    let mut sink = BatchSink::create_with_max_rows(&part, &request.schema, Some(request.max_rows))
        .map_err(batch_failure)?;
    let extraction = ExtractionRequest {
        connection: &request.connection,
        resource: &request.resource,
        schema: &request.schema,
        cursor: request.cursor.as_ref(),
    };
    // The sink rejects a batch that would cross the cap before writing it, so
    // the connector stops early instead of producing the rest of the source.
    let outcome = connector
        .read(&extraction, &auth(&request.auth), &mut sink)
        .await?;
    let summary = sink.finish().map_err(batch_failure)?;

    // Report the schema actually written; the control plane reads it back and
    // compares (implementation spec §5.3).
    let actual = read_schema(&part).map_err(batch_failure)?;
    let schema_hash = ledger_core::schema_hash(&actual).map_err(encoding_error)?;
    cleanup.disarm();

    Ok(ExtractResponse {
        files: vec![BatchFile {
            path: file_name,
            sha256: summary.sha256,
            row_count: summary.row_count,
        }],
        row_count: summary.row_count,
        bytes: summary.bytes,
        schema_hash,
        cursor_after: outcome.cursor_after,
    })
}

async fn query(
    registry: &Registry,
    request: QueryRequest,
) -> Result<QueryResponse, ConnectorError> {
    let connector = connector(registry, request.connection.kind)?;
    let result_path = paths::result_file(request.output.path())?;
    let max_rows = request.output.max_rows();
    let mode = request.output.mode();
    let mut cleanup = FileCleanup::new(result_path.clone());
    let mut sink = QuerySink::new(result_path, max_rows);
    let outcome = connector
        .query(
            &ConnectorQueryRequest {
                connection: &request.connection,
                sql: &request.sql,
                params: request.params.clone(),
                max_rows,
                mode,
            },
            &auth(&request.auth),
            &mut sink,
        )
        .await?;
    let written = sink.finish().map_err(batch_failure)?;

    // A materialized result that stopped early is a cap violation even when the
    // connector never tried to write the extra row.
    if mode == QueryMode::Materialized && outcome.truncated {
        return Err(ConnectorError::new(
            ErrorCode::TooLarge,
            format!("query returned more rows than the {max_rows} row cap"),
        ));
    }
    cleanup.disarm();

    let summary = written.summary;
    Ok(match mode {
        QueryMode::Preview => QueryResponse::Preview {
            columns: written.columns,
            row_count: summary.row_count,
            bytes: summary.bytes,
            truncated: outcome.truncated,
            sha256: summary.sha256,
        },
        QueryMode::Materialized => QueryResponse::Materialized {
            columns: written.columns,
            row_count: summary.row_count,
            bytes: summary.bytes,
            sha256: summary.sha256,
        },
    })
}

fn connector(
    registry: &Registry,
    kind: ConnectionKind,
) -> Result<&Arc<dyn Connector>, ConnectorError> {
    registry.find(kind).ok_or_else(|| {
        ConnectorError::new(
            ErrorCode::ConnectorUnavailable,
            format!("no connector is registered for {kind:?}"),
        )
    })
}

fn auth(value: &serde_json::Value) -> ResolvedAuth {
    ResolvedAuth {
        material: match value {
            serde_json::Value::Null => String::new(),
            serde_json::Value::String(material) => material.clone(),
            other => other.to_string(),
        },
    }
}

fn invalid(message: impl Into<String>) -> ConnectorError {
    ConnectorError::new(ErrorCode::InvalidRequest, message)
}

fn cancelled() -> ConnectorError {
    ConnectorError::new(ErrorCode::Cancelled, "connector request was cancelled")
}

fn io_error(error: std::io::Error) -> ConnectorError {
    ConnectorError::new(ErrorCode::Internal, error.to_string())
}

fn encoding_error(error: EncodingError) -> ConnectorError {
    let code = match error {
        EncodingError::TypeMismatch | EncodingError::ScaleMismatch => ErrorCode::TypeMismatch,
        _ => ErrorCode::SchemaMismatch,
    };
    ConnectorError::new(code, error.to_string())
}

async fn write_response<W>(
    writer: &AsyncMutex<W>,
    response: &ResponseEnvelope,
) -> std::io::Result<()>
where
    W: AsyncWrite + Unpin,
{
    let mut body = serde_json::to_string(response).map_err(std::io::Error::other)?;
    body.push('\n');
    let mut writer = writer.lock().await;
    writer.write_all(body.as_bytes()).await?;
    writer.flush().await
}

fn joined_response(joined: Result<ResponseEnvelope, JoinError>) -> ResponseEnvelope {
    match joined {
        Ok(response) => response,
        Err(error) if error.is_panic() => ResponseEnvelope::failed(
            None,
            ConnectorError::new(ErrorCode::Internal, "connector request panicked"),
        ),
        Err(error) => ResponseEnvelope::failed(
            None,
            ConnectorError::new(
                ErrorCode::Internal,
                format!("connector request task failed: {error}"),
            ),
        ),
    }
}

/// Requests currently running and the per-connection write locks.
#[derive(Default)]
struct InFlight {
    requests: StdMutex<HashMap<String, watch::Sender<bool>>>,
    connections: StdMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl InFlight {
    /// Registers a request and returns its cancel channel plus a guard that
    /// deregisters on drop.
    fn register(
        self: &Arc<Self>,
        request_id: &str,
    ) -> Result<(watch::Receiver<bool>, Registration), ConnectorError> {
        let mut requests = self.requests.lock().expect("in-flight map poisoned");
        if requests.contains_key(request_id) {
            return Err(invalid(format!(
                "request `{request_id}` is already in flight"
            )));
        }
        let (sender, receiver) = watch::channel(false);
        requests.insert(request_id.to_string(), sender);
        Ok((
            receiver,
            Registration {
                state: Arc::clone(self),
                request_id: request_id.to_string(),
            },
        ))
    }

    fn cancel(&self, request_id: &str) -> bool {
        let requests = self.requests.lock().expect("in-flight map poisoned");
        requests
            .get(request_id)
            .map(|sender| sender.send(true).is_ok())
            .unwrap_or(false)
    }

    /// One request per connection at a time; a second one reports `READ_BUSY`
    /// instead of queueing behind a source that may be slow.
    async fn lock_connection(
        self: &Arc<Self>,
        connection_id: &str,
    ) -> Result<OwnedMutexGuard<()>, ConnectorError> {
        let lock = {
            let mut connections = self.connections.lock().expect("connection map poisoned");
            Arc::clone(connections.entry(connection_id.to_string()).or_default())
        };
        lock.try_lock_owned().map_err(|_| {
            ConnectorError::new(
                ErrorCode::ReadBusy,
                format!("connection `{connection_id}` already has a request in flight"),
            )
        })
    }
}

struct Registration {
    state: Arc<InFlight>,
    request_id: String,
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.state
            .requests
            .lock()
            .expect("in-flight map poisoned")
            .remove(&self.request_id);
    }
}

/// Deletes a partial output file unless the request committed.
struct FileCleanup {
    path: Option<PathBuf>,
}

impl FileCleanup {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for FileCleanup {
    fn drop(&mut self) {
        if let Some(path) = self.path.take() {
            // A missing file is already clean; an unremovable one cannot be
            // reported without replacing the primary failure, and it has no
            // manifest or record, so the control plane never reads it.
            let _ = std::fs::remove_file(&path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ledger_batch::record_batch;
    use ledger_connector::QueryOutput;
    use ledger_core::{
        Catalog, ColumnSchema, Connection, LogicalType, Resource, ResourceKind, ScalarValue,
        WriteMode,
    };
    use serde_json::{json, Value};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::sync::Semaphore;
    use tokio::time::timeout;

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
        let request = Request::Discover(ledger_connector::DiscoverRequest {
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
        assert!(
            Registry::new(vec![Arc::new(FixtureConnector), Arc::new(FixtureConnector)]).is_none()
        );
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

        let request = Request::Discover(ledger_connector::DiscoverRequest {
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
                Request::Cancel(ledger_connector::CancelRequest {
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
            line(Request::Discover(ledger_connector::DiscoverRequest {
                connection: connection(),
                auth: Value::Null,
            }))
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
}
