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
    cleanup_stale_staging, commit_staging, delete_diff, delete_extraction, diff_staging_dir,
    extraction_staging_dir, list_diffs, new_record_id, parquet_file, parquet_root,
    prune_extractions, query_staging_dir, referenced_by_diff, resolve_dataset_ref,
    resolve_diff_result, tmp_root, RETAINED_BATCHES_PER_RESOURCE,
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
        let record = crate::extraction::row_to_record(&row)?;
        out.push(ledger_types::ExtractionBatchSummary::from_record(&record));
    }
    Ok(out)
}

/// Refuses to clean an input that a diff, query or transform still references.
/// The catalog itself covers all three reference kinds (ADR-024 decision five).
pub fn ensure_not_referenced(
    project_dir: &Path,
    target: &ledger_types::DatasetRef,
) -> Result<(), WorkspaceError> {
    catalog::ensure_not_referenced(project_dir, target).map_err(WorkspaceError::from)
}
