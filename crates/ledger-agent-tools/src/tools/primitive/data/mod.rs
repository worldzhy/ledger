//! Data-access primitives: remote connector commands and local file / HTTP
//! reads. Every tool here performs one atomic channel operation and carries
//! no business orchestration of its own.

use ledger_types::{Connection, Initiator, RecordKind, RecordRef};
#[cfg(test)]
pub(crate) use serde_json::json;
pub(crate) use serde_json::Value;

// Re-export the shared tool-layer symbols so sub-modules can reach them via
// `use super::*` without re-typing the path every time.
pub(crate) use super::super::{
    bounded_text, head, parse_args, transport_label, PolicyScope, PreparedCall, Tool, ToolContext,
};
use crate::error::{workspace_error, ToolError};
pub(crate) use ledger_connector_client::access;
pub(crate) use ledger_connector_client::ConnectorClient;
#[cfg(test)]
use ledger_types::DatasetRef;
pub(crate) use ledger_workspace::dataset;
pub(crate) use ledger_workspace::extraction;
#[cfg(test)]
use ledger_workspace::store;

mod call;
mod discover;
mod extract;
mod fetch;
mod file;
mod query;
mod query_local;

#[cfg(test)]
pub(crate) mod tests;

pub use call::{CallInput, DataCallTool};
pub use discover::{DataDiscoverTool, DiscoverInput};
pub use extract::{DataExtractTool, ExtractInput};
pub use fetch::DataFetchTool;
pub use file::{ProjectReadTool, ProjectWriteTool};
pub use query::{test, validate_credential, validate_endpoint, DbQueryTool};
pub use query_local::DataQueryTool;

/// Resolves the connection through the shared data-plane prologue.
pub(crate) fn resolve(
    ctx: &ToolContext,
    client: &dyn ConnectorClient,
    connection_id: &str,
) -> Result<access::ResolvedConnection, ToolError> {
    Ok(access::resolve(
        &ctx.project_dir,
        connection_id,
        &ctx.connections,
        client,
        ctx.credentials.as_ref(),
    )?)
}

pub(crate) fn destination(connection: &Connection, auth: &str) -> String {
    crate::policy::destination_key(&connection.connection_id, &connection.endpoint, auth)
}

pub(crate) fn agent(ctx: &ToolContext, call_id: &str) -> Initiator {
    Initiator::Agent {
        session_id: ctx.session_id.clone(),
        tool_call_id: call_id.to_string(),
    }
}

/// Rejects a retry reference that does not name an existing batch of the
/// same connection and resource (ADR-014).
pub(crate) fn validate_extraction_retry(
    ctx: &ToolContext,
    connection_id: &str,
    resource: &str,
    retry_of: Option<&RecordRef>,
) -> Result<(), ToolError> {
    let Some(target) = retry_of else {
        return Ok(());
    };
    if target.kind != RecordKind::Extraction {
        return Err(workspace_error(
            crate::error::ErrorCode::InvalidRequest,
            "retryOf of an extraction must reference an extraction record",
        ));
    }
    let extraction_id = target.id.as_str();
    let record = ledger_workspace::extraction::load_blocking(&ctx.project_dir, extraction_id)?;
    if record.connection_id != connection_id || record.resource != resource {
        return Err(workspace_error(
            crate::error::ErrorCode::ResourceNotFound,
            format!("retry target `{extraction_id}` belongs to another resource"),
        ));
    }
    Ok(())
}

pub(crate) fn table_ref_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "required": ["kind"],
        "properties": {
            "kind": {
                "type": "string",
                "enum": ["extractionBatch", "projectFile", "queryResult"]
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
