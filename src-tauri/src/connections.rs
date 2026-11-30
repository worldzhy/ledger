//! Data connections belong to the project project_dir.

use ledger_agent_tools::tools;
use ledger_agent_tools::tools::primitive::data;
use ledger_settings::config;
use ledger_types::{Connection, ConnectionKind, TestOutcome};
use ledger_workspace::credentials::{CredentialStore, KeychainStore};
use ledger_workspace::store;
use tauri::State;

use crate::error::{AppError, CommandResult};
use crate::project;
use crate::AppState;

#[tauri::command]
#[specta::specta]
pub async fn connections(state: State<'_, AppState>) -> CommandResult<Vec<Connection>> {
    let project_dir = project::resolve(&state)?;
    Ok(config::load_connections(&project_dir)
        .map_err(|error| error.to_string())?
        .connections)
}

#[tauri::command]
#[specta::specta]
pub async fn save_connection(
    state: State<'_, AppState>,
    mut connection: Connection,
    credential: Option<String>,
) -> CommandResult<Vec<Connection>> {
    let project_dir = project::resolve(&state)?;
    let mut file = config::load_connections(&project_dir).map_err(|error| error.to_string())?;

    connection.label = connection.label.trim().to_string();
    connection.endpoint = connection.endpoint.trim().to_string();
    if connection.connection_id.trim().is_empty() {
        connection.connection_id = store::new_id();
    }
    if connection.label.is_empty() {
        return Err(AppError::invalid_input(
            "connection label must not be empty",
        ));
    }
    // Write-back-enabled connections are created on purpose (ADR-019 decision
    // three): the user opts a connection into write-back here, and write
    // access is still released only per-run behind the approval gate.
    if matches!(
        connection.kind,
        ConnectionKind::Sqlite | ConnectionKind::Postgres
    ) {
        // SQL addresses live in the DSN; keep a stale endpoint out of the profile.
        connection.endpoint.clear();
    }
    data::validate_endpoint(&connection).map_err(|error| error.to_string())?;

    let credential = credential
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if let Some(value) = credential.as_deref() {
        data::validate_credential(&connection, value).map_err(|error| error.to_string())?;
    }

    let existing = file
        .connections
        .iter()
        .find(|existing| existing.connection_id == connection.connection_id)
        .map(|existing| (existing.kind, existing.credential_ref.clone()));
    match &existing {
        None => {
            if credential.is_none() && !matches!(connection.kind, ConnectionKind::Http) {
                return Err(AppError::invalid_input(
                    "a new SQL, S3 or Snowflake connection needs its credential",
                ));
            }
        }
        Some((kind, _)) => {
            if *kind != connection.kind && credential.is_none() {
                return Err(AppError::invalid_input(
                    "changing the connection driver requires a new credential",
                ));
            }
        }
    }

    // HTTP credentials are optional, so a public endpoint keeps an empty
    // reference and the connector receives no auth material.
    if connection.credential_ref.trim().is_empty()
        && (credential.is_some() || !matches!(connection.kind, ConnectionKind::Http))
    {
        connection.credential_ref = store::new_id();
    }

    if let Some(existing) = file
        .connections
        .iter_mut()
        .find(|existing| existing.connection_id == connection.connection_id)
    {
        *existing = connection.clone();
    } else {
        file.connections.push(connection.clone());
    }
    config::save_connections(&project_dir, &file).map_err(|error| error.to_string())?;

    if let Some(credential) = credential {
        KeychainStore::new()
            .set(&connection.credential_ref, &credential)
            .map_err(|error| error.to_string())?;
    }
    Ok(file.connections)
}

#[tauri::command]
#[specta::specta]
pub async fn delete_connection(
    state: State<'_, AppState>,
    id: String,
) -> CommandResult<Vec<Connection>> {
    let project_dir = project::resolve(&state)?;
    let mut file = config::load_connections(&project_dir).map_err(|error| error.to_string())?;
    let credential_ref = file
        .connections
        .iter()
        .find(|connection| connection.connection_id == id)
        .map(|connection| connection.credential_ref.clone());
    file.connections
        .retain(|connection| connection.connection_id != id);
    config::save_connections(&project_dir, &file).map_err(|error| error.to_string())?;
    if let Some(reference) = credential_ref.filter(|reference| !reference.trim().is_empty()) {
        let _ = KeychainStore::new().delete(&reference);
    }
    Ok(file.connections)
}

#[tauri::command]
#[specta::specta]
pub async fn test_connection(state: State<'_, AppState>, id: String) -> CommandResult<TestOutcome> {
    let project_dir = project::resolve(&state)?;
    let file = config::load_connections(&project_dir).map_err(|error| error.to_string())?;
    let connection = file
        .connections
        .iter()
        .find(|connection| connection.connection_id == id)
        .ok_or_else(|| AppError::not_found(format!("connection `{id}` not found")))?;
    Ok(data::test(connection, &KeychainStore::new(), state.connector.as_ref()).await)
}
