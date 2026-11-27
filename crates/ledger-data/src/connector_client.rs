//! Control-plane client of the connector host (ADR-011 decision four,
//! ADR-012 decision three).
//!
//! The control plane only knows this trait; connector implementations live in
//! the host process. Until a real connector is wired, `UnavailableConnectorClient`
//! makes every data command fail explicitly instead of falling back to an
//! in-process implementation.
//!
//! Requests and responses are the wire types of `ledger-connector`, so the
//! control plane cannot drift into a parallel shape.

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ledger_connector_protocol::{
    CallToolRequest, CallToolResponse, ConnectorError, DiscoverRequest, ExtractRequest,
    ExtractResponse, QueryRequest, QueryResponse, Request, RequestEnvelope, Response,
    ResponseEnvelope, WriteBackRequest, WriteBackResponse, PROTOCOL_VERSION,
};
use ledger_core::{Catalog, Connection, ConnectionKind};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{oneshot, Mutex};

use crate::error::{data_error, DataError, ErrorCode};

/// Capabilities the host reported when this client was created.
///
/// Planning is synchronous, so it reads this snapshot instead of probing the
/// host again: an unreachable host is a deployment error, not a request error.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostHealth {
    pub protocol_version: u32,
    pub connection_kinds: Vec<ConnectionKind>,
}

impl HostHealth {
    pub fn serves(&self, kind: ConnectionKind) -> bool {
        self.connection_kinds.contains(&kind)
    }
}

#[async_trait]
pub trait ConnectorClient: Send + Sync {
    fn health(&self) -> HostHealth;

    async fn discover(&self, connection: &Connection, auth: &str) -> Result<Catalog, DataError>;

    /// One staged extraction; the request names the exact staging directory.
    async fn extract(&self, request: &ExtractRequest) -> Result<ExtractResponse, DataError>;

    /// One read-only statement written to the path named by `request.output`.
    async fn query(&self, request: &QueryRequest) -> Result<QueryResponse, DataError>;

    /// One action-style tool invocation against an MCP connection
    /// (ADR-020 decision one). The result returns inline; it never lands in
    /// an extraction or query batch.
    async fn call_tool(&self, request: &CallToolRequest) -> Result<CallToolResponse, DataError>;

    /// One pass of a write-back plan against its target connection
    /// (ADR-019 decision four). The control plane stamps `run_kind`; the
    /// host fail-closes on anything but `WriteBack`.
    async fn write_back(
        &self,
        request: &WriteBackRequest,
    ) -> Result<WriteBackResponse, DataError>;
}

/// Client used until the first real connector lands.
#[derive(Debug, Default)]
pub struct UnavailableConnectorClient;

impl UnavailableConnectorClient {
    pub fn new() -> Self {
        Self
    }
}

#[async_trait]
impl ConnectorClient for UnavailableConnectorClient {
    fn health(&self) -> HostHealth {
        HostHealth::default()
    }

    async fn discover(&self, _connection: &Connection, _auth: &str) -> Result<Catalog, DataError> {
        Err(unavailable())
    }

    async fn extract(&self, _request: &ExtractRequest) -> Result<ExtractResponse, DataError> {
        Err(unavailable())
    }

    async fn query(&self, _request: &QueryRequest) -> Result<QueryResponse, DataError> {
        Err(unavailable())
    }

    async fn call_tool(&self, _request: &CallToolRequest) -> Result<CallToolResponse, DataError> {
        Err(unavailable())
    }

    async fn write_back(
        &self,
        _request: &WriteBackRequest,
    ) -> Result<WriteBackResponse, DataError> {
        Err(unavailable())
    }
}

fn unavailable() -> DataError {
    data_error(
        ErrorCode::ConnectorUnavailable,
        "no connector is available; the connector host is not wired to this build",
    )
}

/// Startup probe budget for the companion host.
const HEALTH_TIMEOUT_MS: u64 = 5_000;
/// Catalog discovery reads metadata only; the budget stays short.
const DISCOVER_TIMEOUT_MS: u64 = 60_000;
/// Matches the previous in-process query budget so behavior does not change.
const QUERY_TIMEOUT_MS: u64 = 30_000;
/// Extra slack before the client gives up on a host that should have answered.
const CLIENT_GRACE_MS: u64 = 5_000;

/// Client backed by the companion `ledger-connector-host` process.
///
/// Requests and responses are one JSON line each; responses may arrive out of
/// order and are routed back by `requestId`. The process is spawned once and
/// killed when this client is dropped.
pub struct StdioConnectorClient {
    health: HostHealth,
    writer: Mutex<ChildStdin>,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<ResponseEnvelope>>>>,
    /// Kept only to own the process; `kill_on_drop` reaps it.
    _child: Mutex<Child>,
}

