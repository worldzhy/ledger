use std::path::{Path, PathBuf};

use ledger_types::{Connection, ModelEndpoint, ModelSettings};
use serde::{Deserialize, Serialize};

use crate::{read_json, validate_id, write_json, SettingsError};

pub const MODEL_FILE: &str = "model.json";

/// In-memory connection registry snapshot loaded from the project database.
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
pub fn model_path(project_dir: &Path) -> PathBuf {
    crate::ledger_dir(project_dir).join(MODEL_FILE)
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

pub fn load_connections(project_dir: &Path) -> Result<ConnectionsFile, SettingsError> {
    let rows = ledger_db::run_sync(project_dir, |pool| {
        Box::pin(async move { ledger_db::list_connections(&pool).await })
    })?;
    let connections = rows
        .into_iter()
        .map(ledger_db::ConnectionRow::into_connection)
        .collect::<Result<Vec<_>, _>>()?;
    Ok(ConnectionsFile {
        version: 1,
        connections,
    })
}

/// Saves one complete connection profile. Credentials are deliberately not
/// part of this record and remain in the OS keychain.
pub fn save_connection(project_dir: &Path, connection: &Connection) -> Result<(), SettingsError> {
    validate_id(&connection.connection_id)?;
    let row = ledger_db::ConnectionRow::from_connection(connection)?;
    ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move { ledger_db::upsert_connection(&pool, &row).await })
    })?;
    Ok(())
}

/// Deletes one connection and returns its previous profile for credential
/// cleanup by the caller.
pub fn delete_connection(
    project_dir: &Path,
    connection_id: &str,
) -> Result<Option<Connection>, SettingsError> {
    validate_id(connection_id)?;
    let connection_id = connection_id.to_string();
    let row = ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move {
            let existing = ledger_db::get_connection(&pool, &connection_id).await?;
            if existing.is_some() {
                ledger_db::delete_connection(&pool, &connection_id).await?;
            }
            Ok(existing)
        })
    })?;
    row.map(ledger_db::ConnectionRow::into_connection)
        .transpose()
        .map_err(SettingsError::from)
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

/// Resolves one configured connection directly from SQLite, validated and
/// ready for connector calls.
pub fn resolve_connection(
    project_dir: &Path,
    connection_id: &str,
) -> Result<Connection, SettingsError> {
    validate_id(connection_id)?;
    let connection_id = connection_id.to_string();
    let lookup_id = connection_id.clone();
    let row = ledger_db::run_sync(project_dir, move |pool| {
        Box::pin(async move { ledger_db::get_connection(&pool, &lookup_id).await })
    })?
    .ok_or_else(|| {
        SettingsError::InvalidRequest(format!("connection `{connection_id}` not found"))
    })?;
    Ok(row.into_connection()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ledger_types::{ConnectionKind, ConnectionTransport};

    fn connection(id: &str) -> Connection {
        Connection {
            connection_id: id.to_string(),
            label: String::from("database"),
            kind: ConnectionKind::Sqlite,
            endpoint: String::from("source.db"),
            credential_ref: String::from("credential-ref"),
            transport: ConnectionTransport::Direct,
        }
    }

    #[test]
    fn connections_save_resolve_list_and_delete_in_the_project_database() {
        let directory = tempfile::tempdir().expect("temp dir");
        let project_dir = directory.path();
        let connection = connection("conn-1");
        save_connection(project_dir, &connection).expect("save");
        assert_eq!(
            resolve_connection(project_dir, "conn-1").expect("resolve"),
            connection
        );
        assert_eq!(
            load_connections(project_dir).expect("list").connections,
            vec![connection.clone()]
        );
        assert!(project_dir.join(".ledger/ledger.db").is_file());
        assert_eq!(
            delete_connection(project_dir, "conn-1").expect("delete"),
            Some(connection)
        );
        assert!(load_connections(project_dir)
            .expect("empty")
            .connections
            .is_empty());
    }
}
