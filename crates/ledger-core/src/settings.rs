//! Project-scoped settings: model endpoints, database connections and
//! approval grants. Secrets never live here; `credentialRef` points into the
//! OS keychain (ADR-007).

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::tools::ToolCategory;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DbDriver {
    Sqlite,
    Postgres,
    S3,
    Http,
    Snowflake,
}

impl DbDriver {
    pub fn label(self) -> &'static str {
        match self {
            DbDriver::Sqlite => "SQLite",
            DbDriver::Postgres => "PostgreSQL",
            DbDriver::S3 => "S3",
            DbDriver::Http => "HTTP",
            DbDriver::Snowflake => "Snowflake",
        }
    }
}

/// A connection without its credentials.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProfile {
    pub id: String,
    pub label: String,
    pub driver: DbDriver,
    pub read_only: bool,
    /// Source address: `s3://bucket/prefix` or an absolute HTTP URL; empty for
    /// SQL drivers, whose DSN lives in the keychain.
    #[serde(default)]
    pub endpoint: String,
    /// Keychain account holding the DSN or credential JSON.
    pub credential_ref: String,
}

/// An OpenAI-compatible endpoint without its API key.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ModelEndpoint {
    pub id: String,
    pub label: String,
    /// Base URL including the version segment, e.g. `http://127.0.0.1:11434/v1`.
    pub base_url: String,
    pub model: String,
    /// Keychain account holding the API key; empty for keyless local endpoints.
    pub credential_ref: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelSettings {
    pub endpoint_id: Option<String>,
    pub endpoints: Vec<ModelEndpoint>,
}

/// A permanent project-level approval (ADR-007 decision three).
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct PolicyGrant {
    pub tool: String,
    pub target: String,
    pub category: ToolCategory,
    pub created_at: String,
}

/// Which external effect a connection grant covers (ADR-011 decision five).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum PolicyAction {
    Read,
    Write,
}

impl PolicyAction {
    pub fn label(self) -> &'static str {
        match self {
            PolicyAction::Read => "读取",
            PolicyAction::Write => "写入",
        }
    }
}

/// Resource value that covers every resource of a connection.
pub const ANY_RESOURCE: &str = "*";

/// A permanent approval for one connection resource (ADR-011 decision five).
///
/// `fingerprint` is the destination key of the connection at grant time, so
/// changing the DSN or endpoint invalidates the grant.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionGrant {
    pub connection_id: String,
    pub resource: String,
    pub action: PolicyAction,
    pub fingerprint: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectPolicy {
    pub version: u32,
    pub grants: Vec<PolicyGrant>,
    pub connection_grants: Vec<ConnectionGrant>,
}

impl Default for ProjectPolicy {
    fn default() -> Self {
        Self {
            version: 2,
            grants: Vec::new(),
            connection_grants: Vec::new(),
        }
    }
}

/// Result of testing an endpoint or a connection.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct TestOutcome {
    pub ok: bool,
    pub detail: String,
}