impl StdioConnectorClient {
    /// Spawns the host and takes the startup health snapshot.
    ///
    /// A missing binary or an unhealthy host is a deployment error: the
    /// control plane refuses to run without the component (ADR-012).
    pub async fn spawn() -> Result<Self, DataError> {
        let path = host_binary().ok_or_else(|| {
            data_error(
                ErrorCode::ConnectorUnavailable,
                "the connector host binary is missing; rebuild the app so the sidecar is staged",
            )
        })?;
        let mut child = Command::new(&path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .map_err(|error| {
                data_error(
                    ErrorCode::ConnectorUnavailable,
                    format!("cannot start the connector host: {error}"),
                )
            })?;
        let stdin = child.stdin.take().ok_or_else(pipe_unavailable)?;
        let stdout = child.stdout.take().ok_or_else(pipe_unavailable)?;

        let pending = Arc::new(Mutex::new(HashMap::new()));
        spawn_reader(stdout, Arc::clone(&pending));
        let mut client = Self {
            health: HostHealth::default(),
            writer: Mutex::new(stdin),
            pending,
            _child: Mutex::new(child),
        };

        let response = client
            .call(Request::Health, Some(HEALTH_TIMEOUT_MS))
            .await?;
        let health = match response {
            Response::Health(health) if health.protocol_version == PROTOCOL_VERSION => health,
            Response::Health(health) => {
                return Err(data_error(
                    ErrorCode::VersionUnsupported,
                    format!(
                        "connector host speaks protocol version {}; this build speaks {PROTOCOL_VERSION}",
                        health.protocol_version
                    ),
                ))
            }
            _ => return Err(unexpected_response("health")),
        };
        if health.connection_kinds.is_empty() {
            return Err(data_error(
                ErrorCode::ConnectorUnavailable,
                "connector host reported no usable connector",
            ));
        }
        client.health = HostHealth {
            protocol_version: health.protocol_version,
            connection_kinds: health.connection_kinds,
        };
        Ok(client)
    }

    /// Sends one request and waits for its response line.
    async fn call(
        &self,
        request: Request,
        deadline_ms: Option<u64>,
    ) -> Result<Response, DataError> {
        let request_id = uuid::Uuid::new_v4().to_string();
        let (sender, receiver) = oneshot::channel();
        self.pending.lock().await.insert(request_id.clone(), sender);
        let mut envelope = RequestEnvelope::new(request_id.clone(), request);
        envelope.deadline_ms = deadline_ms;
        if let Err(error) = self.send(envelope).await {
            self.pending.lock().await.remove(&request_id);
            return Err(error);
        }

        let wait = async {
            receiver.await.map_err(|_| {
                data_error(
                    ErrorCode::Unreachable,
                    "the connector host closed the pipe before answering",
                )
            })
        };
        let response = match deadline_ms {
            Some(deadline) => {
                let budget = Duration::from_millis(deadline.saturating_add(CLIENT_GRACE_MS));
                match tokio::time::timeout(budget, wait).await {
                    Ok(result) => result?,
                    Err(_) => {
                        self.pending.lock().await.remove(&request_id);
                        self.send_cancel(&request_id).await;
                        return Err(data_error(
                            ErrorCode::Timeout,
                            "the connector host did not answer within the request budget",
                        ));
                    }
                }
            }
            None => wait.await?,
        };

        if let Some(body) = response.body() {
            return Ok(body.clone());
        }
        let error = response
            .error()
            .cloned()
            .unwrap_or_else(|| ConnectorError::new(ErrorCode::Internal, "no response body"));
        Err(data_error(error.code, error.message))
    }

    async fn send(&self, envelope: RequestEnvelope) -> Result<(), DataError> {
        let mut line = serde_json::to_string(&envelope)?;
        line.push('\n');
        let mut writer = self.writer.lock().await;
        writer
            .write_all(line.as_bytes())
            .await
            .map_err(unreachable)?;
        writer.flush().await.map_err(unreachable)
    }

    /// Best-effort cancellation; the cancelled request's own response carries
    /// the outcome the caller already reported.
    async fn send_cancel(&self, target: &str) {
        let mut envelope = RequestEnvelope::new(
            uuid::Uuid::new_v4().to_string(),
            Request::Cancel(ledger_connector_protocol::CancelRequest {
                request_id: target.to_string(),
            }),
        );
        envelope.deadline_ms = Some(1_000);
        let _ = tokio::time::timeout(Duration::from_secs(1), self.send(envelope)).await;
    }
}

fn pipe_unavailable() -> DataError {
    data_error(
        ErrorCode::Internal,
        "the connector host started without usable standard streams",
    )
}

fn unexpected_response(expected: &str) -> DataError {
    data_error(
        ErrorCode::Internal,
        format!("the connector host answered with a body that is not {expected}"),
    )
}

fn unreachable(error: std::io::Error) -> DataError {
    data_error(
        ErrorCode::Unreachable,
        format!("cannot write to the connector host: {error}"),
    )
}

/// Resolves the companion binary next to the current executable; a bundled app
/// and a `cargo run` build both place it there.
fn host_binary() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("LEDGER_CONNECTOR_HOST_BIN") {
        return Some(PathBuf::from(path));
    }
    let name = format!("ledger-connector-host{}", std::env::consts::EXE_SUFFIX);
    let current = std::env::current_exe().ok()?;
    let directory = current.parent()?;
    [directory.join(&name), directory.parent()?.join(&name)]
        .into_iter()
        .find(|candidate| candidate.is_file())
}

