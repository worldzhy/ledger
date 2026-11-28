//! Immutable dataset layout under `.ledger` (ADR-011, ADR-013).
//!
//! Batches and diff results are staged first and renamed into place. Only
//! directories holding a `manifest.json` are visible to readers.

mod listing;
mod locks;
mod paths;
mod records;
mod resolve;
mod watermarks;

pub use listing::{
    cleanup_stale_staging, delete_diff, delete_extraction, list_diffs, list_extractions,
    prune_extractions, prune_queries, read_catalog, RETAINED_BATCHES_PER_RESOURCE,
    RETAINED_QUERIES_PER_PROJECT,
};
pub use locks::ResourceLocks;
pub use paths::{
    catalog_file, connection_dir, connections_root, diff_dir, diff_staging_dir, diffs_root,
    encode_resource, extraction_dir, extraction_staging_dir, extractions_root, new_record_id,
    queries_root, query_dir, query_staging_dir, watermarks_file, write_back_pending_file,
    write_back_pending_root,
};
pub use records::{
    commit_staging, extraction_is_visible, read_diff_manifest, read_extraction_manifest,
    read_query_manifest, write_diff_manifest, write_extraction_manifest, write_query_manifest,
};
pub use resolve::{
    ensure_not_referenced, referenced_by_diff, referenced_by_query, resolve_diff_result,
    resolve_table_ref,
};
pub use watermarks::{
    get_watermark, read_connection_watermarks, upsert_watermark, write_connection_watermarks,
    WatermarksFile,
};

pub const MANIFEST_FILE: &str = "manifest.json";
pub const RESULT_FILE: &str = "result.parquet";

#[cfg(test)]
mod tests;
