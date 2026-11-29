//! Dataset layout under `.ledger` (ADR-011, ADR-013, ADR-024).
//!
//! Parquet artifact paths, manifests, listing and reference tracking now
//! live in `ledger-parquet-catalog`; this module re-exports them so call
//! sites keep one import surface. Connection metadata
//! (`connection_dir`/`catalog_file`/`read_catalog`) moved to
//! `ledger-connector-client`; watermarks stay here and are re-exported from
//! `workbench::watermarks`.

use std::path::{Path, PathBuf};

use ledger_parquet_catalog as catalog;

use crate::error::DataError;
use crate::store;
use crate::workbench::{locks, watermarks};

pub use catalog::{
    cleanup_stale_staging, commit_staging, delete_diff, delete_extraction, diff_dir,
    diff_staging_dir, diffs_root, encode_resource, extraction_dir, extraction_is_visible,
    extraction_staging_dir, extractions_root, list_diffs, list_extractions_from_manifest,
    new_record_id, prune_extractions, prune_queries, queries_root, query_dir,
    query_staging_dir, read_diff_manifest, read_extraction_manifest, read_query_manifest,
    referenced_by_diff, referenced_by_query, resolve_diff_result, resolve_table_ref,
    apply_pending_file, apply_pending_root, write_diff_manifest, write_extraction_manifest,
    write_query_manifest, RETAINED_BATCHES_PER_RESOURCE, RETAINED_QUERIES_PER_PROJECT,
};
pub use ledger_connector_client::{catalog_file, connection_dir, connections_root, read_catalog};
pub use locks::ResourceLocks;
pub use watermarks::{
    get_watermark, read_connection_watermarks, upsert_watermark, write_connection_watermarks,
    WatermarksFile,
};

pub const MANIFEST_FILE: &str = "manifest.json";
pub const RESULT_FILE: &str = "result.parquet";

pub fn watermarks_file(project_dir: &Path, connection_id: &str) -> Result<PathBuf, DataError> {
    Ok(connection_dir(project_dir, connection_id)?.join("watermarks.json"))
}

/// ADR-029: lists extraction batches from ledger.db. This is the default
/// read path; the legacy JSON scan lives at
/// [`list_extractions_from_manifest`] and is retained for tests that verify
/// manifest writes directly.
///
/// Batches written before the ledger.db mirror existed are invisible here —
/// the JSON manifest is now write-only and old rows stop appearing.
pub async fn list_extractions(
    project_dir: &Path,
    connection_id: Option<&str>,
    resource: Option<&str>,
    limit: usize,
) -> Result<Vec<ledger_types::ExtractionBatchSummary>, DataError> {
    use crate::error::{data_error, ErrorCode};
    let pool = ledger_db::open(project_dir)
        .await
        .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let rows = ledger_db::list_extractions_db(&pool, connection_id, resource, limit)
        .await
        .map_err(|e| data_error(ErrorCode::Internal, format!("ledger.db: {e}")))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let record = row_to_record(&row)?;
        out.push(ledger_types::ExtractionBatchSummary::from_record(&record));
    }
    Ok(out)
}

fn row_to_record(
    row: &ledger_db::ExtractionRow,
) -> Result<ledger_types::ExtractionRecord, DataError> {
    use crate::error::{data_error, ErrorCode};
    use ledger_types::{BatchFile, ColumnSchema, ExtractionStatus, Initiator, RecordRef, WriteMode};
    let write_mode = match row.write_mode.as_str() {
        "append" => WriteMode::Append,
        _ => WriteMode::Replace,
    };
    let status = match row.status.as_str() {
        "failed" => ExtractionStatus::Failed,
        _ => ExtractionStatus::Committed,
    };
    let primary_key: Vec<String> = serde_json::from_value(row.primary_key.clone().unwrap_or(serde_json::json!([])))
        .unwrap_or_default();
    let schema: Vec<ColumnSchema> = serde_json::from_value(row.schema.clone())
        .map_err(|e| data_error(ErrorCode::Internal, format!("schema decode: {e}")))?;
    let files: Vec<BatchFile> = serde_json::from_value(row.files.clone().unwrap_or(serde_json::json!([])))
        .unwrap_or_default();
    let initiated_by: Initiator = serde_json::from_value(row.initiated_by.clone())
        .unwrap_or(Initiator::Manual);
    let retry_of: Option<RecordRef> = row.retry_of.as_ref().and_then(|v| serde_json::from_value(v.clone()).ok());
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
        content_hash: row.content_hash.clone(),
        watermark_before: row.watermark_before.clone(),
        watermark_after: row.watermark_after.clone(),
        initiated_by,
        retry_of,
        run_id: row.run_id.clone(),
        started_at: row.started_at.clone(),
        finished_at: row.finished_at.clone(),
    })
}

/// Refuses to clean an input that a diff, query or analysis still references.
/// The catalog itself covers all three reference kinds (ADR-024 decision five).
pub fn ensure_not_referenced(
    project_dir: &Path,
    target: &ledger_types::TableRef,
) -> Result<(), DataError> {
    catalog::ensure_not_referenced(project_dir, target).map_err(DataError::from)
}
