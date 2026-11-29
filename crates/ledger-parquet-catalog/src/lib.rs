//! Index layer for the four kinds of parquet artifacts under `.ledger/`
//! (ADR-024 decision eleven): extraction batches, diff results, query
//! results and analysis outputs.
//!
//! The catalog owns:
//! - canonical paths for each artifact kind
//! - manifest read/write (immutable records committed at write time)
//! - listing (which batches/results exist)
//! - reference tracking (prune is blocked while a diff/query/analysis
//!   references an extraction batch)
//!
//! Connection metadata (connection_dir, catalog_file) and watermarks are
//! NOT here — they belong to connector-client and workbench respectively.

use std::fs;
use std::path::{Path, PathBuf};

use serde::de::DeserializeOwned;
use serde::Serialize;

pub mod analysis;
pub mod listing;
pub mod paths;
pub mod records;
pub mod resolve;

pub use analysis::{
    analysis_dir, list_analyses, load_analysis, prune_analyses, referenced_by_analysis,
    EVIDENCE_FILE, RETAINED_ANALYSES_PER_PROJECT,
};
pub use listing::{
    cleanup_stale_staging, delete_diff, delete_extraction, list_diffs,
    list_extractions_from_manifest, prune_extractions, prune_queries,
    RETAINED_BATCHES_PER_RESOURCE, RETAINED_QUERIES_PER_PROJECT,
};
pub use paths::{
    diff_dir, diff_staging_dir, diffs_root, encode_resource, extraction_dir,
    extraction_staging_dir, extractions_root, new_record_id, queries_root, query_dir,
    query_staging_dir, apply_pending_file, apply_pending_root,
};
pub use records::{
    commit_staging, extraction_is_visible, read_diff_manifest, read_extraction_manifest,
    read_query_manifest, write_diff_manifest, write_extraction_manifest, write_query_manifest,
};
pub use resolve::{
    ensure_not_referenced, referenced_by_diff, referenced_by_query, resolve_diff_result,
    resolve_table_ref,
};

pub const MANIFEST_FILE: &str = "manifest.json";
pub const RESULT_FILE: &str = "result.parquet";

fn ledger_dir(project_dir: &Path) -> PathBuf {
    // ADR-029: global per-project root. Mirrors ledger_settings::ledger_dir.
    // Kept local to avoid pulling ledger-settings into this crate.
    let name = project_dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("default")
        .to_string();
    let root = match std::env::var_os("LEDGER_HOME") {
        Some(home) => PathBuf::from(home),
        None => {
            let home = std::env::var_os("HOME")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("USERPROFILE").map(PathBuf::from))
                .unwrap_or_else(|| PathBuf::from("."));
            home.join(".ledger")
        }
    };
    root.join("projects").join(name)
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

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T, CatalogError> {
    let text = fs::read_to_string(path)?;
    Ok(serde_json::from_str(&text)?)
}

fn read_json_required<T: DeserializeOwned>(path: &Path) -> Result<T, CatalogError> {
    match read_json(path) {
        Ok(value) => Ok(value),
        Err(CatalogError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {
            Err(CatalogError::NotFound)
        }
        Err(error) => Err(error),
    }
}

fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<(), CatalogError> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent)?;
    }
    let text = serde_json::to_string_pretty(value)?;
    fs::write(path, text)?;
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
