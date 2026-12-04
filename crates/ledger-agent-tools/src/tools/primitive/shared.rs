//! Cross-domain shared helpers for channel primitives.

#[cfg(test)]
pub(crate) use ledger_types::DatasetRef;
pub(crate) use ledger_types::Initiator;
pub(crate) use serde_json::Value;

// Re-export the shared tool-layer symbols so sub-modules can reach them via
// `use super::*` without re-typing the path every time.
pub(crate) use super::super::{
    bounded_text, head, parse_args, transport_label, PolicyScope, PreparedCall, Tool, ToolContext,
};
pub(crate) use ledger_connector_client::access;
pub(crate) use ledger_connector_client::ConnectorClient;
pub(crate) use ledger_workspace::dataset;
pub(crate) use ledger_workspace::extraction;
#[cfg(test)]
pub(crate) use ledger_workspace::store;
#[cfg(test)]
pub(crate) use serde_json::json;

pub(crate) fn agent(ctx: &ToolContext, call_id: &str) -> Initiator {
    Initiator::Agent {
        session_id: ctx.session_id.clone(),
        tool_call_id: call_id.to_string(),
    }
}

pub(crate) fn table_ref_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "required": ["kind"],
        "properties": {
            "kind": {
                "type": "string",
                "enum": ["extractionBatch", "projectFile", "transformResult", "backup"]
            },
            "connectionId": { "type": "string" },
            "resource": { "type": "string" },
            "extractionId": { "type": "string" },
            "path": { "type": "string", "description": "Workspace-relative file." },
            "backupId": {
                "type": "string",
                "description": "Backup record id, for restoring a dry-run snapshot."
            },
            "transformId": {
                "type": "string",
                "description": "Transform record id listed under available local data."
            },
            "semanticHash": {
                "type": "string",
                "description": "The semantic hash listed next to that transform record."
            },
            "sha256": {
                "type": "string",
                "description": "Lowercase hex digest of the exact input bytes."
            }
        }
    })
}
