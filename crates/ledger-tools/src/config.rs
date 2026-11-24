use std::path::{Path, PathBuf};

use ledger_core::{
    Connection, ConnectionKind, ConnectionProfile, DbDriver, ModelEndpoint, ModelSettings,
};
use serde::{Deserialize, Serialize};

use crate::error::ToolError;
use crate::store;

pub const MODEL_FILE: &str = "model.json";
pub const CONNECTIONS_FILE: &str = "connections.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConnectionsFile {
    pub version: u32,
    pub connections: Vec<ConnectionProfile>,
}

impl Default for ConnectionsFile {
    fn default() -> Self {
        Self {
            version: 1,
            connections: Vec::new(),
        }
    }
}

/// Workspace-local model settings path, used by tests and one-off tooling.
pub fn model_path(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join(MODEL_FILE)
}

pub fn connections_path(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join(CONNECTIONS_FILE)
}

/// Loads model endpoints from an explicit file. Model endpoints are
/// application-level configuration, so callers pass the app config path.
pub fn load_model_file(path: &Path) -> Result<ModelSettings, ToolError> {
    store::read_json(path)
}

pub fn save_model_file(path: &Path, settings: &ModelSettings) -> Result<(), ToolError> {
    store::write_json(path, settings)
}

/// Resolves the configured endpoint, or the explicitly requested one.
pub fn resolve_endpoint(
    settings: &ModelSettings,
    endpoint_id: Option<&str>,
) -> Result<ModelEndpoint, ToolError> {
    let id = match endpoint_id {
        Some(id) => id,
        None => settings
            .endpoint_id
            .as_deref()
            .ok_or_else(|| ToolError::InvalidRequest(String::from("no model endpoint selected")))?,
    };
    settings
        .endpoints
        .iter()
        .find(|endpoint| endpoint.id == id)
        .cloned()
        .ok_or_else(|| ToolError::InvalidRequest(format!("model endpoint `{id}` not found")))
}

pub fn load_connections(workspace: &Path) -> Result<ConnectionsFile, ToolError> {
    store::read_json(&connections_path(workspace))
}

pub fn save_connections(workspace: &Path, file: &ConnectionsFile) -> Result<(), ToolError> {
    store::write_json(&connections_path(workspace), file)
}

pub fn find_connection<'a>(
    file: &'a ConnectionsFile,
    id: &str,
) -> Result<&'a ConnectionProfile, ToolError> {
    file.connections
        .iter()
        .find(|connection| connection.id == id)
        .ok_or_else(|| ToolError::InvalidRequest(format!("connection `{id}` not found")))
}

/// Maps a stored profile to the connection the connectors expect.
pub(crate) fn wire_connection(profile: &ConnectionProfile) -> Connection {
    Connection {
        connection_id: profile.id.clone(),
        kind: match profile.driver {
            DbDriver::Sqlite => ConnectionKind::Sqlite,
            DbDriver::Postgres => ConnectionKind::Postgres,
            DbDriver::S3 => ConnectionKind::S3,
            DbDriver::Http => ConnectionKind::Http,
            DbDriver::Snowflake => ConnectionKind::Snowflake,
        },
        label: profile.label.clone(),
        endpoint: profile.endpoint.clone(),
        credential_ref: profile.credential_ref.clone(),
        read_only: profile.read_only,
        created_at: String::new(),
    }
}

/// Resolves one configured connection, validated and ready for connector calls.
///
/// Both the model tools and the workbench go through here so a connection id
/// can never resolve to two different endpoints.
pub fn resolve_connection(workspace: &Path, connection_id: &str) -> Result<Connection, ToolError> {
    store::validate_id(connection_id)?;
    let file = load_connections(workspace)?;
    let profile = find_connection(&file, connection_id)?;
    Ok(wire_connection(profile))
}
