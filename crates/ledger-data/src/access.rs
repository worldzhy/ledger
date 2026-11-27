//! One resolver for the data-plane prologue.
//!
//! A manual workbench click and an agent tool call must resolve the same
//! connection, credential and catalogued resource to the same answer; before
//! this module each of the three call sites repeated the sequence and drifted
//! on error messages. Approval and audit stay in `tools/`; this module only
//! answers "what am I about to read, with which credential".

use std::path::Path;

use ledger_core::{Connection, ConnectionKind, Resource};
use serde_json::Value;

use crate::config;
use crate::connector_client::ConnectorClient;
use crate::credentials::CredentialStore;
use crate::dataset;
use crate::error::{data_error, DataError, ErrorCode};

/// A resolved connection and the auth material its connector calls need.
pub struct ResolvedConnection {
    pub connection: Connection,
    pub auth: String,
}

/// Resolves the connection id from the caller's snapshot, falling back to the
/// saved connections on disk.
pub fn connection(
    workspace: &Path,
    connection_id: &str,
    known: &[Connection],
) -> Result<Connection, DataError> {
    if let Some(connection) = known
        .iter()
        .find(|connection| connection.connection_id == connection_id)
    {
        return Ok(connection.clone());
    }
    config::resolve_connection(workspace, connection_id)
}

/// Human label for a connection kind.
pub fn kind_label(kind: ConnectionKind) -> &'static str {
    match kind {
        ConnectionKind::Postgres => "postgres",
        ConnectionKind::Sqlite => "sqlite",
        ConnectionKind::S3 => "s3",
        ConnectionKind::Http => "http",
        ConnectionKind::Snowflake => "snowflake",
        ConnectionKind::Mcp => "mcp",
    }
}

/// Rejects a connection whose kind the current connector host does not serve.
pub fn require_client(client: &dyn ConnectorClient, kind: ConnectionKind) -> Result<(), DataError> {
    if client.health().serves(kind) {
        return Ok(());
    }
    Err(data_error(
        ErrorCode::ConnectorUnavailable,
        format!(
            "no connector is available for {}; the connector host is not wired to this build",
            kind_label(kind)
        ),
    ))
}

/// Full prologue: connection, connector availability and credential.
pub fn resolve(
    workspace: &Path,
    connection_id: &str,
    known: &[Connection],
    client: &dyn ConnectorClient,
    credentials: &dyn CredentialStore,
) -> Result<ResolvedConnection, DataError> {
    let connection = connection(workspace, connection_id, known)?;
    require_client(client, connection.kind)?;
    Ok(ResolvedConnection {
        auth: auth(&connection, credentials)?,
        connection,
    })
}

fn auth(connection: &Connection, credentials: &dyn CredentialStore) -> Result<String, DataError> {
    if connection.credential_ref.is_empty() {
        return Ok(String::new());
    }
    credentials.get(&connection.credential_ref)
}

/// One catalogued resource, or the same failure for every caller.
pub fn catalog_resource(
    workspace: &Path,
    connection_id: &str,
    resource: &str,
) -> Result<Resource, DataError> {
    let catalog = dataset::read_catalog(workspace, connection_id)?.ok_or_else(|| {
        data_error(
            ErrorCode::ResourceNotFound,
            "catalog is missing; run data.discover first",
        )
    })?;
    catalog
        .resources
        .into_iter()
        .find(|entry| entry.resource == resource)
        .ok_or_else(|| {
            data_error(
                ErrorCode::ResourceNotFound,
                format!("resource `{resource}` is not in the catalog"),
            )
        })
}

/// Stored cursor of `(connection, resource)`, used when a call omits one.
pub fn stored_cursor(
    workspace: &Path,
    connection_id: &str,
    resource: &str,
) -> Result<Option<Value>, DataError> {
    let cursors = dataset::load_cursors(workspace, connection_id)?;
    Ok(cursors
        .cursors
        .into_iter()
        .find(|entry| entry.resource == resource)
        .map(|entry| entry.cursor))
}
