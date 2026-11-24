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

use async_trait::async_trait;
use ledger_connector::{ExtractRequest, ExtractResponse, QueryRequest, QueryResponse};
use ledger_core::{Catalog, Connection, ConnectionKind};

use crate::error::{data_error, ErrorCode, ToolError};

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

    async fn discover(&self, connection: &Connection, auth: &str) -> Result<Catalog, ToolError>;

    /// One staged extraction; the request names the exact staging directory.
    async fn extract(&self, request: &ExtractRequest) -> Result<ExtractResponse, ToolError>;

    /// One read-only statement written to the path named by `request.output`.
    async fn query(&self, request: &QueryRequest) -> Result<QueryResponse, ToolError>;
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

    async fn discover(&self, _connection: &Connection, _auth: &str) -> Result<Catalog, ToolError> {
        Err(unavailable())
    }

    async fn extract(&self, _request: &ExtractRequest) -> Result<ExtractResponse, ToolError> {
        Err(unavailable())
    }

    async fn query(&self, _request: &QueryRequest) -> Result<QueryResponse, ToolError> {
        Err(unavailable())
    }
}

fn unavailable() -> ToolError {
    data_error(
        ErrorCode::ConnectorUnavailable,
        "no connector is available; the connector host is not wired to this build",
    )
}
