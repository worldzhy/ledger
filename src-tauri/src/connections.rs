//! Data connections. Connections belong to a workspace, so a project's sessions
//! share them while a temporary session keeps its own.

use ledger_core::{ConnectionProfile, DbDriver, SessionScope, TestOutcome};
use ledger_tools::credentials::{CredentialStore, KeychainStore};
use ledger_tools::{config, store, tools};
use tauri::{AppHandle, State};

use crate::workspace;
use crate::AppState;

#[tauri::command]
pub async fn connections(
    app: AppHandle,
    state: State<'_, AppState>,
    scope: Option<SessionScope>,
    session_id: Option<String>,
) -> Result<Vec<ConnectionProfile>, String> {
    let workspace = workspace::resolve(&app, &state, scope, session_id.as_deref())?;
    Ok(config::load_connections(&workspace)
        .map_err(|error| error.to_string())?
        .connections)
}

#[tauri::command]
pub async fn save_connection(
    app: AppHandle,
    state: State<'_, AppState>,
    mut connection: ConnectionProfile,
    credential: Option<String>,
    scope: Option<SessionScope>,
    session_id: Option<String>,
) -> Result<Vec<ConnectionProfile>, String> {
    let workspace = workspace::resolve(&app, &state, scope, session_id.as_deref())?;
    let mut file = config::load_connections(&workspace).map_err(|error| error.to_string())?;

    connection.label = connection.label.trim().to_string();
    connection.endpoint = connection.endpoint.trim().to_string();
    if connection.id.trim().is_empty() {
        connection.id = store::new_id();
    }
    if connection.label.is_empty() {
        return Err(String::from("connection label must not be empty"));
    }
    if !connection.read_only {
        return Err(String::from("only read-only connections are supported"));
    }
    if matches!(connection.driver, DbDriver::Sqlite | DbDriver::Postgres) {
        // SQL addresses live in the DSN; keep a stale endpoint out of the profile.
        connection.endpoint.clear();
    }
    tools::db::validate_endpoint(&connection).map_err(|error| error.to_string())?;

    let credential = credential
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    if let Some(value) = credential.as_deref() {
        tools::db::validate_credential(&connection, value).map_err(|error| error.to_string())?;
    }

    let existing = file
        .connections
        .iter()
        .find(|existing| existing.id == connection.id)
        .map(|existing| (existing.driver, existing.credential_ref.clone()));
    match &existing {
        None => {
            if credential.is_none() && !matches!(connection.driver, DbDriver::Http) {
                return Err(String::from(
                    "a new SQL, S3 or Snowflake connection needs its credential",
                ));
            }
        }
        Some((driver, _)) => {
            if *driver != connection.driver && credential.is_none() {
                return Err(String::from(
                    "changing the connection driver requires a new credential",
                ));
            }
        }
    }

    // HTTP credentials are optional, so a public endpoint keeps an empty
    // reference and the connector receives no auth material.
    if connection.credential_ref.trim().is_empty()
        && (credential.is_some() || !matches!(connection.driver, DbDriver::Http))
    {
        connection.credential_ref = store::new_id();
    }

    if let Some(existing) = file
        .connections
        .iter_mut()
        .find(|existing| existing.id == connection.id)
    {
        *existing = connection.clone();
    } else {
        file.connections.push(connection.clone());
    }
    config::save_connections(&workspace, &file).map_err(|error| error.to_string())?;

    if let Some(credential) = credential {
        KeychainStore::new()
            .set(&connection.credential_ref, &credential)
            .map_err(|error| error.to_string())?;
    }
    Ok(file.connections)
}

#[tauri::command]
pub async fn delete_connection(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    scope: Option<SessionScope>,
    session_id: Option<String>,
) -> Result<Vec<ConnectionProfile>, String> {
    let workspace = workspace::resolve(&app, &state, scope, session_id.as_deref())?;
    let mut file = config::load_connections(&workspace).map_err(|error| error.to_string())?;
    let credential_ref = file
        .connections
        .iter()
        .find(|connection| connection.id == id)
        .map(|connection| connection.credential_ref.clone());
    file.connections.retain(|connection| connection.id != id);
    config::save_connections(&workspace, &file).map_err(|error| error.to_string())?;
    if let Some(reference) = credential_ref.filter(|reference| !reference.trim().is_empty()) {
        let _ = KeychainStore::new().delete(&reference);
    }
    Ok(file.connections)
}

#[tauri::command]
pub async fn test_connection(
    app: AppHandle,
    state: State<'_, AppState>,
    id: String,
    scope: Option<SessionScope>,
    session_id: Option<String>,
) -> Result<TestOutcome, String> {
    let workspace = workspace::resolve(&app, &state, scope, session_id.as_deref())?;
    let file = config::load_connections(&workspace).map_err(|error| error.to_string())?;
    let connection = file
        .connections
        .iter()
        .find(|connection| connection.id == id)
        .ok_or_else(|| format!("connection `{id}` not found"))?;
    Ok(tools::db::test(connection, &KeychainStore::new(), state.connector.as_ref()).await)
}
