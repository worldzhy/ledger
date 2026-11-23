use std::path::{Path, PathBuf};

use ledger_core::{ConnectionProfile, ModelEndpoint, ModelSettings};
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

pub fn model_path(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join(MODEL_FILE)
}

pub fn connections_path(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join(CONNECTIONS_FILE)
}

pub fn load_model(workspace: &Path) -> Result<ModelSettings, ToolError> {
    store::read_json(&model_path(workspace))
}

pub fn save_model(workspace: &Path, settings: &ModelSettings) -> Result<(), ToolError> {
    store::write_json(&model_path(workspace), settings)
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
