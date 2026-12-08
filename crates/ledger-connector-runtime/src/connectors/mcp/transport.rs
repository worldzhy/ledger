use std::time::Duration;

use ledger_connector_protocol::{ConnectorError, ErrorCode};
use ledger_types::{Connection, ConnectionTransport};
use reqwest::{Client, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};

use super::error::invalid;
use crate::connector::ResolvedAuth;

/// Request budget for one JSON-RPC call; a slow action server must not hold
/// the connection lock forever.
const RPC_TIMEOUT: Duration = Duration::from_secs(60);

/// The bearer token behind one connection's credential material.
///
/// A `kind=Mcp` connection stores the bare token. A kind-owned connection that
/// delegates to MCP keeps its own credential shape instead — a Snowflake
/// connection stores `{"token": ..., "database": ..., "schema": ...}` for both
/// backends (ADR-020 decision five) — so the token is its `token` field, never
/// the whole object.
fn bearer(material: &str) -> String {
    let trimmed = material.trim();
    if let Ok(Value::Object(object)) = serde_json::from_str::<Value>(trimmed) {
        if let Some(token) = object.get("token").and_then(Value::as_str) {
            return token.trim().to_string();
        }
    }
    trimmed.to_string()
}

/// Extracts the `Transport::Mcp` URL from the connection.
///
/// The host accepts both `https://` (production) and `http://` (localhost
/// contract tests); the control plane's credential validator enforces https
/// for stored connections.
pub(super) fn backend_url(connection: &Connection) -> Result<String, ConnectorError> {
    match &connection.transport {
        ConnectionTransport::Mcp { url } => {
            let trimmed = url.trim_end_matches('/');
            if trimmed.is_empty()
                || !(trimmed.starts_with("https://") || trimmed.starts_with("http://"))
            {
                return Err(invalid("an MCP connection endpoint must be an http(s) URL"));
            }
            Ok(trimmed.to_string())
        }
        ConnectionTransport::Direct => Err(invalid(
            "this connection is not an MCP transport; the MCP adapter cannot serve it",
        )),
    }
}

/// One tool entry from `list_tools`.
#[derive(Debug, Clone, Deserialize)]
pub(super) struct ToolDescription {
    pub name: String,
    /// Server-advertised purpose; required to distinguish a data tool from
    /// an action tool whose name merely contains `sql` / `query` / `execute`.
    #[serde(default)]
    pub description: Option<String>,
    /// JSON Schema of the tool's arguments; the parameter a delivery fills with
    /// its statement is read from here.
    #[serde(default, rename = "inputSchema")]
    pub input_schema: Option<Value>,
    /// Client-facing behaviour hints (MCP `ToolAnnotations`).
    #[serde(default)]
    pub annotations: Option<ToolAnnotations>,
}

/// MCP tool annotations (client-facing hints, not security controls).
#[derive(Debug, Clone, Deserialize)]
pub(super) struct ToolAnnotations {
    /// `true` when the tool does not modify its environment.
    #[serde(default, rename = "readOnlyHint")]
    pub read_only_hint: Option<bool>,
}

/// One MCP `callTool` result.
#[derive(Debug, Deserialize)]
pub(super) struct CallToolResult {
    pub content: Vec<Value>,
    #[serde(default)]
    pub is_error: bool,
}

/// One initialized MCP session over the Streamable HTTP transport.
///
/// The transport performs `initialize` on first use and keeps the session id
/// header the server hands back; every later call carries it so the server
/// can correlate the session.
pub(super) struct Transport {
    client: Client,
    endpoint: String,
    auth: String,
    session_id: Option<String>,
    request_id: u64,
}

impl Transport {
    /// Performs the MCP `initialize` handshake against the endpoint.
    pub(super) async fn connect(
        endpoint: &str,
        auth: &ResolvedAuth,
    ) -> Result<Self, ConnectorError> {
        let client = Client::builder()
            .timeout(RPC_TIMEOUT)
            .build()
            .map_err(|_| {
                ConnectorError::new(ErrorCode::Internal, "the HTTP client could not be created")
            })?;
        let mut transport = Self {
            client,
            endpoint: endpoint.to_string(),
            auth: bearer(&auth.material),
            session_id: None,
            request_id: 0,
        };
        transport.handshake().await?;
        Ok(transport)
    }

