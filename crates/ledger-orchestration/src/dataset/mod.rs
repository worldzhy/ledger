//! Dataset layout under `.ledger` (ADR-011, ADR-013, ADR-024).
//!
//! Parquet artifact paths, manifests, listing and reference tracking now
//! live in `ledger-parquet-catalog`; this module re-exports them so call
//! sites keep one import surface. What stays here is the connection-specific
//! metadata (connection_dir, catalog_file) and watermarks, which belong to
//! the connector-client and workbench planes respectively.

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
pub use locks::ResourceLocks;
pub use watermarks::{
    get_watermark, read_connection_watermarks, upsert_watermark, write_connection_watermarks,
    WatermarksFile,
};

pub const MANIFEST_FILE: &str = "manifest.json";
pub const RESULT_FILE: &str = "result.parquet";

pub fn connections_root(workspace: &Path) -> PathBuf {
    store::ledger_dir(workspace).join("connections")
}

pub fn connection_dir(workspace: &Path, connection_id: &str) -> Result<PathBuf, DataError> {
    store::validate_id(connection_id)?;
    Ok(connections_root(workspace).join(connection_id))
}

pub fn catalog_file(workspace: &Path, connection_id: &str) -> Result<PathBuf, DataError> {
    Ok(connection_dir(workspace, connection_id)?.join("catalog.json"))
}

pub fn watermarks_file(workspace: &Path, connection_id: &str) -> Result<PathBuf, DataError> {
    Ok(connection_dir(workspace, connection_id)?.join("watermarks.json"))
}

/// Reads the stored catalog of one connection, if discovery has run.
pub fn read_catalog(
    workspace: &Path,
    connection_id: &str,
) -> Result<Option<ledger_types::Catalog>, DataError> {
    let path = catalog_file(workspace, connection_id)?;
    if !path.is_file() {
        return Ok(None);
    }
    Ok(Some(store::read_json_required(&path)?))
}

/// Refuses to clean an input that a diff, query or analysis still references.
/// The parquet-catalog covers diff/query references; analysis references
/// stay here because the catalog is independent of the analysis plane.
pub fn ensure_not_referenced(
    workspace: &Path,
    target: &ledger_types::TableRef,
) -> Result<(), DataError> {
    let referenced = |t: &ledger_types::TableRef| -> Result<bool, DataError> {
        Ok(catalog::referenced_by_diff(workspace, t)?
            || catalog::referenced_by_query(workspace, t)?)
    };
    if referenced(target)? {
        return Err(data_error(
            ErrorCode::ReadBusy,
            "input is referenced by a diff or query record and cannot be cleaned",
        ));
    }
    if crate::analysis::referenced_by_analysis(workspace, target)? {
        return Err(data_error(
            ErrorCode::ReadBusy,
            "input is referenced by an analysis result and cannot be cleaned",
        ));
    }
    Ok(())
}
