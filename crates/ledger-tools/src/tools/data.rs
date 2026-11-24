//! Dataset tools: `data.discover`, `data.extract` and `data.diff`
//! (ADR-011, ADR-012, ADR-013, ADR-014).

use ledger_core::{
    Catalog, Connection, ConnectionKind, Initiator, RecordKind, RecordRef, Resource, TableRef,
};
use serde_json::{json, Value};

use super::db::wire_connection;
use super::{parse_args, PolicyScope, PreparedCall, Tool, ToolContext};
use crate::connector_client::ConnectorClient;
use crate::dataset;
use crate::error::{data_error, ErrorCode, ToolError};
use crate::extraction::{self};
use crate::store;

mod diff_tool;
mod discover;
mod extract;

pub use diff_tool::{DataDiffTool, DiffInput};
pub use discover::{DataDiscoverTool, DiscoverInput};
pub use extract::{DataExtractTool, ExtractInput};

/// Upper bound of the JSON summary fed back to the model.
const MAX_TEXT: usize = 8_000;

fn load_connection(ctx: &ToolContext, connection_id: &str) -> Result<Connection, ToolError> {
    store::validate_id(connection_id)?;
    let path = dataset::connection_file(&ctx.workspace, connection_id)?;
    if path.is_file() {
        return store::read_json_required(&path);
    }
    ctx.connections
        .iter()
        .find(|profile| profile.id == connection_id)
        .map(wire_connection)
        .ok_or_else(|| {
            data_error(
                ErrorCode::ResourceNotFound,
                format!("connection `{connection_id}` not found"),
            )
        })
}

fn kind_label(kind: ConnectionKind) -> &'static str {
    match kind {
        ConnectionKind::Postgres => "postgres",
        ConnectionKind::Sqlite => "sqlite",
        ConnectionKind::S3 => "s3",
        ConnectionKind::Http => "http",
        ConnectionKind::Snowflake => "snowflake",
    }
}

fn require_client(client: &dyn ConnectorClient, kind: ConnectionKind) -> Result<(), ToolError> {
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

fn auth_for(ctx: &ToolContext, connection: &Connection) -> Result<String, ToolError> {
    if connection.credential_ref.is_empty() {
        return Ok(String::new());
    }
    ctx.credentials.get(&connection.credential_ref)
}

fn destination(ctx: &ToolContext, connection: &Connection) -> String {
    let material = ctx
        .credentials
        .get(&connection.credential_ref)
        .unwrap_or_default();
    crate::policy::destination_key(&connection.connection_id, &connection.endpoint, &material)
}

fn agent(ctx: &ToolContext, call_id: &str) -> Initiator {
    Initiator::Agent {
        session_id: ctx.session_id.clone(),
        tool_call_id: call_id.to_string(),
    }
}

fn catalog_resource(
    ctx: &ToolContext,
    connection_id: &str,
    resource: &str,
) -> Result<Resource, ToolError> {
    let path = dataset::catalog_file(&ctx.workspace, connection_id)?;
    if !path.is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            "catalog is missing; run data.discover first",
        ));
    }
    let catalog: Catalog = store::read_json_required(&path)?;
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

/// Rejects a retry reference that does not name an existing batch of the
/// same connection and resource (ADR-014).
fn validate_extraction_retry(
    ctx: &ToolContext,
    connection_id: &str,
    resource: &str,
    retry_of: Option<&RecordRef>,
) -> Result<(), ToolError> {
    let Some(target) = retry_of else {
        return Ok(());
    };
    if target.kind != RecordKind::Extraction {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            "retryOf of an extraction must reference an extraction record",
        ));
    }
    let extraction_id = target.id.as_str();
    let directory =
        dataset::extraction_dir(&ctx.workspace, connection_id, resource, extraction_id)?;
    if !directory.join(dataset::MANIFEST_FILE).is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            format!("retry target `{extraction_id}` is not a batch of this resource"),
        ));
    }
    let record = dataset::read_extraction_manifest(&directory)?;
    if record.connection_id != connection_id || record.resource != resource {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            format!("retry target `{extraction_id}` belongs to another resource"),
        ));
    }
    Ok(())
}

fn validate_diff_retry(ctx: &ToolContext, retry_of: Option<&RecordRef>) -> Result<(), ToolError> {
    let Some(target) = retry_of else {
        return Ok(());
    };
    if target.kind != RecordKind::Diff {
        return Err(data_error(
            ErrorCode::InvalidRequest,
            "retryOf of a diff must reference a diff record",
        ));
    }
    let diff_id = target.id.as_str();
    store::validate_id(diff_id)?;
    let directory = dataset::diff_dir(&ctx.workspace, diff_id)?;
    if !directory.join(dataset::MANIFEST_FILE).is_file() {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            format!("retry target `{diff_id}` is not a diff record"),
        ));
    }
    Ok(())
}

/// Stored cursor of `(connection, resource)`, used when the call omits one.
fn stored_cursor(
    ctx: &ToolContext,
    connection_id: &str,
    resource: &str,
) -> Result<Option<Value>, ToolError> {
    let cursors = dataset::load_cursors(&ctx.workspace, connection_id)?;
    Ok(cursors
        .cursors
        .into_iter()
        .find(|entry| entry.resource == resource)
        .map(|entry| entry.cursor))
}

fn bounded_text(value: &Value) -> (String, bool) {
    let text = serde_json::to_string(value).unwrap_or_else(|_| String::from("{}"));
    if text.chars().count() <= MAX_TEXT {
        return (text, false);
    }
    (text.chars().take(MAX_TEXT).collect(), true)
}

fn explain(table: &TableRef) -> String {
    match table {
        TableRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => format!("批次 {connection_id}/{resource}/{extraction_id}"),
        TableRef::WorkspaceFile { path, .. } => format!("工作区文件 {path}"),
        TableRef::QueryResult { query_id, .. } => format!("查询结果 {query_id}"),
    }
}

fn table_ref_schema() -> Value {
    json!({
        "type": "object",
        "required": ["kind"],
        "properties": {
            "kind": {
                "type": "string",
                "enum": ["extractionBatch", "workspaceFile", "queryResult"]
            },
            "connectionId": { "type": "string" },
            "resource": { "type": "string" },
            "extractionId": { "type": "string" },
            "path": { "type": "string", "description": "Workspace-relative file." },
            "queryId": { "type": "string" },
            "sha256": {
                "type": "string",
                "description": "Lowercase hex digest of the exact input bytes."
            }
        }
    })
}

// ---------------------------------------------------------------- discover

#[cfg(test)]
mod tests;
