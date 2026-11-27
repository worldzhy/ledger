use ledger_core::{Connection, ConnectionKind};
use serde_json::Value;

use crate::error::ToolError;

pub fn validate_endpoint(connection: &Connection) -> Result<(), ToolError> {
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
            if !connection.endpoint.trim().starts_with("https://") {
                return Err(ToolError::InvalidRequest(String::from(
                    "a Snowflake endpoint must be an absolute https:// account URL",
                )));
            }
            Ok(())
        }
        ConnectionKind::Mcp => {
            // The MCP server URL lives on the connection transport, not on the
            // plain endpoint; https is required so a bearer token is never
            // sent over plain text (ADR-020 security requirement).
            match &connection.transport {
                ledger_core::ConnectionTransport::Mcp { url } => {
                    if !url.trim().starts_with("https://") {
                        return Err(ToolError::InvalidRequest(String::from(
                            "an MCP connection URL must be https://",
                        )));
                    }
                    Ok(())
                }
                ledger_core::ConnectionTransport::Direct => Err(ToolError::InvalidRequest(
                    String::from("an MCP connection must declare the Mcp transport"),
                )),
            }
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
