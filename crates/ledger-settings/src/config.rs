use std::path::{Path, PathBuf};

use ledger_types::{Connection, ModelEndpoint, ModelSettings};
use serde::{Deserialize, Serialize};

use crate::{read_json, validate_id, write_json, SettingsError};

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
    crate::ledger_dir(workspace).join(MODEL_FILE)
}

pub fn connections_path(workspace: &Path) -> PathBuf {
    crate::ledger_dir(workspace).join(CONNECTIONS_FILE)
}

/// Loads model endpoints from an explicit file. Model endpoints are
/// application-level configuration, so callers pass the app config path.
pub fn load_model_file(path: &Path) -> Result<ModelSettings, SettingsError> {
    if !path.exists() {
        return Ok(ModelSettings::default());
    }
    read_json(path)
}

pub fn save_model_file(path: &Path, settings: &ModelSettings) -> Result<(), SettingsError> {
    write_json(path, settings)
}

/// Resolves the configured endpoint, or the explicitly requested one.
pub fn resolve_endpoint(
    settings: &ModelSettings,
    endpoint_id: Option<&str>,
) -> Result<ModelEndpoint, SettingsError> {
    let id = match endpoint_id {
        Some(id) => id,
        None => settings.endpoint_id.as_deref().ok_or_else(|| {
            SettingsError::InvalidRequest(String::from("no model endpoint selected"))
        })?,
    };
    settings
        .endpoints
        .iter()
        .find(|endpoint| endpoint.id == id)
        .cloned()
        .ok_or_else(|| SettingsError::InvalidRequest(format!("model endpoint `{id}` not found")))
}

pub fn load_connections(workspace: &Path) -> Result<ConnectionsFile, SettingsError> {
    let path = connections_path(workspace);
    if !path.exists() {
        return Ok(ConnectionsFile::default());
    }
    read_json(&path)
}

pub fn save_connections(workspace: &Path, file: &ConnectionsFile) -> Result<(), SettingsError> {
    write_json(&connections_path(workspace), file)
}

pub fn find_connection<'a>(
    file: &'a ConnectionsFile,
    id: &str,
) -> Result<&'a Connection, SettingsError> {
    file.connections
        .iter()
        .find(|connection| connection.connection_id == id)
        .ok_or_else(|| SettingsError::InvalidRequest(format!("connection `{id}` not found")))
}

/// Resolves one configured connection, validated and ready for connector calls.
///
/// Both the model tools and the workbench go through here so a connection id
/// can never resolve to two different endpoints.
pub fn resolve_connection(
    workspace: &Path,
    connection_id: &str,
) -> Result<Connection, SettingsError> {
    validate_id(connection_id)?;
    let file = load_connections(workspace)?;
    find_connection(&file, connection_id).cloned()
}
