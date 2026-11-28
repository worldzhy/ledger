use ledger_types::{Connection, ConnectionKind};
use serde_json::Value;

use crate::error::ToolError;

pub fn validate_endpoint(connection: &Connection) -> Result<(), ToolError> {
    // Transport is orthogonal to kind: any connection that delegates to an
    // MCP server must carry its URL on `transport` and must use https, so a
    // bearer token is never sent over plain text (ADR-020 security
    // requirement).
    match &connection.transport {
        ledger_types::ConnectionTransport::Mcp { url } => {
            if url.trim().is_empty() || !url.trim().starts_with("https://") {
                return Err(ToolError::InvalidRequest(String::from(
                    "an MCP transport URL must be a non-empty https:// URL",
                )));
            }
        }
        ledger_types::ConnectionTransport::Direct => {}
    }
    match connection.kind {
        ConnectionKind::Sqlite | ConnectionKind::Postgres => Ok(()),
        ConnectionKind::S3 => {
            let bucket = connection
                .endpoint
                .trim()
                .strip_prefix("s3://")
                .unwrap_or("");
            if bucket.trim_matches('/').is_empty() {
                return Err(ToolError::InvalidRequest(String::from(
                    "an S3 endpoint must look like `s3://bucket[/prefix]`",
                )));
            }
            Ok(())
        }
        ConnectionKind::Http => {
            let endpoint = connection.endpoint.trim();
            if !(endpoint.starts_with("http://") || endpoint.starts_with("https://")) {
                return Err(ToolError::InvalidRequest(String::from(
                    "an HTTP endpoint must be an absolute http:// or https:// URL",
                )));
            }
            Ok(())
        }
        ConnectionKind::Snowflake => {
            // When transport is `Mcp`, the Snowflake account URL is unused
            // (the MCP server URL replaces it), so no endpoint check applies.
            if matches!(
                connection.transport,
                ledger_types::ConnectionTransport::Mcp { .. }
            ) {
                return Ok(());
            }
            if !connection.endpoint.trim().starts_with("https://") {
                return Err(ToolError::InvalidRequest(String::from(
                    "a Snowflake endpoint must be an absolute https:// account URL",
                )));
            }
            Ok(())
        }
        ConnectionKind::Mcp => {
            // kind=Mcp is only valid with transport=Mcp (already checked
            // above); the plain endpoint itself is unused.
            Ok(())
        }
    }
}

/// Validates the credential material stored in the keychain.
///
/// HTTP credentials are optional, so an empty value is accepted for that
/// driver; S3 always needs an access key pair.
pub fn validate_credential(connection: &Connection, material: &str) -> Result<(), ToolError> {
    match connection.kind {
        ConnectionKind::Sqlite => {
            if !material.starts_with("sqlite:") || !material.contains("mode=ro") {
                return Err(ToolError::InvalidRequest(String::from(
                    "SQLite DSN must start with `sqlite:` and include `mode=ro`",
                )));
            }
        }
        ConnectionKind::Postgres => {
            if !(material.starts_with("postgres://") || material.starts_with("postgresql://")) {
                return Err(ToolError::InvalidRequest(String::from(
                    "PostgreSQL DSN must start with `postgres://` or `postgresql://`",
                )));
            }
        }
        ConnectionKind::S3 => {
            let value: Value = serde_json::from_str(material).map_err(|_| {
                ToolError::InvalidRequest(String::from(
                    "S3 credentials must be a JSON object with `accessKeyId` and `secretAccessKey`",
                ))
            })?;
            let object = value.as_object().ok_or_else(|| {
                ToolError::InvalidRequest(String::from(
                    "S3 credentials must be a JSON object with `accessKeyId` and `secretAccessKey`",
                ))
            })?;
            for key in ["accessKeyId", "secretAccessKey"] {
                let present = object
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty());
                if !present {
                    return Err(ToolError::InvalidRequest(format!(
                        "S3 credentials must include a non-empty `{key}`"
                    )));
                }
            }
        }
        ConnectionKind::Http => {
            if material.trim().is_empty() {
                return Ok(());
            }
            let value: Value = serde_json::from_str(material).map_err(|_| {
                ToolError::InvalidRequest(String::from("HTTP credentials must be a JSON object"))
            })?;
            if !value.is_object() {
                return Err(ToolError::InvalidRequest(String::from(
                    "HTTP credentials must be a JSON object",
                )));
            }
        }
        ConnectionKind::Snowflake => {
            let value: Value = serde_json::from_str(material).map_err(|_| {
                ToolError::InvalidRequest(String::from(
                    "Snowflake credentials must be a JSON object with `token`, `database` and `schema`",
                ))
            })?;
            let object = value.as_object().ok_or_else(|| {
                ToolError::InvalidRequest(String::from(
                    "Snowflake credentials must be a JSON object with `token`, `database` and `schema`",
                ))
            })?;
            for key in ["token", "database", "schema"] {
                let present = object
                    .get(key)
                    .and_then(Value::as_str)
                    .is_some_and(|value| !value.trim().is_empty());
                if !present {
                    return Err(ToolError::InvalidRequest(format!(
                        "Snowflake credentials must include a non-empty `{key}`"
                    )));
                }
            }
        }
        ConnectionKind::Mcp => {
            // MCP credentials are a bearer token; empty is accepted for local
            // servers that require none.
        }
    }
    Ok(())
}
