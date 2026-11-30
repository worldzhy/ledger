//! Orchestration tools: composite operations that combine channel primitives
//! with business rules (two-phase gates, batch comparison).

use ledger_types::{RecordKind, RecordRef, DataSetRef};

use crate::error::{data_error, ErrorCode, ToolError};
use ledger_workspace::store;

// Re-export the shared tool-layer symbols for sub-modules.
pub(crate) use super::super::{
    bounded_text, parse_args, PolicyScope, PreparedCall, Tool, ToolContext,
};
// Deliver relies on the data-domain helpers defined in primitive/data.
pub(crate) use crate::tools::primitive::data::{
    access, agent, dataset, destination, resolve, table_ref_schema, ConnectorClient,
};

mod deliver;
mod diff;

#[cfg(test)]
mod tests;

pub use deliver::{DeliverInput, DataDeliverTool};
pub use diff::{DataDiffTool, DiffInput};

/// Human-readable label for a DataSetRef, used in approval cards and audit.
pub(super) fn explain(table: &DataSetRef) -> String {
    match table {
        DataSetRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => format!("批次 {connection_id}/{resource}/{extraction_id}"),
        DataSetRef::ProjectFile { path, .. } => format!("工作区文件 {path}"),
        DataSetRef::QueryResult { query_id, .. } => format!("查询结果 {query_id}"),
        DataSetRef::Backup { backup_id, .. } => format!("快照 {backup_id}"),
    }
}

/// Rejects a retry reference that does not name an existing diff record
/// (ADR-014).
pub(crate) fn validate_diff_retry(
    ctx: &ToolContext,
    retry_of: Option<&RecordRef>,
) -> Result<(), ToolError> {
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
