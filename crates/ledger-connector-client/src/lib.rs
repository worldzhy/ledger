//! Control-plane client of the connector host (ADR-024 decision six).
//!
//! The control plane only knows this trait; connector implementations live in
//! the host process. Until a real connector is wired, `UnavailableConnectorClient`
//! makes every data command fail explicitly instead of falling back to an
//! in-process implementation.
//!
//! Requests and responses are the wire types of `ledger-connector-protocol`,
//! so the control plane cannot drift into a parallel shape.

pub mod access;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use ledger_connector_protocol::{
    CallToolRequest, CallToolResponse, ConnectorError, DeliverRequest, DeliverResponse,
    DiscoverRequest, ExtractRequest, ExtractResponse, QueryRequest, QueryResponse, Request,
    RequestEnvelope, Response, ResponseEnvelope, PROTOCOL_VERSION,
};
use ledger_error_codes::ErrorCode;
use ledger_types::{Catalog, Connection, ConnectionKind};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{oneshot, Mutex};

/// Builds a structured client failure.
pub fn client_error(code: ErrorCode, message: impl Into<String>) -> ConnectorClientError {
    ConnectorClientError::Coded {
        code,
        message: message.into(),
    }
}

/// Failure of the connector client boundary. Mirrors the previous WorkspaceError
/// variants the client used to raise; consumer crates map it into their own
/// error type.
#[derive(Debug, thiserror::Error)]
pub enum ConnectorClientError {
    #[error("invalid request: {0}")]
    InvalidRequest(String),
    #[error("unauthorized: {0}")]
    Unauthorized(String),
    #[error("unreachable: {0}")]
    Unreachable(String),
    #[error("timeout: {0}")]
    Timeout(String),
    #[error("connector unavailable: {0}")]
    ConnectorUnavailable(String),
    #[error("version unsupported: {0}")]
    VersionUnsupported(String),
    #[error("{message}")]
    Coded { code: ErrorCode, message: String },
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

impl ConnectorClientError {
    pub fn error_code(&self) -> ErrorCode {
        match self {
            ConnectorClientError::InvalidRequest(_) => ErrorCode::InvalidRequest,
            ConnectorClientError::Unauthorized(_) => ErrorCode::Unauthorized,
            ConnectorClientError::Unreachable(_) => ErrorCode::Unreachable,
            ConnectorClientError::Timeout(_) => ErrorCode::Timeout,
            ConnectorClientError::ConnectorUnavailable(_) => ErrorCode::ConnectorUnavailable,
            ConnectorClientError::VersionUnsupported(_) => ErrorCode::VersionUnsupported,
            ConnectorClientError::Coded { code, .. } => *code,
            ConnectorClientError::Io(_) | ConnectorClientError::Json(_) => ErrorCode::Internal,
        }
    }
}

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

    async fn discover(
        &self,
        connection: &Connection,
        auth: &str,
    ) -> Result<Catalog, ConnectorClientError>;

    /// One staged extraction; the request names the exact staging directory.
    async fn extract(
        &self,
        request: &ExtractRequest,
    ) -> Result<ExtractResponse, ConnectorClientError>;

    /// One read-only statement written to the path named by `request.output`.
    async fn query(&self, request: &QueryRequest) -> Result<QueryResponse, ConnectorClientError>;

    /// One action-style tool invocation against an MCP connection
    /// (ADR-020 decision one). The result returns inline; it never lands in
    /// an extraction or query batch.
    async fn call_tool(
        &self,
        request: &CallToolRequest,
    ) -> Result<CallToolResponse, ConnectorClientError>;

    /// One pass of a deliver plan against its target connection
    /// (ADR-019 decision four). The control plane stamps `activity_kind`; the
    /// host fail-closes on anything but `Deliver`. A timeout has an unknown
    /// target outcome and is not retryable without an idempotency key.
    async fn deliver(
        &self,
        request: &DeliverRequest,
    ) -> Result<DeliverResponse, ConnectorClientError>;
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

    async fn discover(
        &self,
        _connection: &Connection,
        _auth: &str,
    ) -> Result<Catalog, ConnectorClientError> {
        Err(unavailable())
    }

    async fn extract(
        &self,
        _request: &ExtractRequest,
    ) -> Result<ExtractResponse, ConnectorClientError> {
        Err(unavailable())
    }

    async fn query(&self, _request: &QueryRequest) -> Result<QueryResponse, ConnectorClientError> {
        Err(unavailable())
    }

    async fn call_tool(
        &self,
        _request: &CallToolRequest,
    ) -> Result<CallToolResponse, ConnectorClientError> {
        Err(unavailable())
    }

    async fn deliver(
        &self,
        _request: &DeliverRequest,
    ) -> Result<DeliverResponse, ConnectorClientError> {
        Err(unavailable())
    }
}

