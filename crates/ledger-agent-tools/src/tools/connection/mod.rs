//! Connection-domain primitives: tools that read from or act on an external
//! connection (discover, extract, preview, call).

use ledger_types::{Connection, RecordKind, RecordRef};

use crate::error::{workspace_error, ToolError};

pub(crate) use super::shared::*;

mod call;
mod discover;
mod extract;
mod preview;

#[cfg(test)]
pub(crate) mod tests;

pub use call::{CallInput, ConnectionCallTool};
pub use discover::{ConnectionDiscoverTool, DiscoverInput};
pub use extract::{ConnectionExtractTool, ExtractInput};
pub use preview::{test, validate_credential, validate_endpoint, ConnectionPreviewTool};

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
    ledger_workspace::credentials::destination_key(
        &connection.connection_id,
        &connection.endpoint,
        auth,
    )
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