    async fn handshake(&mut self) -> Result<(), ConnectorError> {
        let body = json!({
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "ledger-connector-runtime", "version": "0.1" }
        });
        let response = self.rpc("initialize", body).await?;
        // The server may hand back an `Mcp-Session-Id` header; the response
        // body confirms capabilities we do not need to enforce yet.
        let _ = response;
        Ok(())
    }

    pub(super) async fn list_tools(&mut self) -> Result<Vec<ToolDescription>, ConnectorError> {
        let response: Value = self.rpc("tools/list", json!({})).await?;
        let tools = response
            .get("tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        serde_json::from_value(Value::Array(tools)).map_err(|error| {
            ConnectorError::new(
                ErrorCode::UnsupportedFormat,
                format!("the MCP server returned an unreadable tool list: {error}"),
            )
        })
    }

    pub(super) async fn call_tool(
        &mut self,
        name: &str,
        arguments: &Value,
    ) -> Result<CallToolResult, ConnectorError> {
        let response: Value = self
            .rpc(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
            )
            .await?;
        serde_json::from_value(response).map_err(|error| {
            ConnectorError::new(
                ErrorCode::UnsupportedFormat,
                format!("the MCP server returned an unreadable tool result: {error}"),
            )
        })
    }

    /// Sends one JSON-RPC request and decodes its `result` payload.
    async fn rpc<P: serde::Serialize>(
        &mut self,
        method: &str,
        params: P,
    ) -> Result<Value, ConnectorError> {
        self.request_id += 1;
        let body = json!({
            "jsonrpc": "2.0",
            "id": self.request_id,
            "method": method,
            "params": params,
        });
        let mut request = self
            .client
            .post(&self.endpoint)
            .header("content-type", "application/json")
            .header("accept", "application/json, text/event-stream")
            .json(&body);
        if !self.auth.is_empty() {
            request = request.header("authorization", format!("Bearer {}", self.auth));
        }
        if let Some(session) = &self.session_id {
            request = request.header("mcp-session-id", session);
        }
        let response = request.send().await.map_err(|error| {
            ConnectorError::new(
                ErrorCode::Unreachable,
                format!("the MCP server request failed: {error}"),
            )
        });
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                // Re-show the session id so a stale session can be retried.
                return Err(error);
            }
        };
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(ConnectorError::new(
                ErrorCode::Unauthorized,
                "the MCP server rejected the credentials",
            ));
        }
        if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            return Err(ConnectorError::new(
                ErrorCode::Unreachable,
                "the MCP server is temporarily unavailable",
            ));
        }
        if !status.is_success() {
            return Err(ConnectorError::new(
                ErrorCode::InvalidRequest,
                format!("the MCP server answered with HTTP {status}"),
            ));
        }
        if let Some(session) = response.headers().get("mcp-session-id") {
            if let Ok(text) = session.to_str() {
                self.session_id = Some(text.to_string());
            }
        }
        let text = response.text().await.map_err(|error| {
            ConnectorError::new(
                ErrorCode::Unreachable,
                format!("the MCP server response was unreadable: {error}"),
            )
        })?;
        parse_rpc_response(&text)
    }
}

/// Decodes one JSON-RPC response, accepting both plain JSON and the
/// `text/event-stream` SSE envelope MCP servers may return.
fn parse_rpc_response(text: &str) -> Result<Value, ConnectorError> {
    let trimmed = text.trim();
    let parsed: Value = if trimmed.starts_with("event:") || trimmed.starts_with("data:") {
        let data = trimmed
            .lines()
            .find_map(|line| line.strip_prefix("data:").map(str::trim))
            .ok_or_else(|| {
                ConnectorError::new(
                    ErrorCode::UnsupportedFormat,
                    "the MCP server returned an empty SSE event",
                )
            })?;
        serde_json::from_str(data)
    } else {
        serde_json::from_str(trimmed)
    }
    .map_err(|error| {
        ConnectorError::new(
            ErrorCode::UnsupportedFormat,
            format!("the MCP server returned an unreadable JSON-RPC body: {error}"),
        )
    })?;
    if let Some(error) = parsed.get("error") {
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("the MCP server reported an error");
        return Err(ConnectorError::new(
            ErrorCode::InvalidRequest,
            format!("MCP error: {message}"),
        ));
    }
    parsed
        .get("result")
        .cloned()
        .ok_or_else(|| ConnectorError::new(ErrorCode::Internal, "MCP response has no result"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rpc_response_parses_plain_json_and_sse() {
        let plain = r#"{"jsonrpc":"2.0","id":1,"result":{"ok":true}}"#;
        assert_eq!(
            parse_rpc_response(plain).expect("plain"),
            json!({"ok": true})
        );
        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"ok\":false}}";
        assert_eq!(parse_rpc_response(sse).expect("sse"), json!({"ok": false}));
        let error = r#"{"jsonrpc":"2.0","id":3,"error":{"message":"nope"}}"#;
        assert!(parse_rpc_response(error).is_err());
    }
}
