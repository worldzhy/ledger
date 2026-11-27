//! Connection and catalog domain models (ADR-011, ADR-020).
//!
//! A connection carries no read/write capability (ADR-019 decision three):
//! read runs open a read-only transaction, write runs open a writable one.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::logical::{ColumnSchema, WriteMode};

/// Kind of an external connection.
///
/// Declared order is the reporting order of `Registry::kinds`, so a host's
/// `Health` answer does not depend on registration order.
#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    PartialOrd,
    Ord,
    Serialize,
    Deserialize,
    TS,
    JsonSchema,
    specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum ConnectionKind {
    Postgres,
    Sqlite,
    S3,
    Http,
    Snowflake,
    /// Universal MCP-backed connection (ADR-020 decision three); one
    /// connector serves every MCP server, the concrete system is read from
    /// the connection's backend and tool catalog.
    Mcp,
}

impl ConnectionKind {
    pub fn label(self) -> &'static str {
        match self {
            ConnectionKind::Postgres => "PostgreSQL",
            ConnectionKind::Sqlite => "SQLite",
            ConnectionKind::S3 => "S3",
            ConnectionKind::Http => "HTTP",
            ConnectionKind::Snowflake => "Snowflake",
            ConnectionKind::Mcp => "MCP",
        }
    }
}

/// Kind of a catalog resource.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase")]
pub enum ResourceKind {
    Table,
    ObjectPrefix,
    HttpResource,
    /// An MCP tool the connector classified as an action (one-shot, not a
    /// row set). Surfaced on the catalog so the inference result is
    /// persisted with the connection's discovery record (ADR-020 decision
    /// three) instead of living only in the host process memory.
    McpAction,
}

/// One declared resource of a connection (ADR-011).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Resource {
    pub resource: String,
    pub kind: ResourceKind,
    pub write_mode: WriteMode,
    /// Empty when the connector cannot declare a schema, e.g. object storage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schema: Option<Vec<ColumnSchema>>,
    /// Empty means keyless; only set diff is available (ADR-013).
    #[serde(default)]
    pub primary_key: Vec<String>,
}

/// Output of `discover` (ADR-011).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Catalog {
    pub connection_id: String,
    pub resources: Vec<Resource>,
    pub discovered_at: String,
    pub fingerprint: String,
}

/// How one connection reaches its external system (ADR-020 decision two).
///
/// The transport is chosen per connection, never per resource or per action:
/// every read, query, write-back and tool call of one connection travels the
/// same path. `Direct` is the ledger-first driver (REST SQL API, native
/// client); `Mcp` delegates the whole connection to a Model Context
/// Protocol server whose URL replaces the `endpoint`.
#[derive(
    Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS, JsonSchema, specta::Type,
)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum ConnectionTransport {
    /// Ledger-first driver implementation.
    #[default]
    Direct,
    /// MCP server URL (https) this connection is delegated to.
    Mcp { url: String },
}

/// A stored connection; secrets live in the keychain, never here.
///
/// A connection carries **no read/write capability** (ADR-019 decision
/// three): the application does not care whether a connection is read-only
/// or read-write. Read runs open a read-only transaction and write runs open
/// a writable one; if a connection cannot honor a given run, the failure
/// surfaces during execution instead of being pre-declared on the connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema, specta::Type)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub connection_id: String,
    pub kind: ConnectionKind,
    pub label: String,
    /// DSN, bucket or base URL without secrets.
    pub endpoint: String,
    pub credential_ref: String,
    /// Transport chosen at connection level (ADR-020 decision two); older
    /// stored connections default to `Direct`.
    #[serde(default)]
    pub transport: ConnectionTransport,
}