/// Routes response lines to the request that is waiting for them.
fn spawn_reader(
    stdout: ChildStdout,
    pending: Arc<Mutex<HashMap<String, oneshot::Sender<ResponseEnvelope>>>>,
) {
    tokio::spawn(async move {
        let mut lines = BufReader::new(stdout).lines();
        loop {
            match lines.next_line().await {
                Ok(Some(line)) => {
                    if line.trim().is_empty() {
                        continue;
                    }
                    let response = match serde_json::from_str::<ResponseEnvelope>(&line) {
                        Ok(response) => response,
                        Err(error) => {
                            eprintln!("connector host sent an unreadable line: {error}");
                            continue;
                        }
                    };
                    let Some(request_id) = response.request_id().map(str::to_string) else {
                        continue;
                    };
                    if let Some(sender) = pending.lock().await.remove(&request_id) {
                        let _ = sender.send(response);
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    eprintln!("connector host output failed: {error}");
                    break;
                }
            }
        }
        // Dropping the senders wakes every waiting caller.
        pending.lock().await.clear();
    });
}

#[async_trait]
impl ConnectorClient for StdioConnectorClient {
    fn health(&self) -> HostHealth {
        self.health.clone()
    }

    async fn discover(&self, connection: &Connection, auth: &str) -> Result<Catalog, DataError> {
        let response = self
            .call(
                Request::Discover(DiscoverRequest {
                    connection: connection.clone(),
                    auth: auth_value(auth),
                }),
                Some(DISCOVER_TIMEOUT_MS),
            )
            .await?;
        match response {
            Response::Discover(catalog) => Ok(catalog),
            _ => Err(unexpected_response("a catalog")),
        }
    }

    async fn extract(&self, request: &ExtractRequest) -> Result<ExtractResponse, DataError> {
        let response = self.call(Request::Extract(request.clone()), None).await?;
        match response {
            Response::Extract(body) => Ok(body),
            _ => Err(unexpected_response("an extraction batch")),
        }
    }

    async fn query(&self, request: &QueryRequest) -> Result<QueryResponse, DataError> {
        let response = self
            .call(Request::Query(request.clone()), Some(QUERY_TIMEOUT_MS))
            .await?;
        match response {
            Response::Query(body) => Ok(body),
            _ => Err(unexpected_response("a query result")),
        }
    }

    async fn call_tool(&self, request: &CallToolRequest) -> Result<CallToolResponse, DataError> {
        let response = self
            .call(Request::CallTool(request.clone()), Some(QUERY_TIMEOUT_MS))
            .await?;
        match response {
            Response::CallTool(body) => Ok(body),
            _ => Err(unexpected_response("a tool result")),
        }
    }

    async fn write_back(
        &self,
        request: &WriteBackRequest,
    ) -> Result<WriteBackResponse, DataError> {
        let response = self
            .call(Request::WriteBack(request.clone()), Some(QUERY_TIMEOUT_MS))
            .await?;
        match response {
            Response::WriteBack(body) => Ok(body),
            _ => Err(unexpected_response("a write-back outcome")),
        }
    }
}

/// Credentials travel as an opaque JSON value; an empty material means none.
fn auth_value(auth: &str) -> serde_json::Value {
    if auth.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::Value::String(auth.to_string())
    }
}
