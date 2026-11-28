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

use crate::error::{data_error, DataError, ErrorCode};
use crate::store;
use crate::workbench::{locks, watermarks};

pub use catalog::{
    cleanup_stale_staging, commit_staging, delete_diff, delete_extraction, diff_dir,
    diff_staging_dir, diffs_root, encode_resource, extraction_dir, extraction_is_visible,
    extraction_staging_dir, extractions_root, list_diffs, list_extractions, new_record_id,
    prune_extractions, prune_queries, queries_root, query_dir, query_staging_dir,
    read_diff_manifest, read_extraction_manifest, read_query_manifest, referenced_by_diff,
    referenced_by_query, resolve_diff_result, resolve_table_ref, write_back_pending_file,
    write_back_pending_root, write_diff_manifest, write_extraction_manifest, write_query_manifest,
    RETAINED_BATCHES_PER_RESOURCE, RETAINED_QUERIES_PER_PROJECT,
};
pub use ledger_connector_client::{catalog_file, connection_dir, connections_root, read_catalog};
pub use locks::ResourceLocks;
pub use watermarks::{
    get_watermark, read_connection_watermarks, upsert_watermark, write_connection_watermarks,
    WatermarksFile,
};

pub const MANIFEST_FILE: &str = "manifest.json";
pub const RESULT_FILE: &str = "result.parquet";

pub fn watermarks_file(workspace: &Path, connection_id: &str) -> Result<PathBuf, DataError> {
    Ok(connection_dir(workspace, connection_id)?.join("watermarks.json"))
}

/// Refuses to clean an input that a diff, query or analysis still references.
/// The catalog itself covers all three reference kinds (ADR-024 decision five).
pub fn ensure_not_referenced(
    workspace: &Path,
    target: &ledger_types::TableRef,
) -> Result<(), DataError> {
    catalog::ensure_not_referenced(workspace, target).map_err(DataError::from)
}
