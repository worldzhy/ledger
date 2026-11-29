//! Dataset tools: `data.discover`, `data.extract` and `data.diff`
//! (ADR-011, ADR-012, ADR-013, ADR-014).

use ledger_types::{Connection, Initiator, RecordKind, RecordRef, TableRef};
use serde_json::{json, Value};

use super::{parse_args, PolicyScope, PreparedCall, Tool, ToolContext};
use crate::error::{data_error, ErrorCode, ToolError};
use ledger_connector_client::access;
use ledger_connector_client::ConnectorClient;
use ledger_workspace::dataset;
use ledger_workspace::extraction::{self};
use ledger_workspace::store;

mod call;
mod diff_tool;
mod discover;
mod extract;
mod apply;

pub use call::{CallInput, DataCallTool};
pub use diff_tool::{DataDiffTool, DiffInput};
pub use discover::{DataDiscoverTool, DiscoverInput};
pub use extract::{DataExtractTool, ExtractInput};
pub use apply::{DataApplyTool, ApplyInput};

/// Upper bound of the JSON summary fed back to the model.
const MAX_TEXT: usize = 8_000;

/// Resolves the connection through the shared data-plane prologue.
fn resolve(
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

fn destination(connection: &Connection, auth: &str) -> String {
    crate::policy::destination_key(&connection.connection_id, &connection.endpoint, auth)
}

fn agent(ctx: &ToolContext, call_id: &str) -> Initiator {
    Initiator::Agent {
        session_id: ctx.session_id.clone(),
        tool_call_id: call_id.to_string(),
    }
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
    // ADR-029: no manifest.json — check existence via DB.
    let record =
        ledger_workspace::extraction::load_blocking(&ctx.project_dir, extraction_id)?;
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
    // ADR-029: check existence via ledger.db.
    let diff_id_owned = diff_id.to_string();
    let exists = ledger_db::run_sync(&ctx.project_dir, move |pool| {
        let diff_id = diff_id_owned.clone();
        Box::pin(async move {
            let row = ledger_db::get_diff_run(&pool, &diff_id)
                .await
                .map_err(|e| ledger_db::DbError::Other(e.to_string()))?;
            Ok(row.is_some())
        })
    })
    .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    if !exists {
        return Err(data_error(
            ErrorCode::ResourceNotFound,
            format!("retry target `{diff_id}` is not a diff record"),
        ));
    }
    Ok(())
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
        TableRef::ProjectFile { path, .. } => format!("工作区文件 {path}"),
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

// ---------------------------------------------------------------- discover

#[cfg(test)]
mod tests;
