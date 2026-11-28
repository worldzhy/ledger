use std::path::{Path, PathBuf};

use ledger_types::{Connection, ModelEndpoint, ModelSettings};
use serde::{Deserialize, Serialize};

use crate::error::DataError;
use crate::store;

pub const MODEL_FILE: &str = "model.json";
pub const CONNECTIONS_FILE: &str = "connections.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ConnectionsFile {
    pub version: u32,
    pub connections: Vec<Connection>,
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
pub fn load_model_file(path: &Path) -> Result<ModelSettings, DataError> {
    store::read_json(path)
}

pub fn save_model_file(path: &Path, settings: &ModelSettings) -> Result<(), DataError> {
    store::write_json(path, settings)
}

/// Resolves the configured endpoint, or the explicitly requested one.
pub fn resolve_endpoint(
    settings: &ModelSettings,
    endpoint_id: Option<&str>,
) -> Result<ModelEndpoint, DataError> {
    let id = match endpoint_id {
        Some(id) => id,
        None => settings
            .endpoint_id
            .as_deref()
            .ok_or_else(|| DataError::InvalidRequest(String::from("no model endpoint selected")))?,
    };
    settings
        .endpoints
        .iter()
        .find(|endpoint| endpoint.id == id)
        .cloned()
        .ok_or_else(|| DataError::InvalidRequest(format!("model endpoint `{id}` not found")))
}

pub fn load_connections(workspace: &Path) -> Result<ConnectionsFile, DataError> {
    store::read_json(&connections_path(workspace))
}

pub fn save_connections(workspace: &Path, file: &ConnectionsFile) -> Result<(), DataError> {
    store::write_json(&connections_path(workspace), file)
}

pub fn find_connection<'a>(
    file: &'a ConnectionsFile,
    id: &str,
) -> Result<&'a Connection, DataError> {
    file.connections
        .iter()
        .find(|connection| connection.connection_id == id)
        .ok_or_else(|| DataError::InvalidRequest(format!("connection `{id}` not found")))
}

/// Resolves one configured connection, validated and ready for connector calls.
///
/// Both the model tools and the workbench go through here so a connection id
/// can never resolve to two different endpoints.
pub fn resolve_connection(workspace: &Path, connection_id: &str) -> Result<Connection, DataError> {
    store::validate_id(connection_id)?;
    let file = load_connections(workspace)?;
    find_connection(&file, connection_id).cloned()
}
