//! One resolver for the data-plane prologue (ADR-024 decision one).
//!
//! A manual workbench click and an agent tool call must resolve the same
//! connection, credential and catalogued resource to the same answer; before
//! this module each of the three call sites repeated the sequence and drifted
//! on error messages. Approval and audit stay in `tools/`; this module only
//! answers "what am I about to read, with which credential".

use std::path::Path;

use ledger_error_codes::ErrorCode;
use ledger_settings::credentials::CredentialStore;
use ledger_types::{Connection, ConnectionKind, Resource};

use crate::{client_error, ConnectorClient, ConnectorClientError};

/// A resolved connection and the auth material its connector calls need.
pub struct ResolvedConnection {
    pub connection: Connection,
    pub auth: String,
}

/// Resolves the connection id from the caller's database-loaded cache, falling
/// back to the current project database snapshot.
pub fn connection(
    project_dir: &Path,
    connection_id: &str,
    known: &[Connection],
) -> Result<Connection, ConnectorClientError> {
    if let Some(connection) = known
        .iter()
        .find(|connection| connection.connection_id == connection_id)
    {
        return Ok(connection.clone());
    }
    ledger_settings::config::resolve_connection(project_dir, connection_id).map_err(|error| {
        ConnectorClientError::Coded {
            code: ErrorCode::ResourceNotFound,
            message: error.to_string(),
        }
    })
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
pub fn require_client(
    client: &dyn ConnectorClient,
    kind: ConnectionKind,
) -> Result<(), ConnectorClientError> {
    if client.health().serves(kind) {
        return Ok(());
    }
    Err(client_error(
        ErrorCode::ConnectorUnavailable,
        format!(
            "no connector is available for {}; the connector host is not wired to this build",
            kind_label(kind)
        ),
    ))
}

/// Full prologue: connection, connector availability and credential.
pub fn resolve(
    project_dir: &Path,
    connection_id: &str,
    known: &[Connection],
    client: &dyn ConnectorClient,
    credentials: &dyn CredentialStore,
) -> Result<ResolvedConnection, ConnectorClientError> {
    let connection = connection(project_dir, connection_id, known)?;
    require_client(client, connection.kind)?;
    Ok(ResolvedConnection {
        auth: auth(&connection, credentials)?,
        connection,
    })
}

fn auth(
    connection: &Connection,
    credentials: &dyn CredentialStore,
) -> Result<String, ConnectorClientError> {
    if connection.credential_ref.is_empty() {
        return Ok(String::new());
    }
    credentials
        .get(&connection.credential_ref)
        .map_err(|error| ConnectorClientError::Coded {
            code: ErrorCode::ResourceNotFound,
            message: error.to_string(),
        })
}

/// One catalogued resource, or the same failure for every caller.
pub fn catalog_resource(
    project_dir: &Path,
    connection_id: &str,
    resource: &str,
) -> Result<Resource, ConnectorClientError> {
    let catalog = super::read_catalog(project_dir, connection_id)?.ok_or_else(|| {
        client_error(
            ErrorCode::ResourceNotFound,
            "catalog is missing; run connection.discover first",
        )
    })?;
    catalog
        .resources
        .into_iter()
        .find(|entry| entry.resource == resource)
        .ok_or_else(|| {
            client_error(
                ErrorCode::ResourceNotFound,
                format!("resource `{resource}` is not in the catalog"),
            )
        })
}
