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
}

impl DbDriver {
    pub fn label(self) -> &'static str {
        match self {
            DbDriver::Sqlite => "SQLite",
            DbDriver::Postgres => "PostgreSQL",
        }
    }
}

/// A database connection without its DSN.
#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ConnectionProfile {
    pub id: String,
    pub label: String,
    pub driver: DbDriver,
    pub read_only: bool,
    /// Keychain account holding the DSN.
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

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelSettings {
    pub endpoint_id: Option<String>,
    pub endpoints: Vec<ModelEndpoint>,
}

impl Default for ModelSettings {
    fn default() -> Self {
        Self {
            endpoint_id: None,
            endpoints: Vec::new(),
        }
    }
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

#[derive(Debug, Clone, Serialize, Deserialize, TS, JsonSchema)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectPolicy {
    pub version: u32,
    pub grants: Vec<PolicyGrant>,
}

impl Default for ProjectPolicy {
    fn default() -> Self {
        Self {
            version: 1,
            grants: Vec::new(),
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
