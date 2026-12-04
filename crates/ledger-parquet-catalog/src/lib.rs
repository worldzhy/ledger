//! Index layer for the four kinds of parquet artifacts under `.ledger/`
//! (ADR-024 decision eleven): extraction batches, diff results, query
//! results and transform outputs.
//!
//! The catalog owns:
//! - canonical paths for each artifact kind
//! - manifest read/write (immutable records committed at write time)
//! - listing (which batches/results exist)
//! - reference tracking (prune is blocked while a diff/query/transform
//!   references an extraction batch)
//!
//! Connection metadata (connection_dir, catalog_file) and watermarks are
//! NOT here — they belong to connector-client and workbench respectively.

use std::fs;
use std::path::{Path, PathBuf};

pub mod listing;
pub mod paths;
pub mod records;
pub mod resolve;
pub mod transform;

pub use listing::{
    cleanup_stale_staging, delete_diff, delete_extraction, list_diffs, list_queries,
    prune_extractions, prune_queries, RETAINED_BATCHES_PER_RESOURCE, RETAINED_QUERIES_PER_PROJECT,
};
pub use paths::{
    diff_staging_dir, extraction_staging_dir, new_record_id, parquet_file, parquet_root,
    query_staging_dir, tmp_root,
};
pub use records::commit_staging;
pub use resolve::{
    ensure_not_referenced, referenced_by_diff, referenced_by_query, resolve_dataset_ref,
    resolve_diff_result,
};
pub use transform::{
    list_transforms, load_transform, prune_transforms, referenced_by_transform, transform_dir,
    EVIDENCE_FILE, RETAINED_TRANSFORMS_PER_PROJECT,
};

pub const RESULT_FILE: &str = "result.parquet";

const LEDGER_DIR: &str = ".ledger";

fn ledger_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(LEDGER_DIR)
}

fn validate_id(id: &str) -> Result<(), CatalogError> {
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
