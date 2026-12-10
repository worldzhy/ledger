//! Unified content-addressed Parquet catalog: extraction, diff, query, backup
//! and transform artifacts all live at `.ledger/parquet/<hash>.parquet`.
//!
//! The catalog owns:
//! - canonical paths for each artifact kind
//! - manifest read/write (immutable records committed at write time)
//! - listing (which batches/results exist)
//! - reference tracking (prune is blocked while a diff/transform
//!   references an extraction batch)
//!
//! Connection metadata (connection_dir, catalog_file) and watermarks are
//! NOT here — they belong to connector-client and workbench respectively.

use std::fs;
use std::path::Path;

pub mod listing;
pub mod paths;
pub mod records;
pub mod resolve;
pub mod transform;

pub use listing::{
    cleanup_stale_staging, delete_diff, delete_extraction, list_diffs, prune_extractions,
    RETAINED_BATCHES_PER_RESOURCE,
};
pub use paths::{
    diff_staging_dir, extraction_staging_dir, new_record_id, parquet_file, parquet_root,
    query_staging_dir, review_staging_dir, tmp_root, transform_staging_dir,
};
pub use records::{commit_file, commit_file_guarded, commit_staging, ParquetCommitGuard};
pub use resolve::{
    ensure_not_referenced, referenced_by_diff, resolve_dataset_ref, resolve_diff_result,
    resolve_parquet_hash, resolve_transform_evidence, resolve_transform_result,
};
pub use transform::{
    list_transforms, list_transforms_by_kind, load_transform, prune_transforms,
    referenced_by_transform, RETAINED_TRANSFORMS_PER_PROJECT,
};

pub const RESULT_FILE: &str = "result.parquet";

use ledger_types::path::ledger_dir;

/// Catalog entry names address files and record directories, so they only
/// need traversal rejection; the stricter identifier whitelist for session
/// and call directories lives in `ledger_types::is_valid_id`.
fn validate_entry_name(id: &str) -> Result<(), CatalogError> {
    if id.is_empty() || id.contains('/') || id.contains('\\') || id == "." || id == ".." {
        return Err(CatalogError::InvalidId(id.to_string()));
    }
    Ok(())
}

fn ensure_dir(path: &Path) -> Result<(), CatalogError> {
    fs::create_dir_all(path)?;
    Ok(())
}

/// Errors raised by the parquet catalog.
#[derive(Debug, thiserror::Error)]
pub enum CatalogError {
    #[error("invalid id: {0}")]
    InvalidId(String),
    #[error("not found")]
    NotFound,
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("input changed: {0}")]
    InputChanged(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("json: {0}")]
    Json(#[from] serde_json::Error),
}

#[cfg(test)]
mod tests {
    #[test]
    fn catalog_error_display() {
        assert_eq!(super::CatalogError::NotFound.to_string(), "not found");
    }
}