fn unavailable() -> ConnectorClientError {
    client_error(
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
/// Deliver includes a before-image backup and a target write, so it has its own
/// budget rather than inheriting the short read-only query deadline.
const DELIVER_TIMEOUT_MS: u64 = 300_000;
/// Extra slack before the client gives up on a host that should have answered.
const CLIENT_GRACE_MS: u64 = 5_000;

/// Client backed by the companion `ledger-connector-runtime` process.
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
    pub async fn spawn() -> Result<Self, ConnectorClientError> {
        let path = host_binary().ok_or_else(|| {
            client_error(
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
                client_error(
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
                return Err(client_error(
                    ErrorCode::VersionUnsupported,
                    format!(
                        "connector host speaks protocol version {}; this build speaks {PROTOCOL_VERSION}",
                        health.protocol_version
                    ),
                ));
            }
            _ => return Err(unexpected_response("health")),
        };
        if health.connection_kinds.is_empty() {
            return Err(client_error(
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
    ) -> Result<Response, ConnectorClientError> {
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
                client_error(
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
                        return Err(client_error(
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
        Err(client_error(error.code, error.message))
    }

    async fn send(&self, envelope: RequestEnvelope) -> Result<(), ConnectorClientError> {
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

fn deliver_error(error: ConnectorClientError) -> ConnectorClientError {
    if error.error_code() != ErrorCode::Timeout {
        return error;
    }
    client_error(
        ErrorCode::DeliverOutcomeUnknown,
        format!(
            "deliver exceeded its {DELIVER_TIMEOUT_MS} ms budget; cancellation was requested, but the target may have changed; inspect and reconcile the target before retrying"
        ),
    )
}

fn pipe_unavailable() -> ConnectorClientError {
    client_error(
        ErrorCode::Internal,
        "the connector host started without usable standard streams",
    )
}

fn unexpected_response(expected: &str) -> ConnectorClientError {
    client_error(
        ErrorCode::Internal,
        format!("the connector host answered with a body that is not {expected}"),
    )
}

fn unreachable(error: std::io::Error) -> ConnectorClientError {
    client_error(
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
    let name = format!("ledger-connector-runtime{}", std::env::consts::EXE_SUFFIX);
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

    async fn discover(
        &self,
        connection: &Connection,
        auth: &str,
    ) -> Result<Catalog, ConnectorClientError> {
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

    async fn extract(
        &self,
        request: &ExtractRequest,
    ) -> Result<ExtractResponse, ConnectorClientError> {
        let response = self.call(Request::Extract(request.clone()), None).await?;
        match response {
            Response::Extract(body) => Ok(body),
            _ => Err(unexpected_response("an extraction batch")),
        }
    }

    async fn query(&self, request: &QueryRequest) -> Result<QueryResponse, ConnectorClientError> {
        let response = self
            .call(Request::Query(request.clone()), Some(QUERY_TIMEOUT_MS))
            .await?;
        match response {
            Response::Query(body) => Ok(body),
            _ => Err(unexpected_response("a query result")),
        }
    }

    async fn call_tool(
        &self,
        request: &CallToolRequest,
    ) -> Result<CallToolResponse, ConnectorClientError> {
        let response = self
            .call(Request::CallTool(request.clone()), Some(QUERY_TIMEOUT_MS))
            .await?;
        match response {
            Response::CallTool(body) => Ok(body),
            _ => Err(unexpected_response("a tool result")),
        }
    }

    async fn deliver(
        &self,
        request: &DeliverRequest,
    ) -> Result<DeliverResponse, ConnectorClientError> {
        let response = self
            .call(Request::Deliver(request.clone()), Some(DELIVER_TIMEOUT_MS))
            .await
            .map_err(deliver_error)?;
        match response {
            Response::Deliver(body) => Ok(body),
            _ => Err(unexpected_response("a deliver outcome")),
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

// --- Connection metadata primitives (ADR-024 decision ten) ---------------
//
// `connection_dir`/`catalog_file`/`read_catalog` are about "one connection's
// on-disk state", so they live next to the client instead of in the parquet
// catalog. Watermarks stay in workbench/extraction because they track
// extraction progress, not connection identity.

/// `.ledger/connections/` root.
pub fn connections_root(project_dir: &Path) -> PathBuf {
    project_dir.join(".ledger").join("connections")
}

/// One connection's directory, after validating the id.
pub fn connection_dir(
    project_dir: &Path,
    connection_id: &str,
) -> Result<PathBuf, ConnectorClientError> {
    validate_id(connection_id)?;
    Ok(connections_root(project_dir).join(connection_id))
}

/// `catalog.json` inside one connection's directory.
pub fn catalog_file(
    project_dir: &Path,
    connection_id: &str,
) -> Result<PathBuf, ConnectorClientError> {
    Ok(connection_dir(project_dir, connection_id)?.join("catalog.json"))
}

/// Reads the stored catalog of one connection, if discovery has run.
pub fn read_catalog(
    project_dir: &Path,
    connection_id: &str,
) -> Result<Option<ledger_types::Catalog>, ConnectorClientError> {
    let path = catalog_file(project_dir, connection_id)?;
    if !path.is_file() {
        return Ok(None);
    }
    let text = std::fs::read_to_string(&path)?;
    let catalog: ledger_types::Catalog = serde_json::from_str(&text)?;
    Ok(Some(catalog))
}

fn validate_id(id: &str) -> Result<(), ConnectorClientError> {
    let valid = !id.is_empty()
        && id.len() <= 64
        && id.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '-' || character == '_'
        });
    if valid {
        Ok(())
    } else {
        Err(ConnectorClientError::InvalidRequest(format!(
            "invalid identifier `{id}`"
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deliver_timeout_is_non_retryable_and_requires_reconciliation() {
        let error = deliver_error(client_error(ErrorCode::Timeout, "deadline"));
        assert_eq!(error.error_code(), ErrorCode::DeliverOutcomeUnknown);
        assert!(!error.error_code().retryable());
        let message = error.to_string();
        assert!(message.contains("cancellation was requested"));
        assert!(message.contains("reconcile the target before retrying"));
    }

    #[test]
    fn deliver_preserves_non_timeout_errors() {
        let error = deliver_error(client_error(ErrorCode::Denied, "read only"));
        assert_eq!(error.error_code(), ErrorCode::Denied);
        assert!(error.to_string().contains("read only"));
    }
}
