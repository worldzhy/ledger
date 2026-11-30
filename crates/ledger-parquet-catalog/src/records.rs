//! Staging commit helper (ADR-032).
//!
//! Staging holds one `.parquet` file (part0001.parquet). Commit moves that
//! file into the content-addressed blob store at `parquet/<hash>.parquet`
//! and removes the staging directory.

use std::fs;
use std::path::Path;

use super::{ensure_dir, paths::parquet_file, CatalogError};

/// Moves the staging parquet file into the content-addressed blob store.
///
/// `hash` is the content hash the caller already computed (extraction uses
/// `content_hash_rows`, diff/query use the file hash). The staging directory
/// must contain exactly one `.parquet` file.
pub fn commit_staging(
    project_dir: &Path,
    staging: &Path,
    hash: &str,
) -> Result<(), CatalogError> {
    let target = parquet_file(project_dir, hash)?;
    if target.exists() {
        // Idempotent re-run: blob already committed. If staging is gone
        // (crash between rename and mirror_to_db) we are done. Otherwise
        // drop the stale staging copy (R10-05).
        if staging.exists() {
            let _ = fs::remove_dir_all(staging);
        }
        return Ok(());
    }
    let source = find_parquet_file(staging)?;
    if let Some(parent) = target.parent() {
        ensure_dir(parent)?;
    }
    fs::rename(&source, &target)?;
    let _ = fs::remove_dir(staging);
    Ok(())
}

/// Finds the single `.parquet` file inside a staging directory.
fn find_parquet_file(staging: &Path) -> Result<std::path::PathBuf, CatalogError> {
    let mut found: Option<std::path::PathBuf> = None;
    for entry in fs::read_dir(staging)? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("parquet") {
            if found.is_some() {
                return Err(CatalogError::Conflict(
                    "staging directory must contain exactly one parquet file".to_string(),
                ));
            }
            found = Some(path);
        }
    }
    found.ok_or_else(|| CatalogError::Conflict("staging directory has no parquet file".to_string()))
}
