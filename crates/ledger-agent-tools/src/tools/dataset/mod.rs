//! Dataset-domain tools operating on locally materialized datasets.

use ledger_types::{DatasetRef, RecordKind, RecordRef};

use crate::error::{workspace_error, ErrorCode, ToolError};
use ledger_workspace::store;

pub(crate) use super::bounded_text;
pub(crate) use super::shared::*;

mod diff;
mod schema;

#[cfg(test)]
mod tests;

pub use diff::{DatasetDiffTool, DiffInput};
pub use schema::DatasetSchemaTool;

fn logical_label(logical: &ledger_types::LogicalType) -> &'static str {
    match logical {
        ledger_types::LogicalType::Boolean => "boolean",
        ledger_types::LogicalType::Int64 => "int64",
        ledger_types::LogicalType::Double => "double",
        ledger_types::LogicalType::Decimal { .. } => "decimal",
        ledger_types::LogicalType::String => "string",
        ledger_types::LogicalType::Binary => "binary",
        ledger_types::LogicalType::Date => "date",
        ledger_types::LogicalType::TimestampWithTimezone => "timestampWithTimezone",
        ledger_types::LogicalType::TimestampWithoutTimezone => "timestampWithoutTimezone",
    }
}

fn dataset_ref_schema() -> serde_json::Value {
    let mut schema = table_ref_schema();
    let kinds = schema["properties"]["kind"]["enum"]
        .as_array_mut()
        .expect("dataset reference kinds");
    if !kinds.iter().any(|kind| kind == "importedFile") {
        kinds.push(serde_json::Value::String(String::from("importedFile")));
    }
    schema["properties"]
        .as_object_mut()
        .expect("dataset reference properties")
        .insert(
            String::from("importedFileId"),
            serde_json::json!({
                "type": "string",
                "description": "Imported file record id listed under available local data."
            }),
        );
    schema
}

/// Human-readable label for a DatasetRef, used in approval cards and audit.
pub(super) fn explain(table: &DatasetRef) -> String {
    match table {
        DatasetRef::ExtractionBatch {
            connection_id,
            resource,
            extraction_id,
        } => format!("批次 {connection_id}/{resource}/{extraction_id}"),
        DatasetRef::ImportedFile {
            imported_file_id, ..
        } => format!("导入文件 {imported_file_id}"),
        DatasetRef::ProjectFile { path, .. } => format!("工作区文件 {path}"),
        DatasetRef::Backup { backup_id, .. } => format!("快照 {backup_id}"),
        DatasetRef::TransformResult { transform_id, .. } => format!("变换结果 {transform_id}"),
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
        return Err(workspace_error(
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
    .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    if !exists {
        return Err(workspace_error(
            ErrorCode::ResourceNotFound,
            format!("retry target `{diff_id}` is not a diff record"),
        ));
    }
    Ok(())
}
