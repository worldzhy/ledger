//! Dataset layout under `.ledger` (ADR-011, ADR-013, ADR-024).
//!
//! Parquet artifact paths, manifests, listing and reference tracking now
//! live in `ledger-parquet-catalog`; this module re-exports them so call
//! sites keep one import surface. Connection metadata
//! (`connection_dir`/`catalog_file`/`read_catalog`) moved to
//! `ledger-connector-client`; watermarks stay here and are re-exported from
//! `workbench::watermarks`.

use std::path::Path;

use ledger_parquet_catalog as catalog;

use crate::error::WorkspaceError;
use crate::workbench::{locks, watermarks};

pub use catalog::{
    cleanup_stale_staging, commit_staging, delete_diff, delete_extraction, deliver_pending_file,
    deliver_pending_root, diff_staging_dir, extraction_staging_dir, list_diffs, new_record_id,
    parquet_file, parquet_root, prune_extractions, prune_queries, query_staging_dir,
    referenced_by_diff, referenced_by_query, resolve_data_set_ref, resolve_diff_result, tmp_root,
    RETAINED_BATCHES_PER_RESOURCE, RETAINED_QUERIES_PER_PROJECT,
};
pub use ledger_connector_client::{catalog_file, connection_dir, connections_root, read_catalog};
pub use locks::ResourceLocks;
pub use watermarks::{
    get_watermark, read_connection_watermarks, upsert_watermark, write_connection_watermarks,
    WatermarksFile,
};

pub const RESULT_FILE: &str = "result.parquet";

/// Lists extraction batches from ledger.db (ADR-029).
pub async fn list_extractions(
    project_dir: &Path,
    connection_id: Option<&str>,
    resource: Option<&str>,
    limit: usize,
) -> Result<Vec<ledger_types::ExtractionBatchSummary>, WorkspaceError> {
    use crate::error::{workspace_error, ErrorCode};
    let pool = ledger_db::open(project_dir)
        .await
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let rows = ledger_db::list_extractions(&pool, connection_id, resource, limit)
        .await
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let record = row_to_record(&row)?;
        out.push(ledger_types::ExtractionBatchSummary::from_record(&record));
    }
    Ok(out)
}

fn row_to_record(
    row: &ledger_db::ExtractionRow,
) -> Result<ledger_types::ExtractionRecord, WorkspaceError> {
    use crate::error::{workspace_error, ErrorCode};
    use ledger_types::{
        BatchFile, ColumnSchema, ExtractionStatus, Initiator, RecordRef, WriteMode,
    };
    let write_mode = match row.write_mode.as_str() {
        "append" => WriteMode::Append,
        _ => WriteMode::Replace,
    };
    let status = match row.status.as_str() {
        "failed" => ExtractionStatus::Failed,
        _ => ExtractionStatus::Committed,
    };
    let primary_key: Vec<String> =
        serde_json::from_value(row.primary_key.clone().unwrap_or(serde_json::json!([])))
            .unwrap_or_default();
    let schema: Vec<ColumnSchema> = serde_json::from_value(row.schema.clone())
        .map_err(|e| workspace_error(ErrorCode::Internal, format!("schema decode: {e}")))?;
    let files: Vec<BatchFile> =
        serde_json::from_value(row.files.clone().unwrap_or(serde_json::json!([])))
            .unwrap_or_default();
    let initiated_by: Initiator =
        serde_json::from_value(row.initiated_by.clone()).unwrap_or(Initiator::Manual);
    let retry_of: Option<RecordRef> = row
        .retry_of
        .as_ref()
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    Ok(ledger_types::ExtractionRecord {
        extraction_id: row.extraction_id.clone(),
        connection_id: row.connection_id.clone(),
        resource: row.resource.clone(),
        write_mode,
        status,
        primary_key,
        schema,
        row_count: row.row_count as u64,
        bytes: row.bytes as u64,
        files,
        file_hash: row.file_hash.clone(),
        rows_hash: row.rows_hash.clone(),
        watermark_before: row.watermark_before.clone(),
        watermark_after: row.watermark_after.clone(),
        initiated_by,
        retry_of,
        task_run_id: row.task_run_id.clone(),
        started_at: row.started_at.clone(),
        finished_at: row.finished_at.clone(),
    })
}

/// Refuses to clean an input that a diff, query or analysis still references.
/// The catalog itself covers all three reference kinds (ADR-024 decision five).
pub fn ensure_not_referenced(
    project_dir: &Path,
    target: &ledger_types::DataSetRef,
) -> Result<(), WorkspaceError> {
    catalog::ensure_not_referenced(project_dir, target).map_err(WorkspaceError::from)
}
